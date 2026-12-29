//! Modal windows: the server form, device sync and pairing, and the host key prompt.

use super::Pending;
use super::theme::*;
use super::widgets::*;
use crate::core::Core;
use crate::lan_pair::{self, Found, HostStatus, PairReport};
use crate::types::{AuthType, DeviceIdentity, HostKeyRequest, ServerConfig, SyncResult, SyncState, SyncTarget, now_ms};
use eframe::egui::{self, Align, Align2, Layout, RichText, Sense, Stroke, Vec2};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const DEFAULT_REMOTE_PATH: &str = "~/.ownssh-sync";
/// System Settings → Privacy & Security → Local Network.
const MACOS_LOCAL_NETWORK: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork";

// ---------------------------------------------------------------- server form

pub struct ServerForm {
    initial: Option<ServerConfig>,
    name: String,
    host: String,
    port: String,
    username: String,
    start_dir: String,
    auth: AuthType,
    password: String,
    key_path: String,
    passphrase: String,
    color: String,
    icon: Option<String>,
    show_secret: bool,
    use_proxy: bool,
    /// "Use proxy" was just unticked: asking before connecting directly.
    confirm_direct: bool,
}

pub enum FormResult {
    Open,
    Save(ServerConfig),
    /// Save it, then open a terminal on it.
    SaveAndConnect(ServerConfig),
    Cancel,
}

impl ServerForm {
    pub fn new(initial: Option<ServerConfig>) -> ServerForm {
        let s = initial.clone().unwrap_or_default();
        ServerForm {
            name: s.name.clone(),
            host: s.host.clone(),
            port: if initial.is_some() { s.port.to_string() } else { "22".into() },
            username: if initial.is_some() { s.username.clone() } else { "root".into() },
            start_dir: s.initial_path.clone().unwrap_or_default(),
            auth: s.auth_type,
            password: s.password.clone().unwrap_or_default(),
            key_path: s.private_key_path.clone().unwrap_or_default(),
            passphrase: s.passphrase.clone().unwrap_or_default(),
            color: s.color.clone().unwrap_or_else(random_color),
            icon: s.icon.clone(),
            show_secret: false,
            use_proxy: !s.no_proxy,
            confirm_direct: false,
            initial,
        }
    }

    /// None for something that is not a port. An empty field means the usual one.
    fn port_value(&self) -> Option<u16> {
        match self.port.trim() {
            "" => Some(22),
            p => p.parse().ok().filter(|p| *p != 0),
        }
    }

    /// Same host, port and user means the same machine — most likely the card was
    /// already added on the other device and arrived through sync. Two cards are
    /// legitimate (different start directories, say), so this only warns.
    fn duplicate<'a>(&self, servers: &'a [ServerConfig]) -> Option<&'a ServerConfig> {
        let host = self.host.trim().to_lowercase();
        let user = self.username.trim();
        if host.is_empty() || user.is_empty() {
            return None;
        }
        let id = self.initial.as_ref().map(|s| s.id.as_str());
        servers.iter().find(|s| {
            Some(s.id.as_str()) != id
                && s.host.trim().to_lowercase() == host
                && s.username.trim() == user
                && Some(s.port) == self.port_value()
        })
    }

    pub fn show(&mut self, ctx: &egui::Context, servers: &[ServerConfig]) -> FormResult {
        let mut result = FormResult::Open;
        let editing = self.initial.is_some();
        let dup = self.duplicate(servers).map(|s| s.name.clone());
        // Enter saves from any text field, or with nothing focused. On a button it
        // presses that button, and while the proxy question is open it is not an answer.
        let focused = ctx.memory(|m| m.focused());
        let typing = focused.is_none_or(|id| egui::TextEdit::load_state(ctx, id).is_some());
        let enter = typing && !self.confirm_direct && ctx.input(|i| i.key_pressed(egui::Key::Enter));
        let (name_id, host_id, user_id) = (egui::Id::new("server-name"), egui::Id::new("server-host"), egui::Id::new("server-user"));

        Dialog::new(if editing { "Edit server" } else { "New server" }, 400.0).show(ctx, |ui| {
            field_label(ui, "Name");
            ui.add(egui::TextEdit::singleline(&mut self.name).id(name_id).hint_text("My server").desired_width(f32::INFINITY));
            gap(ui);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    field_label(ui, "Host or IP");
                    ui.add(egui::TextEdit::singleline(&mut self.host).id(host_id).hint_text("192.168.1.1").desired_width(290.0));
                });
                ui.vertical(|ui| {
                    field_label(ui, "Port");
                    ui.add(egui::TextEdit::singleline(&mut self.port).desired_width(70.0));
                });
            });
            if self.port_value().is_none() {
                ui.label(RichText::new("The port is a number from 1 to 65535").color(RED).size(FONT_META));
            }
            if let Some(name) = &dup {
                ui.label(RichText::new(format!("“{name}” already points at this host, port and user — it may have arrived through sync.")).color(YELLOW).size(FONT_META));
            }
            gap(ui);

            field_label(ui, "Username");
            ui.add(egui::TextEdit::singleline(&mut self.username).id(user_id).desired_width(f32::INFINITY));
            gap(ui);

            field_label(ui, "Start folder (optional)");
            ui.add(egui::TextEdit::singleline(&mut self.start_dir).hint_text("/root").desired_width(f32::INFINITY));
            gap(ui);

            field_label(ui, "Sign in with");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.auth, AuthType::Password, "Password");
                ui.selectable_value(&mut self.auth, AuthType::Key, "Private key");
            });
            gap(ui);

            match self.auth {
                AuthType::Password => {
                    field_label(ui, "Password");
                    self.secret_field(ui, 0);
                }
                AuthType::Key => {
                    field_label(ui, "Private key file");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.key_path).hint_text("~/.ssh/id_rsa").desired_width(320.0));
                        if ui.button("Browse…").clicked() {
                            if let Some(p) = rfd::FileDialog::new().set_directory(key_dir(&self.key_path)).pick_file() {
                                self.key_path = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                    gap(ui);
                    field_label(ui, "Key passphrase (if it has one)");
                    self.secret_field(ui, 1);
                }
            }
            gap(ui);

            field_label(ui, "Color");
            ui.horizontal(|ui| {
                for hex in SERVER_COLORS {
                    let c = parse_hex(hex).unwrap();
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
                    ui.painter().circle_filled(r.center(), 8.0, c);
                    if self.color == hex {
                        ui.painter().circle_stroke(r.center(), 11.0, Stroke::new(1.5, TEXT));
                    }
                    if resp.clicked() {
                        self.color = hex.to_string();
                    }
                }
            });
            gap(ui);

            field_label(ui, "Icon");
            let current_icon = self.icon.clone().unwrap_or_else(|| icon_for(self.initial.as_ref().map(|s| s.id.as_str()).unwrap_or("")).to_string());
            ui.horizontal_wrapped(|ui| {
                for name in ICONS {
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                    let selected = current_icon == name;
                    if selected {
                        ui.painter().rect_filled(r, R_CONTROL, SURFACE2);
                    }
                    paint_glyph(ui.painter(), r.shrink(7.0), name, if selected { TEXT } else { TEXT_DIM });
                    if resp.clicked() {
                        self.icon = Some(name.to_string());
                    }
                }
            });

            gap(ui);
            self.proxy_toggle(ui);

            ui.add_space(16.0);
            footer(ui, |ui| {
                let missing = [(&self.name, name_id), (&self.host, host_id), (&self.username, user_id)]
                    .into_iter()
                    .find(|(text, _)| text.trim().is_empty())
                    .map(|(_, id)| id);
                let valid = missing.is_none() && self.port_value().is_some();
                if ui.add_enabled(valid, primary(if editing { "Save" } else { "Create" })).clicked() || (enter && valid) {
                    result = FormResult::Save(self.build());
                }
                if !editing {
                    let connect = ui.add_enabled(valid, egui::Button::new("Create & connect"));
                    ui.data_mut(|d| d.insert_temp(egui::Id::new("create-and-connect"), connect.rect));
                    if connect.clicked() {
                        result = FormResult::SaveAndConnect(self.build());
                    }
                }
                // Not ready yet: Enter goes to what is still empty instead
                if let (true, Some(id)) = (enter, missing) {
                    ui.memory_mut(|m| m.request_focus(id));
                }
                if ui.button("Cancel").clicked() {
                    result = FormResult::Cancel;
                }
            });
        });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            result = FormResult::Cancel;
        }
        result
    }

    /// "Use proxy", on by default. Turning it off asks first: connecting directly
    /// shows this machine's own address to the server.
    fn proxy_toggle(&mut self, ui: &mut egui::Ui) {
        if self.confirm_direct {
            egui::Frame::new()
                .fill(SURFACE)
                .corner_radius(R_CARD)
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("Connect to this server without the proxy?").color(YELLOW));
                    ui.label(
                        RichText::new("It will see this computer's own address, even while the proxy is running")
                            .color(TEXT_MID)
                            .size(FONT_META),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Don't use proxy").clicked() {
                            self.use_proxy = false;
                            self.confirm_direct = false;
                        }
                        if ui.button("Keep the proxy").clicked() {
                            self.confirm_direct = false;
                        }
                    });
                });
            return;
        }
        let mut on = self.use_proxy;
        if ui.checkbox(&mut on, "Use proxy").changed() {
            if on {
                self.use_proxy = true;
            } else {
                self.confirm_direct = true;
            }
        }
        let hint = if !self.use_proxy {
            Some("This server is always reached directly")
        } else if crate::proxy::settings().mode == crate::proxy::ProxyMode::Off {
            Some("The proxy is turned off in Settings, so it is not used for now")
        } else {
            None
        };
        if let Some(hint) = hint {
            ui.label(RichText::new(hint).color(TEXT_DIM).size(FONT_META));
        }
    }

    /// Password field you can actually read back: reveal and copy without retyping.
    fn secret_field(&mut self, ui: &mut egui::Ui, which: u8) {
        let show = self.show_secret;
        let value = if which == 0 { &mut self.password } else { &mut self.passphrase };
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(value).password(!show).hint_text("••••••••").desired_width(292.0));
            if icon_button(ui, Icon::Copy, "Copy to clipboard").clicked() && !value.is_empty() {
                ui.ctx().copy_text(value.clone());
            }
            if icon_button(ui, if show { Icon::EyeOff } else { Icon::Eye }, if show { "Hide" } else { "Show" }).clicked() {
                self.show_secret = !self.show_secret;
            }
        });
    }

    fn build(&self) -> ServerConfig {
        let now = now_ms();
        let opt = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
        ServerConfig {
            id: self.initial.as_ref().map(|s| s.id.clone()).unwrap_or_else(|| hex::encode(crate::crypto::generate_root_key())[..32].to_string()),
            name: self.name.trim().to_string(),
            host: self.host.trim().to_string(),
            port: self.port_value().unwrap_or(22),
            username: self.username.trim().to_string(),
            auth_type: self.auth,
            password: (self.auth == AuthType::Password && !self.password.is_empty()).then(|| self.password.clone()),
            private_key_path: if self.auth == AuthType::Key { opt(&self.key_path) } else { None },
            passphrase: (self.auth == AuthType::Key && !self.passphrase.is_empty()).then(|| self.passphrase.clone()),
            initial_path: opt(&self.start_dir),
            color: Some(self.color.clone()),
            icon: self.icon.clone(),
            group: self.initial.as_ref().and_then(|s| s.group.clone()),
            created_at: self.initial.as_ref().map(|s| s.created_at).unwrap_or(now),
            updated_at: now,
            no_proxy: !self.use_proxy,
        }
    }
}

// -------------------------------------------------------------- sync settings

enum SyncStatus {
    Ok(String),
    Error(String),
}

pub struct SyncSettings {
    device: Option<DeviceIdentity>,
    state: SyncState,
    target_id: String,
    remote_path: String,
    running: Option<Pending<anyhow::Result<SyncResult>>>,
    code: String,
    input: String,
    confirming: bool,
    status: Option<SyncStatus>,
    /// Pairing over the local network; has the window to itself while it runs.
    lan: Option<LanPairing>,
    /// Where computers that show a code are asked for; another port only in tests.
    discovery_port: u16,
    /// The last attempt to connect was refused by macOS itself: this computer can be
    /// connected to, but neither connects nor answers a search.
    network_blocked: bool,
    /// Opened as "Connect a device": only the pairing over the network, and leaving
    /// it leaves the window.
    pub lan_only: bool,
    /// Opened from Settings: a Back button returns there.
    pub from_settings: bool,
}

enum LanPairing {
    /// The first step picks the side by itself: a code on show nearby is asked
    /// for, and with none around this device shows one. `None` until it has begun.
    Looking { search: Option<Pending<Vec<Found>>> },
    /// The side picked by hand: where "Back" from the other screens leads.
    Choosing,
    /// This device shows the code and waits for the other one.
    Showing {
        code: String,
        /// Servers here and this device's id: what decides who gives way when
        /// the other computer shows a code at the same moment.
        me: (usize, String),
        search: Option<Pending<Vec<Found>>>,
        searched_at: Option<Instant>,
        /// Where the other device finds this one if it has to be told.
        addresses: Vec<String>,
        since: Instant,
        status: Arc<HostStatus>,
        task: Pending<anyhow::Result<PairReport>>,
        /// Dropping it ends the wait and closes the port.
        _stop: oneshot::Sender<()>,
    },
    /// This device types the code the other one shows.
    Entering {
        found: Vec<Found>,
        search: Option<Pending<Vec<Found>>>,
        searched_at: Option<Instant>,
        target: String,
        code: String,
        task: Option<Pending<anyhow::Result<PairReport>>>,
        error: Option<String>,
        /// Why this screen came up by itself, when it did.
        note: Option<String>,
    },
}

/// How long the first look for a code on show may take before one is shown here.
const LOOK_FIRST: Duration = Duration::from_millis(600);
/// While a code is on show: how often, and for how long, to look for another one.
const LOOK_EVERY: Duration = Duration::from_millis(1500);
const LOOK_WHILE_SHOWING: Duration = Duration::from_millis(700);

impl LanPairing {
    fn looking() -> LanPairing {
        LanPairing::Looking { search: None }
    }

    fn entering(found: Vec<Found>, note: Option<String>) -> LanPairing {
        LanPairing::Entering {
            found,
            search: None,
            // What was just found stands until the next look
            searched_at: Some(Instant::now()),
            target: String::new(),
            code: String::new(),
            task: None,
            error: None,
            note,
        }
    }

    /// The exchange itself is running: leaving now would only hide its result.
    fn busy(&self) -> bool {
        matches!(self, LanPairing::Entering { task: Some(_), .. })
    }
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn pairing_summary(r: &PairReport) -> String {
    let news = if r.pulled > 0 { format!("{} new or updated here", r.pulled) } else { "nothing new here".into() };
    let head = if r.key_adopted {
        format!("Paired with {}; this device now uses its key.", r.peer_name)
    } else {
        format!("Paired with {}.", r.peer_name)
    };
    format!("{head} {} in the shared list · {news}", plural(r.servers, "server"))
}

fn spawn_join(core: &Arc<Core>, ctx: &egui::Context, target: &str, code: &str) -> Pending<anyhow::Result<PairReport>> {
    let (core2, target, code) = (core.clone(), target.to_string(), code.to_string());
    Pending::spawn(core, ctx, async move { core2.lan_join(&target, &code).await })
}

fn spawn_search(core: &Arc<Core>, ctx: &egui::Context, port: u16, wait: Duration) -> Pending<Vec<Found>> {
    let own_id = core.vault.identity().map(|d| d.device_id).unwrap_or_default();
    Pending::spawn(core, ctx, lan_pair::discover(wait, port, own_id))
}

/// "192.168.1.5", with the port only when it is not the usual one.
fn lan_address(ip: std::net::IpAddr, port: u16) -> String {
    if port == lan_pair::PORT { ip.to_string() } else { std::net::SocketAddr::new(ip, port).to_string() }
}

pub enum SyncOutcome {
    Open,
    Close,
    /// The list changed underneath the UI (a sync or an adopted key).
    ServersChanged,
    /// Back to Settings, where it was opened from.
    Back,
}

fn when(ts: Option<i64>) -> String {
    let Some(ts) = ts else { return "never".into() };
    let seconds = (now_ms() - ts) / 1000;
    if seconds < 60 {
        "just now".into()
    } else if seconds < 3600 {
        format!("{} min ago", seconds / 60)
    } else {
        use chrono::TimeZone;
        chrono::Local.timestamp_millis_opt(ts).single().map(|d| d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
    }
}

impl SyncSettings {
    pub fn new(core: &Core) -> SyncSettings {
        let state = core.vault.sync_state().unwrap_or_default();
        SyncSettings {
            device: core.vault.identity().ok(),
            target_id: state.target.as_ref().map(|t| t.server_id.clone()).unwrap_or_default(),
            remote_path: state.target.as_ref().map(|t| t.remote_path.clone()).unwrap_or_else(|| DEFAULT_REMOTE_PATH.into()),
            state,
            running: None,
            code: String::new(),
            input: String::new(),
            confirming: false,
            status: None,
            lan: None,
            discovery_port: lan_pair::PORT,
            network_blocked: false,
            lan_only: false,
            from_settings: false,
        }
    }

    fn start_showing(&mut self, ctx: &egui::Context, core: &Arc<Core>) {
        match lan_pair::Host::open() {
            Ok(host) => self.show_code_of(host, ctx, core),
            Err(e) => self.status = Some(SyncStatus::Error(format!("{e:#}"))),
        }
    }

    fn show_code_of(&mut self, host: lan_pair::Host, ctx: &egui::Context, core: &Arc<Core>) {
        let code = host.code().to_string();
        let port = host.port();
        let addresses = lan_pair::local_addresses().into_iter().map(|ip| lan_address(ip.into(), port)).collect();
        let status = Arc::new(HostStatus::default());
        let (stop, stopped) = oneshot::channel::<()>();
        let (core2, status2) = (core.clone(), status.clone());
        let task = Pending::spawn(core, ctx, async move {
            tokio::select! {
                result = core2.lan_host(host, &status2) => result,
                _ = stopped => Err(anyhow::anyhow!("Pairing was cancelled")),
            }
        });
        let me = (
            core.vault.servers().map(|s| s.len()).unwrap_or(0),
            core.vault.identity().map(|d| d.device_id).unwrap_or_default(),
        );
        self.status = None;
        self.lan = Some(LanPairing::Showing {
            code,
            me,
            search: None,
            searched_at: None,
            addresses,
            since: Instant::now(),
            status,
            task,
            _stop: stop,
        });
    }

    /// The steps the pairing takes by itself: which side this device is on.
    fn steer_lan(&mut self, ctx: &egui::Context, core: &Arc<Core>) {
        let (port, blocked) = (self.discovery_port, self.network_blocked);
        match &mut self.lan {
            Some(LanPairing::Looking { search: search @ None }) => *search = Some(spawn_search(core, ctx, port, LOOK_FIRST)),
            Some(LanPairing::Looking { search: Some(search) }) => {
                let Some(found) = search.take() else { return };
                if found.is_empty() {
                    // Nobody shows a code, so this device does. Should the port not
                    // open, the choice by hand is where that is said.
                    self.lan = Some(LanPairing::Choosing);
                    self.start_showing(ctx, core);
                } else {
                    self.lan = Some(LanPairing::entering(found, None));
                }
            }
            // Both computers were started at the same moment and both show a code:
            // the one with the shorter list asks for the other's instead. Not when
            // macOS keeps this one from connecting: its code is the only way then.
            Some(LanPairing::Showing { me, search, searched_at, .. }) if !blocked => {
                let mut ahead = Vec::new();
                if let Some(found) = search.as_ref().and_then(|s| s.take()) {
                    *search = None;
                    *searched_at = Some(Instant::now());
                    ahead = found.into_iter().filter(|f| lan_pair::yields_to(me.0, &me.1, f)).collect();
                }
                if let Some(first) = ahead.first() {
                    let note = format!("{} shows a code as well and has the longer list of servers, so its code is the one to type.", first.name);
                    self.lan = Some(LanPairing::entering(ahead, Some(note)));
                } else if search.is_none() && searched_at.is_none_or(|t| t.elapsed() > LOOK_EVERY) {
                    *search = Some(spawn_search(core, ctx, port, LOOK_WHILE_SHOWING));
                }
            }
            _ => {}
        }
    }

    /// Picks up a finished pairing. True when the server list may have changed.
    fn poll_lan(&mut self, ctx: &egui::Context, core: &Arc<Core>) -> bool {
        self.steer_lan(ctx, core);
        let mut failed_attempt = false;
        let finished = match &mut self.lan {
            Some(LanPairing::Showing { task, .. }) => task.take(),
            Some(LanPairing::Entering { task, error, .. }) => match task.as_ref().and_then(|t| t.take()) {
                Some(Ok(report)) => Some(Ok(report)),
                // Stays on the form: a mistyped code is the usual reason, and it is one field away
                Some(Err(e)) => {
                    self.network_blocked = e.is::<lan_pair::LocalNetworkBlocked>();
                    *task = None;
                    *error = Some(format!("{e:#}"));
                    failed_attempt = true;
                    None
                }
                None => None,
            },
            Some(LanPairing::Choosing | LanPairing::Looking { .. }) | None => None,
        };
        if failed_attempt {
            self.refresh(core);
            return true;
        }
        let Some(result) = finished else { return false };
        self.lan = None;
        self.refresh(core);
        match result {
            Ok(report) => {
                self.network_blocked = false;
                self.status = Some(SyncStatus::Ok(pairing_summary(&report)));
                core.schedule_sync(2000);
                true
            }
            Err(e) => {
                self.status = Some(SyncStatus::Error(format!("{e:#}")));
                false
            }
        }
    }

    /// "Connect a device": the pairing over the network on its own. Which side
    /// this device takes it finds out by looking.
    pub fn connect_device(core: &Core, from_settings: bool) -> SyncSettings {
        let mut s = SyncSettings::new(core);
        s.lan = Some(LanPairing::looking());
        s.lan_only = true;
        s.from_settings = from_settings;
        s
    }

    /// The window while a pairing is under way.
    fn show_lan(
        lan: &mut LanPairing,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        core: &Arc<Core>,
        discovery_port: u16,
        network_blocked: bool,
    ) -> LanStep {
        let mut step = LanStep::Stay;
        match lan {
            LanPairing::Looking { .. } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Looking for a computer on this network that shows a code…"));
                });
                ui.label(
                    RichText::new("If there is one, this computer asks for its code. Otherwise it shows a code of its own.")
                        .color(TEXT_DIM)
                        .size(FONT_META),
                );
                ui.add_space(16.0);
                footer(ui, |ui| {
                    if ui.button("Cancel").clicked() {
                        step = LanStep::Leave;
                    }
                });
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            LanPairing::Choosing => {
                ui.label(RichText::new("Both computers need to be on the same Wi-Fi or network. Afterwards they share one list of servers.").color(TEXT_MID));
                ui.add_space(12.0);
                let w = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
                ui.horizontal(|ui| {
                    if choice_tile(ui, w, "Show a code", "On the computer that already has your servers") {
                        step = LanStep::Show;
                    }
                    if choice_tile(ui, w, "Enter a code", "On the computer you are adding") {
                        step = LanStep::Enter;
                    }
                });
                ui.add_space(8.0);
                ui.label(RichText::new("Start on one computer, then pick the other option on the second one").color(TEXT_DIM).size(FONT_META));
            }
            LanPairing::Showing { code, addresses, since, status, .. } => {
                ui.label(RichText::new("Type this code on the other computer").color(TEXT_MID));
                ui.add_space(16.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(lan_pair::display_code(code)).monospace().size(FONT_CODE).color(TEXT));
                });
                ui.add_space(16.0);
                if network_blocked {
                    // Nothing leaves this computer, an answer to a search included
                    ui.label(
                        RichText::new("There: Settings → Connect a device. If it shows a code of its own, press Cancel, then Enter a code.")
                            .color(TEXT_MID)
                            .size(FONT_META),
                    );
                    ui.label(
                        RichText::new(format!("It cannot find this computer by itself. Type the address: {}", addresses.join(" or ")))
                            .color(YELLOW)
                            .size(FONT_META),
                    );
                } else {
                    ui.label(
                        RichText::new("There: Settings → Connect a device. It finds this computer and asks for the code.")
                            .color(TEXT_MID)
                            .size(FONT_META),
                    );
                }
                ui.label(
                    RichText::new("The other computer starts using this one's key; the servers of both are kept and appear on both")
                        .color(TEXT_DIM)
                        .size(FONT_META),
                );
                if !addresses.is_empty() && !network_blocked {
                    ui.label(
                        RichText::new(format!("If it does not find this computer by itself, the address is {}", addresses.join(" or ")))
                            .color(TEXT_DIM)
                            .size(FONT_META),
                    );
                }
                let wrong = status.wrong_codes.load(Ordering::SeqCst);
                if wrong > 0 {
                    ui.label(
                        RichText::new(format!("A wrong code was entered {wrong} of {} times allowed", lan_pair::MAX_WRONG_CODES))
                            .color(YELLOW)
                            .size(FONT_META),
                    );
                }

                ui.add_space(16.0);
                let left = lan_pair::SESSION_TTL.saturating_sub(since.elapsed()).as_secs();
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(format!("Waiting for the other computer · code valid for {}:{:02}", left / 60, left % 60))
                            .color(TEXT_DIM)
                            .size(FONT_META),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            step = LanStep::Leave;
                        }
                    });
                });
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            LanPairing::Entering { found, search, searched_at, target, code, task, error, note } => {
                let busy = task.is_some();

                // Keeps looking while the form is open: the other device may show its code later
                if let Some(result) = search.as_ref().and_then(|s| s.take()) {
                    *found = result;
                    *search = None;
                    *searched_at = Some(Instant::now());
                }
                if search.is_none() && !busy && searched_at.is_none_or(|t| t.elapsed() > Duration::from_millis(1500)) {
                    *search = Some(spawn_search(core, ctx, discovery_port, Duration::from_millis(1200)));
                }
                if target.trim().is_empty() && found.len() == 1 {
                    *target = lan_address(found[0].addr.ip(), found[0].addr.port());
                }

                ui.label(RichText::new("Type the code the other computer shows").color(TEXT_MID));
                if let Some(note) = note {
                    ui.label(RichText::new(note.as_str()).color(YELLOW).size(FONT_META));
                }
                ui.label(
                    RichText::new("This computer starts using the other one's key; the servers of both are kept and appear on both")
                        .color(TEXT_DIM)
                        .size(FONT_META),
                );
                ui.add_space(8.0);

                field_label(ui, "Code");
                let typed = ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(code).hint_text("000 000").desired_width(150.0).font(egui::FontId::monospace(20.0)),
                );

                gap(ui);
                field_label(ui, "Computer");
                if found.is_empty() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Looking for a computer that shows a code…").color(TEXT_DIM).size(FONT_META));
                    });
                }
                for device in found.iter() {
                    let address = lan_address(device.addr.ip(), device.addr.port());
                    if ui.selectable_label(target.trim() == address, format!("{} — {address}", device.name)).clicked() {
                        *target = address;
                    }
                }
                ui.add_space(2.0);
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(target)
                        .hint_text("or its address: 192.168.1.5")
                        .desired_width(f32::INFINITY)
                        .font(egui::FontId::monospace(FONT_META)),
                );
                let ready = !busy && !target.trim().is_empty() && lan_pair::normalize_code(code).is_ok();
                let entered = typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                if let Some(error) = error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(error.as_str()).color(RED).size(FONT_META));
                    if network_blocked {
                        ui.label(
                            RichText::new(
                                "Show the code on this computer instead and type it on the other one: that needs no permission. \
                                 Or turn on OwnSSH under Privacy & Security → Local Network and press Connect again.",
                            )
                            .color(TEXT_MID)
                            .size(FONT_META),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Show a code here").clicked() {
                                step = LanStep::Show;
                            }
                            if ui.button("Open macOS settings").clicked()
                                && let Err(e) = open::that(MACOS_LOCAL_NETWORK)
                            {
                                crate::log_warn!("[lan] could not open the macOS settings: {e}");
                            }
                        });
                    }
                }
                ui.add_space(16.0);
                footer(ui, |ui| {
                    let pair = ui.add_enabled(
                        ready,
                        primary(if busy { "Connecting…" } else { "Connect" }),
                    );
                    if ready && (pair.clicked() || entered) {
                        *task = Some(spawn_join(core, ctx, target, code));
                        *error = None;
                    }
                    if ui.add_enabled(!busy, egui::Button::new("← Back")).clicked() {
                        step = LanStep::Leave;
                    }
                    if busy {
                        ui.spinner();
                    }
                });
                ctx.request_repaint_after(Duration::from_millis(300));
            }
        }
        step
    }

    fn refresh(&mut self, core: &Core) {
        self.state = core.vault.sync_state().unwrap_or_default();
        self.device = core.vault.identity().ok();
    }

    /// The folder in the field is not the one that is saved.
    fn folder_changed(&self) -> bool {
        self.state.target.as_ref().is_some_and(|t| t.server_id == self.target_id && t.remote_path != self.remote_path.trim())
    }

    fn save_target(&mut self, core: &Core) {
        let target = (!self.target_id.is_empty()).then(|| SyncTarget {
            server_id: self.target_id.clone(),
            remote_path: if self.remote_path.trim().is_empty() { DEFAULT_REMOTE_PATH.into() } else { self.remote_path.trim().to_string() },
        });
        let _ = core.vault.update_sync_state(|s| s.target = target);
        self.refresh(core);
    }

    pub fn show(&mut self, ctx: &egui::Context, core: &Arc<Core>, servers: &[ServerConfig]) -> SyncOutcome {
        let mut outcome = SyncOutcome::Open;

        if let Some(p) = &self.running {
            if let Some(result) = p.take() {
                self.running = None;
                match result {
                    Ok(r) => {
                        let mut bits = vec![
                            format!("{} server{} in the shared list", r.servers, if r.servers == 1 { "" } else { "s" }),
                            if r.pulled > 0 { format!("{} updated here", r.pulled) } else { "nothing new here".into() },
                            format!("{} other device{} read", r.peers, if r.peers == 1 { "" } else { "s" }),
                        ];
                        if !r.rejected.is_empty() {
                            bits.push(format!("rejected: {}", r.rejected.join("; ")));
                        }
                        self.status = Some(if r.rejected.is_empty() { SyncStatus::Ok(bits.join(" · ")) } else { SyncStatus::Error(bits.join(" · ")) });
                        outcome = SyncOutcome::ServersChanged;
                    }
                    Err(e) => self.status = Some(SyncStatus::Error(format!("{e:#}"))),
                }
                self.refresh(core);
            }
        }
        if self.poll_lan(ctx, core) {
            outcome = SyncOutcome::ServersChanged;
        }

        let title = if self.lan_only { "Connect a device" } else { "Sync between devices" };
        Dialog::new(title, 520.0).show(ctx, |ui| {
            let (discovery_port, network_blocked) = (self.discovery_port, self.network_blocked);
            if let Some(lan) = &mut self.lan {
                let choosing = matches!(lan, LanPairing::Choosing);
                match Self::show_lan(lan, ui, ctx, core, discovery_port, network_blocked) {
                    LanStep::Stay => {}
                    LanStep::Show => self.start_showing(ctx, core),
                    LanStep::Enter => {
                        self.status = None;
                        self.lan = Some(LanPairing::entering(Vec::new(), None));
                    }
                    LanStep::Leave if !choosing => self.lan = Some(LanPairing::Choosing),
                    LanStep::Leave => self.lan = None,
                }
                if choosing && self.lan.is_some() {
                    // The way out of the choice
                    ui.add_space(16.0);
                    footer(ui, |ui| {
                        if ui.button(if self.lan_only { "Close" } else { "← Back" }).clicked() {
                            self.lan = None;
                        }
                        if self.lan_only && self.from_settings && ui.button("← Back").clicked() {
                            outcome = SyncOutcome::Back;
                        }
                    });
                }
                if let Some(SyncStatus::Error(t)) = &self.status {
                    ui.label(RichText::new(t).color(RED).size(FONT_META));
                }
                if self.lan.is_none() && self.lan_only && matches!(outcome, SyncOutcome::Open) {
                    // Done, or backed out of: the window was only for this
                    if self.status.is_none() {
                        outcome = if self.from_settings { SyncOutcome::Back } else { SyncOutcome::Close };
                    } else {
                        self.lan_only = false;
                    }
                }
                return;
            }
            field_label(ui, "This device");
            ui.label(
                RichText::new(match &self.device {
                    Some(d) => format!("{} · {}… · {} vault write{}", d.name, &d.device_id[..8.min(d.device_id.len())], d.seq, if d.seq == 1 { "" } else { "s" }),
                    None => "…".into(),
                })
                .monospace()
                .size(FONT_META)
                .color(TEXT_MID),
            );
            divider(ui);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Another computer on this network").color(TEXT));
                    ui.label(RichText::new("Give it the same servers with a six-digit code").color(TEXT_DIM).size(FONT_META));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(primary("Connect a device…")).clicked() {
                        self.status = None;
                        self.lan = Some(LanPairing::looking());
                    }
                });
            });
            divider(ui);

            ui.label(
                RichText::new(
                    "Your server list travels between your devices as an encrypted file on a server you already own. \
                     The host sees ciphertext only.",
                )
                .color(TEXT_DIM)
                .size(FONT_META),
            );
            gap(ui);
            field_label(ui, "Exchange through");
            let before = self.target_id.clone();
            egui::ComboBox::from_id_salt("sync-target")
                .selected_text(servers.iter().find(|s| s.id == self.target_id).map(|s| s.name.clone()).unwrap_or_else(|| "Not syncing".into()))
                .width(300.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.target_id, String::new(), "Not syncing");
                    for s in servers {
                        ui.selectable_value(&mut self.target_id, s.id.clone(), format!("{} ({}@{})", s.name, s.username, s.host));
                    }
                });
            gap(ui);
            field_label(ui, "Folder on that server");
            let edit = ui.add(egui::TextEdit::singleline(&mut self.remote_path).desired_width(300.0).font(egui::FontId::monospace(FONT_META)));
            if self.target_id != before || (edit.lost_focus() && self.folder_changed()) {
                self.save_target(core);
            }

            gap(ui);
            ui.horizontal(|ui| {
                let busy = self.running.is_some();
                if ui.add_enabled(!busy && !self.target_id.is_empty(), egui::Button::new(if busy { "Syncing…" } else { "Sync now" })).clicked() {
                    self.save_target(core);
                    let core2 = core.clone();
                    self.running = Some(Pending::spawn(core, ctx, async move { core2.sync_now().await }));
                    self.status = None;
                }
                ui.label(
                    RichText::new(format!(
                        "Last sync: {} · {} device{} known",
                        when(self.state.last_sync_at),
                        self.state.peers.len() + 1,
                        if self.state.peers.is_empty() { "" } else { "s" }
                    ))
                    .color(TEXT_DIM)
                    .size(FONT_META),
                );
            });
            if let Some(err) = &self.state.last_error {
                ui.label(RichText::new(format!("Last attempt failed: {err}")).color(RED).size(FONT_META));
            }

            divider(ui);
            section(ui, "Add another device by hand");
            ui.label(
                RichText::new("The pairing code opens every password and key stored here. Move it yourself, through the clipboard or AirDrop, and do not post it anywhere.")
                    .color(TEXT_DIM)
                    .size(FONT_META),
            );
            ui.add_space(4.0);
            if self.code.is_empty() {
                if ui.button("Reveal pairing code").clicked() {
                    match core.vault.pairing_code() {
                        Ok(code) => self.code = code,
                        Err(e) => self.status = Some(SyncStatus::Error(format!("{e:#}"))),
                    }
                }
            } else {
                ui.add(egui::TextEdit::multiline(&mut self.code.clone()).desired_rows(3).desired_width(f32::INFINITY).font(egui::FontId::monospace(FONT_META)));
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        ctx.copy_text(self.code.clone());
                    }
                    if ui.button("Hide").clicked() {
                        self.code.clear();
                    }
                });
            }

            gap(ui);
            field_label(ui, "Use the key of another device");
            ui.add(egui::TextEdit::singleline(&mut self.input).hint_text("ownssh-pair-v1:…").desired_width(f32::INFINITY));
            if self.confirming {
                ui.label(RichText::new("This device will switch to the other device's key. Everything stored here is re-encrypted under it.").color(YELLOW).size(FONT_META));
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.confirming = false;
                    }
                    if ui.add(primary("Adopt key")).clicked() {
                        match crate::pairing::decode_pairing(&self.input).and_then(|p| core.vault.adopt_root_key(&p.srk)) {
                            Ok(r) => {
                                self.status = Some(SyncStatus::Ok(if r.replaced_key {
                                    format!("Key adopted. {} server{} on this device re-encrypted under it.", r.servers, if r.servers == 1 { "" } else { "s" })
                                } else {
                                    "This device already uses that key.".into()
                                }));
                                self.input.clear();
                                outcome = SyncOutcome::ServersChanged;
                            }
                            Err(e) => self.status = Some(SyncStatus::Error(format!("{e:#}"))),
                        }
                        self.confirming = false;
                    }
                });
            } else if ui.add_enabled(!self.input.trim().is_empty(), egui::Button::new("Adopt…")).clicked() {
                self.confirming = true;
            }

            if let Some(status) = &self.status {
                ui.add_space(6.0);
                match status {
                    SyncStatus::Ok(t) => ui.label(RichText::new(t).color(GREEN).size(FONT_META)),
                    SyncStatus::Error(t) => ui.label(RichText::new(t).color(RED).size(FONT_META)),
                };
            }

            ui.add_space(16.0);
            footer(ui, |ui| {
                if ui.button("Close").clicked() {
                    outcome = SyncOutcome::Close;
                }
                // Right to left: this lands just left of Close
                if self.from_settings && ui.button("← Back").clicked() {
                    outcome = SyncOutcome::Back;
                }
            });
        });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            match &self.lan {
                // Out of the pairing first, and not at all while it is exchanging
                Some(lan) if lan.busy() => {}
                Some(LanPairing::Choosing) if self.lan_only => outcome = if self.from_settings { SyncOutcome::Back } else { SyncOutcome::Close },
                Some(LanPairing::Choosing) => self.lan = None,
                Some(_) => self.lan = Some(LanPairing::Choosing),
                None => outcome = if self.from_settings { SyncOutcome::Back } else { SyncOutcome::Close },
            }
        }
        // Closed with the cursor still in the folder field
        if matches!(outcome, SyncOutcome::Back | SyncOutcome::Close) && self.folder_changed() {
            self.save_target(core);
        }
        outcome
    }
}

// ------------------------------------------------------------ host key prompt

pub struct HostKeyPrompt {
    pub request: HostKeyRequest,
    pub reply: Option<oneshot::Sender<bool>>,
}

impl HostKeyPrompt {
    /// The connection is still waiting for the answer.
    pub fn is_awaited(&self) -> bool {
        self.reply.as_ref().is_some_and(|r| !r.is_closed())
    }

    /// True once answered.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        let r = &self.request;
        let mut answer = None;
        let (title_color, title) = if r.changed { (RED, "Host key changed") } else { (YELLOW, "Unknown host key") };
        Dialog::new(title, 460.0).id(egui::Id::new("host-key-prompt")).title_color(title_color).foreground().show(ctx, |ui| {
                if r.changed {
                    ui.label(format!(
                        "The key presented by {}:{} is not the one previously trusted. This happens after a server \
                         reinstall or key rotation — but it is also what a man-in-the-middle attack looks like.",
                        r.host, r.port
                    ));
                } else {
                    ui.label(format!("Connecting to {}:{} for the first time. Check the fingerprint against the server before trusting it.", r.host, r.port));
                }
                ui.add_space(8.0);
                egui::Frame::new().fill(BG2).corner_radius(R_CONTROL).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    field_label(ui, if r.changed { "New fingerprint" } else { "Fingerprint" });
                    ui.label(RichText::new(&r.fingerprint).monospace().size(FONT_META).color(if r.changed { RED } else { TEXT }));
                    if let (true, Some(known)) = (r.changed, &r.known_fingerprint) {
                        ui.add_space(6.0);
                        field_label(ui, "Previously trusted");
                        ui.label(RichText::new(known).monospace().size(FONT_META).color(TEXT_DIM));
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("On the server, compare with:").size(FONT_META).color(TEXT_DIM));
                ui.label(RichText::new("ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub").monospace().size(FONT_META).color(TEXT_DIM));
                ui.add_space(16.0);
                footer(ui, |ui| {
                    let label = if r.changed { "Replace key and connect" } else { "Trust and connect" };
                    if ui.add(if r.changed { danger(label) } else { primary(label) }).clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(false);
                    }
                });
            });
        match answer {
            Some(trust) => {
                if let Some(reply) = self.reply.take() {
                    let _ = reply.send(trust);
                }
                true
            }
            None => false,
        }
    }
}

// ------------------------------------------------------------------- settings

pub struct SettingsDialog {
    settings: crate::proxy::ProxySettings,
    port: String,
    /// A check running: whether it is the practical one, and what it will say.
    test: Option<Pending<(bool, String)>>,
    /// What the last check found: whether all is well, and in words.
    test_result: Option<(bool, String)>,
    /// The proxy the practical test ran on; its exit address can be asked for.
    tested: Option<crate::proxy::ProxySettings>,
    exit_ip: Option<Pending<Result<String, String>>>,
    exit_ip_result: Option<Result<String, String>>,
}

pub enum SettingsOutcome {
    Open,
    Close,
    /// Closed to open "Connect a device".
    ConnectDevice,
    /// Closed to open "Sync between devices".
    OpenSync,
}

impl SettingsDialog {
    pub fn new() -> SettingsDialog {
        let settings = crate::proxy::settings();
        SettingsDialog { port: settings.port.to_string(), settings, test: None, test_result: None, tested: None, exit_ip: None, exit_ip_result: None }
    }

    fn current(&self) -> crate::proxy::ProxySettings {
        crate::proxy::ProxySettings {
            port: self.port.trim().parse().unwrap_or(self.settings.port),
            host: self.settings.host.trim().to_string(),
            mode: self.settings.mode,
            username: self.settings.username.trim().to_string(),
            password: self.settings.password.clone(),
        }
    }

    fn forget_results(&mut self) {
        self.test_result = None;
        self.tested = None;
        self.exit_ip = None;
        self.exit_ip_result = None;
    }

    /// For the developer preview: a test that went well, with a made-up address.
    pub fn demo_tested() -> Self {
        let mut s = Self::new();
        s.test_result = Some((true, format!("Works: {} answered in 412 ms", crate::proxy::TRY_HOST)));
        s.tested = Some(s.settings.clone());
        s.exit_ip_result = Some(Ok("203.0.113.7".into()));
        s
    }

    /// The address servers will see. Behind a button: it is not looked up, let
    /// alone put on screen, until it is asked for.
    fn exit_ip_row(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, ctx: &egui::Context, tested: crate::proxy::ProxySettings) {
        ui.horizontal(|ui| {
            if self.exit_ip.is_some() {
                ui.spinner();
                ui.label(RichText::new("Asking…").color(TEXT_DIM).size(FONT_META));
                return;
            }
            match &self.exit_ip_result {
                Some(Ok(ip)) => {
                    ui.label(RichText::new("Exit IP").color(TEXT_MID).size(FONT_META));
                    ui.label(RichText::new(ip).monospace().color(TEXT));
                    if ui.button("Hide").clicked() {
                        self.exit_ip_result = None;
                    }
                    return;
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).color(YELLOW).size(FONT_META));
                }
                None => {}
            }
            let again = self.exit_ip_result.is_some();
            if ui
                .button(if again { "Try again" } else { "Reveal exit IP" })
                .on_hover_text(format!("Asks {} through the proxy which address it sees", crate::proxy::IP_HOST))
                .clicked()
            {
                self.exit_ip_result = None;
                self.exit_ip = Some(Pending::spawn(core, ctx, async move {
                    crate::proxy::exit_ip(&tested).await.map(|ip| ip.to_string()).map_err(|e| format!("{e:#}"))
                }));
            }
        });
    }

    pub fn show(&mut self, ctx: &egui::Context, core: &Arc<Core>) -> SettingsOutcome {
        use crate::proxy::ProxyMode;
        let mut outcome = SettingsOutcome::Open;

        if let Some(result) = self.test.as_ref().and_then(|p| p.take()) {
            self.test = None;
            self.test_result = Some(result);
        }
        if let Some(result) = self.exit_ip.as_ref().and_then(|p| p.take()) {
            self.exit_ip = None;
            self.exit_ip_result = Some(result);
        }

        Dialog::new("Settings", 440.0).show(ctx, |ui| {
            section(ui, "Proxy (SOCKS5)");
            ui.label(
                RichText::new(
                    "SSH and SFTP both connect through this proxy. It is checked per connection, so starting or \
                     stopping it takes effect on the next connect. Connections to this machine never use it.",
                )
                .color(TEXT_DIM)
                .size(FONT_META),
            );
            gap(ui);
            ui.radio_value(&mut self.settings.mode, ProxyMode::Auto, "Use proxy");
            ui.radio_value(&mut self.settings.mode, ProxyMode::Off, "Don't use proxy");
            gap(ui);

            ui.add_enabled_ui(self.settings.mode == ProxyMode::Auto, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        field_label(ui, "Address");
                        ui.add(egui::TextEdit::singleline(&mut self.settings.host).desired_width(280.0));
                    });
                    ui.vertical(|ui| {
                        field_label(ui, "Port");
                        ui.add(egui::TextEdit::singleline(&mut self.port).desired_width(80.0));
                    });
                });
                gap(ui);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        field_label(ui, "Username (if the proxy asks)");
                        ui.add(egui::TextEdit::singleline(&mut self.settings.username).hint_text("none").desired_width(180.0));
                    });
                    ui.vertical(|ui| {
                        field_label(ui, "Password");
                        ui.add_enabled(
                            !self.settings.username.trim().is_empty(),
                            egui::TextEdit::singleline(&mut self.settings.password).password(true).hint_text("••••••••").desired_width(180.0),
                        );
                    });
                });
                gap(ui);
                ui.horizontal(|ui| {
                    let busy = self.test.is_some();
                    let s = self.current();
                    // Is anything there at all
                    if ui.add_enabled(!busy, egui::Button::new("Check it is running")).clicked() {
                        self.forget_results();
                        self.test = Some(Pending::spawn(core, ctx, async move {
                            let addr = s.address();
                            match crate::proxy::is_listening(&s).await {
                                true => (true, format!("Something is listening on {addr}")),
                                false => (false, format!("Nothing is listening on {addr}")),
                            }
                        }));
                    }
                    // Does it actually get through to the internet, the way SSH will
                    let s = self.current();
                    if ui
                        .add_enabled(!busy, egui::Button::new("Test connection through proxy"))
                        .on_hover_text(format!(
                            "Connects to {}:{} through the proxy, as SSH would, and waits for the server's greeting",
                            crate::proxy::TRY_HOST,
                            crate::proxy::TRY_PORT
                        ))
                        .clicked()
                    {
                        self.forget_results();
                        self.tested = Some(s.clone());
                        self.test = Some(Pending::spawn(core, ctx, async move {
                            match crate::proxy::try_through(&s).await {
                                Ok(took) => (true, format!("Works: {} answered in {} ms", crate::proxy::TRY_HOST, took.as_millis())),
                                Err(e) => (false, format!("{e:#}")),
                            }
                        }));
                    }
                });
                if self.test.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Checking…").color(TEXT_DIM).size(FONT_META));
                    });
                } else if let Some((ok, r)) = &self.test_result {
                    ui.label(RichText::new(r).color(if *ok { GREEN } else { YELLOW }).size(FONT_META));
                    if let (true, Some(tested)) = (*ok, self.tested.clone()) {
                        self.exit_ip_row(ui, core, ctx, tested);
                    }
                }
            });

            divider(ui);
            section(ui, "Devices");
            ui.label(RichText::new("Keep the same servers on this and your other computers").color(TEXT_DIM).size(FONT_META));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Connect a device…").on_hover_text("Another computer on this network, with a six-digit code").clicked() {
                    outcome = SettingsOutcome::ConnectDevice;
                }
                if ui.button("Sync between devices…").on_hover_text("Through a server, pairing codes, keys").clicked() {
                    outcome = SettingsOutcome::OpenSync;
                }
            });

            ui.add_space(20.0);
            footer(ui, |ui| {
                let port_ok = self.port.trim().parse::<u16>().is_ok() && !self.settings.host.trim().is_empty();
                if ui.add_enabled(port_ok || self.settings.mode == ProxyMode::Off, primary("Save")).clicked() {
                    let s = self.current();
                    crate::proxy::set_settings(s.clone());
                    if let Err(e) = s.save(core.vault.dir()) {
                        self.test_result = Some((false, format!("Could not save: {e}")));
                    } else {
                        outcome = SettingsOutcome::Close;
                    }
                }
                if ui.button("Cancel").clicked() {
                    outcome = SettingsOutcome::Close;
                }
            });
        });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            outcome = SettingsOutcome::Close;
        }
        outcome
    }
}

/// Where Browse… for a private key starts: the folder of the key already chosen,
/// or `~/.ssh` — where ssh-keygen puts keys on Windows and macOS alike — or home.
fn key_dir(current: &str) -> std::path::PathBuf {
    let Some(home) = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()) else {
        return std::path::PathBuf::from(".");
    };
    let current = current.trim();
    if !current.is_empty() {
        let path = match current.strip_prefix("~/").or_else(|| current.strip_prefix("~\\")) {
            Some(rest) => home.join(rest),
            None => std::path::PathBuf::from(current),
        };
        if let Some(dir) = path.parent().filter(|d| d.is_dir()) {
            return dir.to_path_buf();
        }
    }
    let ssh = home.join(".ssh");
    if ssh.is_dir() { ssh } else { home }
}

#[cfg(test)]
mod tests {
    //! The sync window of two devices, drawn frame by frame while they pair.

    use super::*;
    use crate::events::{Notifier, UiEvent};
    use crate::vault::MemoryKeyStore;
    use std::net::Ipv4Addr;
    use std::sync::mpsc::Receiver;

    struct Device {
        core: Arc<Core>,
        window: SyncSettings,
        ctx: egui::Context,
        _events: Receiver<UiEvent>,
        _dir: tempfile::TempDir,
    }

    fn device(rt: &tokio::runtime::Runtime, server: &str) -> Device {
        let dir = tempfile::tempdir().unwrap();
        let (events, rx) = Notifier::new(Arc::new(|| {}));
        let (core, _) = Core::new(rt.handle().clone(), dir.path().to_path_buf(), Box::new(MemoryKeyStore::new()), events).unwrap();
        core.vault
            .save_server(&ServerConfig {
                id: server.into(),
                name: server.into(),
                host: format!("{server}.example.com"),
                port: 22,
                username: "root".into(),
                created_at: 1,
                updated_at: 1,
                ..Default::default()
            })
            .unwrap();
        let window = SyncSettings::new(&core);
        Device { core, window, ctx: egui::Context::default(), _events: rx, _dir: dir }
    }

    fn frame(d: &mut Device) -> bool {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))),
            ..Default::default()
        };
        let servers = d.core.vault.servers().unwrap();
        let mut changed = false;
        let (window, core) = (&mut d.window, &d.core);
        let mut out = d.ctx.run_ui(input, |ui| changed = matches!(window.show(ui.ctx(), core, &servers), SyncOutcome::ServersChanged));
        out.textures_delta.clear();
        changed
    }

    /// Device A showing a code on the loopback; returns where and what.
    fn show_code(a: &mut Device) -> (String, String) {
        let host = lan_pair::Host::bind(Ipv4Addr::LOCALHOST, 0, 0).unwrap();
        let (target, code) = (format!("127.0.0.1:{}", host.port()), host.code().to_string());
        a.window.show_code_of(host, &a.ctx, &a.core);
        frame(a);
        assert!(matches!(a.window.lan, Some(LanPairing::Showing { .. })));
        (target, code)
    }

    /// Device B with the form filled in and "Pair" pressed.
    fn enter_code(b: &mut Device, at: &str, typed: &str) {
        b.window.lan = Some(LanPairing::entering(Vec::new(), None));
        frame(b);
        let Some(LanPairing::Entering { target, code, task, .. }) = &mut b.window.lan else { panic!("form is not open") };
        (*target, *code) = (at.to_string(), typed.to_string());
        *task = Some(spawn_join(&b.core, &b.ctx, at, typed));
    }

    fn settle(a: &mut Device, b: &mut Device, done: impl Fn(&Device, &Device) -> bool) -> (bool, bool) {
        let (mut a_changed, mut b_changed) = (false, false);
        for _ in 0..400 {
            a_changed |= frame(a);
            b_changed |= frame(b);
            if done(a, b) {
                return (a_changed, b_changed);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        panic!("the pairing did not settle");
    }

    #[test]
    fn two_windows_pair_and_both_lists_match() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (mut a, mut b) = (device(&rt, "old"), device(&rt, "new"));
        let (target, code) = show_code(&mut a);
        enter_code(&mut b, &target, &lan_pair::display_code(&code));

        let changed = settle(&mut a, &mut b, |a, b| a.window.lan.is_none() && b.window.lan.is_none());
        // Both windows tell the app to reload its list
        assert_eq!(changed, (true, true));
        for (device, adopted) in [(&a, false), (&b, true)] {
            let Some(SyncStatus::Ok(text)) = &device.window.status else { panic!("no success shown") };
            assert!(text.starts_with("Paired with "), "{text}");
            assert_eq!(text.contains("now uses its key"), adopted, "{text}");
            assert_eq!(device.core.vault.servers().unwrap().len(), 2);
        }
        assert_eq!(a.core.vault.sync_key().unwrap(), b.core.vault.sync_key().unwrap());
    }

    #[test]
    fn a_wrong_code_stays_on_the_form_and_the_code_stays_valid() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (mut a, mut b) = (device(&rt, "old"), device(&rt, "new"));
        let (target, code) = show_code(&mut a);
        let wrong = if code == "111111" { "222222" } else { "111111" };
        enter_code(&mut b, &target, wrong);

        settle(&mut a, &mut b, |_, b| matches!(&b.window.lan, Some(LanPairing::Entering { task: None, error: Some(_), .. })));
        let Some(LanPairing::Entering { error: Some(error), .. }) = &b.window.lan else { unreachable!() };
        assert!(error.contains("does not match"), "{error}");
        frame(&mut a);
        let Some(LanPairing::Showing { status, .. }) = &a.window.lan else { panic!("the code is gone") };
        assert_eq!(status.wrong_codes.load(Ordering::SeqCst), 1);

        // The right code still works afterwards
        let Some(LanPairing::Entering { task, .. }) = &mut b.window.lan else { unreachable!() };
        *task = Some(spawn_join(&b.core, &b.ctx, &target, &code));
        settle(&mut a, &mut b, |a, b| a.window.lan.is_none() && b.window.lan.is_none());
        assert_eq!(a.core.vault.servers().unwrap().len(), 2);
        assert_eq!(b.core.vault.servers().unwrap().len(), 2);

        // Leaving the window drops the wait with it
        let (_, _) = show_code(&mut a);
        a.window.lan = None;
        frame(&mut a);
    }

    #[test]
    fn a_mac_kept_off_the_network_pairs_by_showing_the_code_itself() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (mut mac, mut other) = (device(&rt, "old"), device(&rt, "new"));
        mac.window.lan = Some(LanPairing::entering(Vec::new(), None));
        let refused = Pending::spawn(&mac.core, &mac.ctx, async { Err(lan_pair::LocalNetworkBlocked.into()) });
        let Some(LanPairing::Entering { task, .. }) = &mut mac.window.lan else { unreachable!() };
        *task = Some(refused);
        until(&mut mac, "the refusal on the form", |d| matches!(&d.window.lan, Some(LanPairing::Entering { task: None, error: Some(_), .. })));
        assert!(mac.window.network_blocked);

        // "Show a code here": it keeps its code even with a longer list around
        let (elsewhere, _, _, discovery) = listening();
        for id in ["new-2", "new-3"] {
            let mut more = other.core.vault.servers().unwrap().remove(0);
            (more.id, more.name) = (id.into(), id.into());
            other.core.vault.save_server(&more).unwrap();
        }
        other.window.show_code_of(elsewhere, &other.ctx, &other.core);
        mac.window.discovery_port = discovery;
        let (target, code) = show_code(&mut mac);
        for _ in 0..100 {
            frame(&mut mac);
            frame(&mut other);
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(matches!(mac.window.lan, Some(LanPairing::Showing { .. })));

        enter_code(&mut other, &target, &code);
        settle(&mut mac, &mut other, |a, b| a.window.lan.is_none() && b.window.lan.is_none());
        assert!(!mac.window.network_blocked);
        assert_eq!(mac.core.vault.servers().unwrap().len(), 4);
        assert_eq!(other.core.vault.servers().unwrap().len(), 4);
    }

    /// A code on show on the loopback, findable through the port returned last.
    fn listening() -> (lan_pair::Host, String, String, u16) {
        let host = lan_pair::Host::bind(Ipv4Addr::LOCALHOST, 0, 0).unwrap();
        let (target, code, discovery) = (format!("127.0.0.1:{}", host.port()), host.code().to_string(), host.discovery_port().unwrap());
        (host, target, code, discovery)
    }

    fn until(d: &mut Device, what: &str, done: impl Fn(&Device) -> bool) {
        for _ in 0..400 {
            frame(d);
            if done(d) {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        panic!("never got to: {what}");
    }

    #[test]
    fn connecting_asks_for_a_code_that_is_already_on_show() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (mut a, mut b) = (device(&rt, "old"), device(&rt, "new"));
        let (host, target, code, discovery) = listening();
        a.window.show_code_of(host, &a.ctx, &a.core);
        frame(&mut a);

        // "Connect a device" on the second computer: no side to pick
        b.window.discovery_port = discovery;
        b.window.lan = Some(LanPairing::looking());
        for _ in 0..400 {
            frame(&mut a);
            frame(&mut b);
            if matches!(&b.window.lan, Some(LanPairing::Entering { target, .. }) if !target.is_empty()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let Some(LanPairing::Entering { found, target: filled, code: typed, task, note, .. }) = &mut b.window.lan else {
            panic!("the form did not open by itself")
        };
        assert_eq!((found.len(), filled.as_str()), (1, target.as_str()));
        assert!(note.is_none());
        *typed = code.clone();
        *task = Some(spawn_join(&b.core, &b.ctx, &target, &code));

        settle(&mut a, &mut b, |a, b| a.window.lan.is_none() && b.window.lan.is_none());
        assert_eq!(a.core.vault.servers().unwrap().len(), 2);
        assert_eq!(a.core.vault.sync_key().unwrap(), b.core.vault.sync_key().unwrap());
    }

    #[test]
    fn connecting_with_no_code_around_shows_one() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut a = device(&rt, "old");
        // A port nobody answers on
        let silent = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        a.window.discovery_port = silent.local_addr().unwrap().port();
        a.window.lan = Some(LanPairing::looking());
        until(&mut a, "a code on show", |a| matches!(a.window.lan, Some(LanPairing::Showing { .. })));
    }

    #[test]
    fn two_codes_at_once_settle_on_the_longer_list() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (mut a, mut b) = (device(&rt, "old"), device(&rt, "new"));
        let mut second = a.core.vault.servers().unwrap().remove(0);
        (second.id, second.name) = ("old-2".into(), "old-2".into());
        a.core.vault.save_server(&second).unwrap();

        // Both pressed at the same moment, so both show a code
        let (host_a, target_a, code_a, discovery_a) = listening();
        let (host_b, _, _, discovery_b) = listening();
        (a.window.discovery_port, b.window.discovery_port) = (discovery_b, discovery_a);
        a.window.show_code_of(host_a, &a.ctx, &a.core);
        b.window.show_code_of(host_b, &b.ctx, &b.core);

        // The one with fewer servers gives way by itself, the other keeps its code
        settle(&mut a, &mut b, |_, b| matches!(&b.window.lan, Some(LanPairing::Entering { target, .. }) if !target.is_empty()));
        let Some(LanPairing::Entering { target, note, .. }) = &b.window.lan else { unreachable!() };
        assert_eq!(target, &target_a);
        assert!(note.as_deref().is_some_and(|n| n.contains("longer list")));
        for _ in 0..150 {
            frame(&mut a);
            frame(&mut b);
            std::thread::sleep(Duration::from_millis(15));
        }
        let Some(LanPairing::Showing { code, .. }) = &a.window.lan else { panic!("the longer list gave way too") };
        assert_eq!(code, &code_a);

        let Some(LanPairing::Entering { task, .. }) = &mut b.window.lan else { panic!("the form closed") };
        *task = Some(spawn_join(&b.core, &b.ctx, &target_a, &code_a));
        settle(&mut a, &mut b, |a, b| a.window.lan.is_none() && b.window.lan.is_none());
        assert_eq!(a.core.vault.servers().unwrap().len(), 3);
        assert_eq!(b.core.vault.servers().unwrap().len(), 3);
    }
}

/// What the pairing screens ask of the window.
enum LanStep {
    Stay,
    /// Back a step: from a screen to the choice, from the choice out.
    Leave,
    Show,
    Enter,
}

/// One of two options side by side: a large clickable card with a title and a
/// line saying when to pick it.
fn choice_tile(ui: &mut egui::Ui, width: f32, title: &str, when: &str) -> bool {
    let size = Vec2::new(width, 80.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let hot = resp.hovered();
    ui.painter().rect_filled(r, R_CARD, if hot { SURFACE2 } else { SURFACE });
    ui.painter().text(r.left_top() + Vec2::new(16.0, 14.0), Align2::LEFT_TOP, title, egui::FontId::proportional(FONT_BODY), TEXT);
    let wrapped = ui.painter().layout(when.to_string(), egui::FontId::proportional(FONT_META), TEXT_DIM, r.width() - 32.0);
    ui.painter().galley(r.left_top() + Vec2::new(16.0, 36.0), wrapped, TEXT_DIM);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

