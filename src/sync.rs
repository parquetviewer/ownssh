//! Exchanges server lists between devices through a directory on a server the
//! user already owns.
//!
//! Each device writes exactly one file — its own merged view — and reads the
//! others. Single writer per file means no locking and no write conflicts, and
//! because merging is commutative the order of arrival does not matter. The
//! files are the same sealed container as the local vault, so the host stores
//! ciphertext it cannot read and cannot forge; the cleartext header lets a peer
//! spot a rolled-back copy before decrypting anything.

use crate::crypto::{self, ContainerMeta};
use crate::sftp::{SftpPool, ensure_remote_path, replace_file, write_bytes};
use crate::sync_model::{Records, TOMBSTONE_TTL_MS, count_differences, gc_tombstones, merge_records};
use crate::types::{PeerState, SyncResult, now_ms};
use crate::vault::Vault;
use anyhow::{Result, anyhow};
use russh_sftp::client::SftpSession;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const FILE_SUFFIX: &str = ".ovault";
const PAYLOAD_SCHEMA: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Payload {
    schema: u32,
    records: Records,
}

pub fn is_sync_configured(vault: &Vault) -> bool {
    vault.sync_state().map(|s| s.target.is_some()).unwrap_or(false)
}

async fn resolve_remote_dir(sftp: &SftpSession, remote_path: &str) -> Result<String> {
    let trimmed = remote_path.trim().trim_end_matches('/');
    let trimmed = if trimmed.is_empty() { "." } else { trimmed };
    if !trimmed.starts_with('~') {
        return Ok(trimmed.to_string());
    }
    let home = sftp.canonicalize(".").await?;
    Ok(if trimmed == "~" { home } else { format!("{home}/{}", &trimmed[2.min(trimmed.len())..]) })
}

struct Outcome {
    result: SyncResult,
    peers: BTreeMap<String, PeerState>,
    merged: Records,
    changed_locally: bool,
}

/// One full cycle: read every peer's file, merge, publish our own.
pub async fn run_sync(vault: &Vault, pool: &SftpPool) -> Result<SyncResult> {
    let snapshot = vault.get()?;
    let target = snapshot.sync.target.clone().ok_or_else(|| anyhow!("Sync target is not set"))?;
    let server = vault
        .find_server(&target.server_id)?
        .ok_or_else(|| anyhow!("The server chosen for sync is no longer in the list"))?;

    let identity = vault.identity()?;
    let key = vault.sync_key()?;
    let own_file = format!("{}{FILE_SUFFIX}", identity.device_id);

    let outcome = pool
        .with_sftp(&server, |sftp| {
            let (snapshot, target, identity, own_file) =
                (snapshot.clone(), target.clone(), identity.clone(), own_file.clone());
            async move {
                let mut result = SyncResult::default();
                let mut peers = snapshot.sync.peers.clone();
                let mut incoming: Vec<Records> = Vec::new();

                let dir = resolve_remote_dir(&sftp, &target.remote_path).await?;
                ensure_remote_path(&sftp, &dir).await?;

                // A directory that cannot be listed is treated as empty
                let names: Vec<String> = match sftp.read_dir(dir.clone()).await {
                    Ok(list) => list.map(|e| e.file_name()).collect(),
                    Err(_) => Vec::new(),
                };

                for name in names {
                    if !name.ends_with(FILE_SUFFIX) || name == own_file {
                        continue;
                    }
                    let outcome: Result<()> = async {
                        let container = sftp.read(format!("{dir}/{name}")).await?;
                        let meta = crypto::read_meta(&container)?;

                        // A lower counter than we already accepted means the host handed us an
                        // older copy — resurrected servers, undone password changes.
                        if let Some(seen) = peers.get(&meta.device_id) {
                            if meta.seq < seen.last_seq {
                                result.rejected.push(format!("{name}: seq {} < {}", meta.seq, seen.last_seq));
                                return Ok(());
                            }
                        }

                        let (_, plaintext) = crypto::open(&key, &container)?;
                        let payload: Payload = serde_json::from_slice(&plaintext)?;
                        if payload.schema != PAYLOAD_SCHEMA {
                            result.rejected.push(format!("{name}: unsupported payload schema {}", payload.schema));
                            return Ok(());
                        }

                        incoming.push(payload.records);
                        peers.insert(
                            meta.device_id.clone(),
                            PeerState { last_seq: meta.seq, last_written_at: meta.written_at as i64 },
                        );
                        result.peers += 1;
                        Ok(())
                    }
                    .await;
                    if let Err(e) = outcome {
                        result.rejected.push(format!("{name}: {e}"));
                    }
                }

                let mut sets: Vec<&Records> = vec![&snapshot.records];
                sets.extend(incoming.iter());
                let merged = gc_tombstones(&merge_records(&sets), now_ms(), TOMBSTONE_TTL_MS);
                let changed_locally = merged != snapshot.records;
                result.pulled = count_differences(&snapshot.records, &merged);
                result.servers = merged.values().filter(|r| !r.deleted).count();

                // Publish the merged view: any single file is then a complete snapshot,
                // so losing one device's file costs nothing.
                let container = crypto::seal(
                    &key,
                    &serde_json::to_vec(&Payload { schema: PAYLOAD_SCHEMA, records: merged.clone() })?,
                    &ContainerMeta {
                        device_id: identity.device_id.clone(),
                        seq: identity.seq,
                        written_at: now_ms() as u64,
                    },
                )?;
                let tmp = format!("{dir}/{own_file}.tmp");
                write_bytes(&sftp, &tmp, &container).await?;
                replace_file(&sftp, &tmp, &format!("{dir}/{own_file}")).await?;
                result.pushed = true;

                Ok(Outcome { result, peers, merged, changed_locally })
            }
        })
        .await?;

    vault.update(|v| {
        if outcome.changed_locally {
            // Merged again with what is there now, not assigned: the user may have
            // edited a server while the cycle was on the wire, and that edit must win.
            v.records = gc_tombstones(&merge_records(&[&v.records, &outcome.merged]), now_ms(), TOMBSTONE_TTL_MS);
        }
        v.sync.peers = outcome.peers.clone();
        v.sync.last_sync_at = Some(now_ms());
        v.sync.last_error = None;
    })?;
    Ok(outcome.result)
}
