//! The window: everything drawn with egui.

#![allow(deprecated)] // egui 0.37 is renaming ids and panels; the old names still work

pub mod app;
pub mod box_draw;
pub mod dialogs;
pub mod file_pane;
pub mod layout;
pub mod sidebar;
pub mod term_view;
pub mod theme;

use crate::core::Core;
use std::future::Future;
use std::sync::{Arc, Mutex};

/// The result of something running in the background, polled by the frame that
/// is waiting for it.
pub struct Pending<T>(Arc<Mutex<Option<T>>>);

impl<T: Send + 'static> Pending<T> {
    pub fn spawn(core: &Core, ctx: &eframe::egui::Context, fut: impl Future<Output = T> + Send + 'static) -> Pending<T> {
        let slot = Arc::new(Mutex::new(None));
        let (out, ctx) = (slot.clone(), ctx.clone());
        core.rt.spawn(async move {
            let value = fut.await;
            *out.lock().unwrap() = Some(value);
            ctx.request_repaint();
        });
        Pending(slot)
    }

    pub fn take(&self) -> Option<T> {
        self.0.lock().unwrap().take()
    }
}
