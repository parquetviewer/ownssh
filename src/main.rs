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
    ownssh::applog::init(&data_dir);
    ownssh::log_info!(
        "OwnSSH {} starting (pid {}), data in {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        data_dir.display()
    );

    // A second launch must not open a second copy on the same vault
    let _instance = match ownssh::instance::acquire(&data_dir) {
        ownssh::instance::Acquired::AlreadyRunning => {
            ownssh::log_info!("another copy is already running; this one quits");
            rfd::MessageDialog::new()
                .set_title("OwnSSH")
                .set_description("OwnSSH is already running.")
                .set_level(rfd::MessageLevel::Info)
                .show();
            return Ok(());
        }
        ownssh::instance::Acquired::Yes(lock) => Some(lock),
        ownssh::instance::Acquired::Unavailable => None,
    };

    let main_size = ownssh::ui::window_sizes::WindowSizes::load(&data_dir).get_or(ownssh::ui::window_sizes::MAIN, ownssh::ui::window_sizes::MAIN_DEFAULT);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("OwnSSH")
            .with_inner_size(main_size)
            .with_min_inner_size([900.0, 600.0])
            .with_icon(window_icon())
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
            app.set_icon(window_icon());
            if std::env::var_os("OWNSSH_DEMO").is_some() {
                app.load_demo(&cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )?;

    // Not a plain drop: that waits for file work that is still running, however long
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    ownssh::log_info!("OwnSSH closed (pid {})", std::process::id());
    Ok(())
}

fn window_icon() -> eframe::egui::IconData {
    let decoded = image::load_from_memory(include_bytes!("../assets/icon.png")).map(|i| i.to_rgba8());
    match decoded {
        Ok(rgba) => eframe::egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() },
        Err(_) => eframe::egui::IconData::default(),
    }
}
