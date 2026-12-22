//! The size each window was last given, kept in `windows.json` beside the vault.
//!
//! The main window is "main". A window a tab was dragged out into is remembered by
//! what it shows — the server of that tab, or "local" for this machine's files — so
//! the next tab of that server torn off opens as large as the last one was made.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const FILE: &str = "windows.json";
pub const MAIN: &str = "main";
pub const MAIN_DEFAULT: [f32; 2] = [1280.0, 800.0];
/// A torn-off tab's window, before it has ever been resized: a medium window,
/// enough for a terminal of about 110×32.
pub const TAB_DEFAULT: [f32; 2] = [960.0, 640.0];
pub const TAB_MIN: [f32; 2] = [480.0, 320.0];
/// Resizing sends a size every frame; the file is written once it settles.
const SAVE_AFTER: Duration = Duration::from_millis(800);

pub struct WindowSizes {
    path: Option<PathBuf>,
    sizes: BTreeMap<String, [f32; 2]>,
    changed: Option<Instant>,
}

impl WindowSizes {
    pub fn load(dir: &Path) -> WindowSizes {
        let path = dir.join(FILE);
        let sizes = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        WindowSizes { path: Some(path), sizes, changed: None }
    }

    /// Remembers nothing on disk — for tests.
    pub fn in_memory() -> WindowSizes {
        WindowSizes { path: None, sizes: BTreeMap::new(), changed: None }
    }

    pub fn get(&self, key: &str) -> Option<[f32; 2]> {
        self.sizes.get(key).copied().filter(|[w, h]| w.is_finite() && h.is_finite() && *w >= 100.0 && *h >= 100.0)
    }

    pub fn get_or(&self, key: &str, default: [f32; 2]) -> [f32; 2] {
        self.get(key).unwrap_or(default)
    }

    pub fn set(&mut self, key: &str, size: [f32; 2]) {
        let size = [size[0].round(), size[1].round()];
        if self.sizes.get(key) != Some(&size) {
            self.sizes.insert(key.to_string(), size);
            self.changed = Some(Instant::now());
        }
    }

    /// Writes the file once resizing has stopped for a moment, or at once with `now`.
    pub fn save_if_settled(&mut self, now: bool) {
        let Some(at) = self.changed else { return };
        if !now && at.elapsed() < SAVE_AFTER {
            return;
        }
        self.changed = None;
        let Some(path) = &self.path else { return };
        let json = serde_json::to_vec_pretty(&self.sizes).unwrap_or_default();
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, path)) {
            crate::log_warn!("cannot save window sizes to {}: {e}", path.display());
        }
    }

    /// Whether a save is waiting, so the caller keeps frames coming until it happens.
    pub fn pending(&self) -> bool {
        self.changed.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = WindowSizes::load(dir.path());
        assert_eq!(s.get_or("server:a", TAB_DEFAULT), TAB_DEFAULT);
        s.set("server:a", [700.4, 500.6]);
        s.set(MAIN, [1400.0, 900.0]);
        s.save_if_settled(true);
        let s = WindowSizes::load(dir.path());
        assert_eq!(s.get("server:a"), Some([700.0, 501.0]));
        assert_eq!(s.get_or(MAIN, MAIN_DEFAULT), [1400.0, 900.0]);
        assert_eq!(s.get("server:b"), None);
    }

    #[test]
    fn a_broken_file_means_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{not json").unwrap();
        assert_eq!(WindowSizes::load(dir.path()).get_or(MAIN, MAIN_DEFAULT), MAIN_DEFAULT);
    }
}
