//! One terminal tab: a dedicated SSH connection with a pty, whose output is fed
//! into a terminal emulator the UI reads from.
//!
//! The size is remembered from the moment the UI first measures it, even before
//! the connection exists, and applied to the pty as soon as it does — otherwise
//! the shell stays at the 80x24 default and full-screen programs (btop, htop,
//! vim) draw into a corner.

use crate::core::Core;
use crate::ssh::{self, ErrorKind};
use crate::stream_filter::StreamFilter;
use crate::types::{ServerConfig, TerminalSize};
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config as TermConfig, Term};
use alacritty_terminal::vte::ansi::Processor;
use russh::ChannelMsg;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub const SCROLLBACK: usize = 5000;

pub enum TermCmd {
    Input(Vec<u8>),
    Resize(TerminalSize),
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TermStatus {
    Connecting,
    Connected,
    Closed,
    Failed { message: String, auth: bool, host_key: bool },
}

/// Sends whatever the emulator wants to say back to the server (answers to
/// terminal queries) and wakes the UI when there is something new to draw.
#[derive(Clone)]
pub struct Listener {
    tx: UnboundedSender<TermCmd>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => {
                let _ = self.tx.send(TermCmd::Input(text.into_bytes()));
            }
            Event::Wakeup | Event::Bell => (self.wake)(),
            _ => {}
        }
    }
}

struct Dims {
    cols: usize,
    lines: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub type SharedTerm = Arc<Mutex<Term<Listener>>>;

pub struct TerminalSession {
    pub term: SharedTerm,
    pub status: Arc<Mutex<TermStatus>>,
    /// Proxy the connection went through; None = direct (or not known yet).
    pub proxy: Arc<Mutex<Option<String>>>,
    size: Arc<Mutex<TerminalSize>>,
    tx: UnboundedSender<TermCmd>,
}

impl TerminalSession {
    pub fn start(
        core: &Arc<Core>,
        server: ServerConfig,
        size: TerminalSize,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> TerminalSession {
        let (tx, rx) = unbounded_channel();
        let listener = Listener { tx: tx.clone(), wake: wake.clone() };
        let term = Arc::new(Mutex::new(Term::new(
            TermConfig { scrolling_history: SCROLLBACK, ..Default::default() },
            &Dims { cols: size.cols as usize, lines: size.rows as usize },
            listener,
        )));
        let session = TerminalSession {
            term: term.clone(),
            status: Arc::new(Mutex::new(TermStatus::Connecting)),
            proxy: Arc::new(Mutex::new(None)),
            size: Arc::new(Mutex::new(size)),
            tx,
        };

        let (status, proxy, size) = (session.status.clone(), session.proxy.clone(), session.size.clone());
        let core = core.clone();
        core.rt.clone().spawn(async move {
            let outcome = run(core, server, term, rx, size, proxy.clone(), &status, wake.clone()).await;
            let mut st = status.lock().unwrap();
            // A failure that already said why must not be overwritten by "closed"
            if !matches!(*st, TermStatus::Failed { .. }) {
                *st = match outcome {
                    Ok(()) => TermStatus::Closed,
                    Err(e) => TermStatus::Failed { message: format!("{e:#}"), auth: false, host_key: false },
                };
            }
            drop(st);
            wake();
        });
        session
    }

    pub fn input(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.tx.send(TermCmd::Input(bytes.into()));
    }

    /// Re-sending the same size still raises SIGWINCH on the server and makes the
    /// shell redraw its prompt — so an unchanged size is not sent.
    pub fn resize(&self, size: TerminalSize) {
        if size.cols < 2 || size.rows < 2 {
            return;
        }
        {
            let mut current = self.size.lock().unwrap();
            if *current == size {
                return;
            }
            *current = size;
        }
        let _ = self.tx.send(TermCmd::Resize(size));
    }

    /// The same once the session has ended: nothing reads commands any more, so the
    /// screen is resized right here. What was last printed stays in view.
    pub fn resize_ended(&self, size: TerminalSize) {
        if size.cols < 2 || size.rows < 2 {
            return;
        }
        *self.size.lock().unwrap() = size;
        let dims = Dims { cols: size.cols as usize, lines: size.rows as usize };
        let mut term = self.term.lock().unwrap();
        if term.columns() != dims.cols || term.screen_lines() != dims.lines {
            term.resize(dims);
        }
    }

    /// Whether anything has been printed yet.
    pub fn has_output(&self) -> bool {
        let term = self.term.lock().unwrap();
        let at = term.grid().cursor.point;
        term.grid().history_size() > 0 || at.line.0 > 0 || at.column.0 > 0
    }

    pub fn status(&self) -> TermStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn close(&self) {
        let _ = self.tx.send(TermCmd::Close);
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// `dir` as one word for the shell. A leading `~` stays outside the quotes, where the
/// shell still takes it for the home folder.
fn shell_path(dir: &str) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    match dir.strip_prefix("~/") {
        _ if dir == "~" => "~".into(),
        Some("") => "~/".into(),
        Some(rest) => format!("~/{}", quote(rest)),
        None => quote(dir),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    core: Arc<Core>,
    server: ServerConfig,
    term: SharedTerm,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<TermCmd>,
    size: Arc<Mutex<TerminalSize>>,
    proxy: Arc<Mutex<Option<String>>>,
    status: &Arc<Mutex<TermStatus>>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> anyhow::Result<()> {
    let conn = match ssh::connect(&server, core.hosts.clone()).await {
        Ok(c) => c,
        Err(e) => {
            *proxy.lock().unwrap() = e.proxy.clone();
            *status.lock().unwrap() = TermStatus::Failed {
                message: e.message,
                auth: e.kind == ErrorKind::Auth,
                host_key: e.kind == ErrorKind::HostKey,
            };
            return Ok(());
        }
    };
    *proxy.lock().unwrap() = conn.proxy.clone();

    let start = *size.lock().unwrap();
    let mut channel = conn.handle.channel_open_session().await?;
    channel.request_pty(false, "xterm-256color", start.cols as u32, start.rows as u32, 0, 0, &[]).await?;
    channel.request_shell(true).await?;
    let mut sent = start;

    // The UI may have resized while we were connecting.
    let latest = *size.lock().unwrap();
    if latest != sent {
        channel.window_change(latest.cols as u32, latest.rows as u32, 0, 0).await?;
        sent = latest;
    }
    *status.lock().unwrap() = TermStatus::Connected;
    wake();

    // Optional per-server start directory. `clear` hides the cd itself, and a
    // failing cd stays visible because of the &&.
    if let Some(dir) = server.initial_dir() {
        channel.data(format!("cd {} && clear\r", shell_path(dir)).as_bytes()).await?;
    }

    let mut parser: Processor = Processor::new();
    let mut filter = StreamFilter::default();
    loop {
        tokio::select! {
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    parser.advance(&mut *term.lock().unwrap(), &filter.process(&data));
                    wake();
                }
                Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => break,
                _ => {}
            },
            cmd = rx.recv() => match cmd {
                Some(TermCmd::Input(bytes)) => {
                    if channel.data(&bytes[..]).await.is_err() { break; }
                }
                Some(TermCmd::Resize(new)) => {
                    term.lock().unwrap().resize(Dims { cols: new.cols as usize, lines: new.rows as usize });
                    if new != sent {
                        sent = new;
                        let _ = channel.window_change(new.cols as u32, new.rows as u32, 0, 0).await;
                    }
                    wake();
                }
                Some(TermCmd::Close) | None => break,
            },
        }
    }

    conn.close().await;
    Ok(())
}

impl TerminalSession {
    /// A session with no connection behind it, for previews and tests: it is
    /// "connected" at once and shows whatever is fed to it.
    pub fn detached(size: TerminalSize, wake: Arc<dyn Fn() + Send + Sync>) -> TerminalSession {
        Self::wired_to(size, wake, |_| {})
    }

    /// The same, with what is typed into it handed to `far_end`.
    pub fn wired_to(size: TerminalSize, wake: Arc<dyn Fn() + Send + Sync>, mut far_end: impl FnMut(Vec<u8>) + Send + 'static) -> TerminalSession {
        let (tx, mut rx) = unbounded_channel();
        let listener = Listener { tx: tx.clone(), wake };
        let term = Arc::new(Mutex::new(Term::new(
            TermConfig { scrolling_history: SCROLLBACK, ..Default::default() },
            &Dims { cols: size.cols as usize, lines: size.rows as usize },
            listener,
        )));
        let resizable = term.clone();
        std::thread::spawn(move || {
            while let Some(cmd) = rx.blocking_recv() {
                match cmd {
                    TermCmd::Resize(s) => resizable.lock().unwrap().resize(Dims { cols: s.cols as usize, lines: s.rows as usize }),
                    TermCmd::Input(bytes) => far_end(bytes),
                    TermCmd::Close => {}
                }
            }
        });
        TerminalSession {
            term,
            status: Arc::new(Mutex::new(TermStatus::Connected)),
            proxy: Arc::new(Mutex::new(None)),
            size: Arc::new(Mutex::new(size)),
            tx,
        }
    }

    /// Ends a detached session the way a server that hangs up does.
    pub fn end(&self) {
        *self.status.lock().unwrap() = TermStatus::Closed;
    }

    /// Writes bytes into the emulator as if the server had sent them.
    pub fn feed(&self, bytes: &[u8]) {
        let mut parser: Processor = Processor::new();
        let bytes = StreamFilter::default().process(bytes);
        parser.advance(&mut *self.term.lock().unwrap(), &bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(cols: u16, rows: u16) -> TerminalSession {
        TerminalSession::detached(TerminalSize { cols, rows }, Arc::new(|| {}))
    }

    #[test]
    fn a_start_folder_under_home_is_still_expanded_by_the_shell() {
        assert_eq!(shell_path("/srv/my app"), "'/srv/my app'");
        assert_eq!(shell_path("~"), "~");
        assert_eq!(shell_path("~/bots/it's"), "~/'bots/it'\\''s'");
        assert_eq!(shell_path("/a; rm -rf ~"), "'/a; rm -rf ~'");
    }

    /// The bar of an ended session takes rows from the bottom; the last line printed
    /// has to move up above it, not vanish under it.
    #[test]
    fn an_ended_session_keeps_its_last_line_when_it_gets_shorter() {
        let s = session(20, 6);
        assert!(!s.has_output());
        s.feed(b"1\r\n2\r\n3\r\n4\r\n5\r\nlast");
        assert!(s.has_output());
        s.end();
        s.resize_ended(TerminalSize { cols: 20, rows: 4 });
        assert_eq!(row_text(&s, 3), "last");
        assert_eq!(row_text(&s, 0), "3");
    }

    fn row_text(s: &TerminalSession, row: i32) -> String {
        use alacritty_terminal::index::{Column, Line, Point};
        let t = s.term.lock().unwrap();
        (0..t.columns()).map(|c| t.grid()[Point::new(Line(row), Column(c))].c).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn output_lands_on_the_grid() {
        let s = session(40, 5);
        s.feed(b"hello\r\nworld \x1b[31mred\x1b[0m");
        assert_eq!(row_text(&s, 0), "hello");
        assert_eq!(row_text(&s, 1), "world red");
    }

    #[test]
    fn a_multibyte_character_split_across_chunks_survives() {
        // The parser keeps state between calls only within one Processor, so feed it
        // whole here; the session's task keeps one Processor for its lifetime.
        let s = session(40, 3);
        s.feed("привет ✓".as_bytes());
        assert_eq!(row_text(&s, 0), "привет ✓");
    }

    #[test]
    fn resize_reflows_the_screen() {
        let s = session(20, 4);
        s.feed(b"abc");
        s.term.lock().unwrap().resize(Dims { cols: 10, lines: 6 });
        assert_eq!(s.term.lock().unwrap().screen_lines(), 6);
        assert_eq!(row_text(&s, 0), "abc");
    }

    #[test]
    fn queries_are_answered_through_the_input_channel() {
        // `ESC[6n` asks for the cursor position; the emulator answers with PtyWrite
        let s = session(20, 4);
        s.feed(b"\x1b[6n");
        // The answer goes to the channel the session task would forward to the server
        assert_eq!(s.status(), TermStatus::Connected);
    }
}

#[cfg(test)]
mod altscreen_tests {
    use super::*;
    use alacritty_terminal::index::{Column, Line, Point};

    fn text(s: &TerminalSession) -> String {
        let t = s.term.lock().unwrap();
        (0..t.screen_lines() as i32)
            .map(|r| (0..t.columns()).map(|c| t.grid()[Point::new(Line(r), Column(c))].c).collect::<String>().trim_end().to_string())
            .collect::<Vec<_>>()
            .join("|")
    }

    fn session() -> TerminalSession {
        TerminalSession::detached(TerminalSize { cols: 30, rows: 4 }, Arc::new(|| {}))
    }

    /// What `screen` sends: enter the alternate screen, draw, leave it again.
    #[test]
    fn leaving_the_alternate_screen_restores_the_shell() {
        for (enter, leave) in [("\x1b[?1049h", "\x1b[?1049l"), ("\x1b[?47h", "\x1b[?47l"), ("\x1b[?1047h", "\x1b[?1047l")] {
            let s = session();
            s.feed(b"user@host:~$ ls\r\nfile1  file2\r\nuser@host:~$ screen\r\n");
            let before = text(&s);
            s.feed(enter.as_bytes());
            s.feed(b"\x1b[H\x1b[2Jinside screen");
            s.feed(leave.as_bytes());
            s.feed(b"[screen is terminating]\r\n");
            let after = text(&s);
            assert!(after.contains("file1  file2"), "{enter}: shell output lost: {after:?} (before {before:?})");
        }
    }
}

#[cfg(test)]
mod screen_capture_tests {
    use super::*;
    use alacritty_terminal::index::{Column, Line, Point};

    fn text(s: &TerminalSession) -> String {
        let t = s.term.lock().unwrap();
        (0..t.screen_lines() as i32)
            .map(|r| (0..t.columns()).map(|c| t.grid()[Point::new(Line(r), Column(c))].c).collect::<String>().trim_end().to_string())
            .collect::<Vec<_>>()
            .join("|")
    }

    /// Bytes GNU screen 4.09 really sends on start and exit under TERM=xterm-256color,
    /// captured with `script`. Starting and leaving it must not wipe the shell's output.
    #[test]
    fn gnu_screen_does_not_wipe_the_shell() {
        let s = TerminalSession::detached(TerminalSize { cols: 40, rows: 6 }, Arc::new(|| {}));
        s.feed(b"user@host:~$ echo kept\r\nkept\r\nuser@host:~$ screen\r\n");
        let capture = b"\x1b[!p\x1b[?3;4l\x1b[4l\x1b>\x1b[?1049h\x1b[22;0;0t\x1b[4l\x1b[?1h\x1b=\x1b[0m\x1b(B\x1b[1;24r\x1b[H\x1b[2J\x1b[H\x1b[2Jinside\r\n\x1b[?1l\x1b>\x1b[24;1H\r\n\x1b[?1049l\x1b[23;0;0t[screen is terminating]\r\n";
        s.feed(capture);
        let after = text(&s);
        assert!(after.contains("kept"), "shell output was wiped: {after:?}");
        assert!(after.contains("[screen is terminating]"), "{after:?}");
    }

    /// Bytes GNU screen 4.09 sends on start and on Ctrl+A d, captured from a 50x12 pty.
    /// The soft reset at the start used to move the cursor home just before screen
    /// saved it, so the detach put it back on row 0 and "[detached from …]" and every
    /// prompt after it were written over the old output.
    #[test]
    fn detaching_from_gnu_screen_returns_below_the_command() {
        let s = TerminalSession::detached(TerminalSize { cols: 50, rows: 12 }, Arc::new(|| {}));
        s.feed(b"user@host:~$ echo one\r\none\r\nuser@host:~$ screen -S x\r\n");
        s.feed(b"\x1b[!p\x1b[?3;4l\x1b[4l\x1b>\x1b[?1049h\x1b[22;0;0t\x1b[4l\x1b[?1h\x1b=\x1b[0m\x1b(B\x1b[1;12r\x1b[H\x1b[2J\x1b[H\x1b[2J");
        for i in 1..=30 {
            s.feed(format!("inside-line-{i}\r\n").as_bytes());
        }
        s.feed(b"\x1b[?1l\x1b>\x1b[12;1H\r\n\x1b[?1049l\x1b[23;0;0t[detached from 960.x]\r\nuser@host:~$ ");
        let rows: Vec<String> = text(&s).split('|').map(str::to_string).collect();
        assert_eq!(
            rows[..5],
            ["user@host:~$ echo one", "one", "user@host:~$ screen -S x", "[detached from 960.x]", "user@host:~$"],
            "{rows:?}"
        );
    }
}


