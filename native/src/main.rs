#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

use ownssh::core::{Core, default_data_dir};
use ownssh::events::Notifier;
use ownssh::ui::app::OwnSshApp;
use ownssh::vault::OsKeyStore;
use std::sync::Arc;

fn main() -> eframe::Result {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .thread_name("ownssh-io")
        .build()
        .expect("tokio runtime");
    let handle = runtime.handle().clone();

    let data_dir = std::env::var_os("OWNSSH_DATA_DIR").map(std::path::PathBuf::from).unwrap_or_else(default_data_dir);
    let profile = data_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("OwnSSH")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "OwnSSH",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let (events, rx) = Notifier::new(Arc::new(move || ctx.request_repaint()));
            let (core, vault_error) = Core::new(handle, data_dir, Box::new(OsKeyStore::new(&profile)), events)
                .map_err(|e| format!("{e:#}"))?;
            core.start_background();
            let startup_error = vault_error.map(|e| format!("OwnSSH cannot open its storage\n\n{e:#}\n\nSaved servers are unavailable."));
            let mut app = OwnSshApp::new(core, rx, startup_error, &cc.egui_ctx);
            if std::env::var_os("OWNSSH_DEMO").is_some() {
                app.load_demo(&cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )?;

    drop(runtime);
    Ok(())
}
