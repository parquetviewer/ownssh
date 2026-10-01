import { app, safeStorage } from 'electron'
import fs from 'fs'
import os from 'os'
import path from 'path'
import ElectronStore from 'electron-store'
import { ServerConfig } from '../shared/types'
import { generateRootKey, generateDeviceId, deriveKey, seal, open } from './vault-crypto'
import { Records, LocalSecrets, recordsFromServers, secretsFromServers } from './sync-model'
import { writeFileDurable } from './durable-file'

// Encrypted storage for everything secret the app keeps: server credentials
// today, sync state later.
//
// The root key is generated once and kept wrapped by the OS (DPAPI on Windows,
// Keychain on macOS) — it never sits on disk in the clear and is not derivable
// from the source, which is what the old electron-store setup did wrong. Phase 2
// copies this same key to the second device, which is why it lives here rather
// than being a per-file secret.

const VAULT_FILE = 'vault.bin'
/** The vault as it was before the last write — read when vault.bin cannot be. */
const VAULT_BACKUP_FILE = 'vault.bin.bak'
const ROOT_KEY_FILE = 'root-key.bin'
const DEVICE_FILE = 'device.json'
const LEGACY_ENCRYPTION_KEY = 'ownssh-secret-key-v1'
const VAULT_KEY_INFO = 'local-vault'

export interface DeviceIdentity {
  deviceId: string
  name: string
  createdAt: number
  /** Incremented on every vault write; phase 3 uses it to reject rollbacks. */
  seq: number
}

export interface SyncTarget {
  /** Id of a saved server whose SFTP holds the exchanged files. */
  serverId: string
  remotePath: string
}

export interface PeerState {
  lastSeq: number
  lastWrittenAt: number
}

export interface SyncState {
  target?: SyncTarget
  /** Highest seq seen per peer device — an older file is a rollback. */
  peers: Record<string, PeerState>
  lastSyncAt?: number
  lastError?: string
}

export interface VaultData {
  schema: 2
  records: Records
  /** Per-machine key paths and passphrases; never leave this device. */
  secrets: Record<string, LocalSecrets>
  sync: SyncState
}

/** Shape written before sync existed. */
interface VaultDataV1 {
  schema: 1
  servers: ServerConfig[]
}

const EMPTY: VaultData = { schema: 2, records: {}, secrets: {}, sync: { peers: {} } }

function upgrade(data: VaultData | VaultDataV1, deviceId: string): VaultData {
  if (data.schema === 2) {
    return { ...EMPTY, ...data, sync: { ...data.sync, peers: data.sync?.peers ?? {} } }
  }
  return {
    schema: 2,
    records: recordsFromServers(data.servers ?? [], deviceId),
    secrets: secretsFromServers(data.servers ?? []),
    sync: { peers: {} },
  }
}

let rootKey: Buffer | null = null
let identity: DeviceIdentity | null = null
let cache: VaultData | null = null
/** Set when a file on disk could not be decrypted; it is kept, never overwritten. */
let unreadableVault = false

function userFile(name: string): string {
  return path.join(app.getPath('userData'), name)
}

/** Moves a file we cannot read aside instead of destroying it. */
function setAside(file: string, reason: string): void {
  const kept = `${file}.unreadable-${Date.now()}`
  try {
    fs.renameSync(file, kept)
    console.error(`[vault] ${reason} — kept as ${path.basename(kept)}`)
  } catch (err) {
    console.error(`[vault] ${reason}, and it could not be set aside`, err)
  }
}

// --- Root key ---

function loadRootKey(): Buffer {
  if (rootKey) return rootKey

  const file = userFile(ROOT_KEY_FILE)
  if (!safeStorage.isEncryptionAvailable()) {
    throw new Error(
      'OS-backed encryption is unavailable, refusing to store credentials unprotected'
    )
  }

  if (fs.existsSync(file)) {
    try {
      const key = Buffer.from(safeStorage.decryptString(fs.readFileSync(file)), 'base64')
      if (key.length !== 32) throw new Error('stored root key is malformed')
      rootKey = key
      return rootKey
    } catch (err) {
      // The OS could not give the key back — an unclean first shutdown can lose
      // the os_crypt key, and a restored profile can carry another user's blob.
      // Start over rather than leaving the app unusable: the vault is preserved
      // untouched, and the user can re-pair from the other device.
      console.error('[vault] root key could not be decrypted', err)
      setAside(file, 'root key is undecryptable')
      unreadableVault = true
    }
  }

  const key = generateRootKey()
  writeFileDurable(file, safeStorage.encryptString(key.toString('base64')))
  rootKey = key
  return rootKey
}

// --- Device identity (not secret) ---

export function getIdentity(): DeviceIdentity {
  if (identity) return identity

  const file = userFile(DEVICE_FILE)
  try {
    identity = JSON.parse(fs.readFileSync(file, 'utf8')) as DeviceIdentity
    if (!identity.deviceId) throw new Error('missing deviceId')
  } catch {
    identity = {
      deviceId: generateDeviceId(),
      name: os.hostname() || 'this device',
      createdAt: Date.now(),
      seq: 0,
    }
    writeFileDurable(file, JSON.stringify(identity, null, 2))
  }

  return identity
}

function saveIdentity(next: DeviceIdentity): void {
  identity = next
  writeFileDurable(userFile(DEVICE_FILE), JSON.stringify(next, null, 2))
}

// --- Vault ---

function decryptVaultFile(file = userFile(VAULT_FILE)): VaultData | null {
  if (!fs.existsSync(file)) return null
  const key = deriveKey(loadRootKey(), VAULT_KEY_INFO)
  const { plaintext } = open(key, fs.readFileSync(file))
  const parsed = JSON.parse(plaintext.toString('utf8')) as VaultData | VaultDataV1
  return upgrade(parsed, getIdentity().deviceId)
}

/**
 * Never throws: an unreadable vault must not stop the app from starting.
 * Falls back to the copy kept from the write before, so one damaged write —
 * a crash before the disk caught up — costs at most the last change.
 */
function tryDecryptVaultFile(): VaultData | null {
  try {
    const data = decryptVaultFile()
    if (data) return data
  } catch (err) {
    console.error('[vault] vault file could not be decrypted', err)
    unreadableVault = true
  }

  try {
    const data = decryptVaultFile(userFile(VAULT_BACKUP_FILE))
    if (data) {
      console.warn('[vault] vault.bin unusable, loaded the backup copy instead')
      return data
    }
  } catch (err) {
    console.error('[vault] backup copy could not be decrypted either', err)
  }
  return null
}

export function getVault(): VaultData {
  if (cache) return cache

  const onDisk = tryDecryptVaultFile()
  if (onDisk) {
    cache = onDisk
    return cache
  }

  cache = unreadableVault ? EMPTY : migrateLegacyStore()
  return cache
}

export function setVault(data: VaultData): void {
  const id = getIdentity()
  const next = { ...id, seq: id.seq + 1 }

  const file = userFile(VAULT_FILE)
  if (unreadableVault) {
    // Do not overwrite ciphertext we failed to open — the key may come back.
    // Nor does it become the backup: that one has to be a copy that opens.
    if (fs.existsSync(file)) setAside(file, 'vault was not readable')
    unreadableVault = false
  } else if (fs.existsSync(file)) {
    // Opened fine or written by us — keep it as the fallback for this write
    writeFileDurable(userFile(VAULT_BACKUP_FILE), fs.readFileSync(file))
  }

  const key = deriveKey(loadRootKey(), VAULT_KEY_INFO)
  const container = seal(key, Buffer.from(JSON.stringify(data), 'utf8'), {
    deviceId: next.deviceId,
    seq: next.seq,
    writtenAt: Date.now(),
  })

  writeFileDurable(file, container)
  saveIdentity(next)
  cache = data
}

/**
 * One-time move out of electron-store, whose encryption key was a constant in
 * the source. The legacy file is only removed once the vault has been read back
 * from disk and matches.
 */
function migrateLegacyStore(): VaultData {
  let legacy: ElectronStore<{ servers: ServerConfig[] }>
  try {
    legacy = new ElectronStore<{ servers: ServerConfig[] }>({
      defaults: { servers: [] },
      encryptionKey: LEGACY_ENCRYPTION_KEY,
    })
  } catch (err) {
    console.error('[vault] legacy store could not be opened, starting empty', err)
    return EMPTY
  }

  if (!fs.existsSync(legacy.path)) return EMPTY

  const servers = legacy.get('servers') ?? []
  const data = upgrade({ schema: 1, servers }, getIdentity().deviceId)

  try {
    setVault(data)
    const verify = decryptVaultFile()
    if (!verify || Object.keys(verify.records).length !== servers.length) {
      throw new Error('vault read-back does not match the migrated data')
    }
    fs.unlinkSync(legacy.path)
    console.log(`[vault] migrated ${servers.length} server(s) out of electron-store`)
  } catch (err) {
    // Keep the legacy file: better a duplicate than losing the only copy
    console.error('[vault] migration failed, legacy store left in place', err)
  }

  return data
}

// --- Pairing (phase 2) ---

export function exportRootKey(): string {
  return loadRootKey().toString('base64')
}

/**
 * Takes over the root key of another device. The local vault is decrypted with
 * the old key first and written back under the new one — otherwise everything
 * already stored on this device would become unreadable.
 */
export function adoptRootKey(base64Key: string): { servers: number; replacedKey: boolean } {
  const incoming = Buffer.from(base64Key, 'base64')
  if (incoming.length !== 32) throw new Error('Root key must be 32 bytes')

  const current = loadRootKey()
  if (current.equals(incoming)) {
    return { servers: Object.keys(getVault().records).length, replacedKey: false }
  }

  // Read while the old key still applies; an unreadable vault must not block
  // adoption — recovering by re-pairing is exactly what this path is for
  let existing: VaultData
  try {
    existing = getVault()
  } catch (err) {
    console.error('[vault] existing data unreadable, adopting into an empty vault', err)
    existing = EMPTY
  }

  if (!safeStorage.isEncryptionAvailable()) {
    throw new Error('OS-backed encryption is unavailable, refusing to store the key unprotected')
  }
  writeFileDurable(userFile(ROOT_KEY_FILE), safeStorage.encryptString(incoming.toString('base64')))
  rootKey = incoming

  setVault(existing) // re-seal under the adopted key
  return { servers: Object.keys(existing.records).length, replacedKey: true }
}

// --- Sync state (phase 3) ---

/** Key for the files exchanged with other devices — a different purpose than the local vault. */
export function syncKey(): Buffer {
  return deriveKey(loadRootKey(), 'sync-file')
}

export function getSyncState(): SyncState {
  return getVault().sync
}

export function updateSyncState(patch: Partial<SyncState>): void {
  const vault = getVault()
  setVault({ ...vault, sync: { ...vault.sync, ...patch } })
}

/** Opens the vault early so failures surface at startup, not on first save. */
export function initVault(): void {
  getIdentity()
  loadRootKey()
  getVault()
}
