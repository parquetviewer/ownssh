//! The order of the server list: pinned servers first, then the rest by when they
//! were last opened, most recent on top. Kept per device in `sidebar.json` beside
//! the vault — it is about what this computer is used for, so it does not sync.

use crate::types::{ServerConfig, now_ms};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "sidebar.json";

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Saved {
    #[serde(default)]
    pinned: Vec<String>,
    /// Server id → when a tab of it was last opened, ms since the epoch.
    #[serde(default)]
    opened: HashMap<String, i64>,
}

pub struct ServerOrder {
    path: Option<PathBuf>,
    saved: Saved,
}

impl ServerOrder {
    pub fn load(dir: &Path) -> ServerOrder {
        let path = dir.join(FILE);
        let saved = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        ServerOrder { path: Some(path), saved }
    }

    /// Remembers nothing on disk — for tests.
    pub fn in_memory() -> ServerOrder {
        ServerOrder { path: None, saved: Saved::default() }
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        self.saved.pinned.iter().any(|p| p == id)
    }

    pub fn toggle_pin(&mut self, id: &str) {
        if self.is_pinned(id) {
            self.saved.pinned.retain(|p| p != id);
        } else {
            self.saved.pinned.push(id.to_string());
        }
        self.save();
    }

    /// A tab of this server was just opened.
    pub fn opened(&mut self, id: &str) {
        self.opened_at(id, now_ms());
    }

    fn opened_at(&mut self, id: &str, at: i64) {
        self.saved.opened.insert(id.to_string(), at);
        self.save();
    }

    /// Pinned first, then by when last opened, newest first; servers never opened
    /// here keep their order at the end.
    pub fn sort(&self, servers: &mut [&ServerConfig]) {
        servers.sort_by_key(|s| (!self.is_pinned(&s.id), std::cmp::Reverse(self.saved.opened.get(&s.id).copied().unwrap_or(i64::MIN))));
    }

    /// How many of these are pinned — they come first once sorted.
    pub fn pinned_count(&self, servers: &[&ServerConfig]) -> usize {
        servers.iter().filter(|s| self.is_pinned(&s.id)).count()
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let json = serde_json::to_vec_pretty(&self.saved).unwrap_or_default();
        if let Err(e) = crate::durable::write_file_durable(path, &json) {
            crate::log_warn!("cannot save the server order to {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(id: &str) -> ServerConfig {
        ServerConfig { id: id.into(), name: id.into(), ..Default::default() }
    }

    fn order(o: &ServerOrder, servers: &[ServerConfig]) -> Vec<String> {
        let mut list: Vec<&ServerConfig> = servers.iter().collect();
        o.sort(&mut list);
        list.iter().map(|s| s.id.clone()).collect()
    }

    #[test]
    fn last_opened_comes_first_and_pinned_above_all() {
        let servers = [server("a"), server("b"), server("c"), server("d")];
        let mut o = ServerOrder::in_memory();
        assert_eq!(order(&o, &servers), ["a", "b", "c", "d"], "nothing opened yet: as they were");
        o.opened_at("c", 10);
        o.opened_at("b", 20);
        assert_eq!(order(&o, &servers), ["b", "c", "a", "d"]);
        o.toggle_pin("d");
        assert_eq!(order(&o, &servers), ["d", "b", "c", "a"]);
        o.opened_at("c", 30);
        assert_eq!(order(&o, &servers), ["d", "c", "b", "a"]);
        o.toggle_pin("d");
        assert_eq!(order(&o, &servers), ["c", "b", "a", "d"]);
    }

    #[test]
    fn survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut o = ServerOrder::load(dir.path());
        o.toggle_pin("x");
        o.opened_at("y", 5);
        let o = ServerOrder::load(dir.path());
        assert!(o.is_pinned("x"));
        assert_eq!(order(&o, &[server("y"), server("x"), server("z")]), ["x", "y", "z"]);
    }
}
