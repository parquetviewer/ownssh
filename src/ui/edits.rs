//! Files opened from a server and saved on this machine, waiting to be sent back.
//!
//! One list for the whole window, like the transfers: an edit has to stay on offer
//! when the tab the file was opened from is hidden or closed, and once it is sent it
//! has to disappear everywhere.

use super::theme::*;
use crate::core::Core;
use crate::types::ServerConfig;
use eframe::egui::{self, Align, Layout, RichText};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Edit {
    pub local: PathBuf,
    pub remote: String,
    pub server: ServerConfig,
    pub uploading: bool,
    /// Saved once more while the upload was running, so what went out is already old.
    changed_again: bool,
    /// Why the last upload failed.
    pub error: Option<String>,
}

#[derive(Clone, Default)]
pub struct Edits(Arc<Mutex<Vec<Edit>>>);

impl Edits {
    /// The one list of this window.
    pub fn of(ctx: &egui::Context) -> Edits {
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Edits>(egui::Id::new("ownssh-edits")).clone())
    }

    pub fn list(&self) -> Vec<Edit> {
        self.0.lock().unwrap().clone()
    }

    /// The copy at `local` was saved.
    pub fn saved(&self, local: PathBuf, remote: String, server: ServerConfig) {
        let mut list = self.0.lock().unwrap();
        match list.iter_mut().find(|e| e.local == local) {
            Some(e) => {
                e.changed_again = e.uploading;
                e.server = server;
            }
            None => list.push(Edit { local, remote, server, uploading: false, changed_again: false, error: None }),
        }
    }

    fn sent(&self, local: &Path, result: Result<(), String>) {
        let mut list = self.0.lock().unwrap();
        let Some(i) = list.iter().position(|e| e.local == local) else { return };
        let again = std::mem::take(&mut list[i].changed_again);
        list[i].uploading = false;
        match result {
            Ok(()) if !again => {
                list.remove(i);
            }
            Ok(()) => list[i].error = None,
            Err(e) => list[i].error = Some(e),
        }
    }

    pub fn upload(&self, core: &Arc<Core>, ctx: &egui::Context, local: &Path) {
        let edit = {
            let mut list = self.0.lock().unwrap();
            let Some(e) = list.iter_mut().find(|e| e.local == local && !e.uploading) else { return };
            e.uploading = true;
            e.error = None;
            e.clone()
        };
        let (edits, core, ctx) = (self.clone(), core.clone(), ctx.clone());
        core.rt.clone().spawn(async move {
            let r = core.watcher.upload_edits(&core.pool, &edit.server, &edit.local, &edit.remote).await;
            edits.sent(&edit.local, r.map_err(|e| format!("{e:#}")));
            ctx.request_repaint();
        });
    }

    pub fn dismiss(&self, core: &Core, local: &Path) {
        self.0.lock().unwrap().retain(|e| e.local != local);
        core.watcher.dismiss_edits(local);
    }

    /// A line for each edit that `shown` picks: which file it is, and what to do with it.
    pub fn show(&self, ui: &mut egui::Ui, core: &Arc<Core>, shown: impl Fn(&Edit) -> bool) {
        for e in self.list().iter().filter(|e| shown(e)) {
            egui::Frame::new().fill(BG3).inner_margin(egui::Margin::symmetric(12, 4)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(!e.uploading, egui::Button::new("Dismiss")).clicked() {
                            self.dismiss(core, &e.local);
                        }
                        let label = if e.uploading { "Uploading…" } else { "Upload changes" };
                        if ui.add_enabled(!e.uploading, egui::Button::new(label)).clicked() {
                            self.upload(core, ui.ctx(), &e.local);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            // The whole path: two servers, or two folders, can have a file of one name
                            let text = match &e.error {
                                Some(why) => RichText::new(format!("{} on {} was not uploaded — {why}", e.remote, e.server.name)).color(RED),
                                None => RichText::new(format!("{} on {} was changed here", e.remote, e.server.name)).color(TEXT),
                            };
                            ui.add(egui::Label::new(text).truncate());
                        });
                    });
                });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(edits: &Edits) {
        edits.saved("/tmp/x/a.py".into(), "/srv/a.py".into(), ServerConfig { id: "s".into(), ..Default::default() });
    }

    #[test]
    fn a_save_during_the_upload_stays_on_offer() {
        let edits = Edits::default();
        saved(&edits);
        saved(&edits);
        assert_eq!(edits.list().len(), 1, "one line per file");

        edits.0.lock().unwrap()[0].uploading = true;
        saved(&edits);
        edits.sent(Path::new("/tmp/x/a.py"), Ok(()));
        assert_eq!(edits.list().len(), 1, "the second save never went out");
        assert!(!edits.list()[0].uploading);

        edits.0.lock().unwrap()[0].uploading = true;
        edits.sent(Path::new("/tmp/x/a.py"), Ok(()));
        assert!(edits.list().is_empty());
    }

    #[test]
    fn a_failed_upload_can_be_tried_again() {
        let edits = Edits::default();
        saved(&edits);
        edits.0.lock().unwrap()[0].uploading = true;
        edits.sent(Path::new("/tmp/x/a.py"), Err("no space left".into()));
        let list = edits.list();
        assert_eq!((list[0].uploading, list[0].error.as_deref()), (false, Some("no space left")));
    }
}
