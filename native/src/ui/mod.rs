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

/// `Response::dnd_release_payload`, minus a trap: egui's `take_payload` removes whatever
/// payload is there *before* checking its type, so asking for the wrong type destroys
/// someone else's drag. Every pane asks on the release frame, so without this the first
/// pane drawn would eat a tab dropped on the second one.
pub fn take_drop<T: std::any::Any + Send + Sync>(resp: &eframe::egui::Response) -> Option<Arc<T>> {
    if eframe::egui::DragAndDrop::has_payload_of_type::<T>(&resp.ctx) {
        resp.dnd_release_payload::<T>()
    } else {
        None
    }
}
