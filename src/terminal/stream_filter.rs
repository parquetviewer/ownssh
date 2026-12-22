//! Smooths over three places where `alacritty_terminal` is harsher than xterm,
//! each of which made a program's start or exit wipe the shell's output:
//!
//! * DECSTR (`ESC [ ! p`, soft reset) is treated as a full reset that erases the
//!   screen and the scrollback. A soft reset only puts the modes back.
//! * DECCOLM (private mode 3) clears the screen. xterm ignores it unless the user
//!   allowed 80/132 switching (mode 40, off by default), and GNU screen sends
//!   `ESC [ ? 3 ; 4 l` on start.
//! * Private modes 47 and 1047 (the older ways to switch screens) are not
//!   implemented at all, only 1049 is.

/// Rewrites the byte stream between the server and the emulator.
#[derive(Default)]
pub struct StreamFilter {
    carry: Vec<u8>,
}

/// What DECSTR does in xterm. The scroll region is reset between a cursor save and
/// restore because `ESC [ r` also moves the cursor home, and a soft reset must not:
/// GNU screen sends one right before it saves the cursor it returns to on detach.
const SOFT_RESET: &[u8] = b"\x1b7\x1b[r\x1b8\x1b[?25h\x1b[4l\x1b[?6l\x1b[?1l\x1b>\x1b[0m\x1b(B";
/// A control sequence longer than this is not one we rewrite.
const MAX_SEQUENCE: usize = 48;

impl StreamFilter {
    pub fn process(&mut self, data: &[u8]) -> Vec<u8> {
        self.carry.extend_from_slice(data);
        let buf = std::mem::take(&mut self.carry);
        let mut out = Vec::with_capacity(buf.len());
        let mut i = 0;
        while i < buf.len() {
            if buf[i] != 0x1b {
                out.push(buf[i]);
                i += 1;
                continue;
            }
            match Self::sequence_at(&buf[i..]) {
                Seq::Incomplete => {
                    // Might be a sequence split across two reads: hold it back
                    self.carry = buf[i..].to_vec();
                    break;
                }
                Seq::Other => {
                    out.push(0x1b);
                    i += 1;
                }
                Seq::Csi(len) => {
                    Self::rewrite(&buf[i..i + len], &mut out);
                    i += len;
                }
            }
        }
        out
    }

    /// Finds the CSI sequence that starts at `buf[0]` (an ESC), if it is one.
    fn sequence_at(buf: &[u8]) -> Seq {
        if buf.len() < 2 {
            return Seq::Incomplete;
        }
        if buf[1] != b'[' {
            return Seq::Other;
        }
        for (n, &b) in buf.iter().enumerate().skip(2) {
            if (0x40..=0x7e).contains(&b) {
                return Seq::Csi(n + 1);
            }
            if n >= MAX_SEQUENCE {
                return Seq::Other;
            }
        }
        Seq::Incomplete
    }

    fn rewrite(seq: &[u8], out: &mut Vec<u8>) {
        let body = &seq[2..seq.len() - 1];
        let last = seq[seq.len() - 1];

        if body == b"!" && last == b'p' {
            out.extend_from_slice(SOFT_RESET);
            return;
        }
        let Some(params) = body.strip_prefix(b"?") else {
            out.extend_from_slice(seq);
            return;
        };
        if last != b'h' && last != b'l' {
            out.extend_from_slice(seq);
            return;
        }

        let text = String::from_utf8_lossy(params);
        let mut kept: Vec<String> = Vec::new();
        for p in text.split(';') {
            match p {
                "3" => {}
                "47" | "1047" => kept.push("1049".into()),
                other => kept.push(other.to_string()),
            }
        }
        if kept.is_empty() {
            return;
        }
        out.extend_from_slice(format!("\x1b[?{}{}", kept.join(";"), last as char).as_bytes());
    }
}

enum Seq {
    Incomplete,
    Other,
    Csi(usize),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&[u8]]) -> String {
        let mut f = StreamFilter::default();
        let out: Vec<u8> = chunks.iter().flat_map(|c| f.process(c)).collect();
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn plain_text_and_other_sequences_pass_through() {
        assert_eq!(run(&[b"hello \x1b[31mred\x1b[0m \x1b[2J\x1b[?25l"]), "hello \x1b[31mred\x1b[0m \x1b[2J\x1b[?25l");
        assert_eq!(run(&[b"\x1b]0;title\x07\x1b(B\x1b>"]), "\x1b]0;title\x07\x1b(B\x1b>");
    }

    #[test]
    fn deccolm_is_dropped_but_its_neighbours_stay() {
        assert_eq!(run(&[b"\x1b[?3l"]), "");
        assert_eq!(run(&[b"\x1b[?3;4l"]), "\x1b[?4l");
        assert_eq!(run(&[b"\x1b[?1049h"]), "\x1b[?1049h");
    }

    #[test]
    fn older_screen_switch_modes_become_1049() {
        assert_eq!(run(&[b"\x1b[?47h\x1b[?1047l"]), "\x1b[?1049h\x1b[?1049l");
    }

    #[test]
    fn soft_reset_keeps_the_screen() {
        assert!(run(&[b"\x1b[!p"]).contains("\x1b[?25h"));
    }

    #[test]
    fn a_sequence_split_between_reads_is_still_recognised() {
        assert_eq!(run(&[b"a\x1b[?", b"3;4", b"l b"]), "a\x1b[?4l b");
        assert_eq!(run(&[b"x\x1b"]), "x"); // held back, the next read decides
        let mut f = StreamFilter::default();
        assert_eq!(f.process(b"x\x1b"), b"x");
        assert_eq!(f.process(b"[31mred"), b"\x1b[31mred");
    }
}
