//! Encrypted storage for everything secret the app keeps: server credentials and
//! sync state.
//!
//! The root key is generated once and kept in the OS credential store (Windows
//! Credential Manager, macOS Keychain) — it never sits on disk in the clear.
//! On Windows a second copy sits beside the vault, wrapped by DPAPI (see
//! `key_backup`). Pairing copies this same key to the second device, which is
//! why it lives here rather than being a per-file secret.
//!
//! The key is never replaced because a read of it failed: the credential store
//! is asked again, then the backup, and if neither has it while a vault is on
//! disk the app says so and changes nothing. A new key is made only when there
//! is no vault it would lock out.
//!
//! Nothing unreadable is destroyed: a vault that fails to open under the right
//! key is renamed to `*.unreadable-<timestamp>` and the app starts empty,
//! recoverable by re-pairing from another device rather than quietly overwritten.

use crate::crypto::{self, ContainerMeta, KEY_SIZE, Key, derive_key, generate_device_id, generate_root_key};
use crate::durable::write_file_durable;
use crate::key_backup::KeyFile;
use crate::pairing::{PairingPayload, encode_pairing};
use crate::{log_error, log_info, log_warn};
use crate::sync_model::{
    LocalSecrets, Records, Secrets, TOMBSTONE_TTL_MS, count_differences, gc_tombstones, merge_records,
    records_from_servers, to_servers, tombstone_record, upsert_record,
};
use crate::types::{DeviceIdentity, ServerConfig, SyncState, now_ms};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const VAULT_FILE: &str = "vault.bin";
/// The vault as it was before the last write — read when vault.bin cannot be.
const VAULT_BACKUP_FILE: &str = "vault.bin.bak";
const DEVICE_FILE: &str = "device.json";
const VAULT_KEY_INFO: &str = "local-vault";
const SYNC_KEY_INFO: &str = "sync-file";

/// The credential store can fail a read now and then; it is asked this many times,
/// with growing pauses (about 1.5 s in all), before the backup is turned to.
const KEY_READ_ATTEMPTS: u32 = 5;
const KEY_RETRY_PAUSE: Duration = Duration::from_millis(150);
/// After the key could not be found, callers get that error for this long
/// instead of every vault read waiting out the attempts again.
const KEY_RETRY_AFTER: Duration = Duration::from_secs(5);

/// Where the root key lives. The OS credential store in production, memory in tests.
pub trait KeyStore: Send + Sync {
    fn load(&self) -> Result<Option<Key>>;
    fn save(&self, key: &Key) -> Result<()>;
}

pub struct OsKeyStore {
    service: String,
    user: String,
}

impl OsKeyStore {
    pub fn new(profile: &str) -> Self {
        OsKeyStore { service: "OwnSSH".into(), user: format!("root-key:{profile}") }
    }

    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, &self.user).map_err(|e| anyhow!("OS credential store unavailable: {e}"))
    }
}

impl KeyStore for OsKeyStore {
    fn load(&self) -> Result<Option<Key>> {
        // On macOS this can wait on a "wants to use your keychain" prompt — after an
        // update with a new signature, say — and nothing else runs until it is answered
        let started = std::time::Instant::now();
        crate::log_info!("[vault] reading the root key from the OS credential store");
        let read = self.entry()?.get_secret();
        let took = started.elapsed();
        if took > std::time::Duration::from_secs(2) {
            crate::log_warn!("[vault] the OS credential store took {} s to answer — it probably asked for permission", took.as_secs());
        }
        match read {
            Ok(bytes) => {
                let key: Key = bytes
                    .try_into()
                    .map_err(|_| anyhow!("stored root key is malformed"))?;
                Ok(Some(key))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(anyhow!("OS credential store refused the root key: {e}")),
        }
    }

    fn save(&self, key: &Key) -> Result<()> {
        self.entry()?
            .set_secret(key)
            .map_err(|e| anyhow!("OS credential store refused to keep the root key: {e}"))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VaultData {
    pub schema: u32,
    #[serde(default)]
    pub records: Records,
    /// Per-machine key paths and passphrases; never leave this device.
    #[serde(default)]
    pub secrets: Secrets,
    #[serde(default)]
    pub sync: SyncState,
}

impl Default for VaultData {
    fn default() -> Self {
        VaultData { schema: 2, records: Records::new(), secrets: Secrets::new(), sync: SyncState::default() }
    }
}

/// Shape written before sync existed.
#[derive(Deserialize)]
struct VaultDataV1 {
    #[serde(default)]
    servers: Vec<ServerConfig>,
}

fn upgrade(plaintext: &[u8], device_id: &str) -> Result<VaultData> {
    #[derive(Deserialize)]
    struct Probe {
        schema: Option<u32>,
    }
    let probe: Probe = serde_json::from_slice(plaintext)?;
    if probe.schema == Some(2) {
        return Ok(serde_json::from_slice(plaintext)?);
    }
    let v1: VaultDataV1 = serde_json::from_slice(plaintext)?;
    let mut secrets = Secrets::new();
    for server in &v1.servers {
        let s = LocalSecrets::from_server(server);
        if !s.is_empty() {
            secrets.insert(server.id.clone(), s);
        }
    }
    Ok(VaultData {
        schema: 2,
        records: records_from_servers(&v1.servers, device_id),
        secrets,
        sync: SyncState::default(),
    })
}

struct Inner {
    root_key: Option<Key>,
    /// Why the key could not be found last time, and when.
    key_error: Option<(Instant, String)>,
    identity: Option<DeviceIdentity>,
    cache: Option<VaultData>,
    /// Set when a file on disk could not be decrypted; it is kept, never overwritten.
    unreadable: bool,
}

pub struct Vault {
    dir: PathBuf,
    keys: Box<dyn KeyStore>,
    /// The second copy of the root key, where the platform has one.
    backup: Option<KeyFile>,
    inner: Mutex<Inner>,
}

fn live_servers(data: &VaultData) -> usize {
    data.records.values().filter(|r| !r.deleted).count()
}

impl Vault {
    pub fn new(dir: PathBuf, keys: Box<dyn KeyStore>) -> Vault {
        Vault {
            backup: KeyFile::beside(&dir),
            dir,
            keys,
            inner: Mutex::new(Inner { root_key: None, key_error: None, identity: None, cache: None, unreadable: false }),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Opens the vault early so failures surface at startup, not on first save.
    pub fn init(&self) -> Result<()> {
        fs::create_dir_all(&self.dir).with_context(|| format!("cannot create {}", self.dir.display()))?;
        let mut g = self.inner.lock().unwrap();
        self.identity_locked(&mut g)?;
        self.root_key_locked(&mut g)?;
        self.vault_locked(&mut g)?;
        Ok(())
    }

    /// Moves a file we cannot read aside instead of destroying it.
    fn set_aside(&self, file: &Path, reason: &str) {
        let mut name = file.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".unreadable-{}", now_ms()));
        let kept = file.with_file_name(name);
        match fs::rename(file, &kept) {
            Ok(()) => log_warn!("[vault] {reason} — kept as {}", kept.display()),
            Err(e) => log_error!("[vault] {reason}, and it could not be set aside: {e}"),
        }
    }

    // --- Root key ---

    fn root_key_locked(&self, g: &mut Inner) -> Result<Key> {
        if let Some(key) = g.root_key {
            return Ok(key);
        }
        if let Some((at, why)) = &g.key_error
            && at.elapsed() < KEY_RETRY_AFTER
        {
            bail!("{why}");
        }
        match self.find_root_key() {
            Ok(key) => {
                g.root_key = Some(key);
                g.key_error = None;
                Ok(key)
            }
            Err(e) => {
                log_error!("[vault] {e:#}");
                g.key_error = Some((Instant::now(), format!("{e:#}")));
                Err(e)
            }
        }
    }

    /// A vault is on disk, so a new key would lock it out.
    fn has_vault_data(&self) -> bool {
        self.file(VAULT_FILE).exists() || self.file(VAULT_BACKUP_FILE).exists()
    }

    /// Whether `key` opens the vault (or its backup) as it is on disk now.
    fn key_opens_vault(&self, key: &Key) -> bool {
        let key = derive_key(key, VAULT_KEY_INFO);
        [VAULT_FILE, VAULT_BACKUP_FILE]
            .iter()
            .any(|f| fs::read(self.file(f)).is_ok_and(|bytes| crypto::open(&key, &bytes).is_ok()))
    }

    /// The credential store's key, asked for a few times. The second value says why there is none.
    fn read_key_store(&self, fresh: bool) -> (Option<Key>, String) {
        let mut why = String::new();
        for attempt in 1..=KEY_READ_ATTEMPTS {
            match self.keys.load() {
                Ok(Some(key)) => {
                    log_info!("[vault] root key read from the OS credential store (attempt {attempt})");
                    return (Some(key), why);
                }
                // A first start: nothing to find, nothing to wait for
                Ok(None) if fresh => return (None, "has no root key".into()),
                Ok(None) => why = "has no root key".into(),
                Err(e) => why = format!("refused: {e:#}"),
            }
            log_warn!("[vault] OS credential store {why} (attempt {attempt}/{KEY_READ_ATTEMPTS})");
            if attempt < KEY_READ_ATTEMPTS {
                std::thread::sleep(KEY_RETRY_PAUSE * attempt);
            }
        }
        (None, why)
    }

    /// Finds the root key in the credential store or the backup, and makes sure
    /// both hold it afterwards. A new key is made only when no vault is on disk.
    fn find_root_key(&self) -> Result<Key> {
        let (ring, backup_readable) = match self.backup.as_ref().map(KeyFile::load) {
            Some(Ok(ring)) => (ring, true),
            Some(Err(e)) => {
                log_warn!("[vault] the key backup could not be read: {e:#}");
                (None, false)
            }
            None => (None, false),
        };
        let backed_up = ring.as_ref().and_then(|r| r.current);
        let fresh = !self.has_vault_data() && backed_up.is_none() && ring.as_ref().is_none_or(|r| r.retired.is_empty());

        let (stored, why) = self.read_key_store(fresh);
        let key = match (stored, backed_up) {
            (Some(s), Some(b)) if s != b => {
                // The copies disagree: the one that opens the vault is the real one
                let key = if !self.key_opens_vault(&s) && self.key_opens_vault(&b) { b } else { s };
                log_warn!(
                    "[vault] the credential store and the key backup hold different keys; going with the {}",
                    if key == s { "credential store" } else { "backup" }
                );
                key
            }
            (Some(s), _) => s,
            (None, Some(b)) => {
                log_warn!("[vault] OS credential store {why}; root key taken from the backup instead");
                b
            }
            (None, None) if fresh => {
                log_info!("[vault] no vault yet — a new root key is made");
                generate_root_key()
            }
            (None, None) => bail!(
                "The root key of the vault cannot be found: the OS credential store {why}, and there is no backup of it. \
                 Nothing in {} was changed or deleted. Pairing with a device that has the same key brings the servers back.",
                self.dir.display()
            ),
        };

        // Both copies are brought in line with the key in use; a key that gets
        // replaced is kept in the backup, never thrown away
        let mut stored_ok = stored == Some(key);
        if !stored_ok {
            match self.keys.save(&key) {
                Ok(()) => {
                    stored_ok = true;
                    log_info!("[vault] root key written to the OS credential store");
                }
                Err(e) => log_warn!("[vault] {e:#}"),
            }
        }
        let mut backup_ok = backed_up == Some(key);
        if let (Some(file), true) = (&self.backup, backup_readable) {
            let current = ring.unwrap_or_default();
            let next = current.with_current(key, stored);
            if next != current {
                match file.save(&next) {
                    Ok(()) => {
                        backup_ok = true;
                        log_info!("[vault] key backup updated ({} older keys kept)", next.retired.len());
                    }
                    Err(e) => log_warn!("[vault] the key backup could not be written: {e:#}"),
                }
            }
        }
        if !stored_ok && !backup_ok {
            bail!("The root key could not be stored anywhere, so nothing is written with it");
        }
        Ok(key)
    }

    // --- Device identity (not secret) ---

    fn identity_locked(&self, g: &mut Inner) -> Result<DeviceIdentity> {
        if let Some(id) = &g.identity {
            return Ok(id.clone());
        }

        let file = self.file(DEVICE_FILE);
        let read = fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<DeviceIdentity>(&b).ok())
            .filter(|id| !id.device_id.is_empty());

        let id = match read {
            Some(id) => id,
            None => {
                let id = DeviceIdentity {
                    device_id: generate_device_id(),
                    name: hostname(),
                    created_at: now_ms(),
                    seq: 0,
                };
                write_file_durable(&file, &serde_json::to_vec_pretty(&id)?)?;
                id
            }
        };
        g.identity = Some(id.clone());
        Ok(id)
    }

    pub fn identity(&self) -> Result<DeviceIdentity> {
        let mut g = self.inner.lock().unwrap();
        self.identity_locked(&mut g)
    }

    // --- Vault ---

    fn decrypt_file(&self, g: &mut Inner, file: &Path) -> Result<Option<VaultData>> {
        if !file.exists() {
            return Ok(None);
        }
        let key = derive_key(&self.root_key_locked(g)?, VAULT_KEY_INFO);
        let (_, plaintext) = crypto::open(&key, &fs::read(file)?)?;
        let device_id = self.identity_locked(g)?.device_id;
        Ok(Some(upgrade(&plaintext, &device_id)?))
    }

    /// Never fails: an unreadable vault must not stop the app from starting.
    /// Falls back to the copy kept from the write before, so one damaged write —
    /// a crash before the disk caught up — costs at most the last change.
    fn try_decrypt(&self, g: &mut Inner) -> Option<VaultData> {
        match self.decrypt_file(g, &self.file(VAULT_FILE)) {
            Ok(Some(data)) => {
                log_info!("[vault] opened {VAULT_FILE}: {} servers", live_servers(&data));
                return Some(data);
            }
            Ok(None) => {}
            Err(err) => {
                log_error!("[vault] {VAULT_FILE} could not be decrypted: {err:#}");
                g.unreadable = true;
            }
        }

        match self.decrypt_file(g, &self.file(VAULT_BACKUP_FILE)) {
            Ok(Some(data)) => {
                log_warn!("[vault] {VAULT_FILE} unusable, loaded the backup copy instead: {} servers", live_servers(&data));
                Some(data)
            }
            Ok(None) => {
                if !g.unreadable {
                    log_info!("[vault] no vault on disk yet");
                }
                None
            }
            Err(err) => {
                log_error!("[vault] {VAULT_BACKUP_FILE} could not be decrypted either: {err:#}");
                None
            }
        }
    }

    fn vault_locked(&self, g: &mut Inner) -> Result<VaultData> {
        if let Some(cache) = &g.cache {
            return Ok(cache.clone());
        }
        // Without the key there is no vault to show — and none to overwrite with an empty one
        self.root_key_locked(g)?;
        let data = self.try_decrypt(g).unwrap_or_default();
        g.cache = Some(data.clone());
        Ok(data)
    }

    fn set_locked(&self, g: &mut Inner, data: VaultData) -> Result<()> {
        let mut identity = self.identity_locked(g)?;
        identity.seq += 1;
        // The key first: without it nothing on disk is touched
        let key = derive_key(&self.root_key_locked(g)?, VAULT_KEY_INFO);

        let file = self.file(VAULT_FILE);
        if g.unreadable {
            // Do not overwrite ciphertext we failed to open — the key may come back.
            // Nor does it become the backup: that one has to be a copy that opens.
            if file.exists() {
                self.set_aside(&file, "vault was not readable");
            }
            g.unreadable = false;
        } else if file.exists() {
            // Opened fine or written by us — keep it as the fallback for this write
            write_file_durable(&self.file(VAULT_BACKUP_FILE), &fs::read(&file)?)?;
        }

        let container = crypto::seal(
            &key,
            &serde_json::to_vec(&data)?,
            &ContainerMeta {
                device_id: identity.device_id.clone(),
                seq: identity.seq,
                written_at: now_ms() as u64,
            },
        )?;

        write_file_durable(&file, &container)?;
        write_file_durable(&self.file(DEVICE_FILE), &serde_json::to_vec_pretty(&identity)?)?;
        log_info!("[vault] saved: seq {}, {} servers", identity.seq, live_servers(&data));
        g.identity = Some(identity);
        g.cache = Some(data);
        Ok(())
    }

    pub fn get(&self) -> Result<VaultData> {
        let mut g = self.inner.lock().unwrap();
        self.vault_locked(&mut g)
    }

    pub fn set(&self, data: VaultData) -> Result<()> {
        let mut g = self.inner.lock().unwrap();
        self.set_locked(&mut g, data)
    }

    /// Read-modify-write under one lock, so two writers cannot lose each other's change.
    pub fn update<R>(&self, f: impl FnOnce(&mut VaultData) -> R) -> Result<R> {
        let mut g = self.inner.lock().unwrap();
        let mut data = self.vault_locked(&mut g)?;
        let out = f(&mut data);
        self.set_locked(&mut g, data)?;
        Ok(out)
    }

    // --- Servers (CRUD over the vault) ---

    pub fn servers(&self) -> Result<Vec<ServerConfig>> {
        let v = self.get()?;
        Ok(to_servers(&v.records, &v.secrets))
    }

    pub fn save_server(&self, server: &ServerConfig) -> Result<()> {
        let device_id = self.identity()?.device_id;
        log_info!("[vault] saving server {:?} ({})", server.name, short_id(&server.id));
        self.update(|v| {
            let secrets = LocalSecrets::from_server(server);
            if secrets.is_empty() {
                v.secrets.remove(&server.id);
            } else {
                v.secrets.insert(server.id.clone(), secrets);
            }
            v.records = upsert_record(&v.records, server, &device_id, now_ms());
        })
    }

    pub fn delete_server(&self, id: &str) -> Result<()> {
        let device_id = self.identity()?.device_id;
        log_info!("[vault] deleting server {}", short_id(id));
        self.update(|v| {
            v.secrets.remove(id);
            v.records = tombstone_record(&v.records, id, &device_id, now_ms());
        })
    }

    /// A server with this device's secrets applied, as the sync engine needs it.
    pub fn find_server(&self, id: &str) -> Result<Option<ServerConfig>> {
        Ok(self.servers()?.into_iter().find(|s| s.id == id))
    }

    // --- Pairing ---

    pub fn pairing_code(&self) -> Result<String> {
        let mut g = self.inner.lock().unwrap();
        let key = self.root_key_locked(&mut g)?;
        let device_name = self.identity_locked(&mut g)?.name;
        Ok(encode_pairing(&PairingPayload {
            v: 1,
            srk: STANDARD.encode(key),
            device_name,
            created_at: now_ms(),
        }))
    }

    pub fn sync_key(&self) -> Result<Key> {
        let mut g = self.inner.lock().unwrap();
        Ok(derive_key(&self.root_key_locked(&mut g)?, SYNC_KEY_INFO))
    }

    /// Takes over the root key of another device. The local vault is decrypted with
    /// the old key first and written back under the new one — otherwise everything
    /// already stored on this device would become unreadable.
    pub fn adopt_root_key(&self, base64_key: &str) -> Result<AdoptResult> {
        let incoming: Key = STANDARD
            .decode(base64_key.trim())
            .ok()
            .and_then(|b| <[u8; KEY_SIZE]>::try_from(b).ok())
            .ok_or_else(|| anyhow!("Root key must be 32 bytes"))?;

        let mut g = self.inner.lock().unwrap();
        // A device whose key is lost can still adopt one — that is how it gets its servers back
        g.key_error = None;
        let current = self.root_key_locked(&mut g).ok();
        if current == Some(incoming) {
            let servers = live_servers(&self.vault_locked(&mut g)?);
            return Ok(AdoptResult { servers, replaced_key: false });
        }

        // Read while the old key still applies; an unreadable vault must not block
        // adoption — recovering by re-pairing is exactly what this path is for.
        // With no key at all, the vault on disk may well be sealed under the incoming one.
        if current.is_none() {
            g.root_key = Some(incoming);
            g.cache = None;
        }
        let existing = self.vault_locked(&mut g).unwrap_or_default();

        // The key it replaces stays in the backup, so files sealed under it can still be opened
        if let Some(file) = &self.backup {
            match file.load() {
                Ok(ring) => {
                    let next = ring.unwrap_or_default().with_current(incoming, current);
                    if let Err(e) = file.save(&next) {
                        log_warn!("[vault] the key backup could not be written: {e:#}");
                    }
                }
                Err(e) => log_warn!("[vault] the key backup could not be read, left as it is: {e:#}"),
            }
        }
        self.keys.save(&incoming)?;
        g.root_key = Some(incoming);

        let servers = live_servers(&existing);
        log_info!("[vault] root key taken over from a paired device; {servers} servers re-sealed under it");
        self.set_locked(&mut g, existing)?; // re-seal under the adopted key
        Ok(AdoptResult { servers, replaced_key: true })
    }

    /// Folds another device's list into this one — the merge a sync cycle does,
    /// for a list that arrived some other way. Returns how many records changed here.
    pub fn merge_peer_records(&self, incoming: &Records) -> Result<usize> {
        let mut g = self.inner.lock().unwrap();
        let mut data = self.vault_locked(&mut g)?;
        let merged = gc_tombstones(&merge_records(&[&data.records, incoming]), now_ms(), TOMBSTONE_TTL_MS);
        let changed = count_differences(&data.records, &merged);
        if merged != data.records {
            data.records = merged;
            self.set_locked(&mut g, data)?;
        }
        Ok(changed)
    }

    // --- Sync state ---

    pub fn sync_state(&self) -> Result<SyncState> {
        Ok(self.get()?.sync)
    }

    pub fn update_sync_state(&self, f: impl FnOnce(&mut SyncState)) -> Result<()> {
        self.update(|v| f(&mut v.sync))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdoptResult {
    pub servers: usize,
    pub replaced_key: bool,
}

/// Enough of an id to tell servers apart in the log.
fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .or_else(|_| std::env::var("HOST"))
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "this device".into())
}

/// A key store that lives in memory — for tests.
pub struct MemoryKeyStore(pub Mutex<Option<Key>>);

impl MemoryKeyStore {
    pub fn new() -> Self {
        MemoryKeyStore(Mutex::new(None))
    }
}

impl Default for MemoryKeyStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyStore for MemoryKeyStore {
    fn load(&self) -> Result<Option<Key>> {
        Ok(*self.0.lock().unwrap())
    }
    fn save(&self, key: &Key) -> Result<()> {
        *self.0.lock().unwrap() = Some(*key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::AuthType;

    fn server(id: &str) -> ServerConfig {
        ServerConfig {
            id: id.into(),
            name: format!("srv-{id}"),
            host: "example.com".into(),
            port: 22,
            username: "root".into(),
            auth_type: AuthType::Key,
            private_key_path: Some("~/.ssh/id_ed25519".into()),
            passphrase: Some("hunter2".into()),
            created_at: 1,
            updated_at: 1,
            ..Default::default()
        }
    }

    fn vault(dir: &Path) -> Vault {
        Vault::new(dir.to_path_buf(), Box::new(MemoryKeyStore::new()))
    }

    #[test]
    fn servers_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let keys = std::sync::Arc::new(MemoryKeyStore::new());
        struct Shared(std::sync::Arc<MemoryKeyStore>);
        impl KeyStore for Shared {
            fn load(&self) -> Result<Option<Key>> { self.0.load() }
            fn save(&self, k: &Key) -> Result<()> { self.0.save(k) }
        }

        let v = Vault::new(dir.path().to_path_buf(), Box::new(Shared(keys.clone())));
        v.init().unwrap();
        v.save_server(&server("a")).unwrap();
        v.save_server(&server("b")).unwrap();
        v.delete_server("b").unwrap();

        let reopened = Vault::new(dir.path().to_path_buf(), Box::new(Shared(keys)));
        reopened.init().unwrap();
        let servers = reopened.servers().unwrap();
        assert_eq!(servers.len(), 1);
        // Local secrets come back, but are not in the synced record
        assert_eq!(servers[0].passphrase.as_deref(), Some("hunter2"));
        let raw = reopened.get().unwrap();
        assert!(raw.records["a"].data.as_ref().unwrap().passphrase.is_none());
        assert!(raw.records["b"].deleted);
        // The identity counter counts vault writes, for rollback protection
        assert_eq!(reopened.identity().unwrap().seq, 3);
    }

    #[test]
    fn vault_file_is_ciphertext() {
        let dir = tempfile::tempdir().unwrap();
        let v = vault(dir.path());
        v.init().unwrap();
        v.save_server(&server("a")).unwrap();
        let bytes = fs::read(dir.path().join(VAULT_FILE)).unwrap();
        assert!(bytes.starts_with(b"OWNSSH1\0"));
        assert!(!String::from_utf8_lossy(&bytes).contains("example.com"));
    }

    #[test]
    fn damaged_vault_falls_back_to_the_backup() {
        let dir = tempfile::tempdir().unwrap();
        let keys = std::sync::Arc::new(MemoryKeyStore::new());
        struct Shared(std::sync::Arc<MemoryKeyStore>);
        impl KeyStore for Shared {
            fn load(&self) -> Result<Option<Key>> { self.0.load() }
            fn save(&self, k: &Key) -> Result<()> { self.0.save(k) }
        }
        let v = Vault::new(dir.path().to_path_buf(), Box::new(Shared(keys.clone())));
        v.init().unwrap();
        v.save_server(&server("a")).unwrap();
        v.save_server(&server("b")).unwrap(); // the backup now holds only "a"

        // A crash that left vault.bin full of garbage
        fs::write(dir.path().join(VAULT_FILE), vec![0u8; 200]).unwrap();

        let reopened = Vault::new(dir.path().to_path_buf(), Box::new(Shared(keys)));
        reopened.init().unwrap();
        assert_eq!(reopened.servers().unwrap().len(), 1);

        // The next write sets the damaged file aside instead of overwriting it
        reopened.save_server(&server("c")).unwrap();
        let kept = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".unreadable-"))
            .count();
        assert_eq!(kept, 1);
    }

    #[test]
    fn adopting_a_key_reseals_the_vault() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let a = vault(dir_a.path());
        a.init().unwrap();
        a.save_server(&server("a")).unwrap();

        let b = vault(dir_b.path());
        b.init().unwrap();
        b.save_server(&server("b")).unwrap();

        let code = a.pairing_code().unwrap();
        let payload = crate::pairing::decode_pairing(&code).unwrap();
        let result = b.adopt_root_key(&payload.srk).unwrap();
        assert_eq!(result, AdoptResult { servers: 1, replaced_key: true });

        // B's own data is still readable, and it now shares A's sync key
        assert_eq!(b.servers().unwrap().len(), 1);
        assert_eq!(a.sync_key().unwrap(), b.sync_key().unwrap());
        // Adopting the same key again is a no-op
        assert!(!b.adopt_root_key(&payload.srk).unwrap().replaced_key);
        assert!(b.adopt_root_key("not a key").is_err());
    }

    // ---- The root key is never replaced because reading it failed ----

    /// A credential store that can fail reads or lose its key, and counts writes.
    #[derive(Default)]
    struct ScriptedKeys {
        key: Mutex<Option<Key>>,
        /// Reads that fail before one succeeds; u32::MAX fails them all.
        failures: Mutex<u32>,
        saves: Mutex<u32>,
    }
    struct Keys(std::sync::Arc<ScriptedKeys>);
    impl KeyStore for Keys {
        fn load(&self) -> Result<Option<Key>> {
            let mut failures = self.0.failures.lock().unwrap();
            if *failures > 0 {
                if *failures != u32::MAX {
                    *failures -= 1;
                }
                bail!("Windows ERROR_NO_SUCH_LOGON_SESSION (simulated)");
            }
            Ok(*self.0.key.lock().unwrap())
        }
        fn save(&self, k: &Key) -> Result<()> {
            *self.0.saves.lock().unwrap() += 1;
            *self.0.key.lock().unwrap() = Some(*k);
            Ok(())
        }
    }

    /// A vault in `dir` holding one server, and the store holding its key.
    fn vault_with_one_server(dir: &Path) -> std::sync::Arc<ScriptedKeys> {
        let keys = std::sync::Arc::new(ScriptedKeys::default());
        let v = Vault::new(dir.to_path_buf(), Box::new(Keys(keys.clone())));
        v.init().unwrap();
        v.save_server(&server("a")).unwrap();
        *keys.saves.lock().unwrap() = 0;
        keys
    }

    fn reopen(dir: &Path, keys: &std::sync::Arc<ScriptedKeys>) -> Vault {
        Vault::new(dir.to_path_buf(), Box::new(Keys(keys.clone())))
    }

    fn set_aside_files(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains(".unreadable-")).count()
    }

    #[test]
    fn a_read_that_fails_a_few_times_is_retried() {
        let dir = tempfile::tempdir().unwrap();
        let keys = vault_with_one_server(dir.path());
        let key = *keys.key.lock().unwrap();
        *keys.failures.lock().unwrap() = 2;

        let v = reopen(dir.path(), &keys);
        v.init().unwrap();
        assert_eq!(v.servers().unwrap().len(), 1);
        assert_eq!(*keys.key.lock().unwrap(), key);
        assert_eq!(*keys.saves.lock().unwrap(), 0);
    }

    #[test]
    fn a_lost_key_with_no_backup_changes_nothing_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let keys = vault_with_one_server(dir.path());
        let key = *keys.key.lock().unwrap();
        let _ = fs::remove_file(dir.path().join(crate::key_backup::KEY_FILE));
        let before = fs::read(dir.path().join(VAULT_FILE)).unwrap();

        for broken in [u32::MAX, 0] {
            // Refusing every read, then answering that there is no key at all
            *keys.failures.lock().unwrap() = broken;
            if broken == 0 {
                *keys.key.lock().unwrap() = None;
            }
            let v = reopen(dir.path(), &keys);
            let err = v.init().unwrap_err();
            assert!(format!("{err:#}").contains("Nothing in"), "{err:#}");
            assert!(v.servers().is_err());
            assert!(v.save_server(&server("b")).is_err());
        }

        assert_eq!(*keys.saves.lock().unwrap(), 0, "no new key may be made");
        assert_eq!(fs::read(dir.path().join(VAULT_FILE)).unwrap(), before);
        assert_eq!(set_aside_files(dir.path()), 0);

        // Pairing with a device that has the key brings everything back
        *keys.key.lock().unwrap() = None;
        let v = reopen(dir.path(), &keys);
        let adopted = v.adopt_root_key(&STANDARD.encode(key.unwrap())).unwrap();
        assert_eq!(adopted.servers, 1);
        assert_eq!(v.servers().unwrap().len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn the_backup_stands_in_for_a_credential_store_that_lost_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let keys = vault_with_one_server(dir.path());
        let key = *keys.key.lock().unwrap();

        *keys.key.lock().unwrap() = None;
        let v = reopen(dir.path(), &keys);
        v.init().unwrap();
        assert_eq!(v.servers().unwrap().len(), 1);
        // And the credential store has it again
        assert_eq!(*keys.key.lock().unwrap(), key);
    }

    #[cfg(windows)]
    #[test]
    fn a_wrong_key_in_the_credential_store_loses_to_the_one_that_opens_the_vault() {
        let dir = tempfile::tempdir().unwrap();
        let keys = vault_with_one_server(dir.path());
        let key = keys.key.lock().unwrap().unwrap();

        // What used to happen: the credential store ends up with a new random key
        let wrong = generate_root_key();
        *keys.key.lock().unwrap() = Some(wrong);
        let v = reopen(dir.path(), &keys);
        v.init().unwrap();
        assert_eq!(v.servers().unwrap().len(), 1);
        assert_eq!(*keys.key.lock().unwrap(), Some(key));
        assert_eq!(set_aside_files(dir.path()), 0);

        // The replaced key is kept, not thrown away
        let ring = KeyFile::beside(dir.path()).unwrap().load().unwrap().unwrap();
        assert_eq!(ring.current, Some(key));
        assert!(ring.retired.contains(&wrong));
    }

    #[test]
    fn a_first_start_makes_a_key_and_backs_it_up() {
        let dir = tempfile::tempdir().unwrap();
        let keys = std::sync::Arc::new(ScriptedKeys::default());
        let v = reopen(dir.path(), &keys);
        v.init().unwrap();
        let key = keys.key.lock().unwrap().expect("a key in the credential store");
        if let Some(file) = KeyFile::beside(dir.path()) {
            assert_eq!(file.load().unwrap().unwrap().current, Some(key));
        }
    }

    #[test]
    fn opens_a_vault_written_by_the_electron_build() {
        // vault.bin as vault.ts would write it: schema 2, JSON.stringify'd, sealed
        // under hkdf(rootKey, 'local-vault'). Built with Node using the same code path.
        let root = [1u8; 32];
        let json = r#"{"schema":2,"records":{"s1":{"updatedAt":10,"updatedBy":"aa","data":{"id":"s1","name":"prod","host":"h","port":22,"username":"u","authType":"password","password":"pw","createdAt":1,"updatedAt":10}}},"secrets":{"s1":{"passphrase":"pp"}},"sync":{"peers":{"deadbeef":{"lastSeq":3,"lastWrittenAt":9}},"target":{"serverId":"s1","remotePath":"~/.ownssh-sync"}}}"#;
        let dir = tempfile::tempdir().unwrap();
        let sealed = crypto::seal(
            &derive_key(&root, VAULT_KEY_INFO),
            json.as_bytes(),
            &ContainerMeta { device_id: "00112233445566778899aabbccddeeff".into(), seq: 4, written_at: 5 },
        )
        .unwrap();
        fs::write(dir.path().join(VAULT_FILE), sealed).unwrap();

        let keys = MemoryKeyStore::new();
        keys.save(&root).unwrap();
        let v = Vault::new(dir.path().to_path_buf(), Box::new(keys));
        v.init().unwrap();
        let servers = v.servers().unwrap();
        assert_eq!(servers[0].password.as_deref(), Some("pw"));
        assert_eq!(servers[0].passphrase.as_deref(), Some("pp"));
        let sync = v.sync_state().unwrap();
        assert_eq!(sync.peers["deadbeef"].last_seq, 3);
        assert_eq!(sync.target.unwrap().remote_path, "~/.ownssh-sync");
    }
}
