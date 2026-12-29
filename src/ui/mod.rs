//! The window: everything drawn with egui.

#![allow(deprecated)] // egui 0.37 is renaming ids and panels; the old names still work

pub mod app;
pub mod box_draw;
pub mod dialogs;
pub mod edits;
pub mod file_pane;
pub mod layout;
pub mod server_order;
pub mod sidebar;
pub mod term_view;
pub mod theme;
pub mod transfers;
pub mod widgets;
pub mod window_sizes;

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

/// True while files from the OS (Explorer, Finder) are being dragged over the window.
pub fn os_files_hovering(ctx: &eframe::egui::Context) -> bool {
    ctx.input(|i| !i.raw.hovered_files.is_empty())
}

/// Where the pointer is, also during a drag of OS files. Neither Windows nor macOS
/// tells egui anything while such a drag is over the window — winit drops the position
/// the OS hands it, and no mouse moves arrive — so the cursor is asked for directly.
pub fn pointer_pos(ctx: &eframe::egui::Context) -> Option<eframe::egui::Pos2> {
    #[cfg(any(windows, target_os = "macos"))]
    if os_files_hovering(ctx) || !ctx.input(|i| i.raw.dropped_files.is_empty()) {
        if let Some(p) = os_cursor_pos(ctx) {
            return Some(p);
        }
    }
    ctx.input(|i| i.pointer.latest_pos())
}

/// Where the pointer is on the screen, in points. On Windows the cursor is asked
/// for directly: a window being moved under the pointer would otherwise report a
/// position relative to where it was a moment ago, and chase its own tail.
pub fn screen_pointer(ctx: &eframe::egui::Context) -> Option<eframe::egui::Pos2> {
    #[cfg(windows)]
    if let Some(p) = os_cursor_screen(ctx) {
        return Some(p);
    }
    ctx.input(|i| Some(i.viewport().inner_rect?.min + i.pointer.latest_pos()?.to_vec2()))
}

#[cfg(any(windows, target_os = "macos"))]
fn os_cursor_pos(ctx: &eframe::egui::Context) -> Option<eframe::egui::Pos2> {
    let inner = ctx.input(|i| i.viewport().inner_rect)?;
    Some(os_cursor_screen(ctx)? - inner.min.to_vec2())
}

#[cfg(windows)]
fn os_cursor_screen(ctx: &eframe::egui::Context) -> Option<eframe::egui::Pos2> {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(point: *mut Point) -> i32;
    }
    let mut p = Point { x: 0, y: 0 };
    // SAFETY: GetCursorPos only writes the POINT it is given
    if unsafe { GetCursorPos(&mut p) } == 0 {
        return None;
    }
    let ppp = ctx.pixels_per_point();
    Some(eframe::egui::Pos2::new(p.x as f32 / ppp, p.y as f32 / ppp))
}

#[cfg(target_os = "macos")]
fn os_cursor_screen(ctx: &eframe::egui::Context) -> Option<eframe::egui::Pos2> {
    use std::ffi::c_void;
    #[repr(C)]
    struct Point {
        x: f64,
        y: f64,
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreate(source: *const c_void) -> *const c_void;
        fn CGEventGetLocation(event: *const c_void) -> Point;
        fn CFRelease(object: *const c_void);
    }
    // SAFETY: an event made without a source carries the pointer's position; it is
    // checked for null and released once
    let p = unsafe {
        let event = CGEventCreate(std::ptr::null());
        if event.is_null() {
            return None;
        }
        let p = CGEventGetLocation(event);
        CFRelease(event);
        p
    };
    // Already in the units of the desktop, whatever the display's scale
    let zoom = ctx.zoom_factor();
    Some(eframe::egui::Pos2::new(p.x as f32 / zoom, p.y as f32 / zoom))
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
