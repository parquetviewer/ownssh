//! How two devices agree on one list of servers without a coordinator.
//!
//! Every server is a record carrying who touched it last and when; merging two
//! sets keeps the newer record for each id, deletion being an ordinary record
//! with `deleted`. That makes the merge commutative and idempotent — the order
//! files arrive in does not matter and re-syncing changes nothing.
//!
//! Pure module: no fs, no network.

use crate::types::{ServerConfig, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Fields that mean different things per machine and never travel.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSecrets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
}

impl LocalSecrets {
    pub fn is_empty(&self) -> bool {
        self.private_key_path.is_none() && self.passphrase.is_none()
    }

    pub fn from_server(server: &ServerConfig) -> Self {
        LocalSecrets {
            private_key_path: server.private_key_path.clone().filter(|s| !s.is_empty()),
            passphrase: server.passphrase.clone().filter(|s| !s.is_empty()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerRecord {
    pub updated_at: i64,
    /// Device id, breaks ties so both sides pick the same winner.
    pub updated_by: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<ServerConfig>,
}

pub type Records = BTreeMap<String, ServerRecord>;
pub type Secrets = BTreeMap<String, LocalSecrets>;

pub const TOMBSTONE_TTL_MS: i64 = 90 * 24 * 60 * 60 * 1000;

fn is_newer(a: &ServerRecord, b: &ServerRecord) -> bool {
    if a.updated_at != b.updated_at {
        return a.updated_at > b.updated_at;
    }
    a.updated_by > b.updated_by
}

/// Clock that never goes backwards relative to what we have already seen.
pub fn next_timestamp(records: &Records, now: i64) -> i64 {
    let max = records.values().map(|r| r.updated_at).max().unwrap_or(0);
    now.max(max + 1)
}

pub fn merge_records(sets: &[&Records]) -> Records {
    let mut merged = Records::new();
    for set in sets {
        for (id, record) in set.iter() {
            match merged.get(id) {
                Some(current) if !is_newer(record, current) => {}
                _ => {
                    merged.insert(id.clone(), record.clone());
                }
            }
        }
    }
    merged
}

pub fn upsert_record(records: &Records, server: &ServerConfig, device_id: &str, now: i64) -> Records {
    let mut next = records.clone();
    next.insert(
        server.id.clone(),
        ServerRecord {
            updated_at: next_timestamp(records, now),
            updated_by: device_id.to_string(),
            deleted: false,
            data: Some(server.without_local_secrets()),
        },
    );
    next
}

pub fn tombstone_record(records: &Records, id: &str, device_id: &str, now: i64) -> Records {
    let mut next = records.clone();
    next.insert(
        id.to_string(),
        ServerRecord {
            updated_at: next_timestamp(records, now),
            updated_by: device_id.to_string(),
            deleted: true,
            data: None,
        },
    );
    next
}

/// Drops tombstones nobody needs any more; live records are never touched.
pub fn gc_tombstones(records: &Records, now: i64, ttl: i64) -> Records {
    records
        .iter()
        .filter(|(_, r)| !(r.deleted && now - r.updated_at > ttl))
        .map(|(id, r)| (id.clone(), r.clone()))
        .collect()
}

/// The list the app works with: live records plus this device's own secrets.
pub fn to_servers(records: &Records, secrets: &Secrets) -> Vec<ServerConfig> {
    let mut servers: Vec<ServerConfig> = records
        .values()
        .filter(|r| !r.deleted)
        .filter_map(|r| r.data.as_ref())
        .map(|data| {
            let mut server = data.clone();
            if let Some(s) = secrets.get(&data.id) {
                server.private_key_path = s.private_key_path.clone();
                server.passphrase = s.passphrase.clone();
            }
            server
        })
        .collect();
    servers.sort_by_key(|s| s.created_at);
    servers
}

pub fn records_from_servers(servers: &[ServerConfig], device_id: &str) -> Records {
    servers
        .iter()
        .map(|s| {
            (
                s.id.clone(),
                ServerRecord {
                    updated_at: if s.updated_at != 0 { s.updated_at } else { now_ms() },
                    updated_by: device_id.to_string(),
                    deleted: false,
                    data: Some(s.without_local_secrets()),
                },
            )
        })
        .collect()
}

/// How many records differ between two views — what a sync "pulled".
pub fn count_differences(before: &Records, after: &Records) -> usize {
    after
        .iter()
        .filter(|(id, record)| match before.get(*id) {
            None => true,
            Some(prev) => prev.updated_at != record.updated_at || prev.updated_by != record.updated_by,
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(id: &str, name: &str) -> ServerConfig {
        ServerConfig {
            id: id.into(),
            name: name.into(),
            host: "h".into(),
            port: 22,
            username: "u".into(),
            created_at: 1,
            updated_at: 1,
            ..Default::default()
        }
    }

    #[test]
    fn newer_record_wins_and_ties_break_on_device() {
        let a = upsert_record(&Records::new(), &server("1", "old"), "aaaa", 100);
        let b = upsert_record(&Records::new(), &server("1", "new"), "bbbb", 200);
        let m = merge_records(&[&a, &b]);
        assert_eq!(m["1"].data.as_ref().unwrap().name, "new");

        let c = upsert_record(&Records::new(), &server("1", "from-a"), "aaaa", 100);
        let d = upsert_record(&Records::new(), &server("1", "from-b"), "bbbb", 100);
        assert_eq!(merge_records(&[&c, &d]), merge_records(&[&d, &c]));
        assert_eq!(merge_records(&[&c, &d])["1"].data.as_ref().unwrap().name, "from-b");
    }

    #[test]
    fn merge_is_idempotent() {
        let a = upsert_record(&Records::new(), &server("1", "x"), "aaaa", 100);
        let once = merge_records(&[&a, &a]);
        assert_eq!(once, a);
        assert_eq!(merge_records(&[&once, &a]), once);
    }

    #[test]
    fn tombstone_deletes_and_is_collected() {
        let live = upsert_record(&Records::new(), &server("1", "x"), "aaaa", 100);
        let dead = tombstone_record(&live, "1", "aaaa", 200);
        assert!(to_servers(&dead, &Secrets::new()).is_empty());
        assert_eq!(gc_tombstones(&dead, 200 + TOMBSTONE_TTL_MS + 1, TOMBSTONE_TTL_MS).len(), 0);
        assert_eq!(gc_tombstones(&dead, 300, TOMBSTONE_TTL_MS).len(), 1);
        assert_eq!(gc_tombstones(&live, i64::MAX / 2, TOMBSTONE_TTL_MS).len(), 1);
    }

    #[test]
    fn clock_never_goes_backwards() {
        let r = upsert_record(&Records::new(), &server("1", "x"), "aaaa", 1_000);
        assert_eq!(next_timestamp(&r, 500), 1_001);
    }

    #[test]
    fn secrets_stay_local() {
        let mut s = server("1", "x");
        s.private_key_path = Some("/k".into());
        s.passphrase = Some("p".into());
        let records = upsert_record(&Records::new(), &s, "aaaa", 100);
        let synced = records["1"].data.as_ref().unwrap();
        assert!(synced.private_key_path.is_none() && synced.passphrase.is_none());

        let mut secrets = Secrets::new();
        secrets.insert("1".into(), LocalSecrets::from_server(&s));
        assert_eq!(to_servers(&records, &secrets)[0].private_key_path.as_deref(), Some("/k"));
    }

    /// The record JSON must look exactly like the Electron build's.
    #[test]
    fn json_shape_matches_electron() {
        let json = r#"{"updatedAt":5,"updatedBy":"abc","data":{"id":"1","name":"n","host":"h","port":22,"username":"u","authType":"password","password":"pw","createdAt":1,"updatedAt":2}}"#;
        let record: ServerRecord = serde_json::from_str(json).unwrap();
        assert_eq!(record.data.as_ref().unwrap().password.as_deref(), Some("pw"));
        let tomb: ServerRecord = serde_json::from_str(r#"{"updatedAt":5,"updatedBy":"abc","deleted":true}"#).unwrap();
        assert!(tomb.deleted && tomb.data.is_none());
        let back = serde_json::to_string(&tomb).unwrap();
        assert_eq!(back, r#"{"updatedAt":5,"updatedBy":"abc","deleted":true}"#);
    }
}
