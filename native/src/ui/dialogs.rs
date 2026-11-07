//! Modal windows: the server form, device sync and pairing, and the host key prompt.

use super::Pending;
use super::theme::*;
use crate::core::Core;
use crate::types::{AuthType, DeviceIdentity, HostKeyRequest, ServerConfig, SyncResult, SyncState, SyncTarget, now_ms};
use eframe::egui::{self, Align, Align2, Color32, CornerRadius, Layout, RichText, Sense, Stroke, StrokeKind, Vec2};
use std::sync::Arc;
use tokio::sync::oneshot;

const DEFAULT_REMOTE_PATH: &str = "~/.ownssh-sync";

fn modal(title: &str) -> egui::Window<'static> {
    egui::Window::new(RichText::new(title.to_string()).strong())
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text.to_uppercase()).size(10.0).color(TEXT_DIM));
}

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
}

pub enum FormResult {
    Open,
    Save(ServerConfig),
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
            initial,
        }
    }

    fn port_value(&self) -> u16 {
        self.port.trim().parse().unwrap_or(22)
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
                && s.port == self.port_value()
        })
    }

    pub fn show(&mut self, ctx: &egui::Context, servers: &[ServerConfig]) -> FormResult {
        let mut result = FormResult::Open;
        let editing = self.initial.is_some();
        let dup = self.duplicate(servers).map(|s| s.name.clone());

        modal(if editing { "Edit Server" } else { "New Server" }).show(ctx, |ui| {
            ui.set_width(400.0);
            field_label(ui, "Name");
            ui.add(egui::TextEdit::singleline(&mut self.name).hint_text("My Server").desired_width(f32::INFINITY));
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    field_label(ui, "Host / IP");
                    ui.add(egui::TextEdit::singleline(&mut self.host).hint_text("192.168.1.1").desired_width(290.0));
                });
                ui.vertical(|ui| {
                    field_label(ui, "Port");
                    ui.add(egui::TextEdit::singleline(&mut self.port).desired_width(70.0));
                });
            });
            if let Some(name) = &dup {
                ui.label(RichText::new(format!("“{name}” already points at this host, port and user — it may have arrived through sync.")).color(YELLOW).size(11.0));
            }
            ui.add_space(4.0);

            field_label(ui, "Username");
            ui.add(egui::TextEdit::singleline(&mut self.username).desired_width(f32::INFINITY));
            ui.add_space(4.0);

            field_label(ui, "Start Directory (optional)");
            ui.add(egui::TextEdit::singleline(&mut self.start_dir).hint_text("/root").desired_width(f32::INFINITY));
            ui.add_space(4.0);

            field_label(ui, "Auth Type");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.auth, AuthType::Password, "Password");
                ui.selectable_value(&mut self.auth, AuthType::Key, "Private Key");
            });
            ui.add_space(4.0);

            match self.auth {
                AuthType::Password => {
                    field_label(ui, "Password");
                    self.secret_field(ui, 0);
                }
                AuthType::Key => {
                    field_label(ui, "Private Key Path");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.key_path).hint_text("~/.ssh/id_rsa").desired_width(320.0));
                        if ui.button("Browse…").clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_file() {
                                self.key_path = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.add_space(4.0);
                    field_label(ui, "Key Passphrase (if encrypted)");
                    self.secret_field(ui, 1);
                }
            }
            ui.add_space(6.0);

            field_label(ui, "Color");
            ui.horizontal(|ui| {
                for hex in SERVER_COLORS {
                    let c = parse_hex(hex).unwrap();
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                    ui.painter().circle_filled(r.center(), 8.0, c);
                    if self.color == hex {
                        ui.painter().circle_stroke(r.center(), 10.5, Stroke::new(2.0, TEXT));
                    }
                    if resp.clicked() {
                        self.color = hex.to_string();
                    }
                }
            });
            ui.add_space(4.0);

            field_label(ui, "Icon");
            let current_icon = self.icon.clone().unwrap_or_else(|| icon_for(self.initial.as_ref().map(|s| s.id.as_str()).unwrap_or("")).to_string());
            ui.horizontal_wrapped(|ui| {
                for name in ICONS {
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
                    let selected = current_icon == name;
                    if selected {
                        ui.painter().rect_filled(r, CornerRadius::same(6), with_alpha(ACCENT, 30));
                        ui.painter().rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
                    }
                    paint_glyph(ui.painter(), r.shrink(6.0), name, if selected { server_color(Some(&self.color)) } else { TEXT_MID });
                    if resp.clicked() {
                        self.icon = Some(name.to_string());
                    }
                }
            });

            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let valid = !self.host.trim().is_empty() && !self.username.trim().is_empty() && !self.name.trim().is_empty();
                if ui.add_enabled(valid, egui::Button::new(RichText::new(if editing { "Save" } else { "Add Server" }).color(Color32::BLACK)).fill(ACCENT)).clicked() {
                    result = FormResult::Save(self.build());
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
            port: self.port_value(),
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
}

pub enum SyncOutcome {
    Open,
    Close,
    /// The list changed underneath the UI (a sync or an adopted key).
    ServersChanged,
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
        }
    }

    fn refresh(&mut self, core: &Core) {
        self.state = core.vault.sync_state().unwrap_or_default();
        self.device = core.vault.identity().ok();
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

        modal("Sync between devices").show(ctx, |ui| {
            ui.set_width(520.0);
            field_label(ui, "This device");
            ui.label(
                RichText::new(match &self.device {
                    Some(d) => format!("{} · {}… · {} vault write{}", d.name, &d.device_id[..8.min(d.device_id.len())], d.seq, if d.seq == 1 { "" } else { "s" }),
                    None => "…".into(),
                })
                .monospace()
                .size(12.0)
                .color(TEXT_MID),
            );
            ui.separator();

            ui.label(
                RichText::new(
                    "Your server list travels between your devices as an encrypted file on a server you already own. \
                     The host sees ciphertext only.",
                )
                .color(TEXT_DIM)
                .size(12.0),
            );
            ui.add_space(6.0);
            field_label(ui, "Exchange through");
            let before = (self.target_id.clone(), self.remote_path.clone());
            egui::ComboBox::from_id_salt("sync-target")
                .selected_text(servers.iter().find(|s| s.id == self.target_id).map(|s| s.name.clone()).unwrap_or_else(|| "— not syncing —".into()))
                .width(300.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.target_id, String::new(), "— not syncing —");
                    for s in servers {
                        ui.selectable_value(&mut self.target_id, s.id.clone(), format!("{} ({}@{})", s.name, s.username, s.host));
                    }
                });
            ui.add_space(4.0);
            field_label(ui, "Folder on that server");
            let edit = ui.add(egui::TextEdit::singleline(&mut self.remote_path).desired_width(300.0).font(egui::FontId::monospace(12.0)));
            if self.target_id != before.0 || (edit.lost_focus() && self.remote_path != before.1) {
                self.save_target(core);
            }

            ui.add_space(6.0);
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
                        "last sync: {} · {} device{} known",
                        when(self.state.last_sync_at),
                        self.state.peers.len() + 1,
                        if self.state.peers.is_empty() { "" } else { "s" }
                    ))
                    .color(TEXT_DIM)
                    .size(11.0),
                );
            });
            if let Some(err) = &self.state.last_error {
                ui.label(RichText::new(format!("Last attempt failed: {err}")).color(RED).size(11.0));
            }

            ui.separator();
            field_label(ui, "Add another device");
            ui.label(
                RichText::new("The pairing code IS the key to every credential in the vault. Move it by hand (clipboard, AirDrop) and never post it anywhere.")
                    .color(YELLOW)
                    .size(11.5),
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
                ui.add(egui::TextEdit::multiline(&mut self.code.clone()).desired_rows(3).desired_width(f32::INFINITY).font(egui::FontId::monospace(11.0)));
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        ctx.copy_text(self.code.clone());
                    }
                    if ui.button("Hide").clicked() {
                        self.code.clear();
                    }
                });
            }

            ui.add_space(8.0);
            field_label(ui, "Use the key of another device");
            ui.add(egui::TextEdit::singleline(&mut self.input).hint_text("ownssh-pair-v1:…").desired_width(f32::INFINITY));
            if self.confirming {
                ui.label(RichText::new("This device will switch to the other device's key. Everything stored here is re-encrypted under it.").color(YELLOW).size(11.5));
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.confirming = false;
                    }
                    if ui.add(egui::Button::new(RichText::new("Adopt key").color(Color32::BLACK)).fill(YELLOW)).clicked() {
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
                    SyncStatus::Ok(t) => ui.label(RichText::new(t).color(GREEN).size(12.0)),
                    SyncStatus::Error(t) => ui.label(RichText::new(t).color(RED).size(12.0)),
                };
            }

            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    outcome = SyncOutcome::Close;
                }
            });
        });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            outcome = SyncOutcome::Close;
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
    /// True once answered.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        let r = &self.request;
        let mut answer = None;
        let (title_color, title) = if r.changed { (RED, "Host key changed") } else { (YELLOW, "Unknown host key") };
        egui::Window::new(RichText::new(title).color(title_color).strong())
            .id(egui::Id::new("host-key-prompt"))
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(460.0);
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
                egui::Frame::new().fill(BG2).stroke(Stroke::new(1.0, BORDER)).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    field_label(ui, if r.changed { "New fingerprint" } else { "Fingerprint" });
                    ui.label(RichText::new(&r.fingerprint).monospace().size(12.0).color(if r.changed { RED } else { TEXT }));
                    if let (true, Some(known)) = (r.changed, &r.known_fingerprint) {
                        ui.add_space(6.0);
                        field_label(ui, "Previously trusted");
                        ui.label(RichText::new(known).monospace().size(12.0).color(TEXT_DIM));
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("On the server, compare with:").size(11.0).color(TEXT_DIM));
                ui.label(RichText::new("ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub").monospace().size(11.5).color(TEXT_DIM));
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if r.changed { "Replace key and connect" } else { "Trust and connect" };
                    let fill = if r.changed { RED.gamma_multiply(0.75) } else { ACCENT };
                    if ui.add(egui::Button::new(RichText::new(label).color(Color32::BLACK)).fill(fill)).clicked() {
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
    test: Option<Pending<bool>>,
    test_result: Option<String>,
}

pub enum SettingsOutcome {
    Open,
    Close,
}

impl SettingsDialog {
    pub fn new() -> SettingsDialog {
        let settings = crate::proxy::settings();
        SettingsDialog { port: settings.port.to_string(), settings, test: None, test_result: None }
    }

    fn current(&self) -> crate::proxy::ProxySettings {
        crate::proxy::ProxySettings {
            port: self.port.trim().parse().unwrap_or(self.settings.port),
            host: self.settings.host.trim().to_string(),
            mode: self.settings.mode,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, core: &Arc<Core>) -> SettingsOutcome {
        use crate::proxy::ProxyMode;
        let mut outcome = SettingsOutcome::Open;

        if let Some(p) = &self.test {
            if let Some(listening) = p.take() {
                self.test = None;
                let addr = self.current().address();
                self.test_result = Some(if listening { format!("Something is listening on {addr}") } else { format!("Nothing is listening on {addr}") });
            }
        }

        modal("Settings").show(ctx, |ui| {
            ui.set_width(440.0);
            field_label(ui, "Connection proxy (SOCKS5)");
            ui.label(
                RichText::new(
                    "Every SSH connection goes through this proxy. It is checked per connection, so starting or stopping \
                     it takes effect on the next connect. Connections to this machine never use it.",
                )
                .color(TEXT_DIM)
                .size(11.5),
            );
            ui.add_space(6.0);
            ui.radio_value(&mut self.settings.mode, ProxyMode::Auto, "Use it when it is running, connect directly otherwise");
            ui.radio_value(&mut self.settings.mode, ProxyMode::Off, "Never use a proxy");
            ui.add_space(6.0);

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
                ui.horizontal(|ui| {
                    let busy = self.test.is_some();
                    if ui.add_enabled(!busy, egui::Button::new(if busy { "Checking…" } else { "Check it is running" })).clicked() {
                        let s = self.current();
                        self.test_result = None;
                        self.test = Some(Pending::spawn(core, ctx, async move { crate::proxy::is_listening(&s).await }));
                    }
                    if let Some(r) = &self.test_result {
                        let ok = r.starts_with("Something");
                        ui.label(RichText::new(r).color(if ok { GREEN } else { YELLOW }).size(11.5));
                    }
                });
            });

            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let port_ok = self.port.trim().parse::<u16>().is_ok() && !self.settings.host.trim().is_empty();
                if ui.add_enabled(port_ok || self.settings.mode == ProxyMode::Off, egui::Button::new(RichText::new("Save").color(Color32::BLACK)).fill(ACCENT)).clicked() {
                    let s = self.current();
                    crate::proxy::set_settings(s.clone());
                    if let Err(e) = s.save(core.vault.dir()) {
                        self.test_result = Some(format!("Could not save: {e}"));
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
