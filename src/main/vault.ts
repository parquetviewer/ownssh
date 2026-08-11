import { app, safeStorage } from 'electron'
import fs from 'fs'
import os from 'os'
import path from 'path'
import ElectronStore from 'electron-store'
import { ServerConfig } from '../shared/types'
import { generateRootKey, generateDeviceId, deriveKey, seal, open } from './vault-crypto'

// Encrypted storage for everything secret the app keeps: server credentials
// today, sync state later.
//
// The root key is generated once and kept wrapped by the OS (DPAPI on Windows,
// Keychain on macOS) — it never sits on disk in the clear and is not derivable
// from the source, which is what the old electron-store setup did wrong. Phase 2
// copies this same key to the second device, which is why it lives here rather
// than being a per-file secret.

const VAULT_FILE = 'vault.bin'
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

export interface VaultData {
  schema: 1
  servers: ServerConfig[]
}

const EMPTY: VaultData = { schema: 1, servers: [] }

let rootKey: Buffer | null = null
let identity: DeviceIdentity | null = null
let cache: VaultData | null = null

function userFile(name: string): string {
  return path.join(app.getPath('userData'), name)
}

function writeFileAtomic(file: string, data: Buffer | string): void {
  const tmp = file + '.tmp'
  fs.writeFileSync(tmp, data)
  fs.renameSync(tmp, file)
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
    const key = Buffer.from(safeStorage.decryptString(fs.readFileSync(file)), 'base64')
    if (key.length !== 32) throw new Error('Stored root key is malformed')
    rootKey = key
  } else {
    const key = generateRootKey()
    writeFileAtomic(file, safeStorage.encryptString(key.toString('base64')))
    rootKey = key
  }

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
    writeFileAtomic(file, JSON.stringify(identity, null, 2))
  }

  return identity
}

function saveIdentity(next: DeviceIdentity): void {
  identity = next
  writeFileAtomic(userFile(DEVICE_FILE), JSON.stringify(next, null, 2))
}

// --- Vault ---

function decryptVaultFile(): VaultData | null {
  const file = userFile(VAULT_FILE)
  if (!fs.existsSync(file)) return null
  const key = deriveKey(loadRootKey(), VAULT_KEY_INFO)
  const { plaintext } = open(key, fs.readFileSync(file))
  return JSON.parse(plaintext.toString('utf8')) as VaultData
}

export function getVault(): VaultData {
  if (cache) return cache

  const onDisk = decryptVaultFile()
  if (onDisk) {
    cache = onDisk
    return cache
  }

  cache = migrateLegacyStore()
  return cache
}

export function setVault(data: VaultData): void {
  const id = getIdentity()
  const next = { ...id, seq: id.seq + 1 }

  const key = deriveKey(loadRootKey(), VAULT_KEY_INFO)
  const container = seal(key, Buffer.from(JSON.stringify(data), 'utf8'), {
    deviceId: next.deviceId,
    seq: next.seq,
    writtenAt: Date.now(),
  })

  writeFileAtomic(userFile(VAULT_FILE), container)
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
  const data: VaultData = { schema: 1, servers }

  try {
    setVault(data)
    const verify = decryptVaultFile()
    if (!verify || verify.servers.length !== servers.length) {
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

/** Opens the vault early so failures surface at startup, not on first save. */
export function initVault(): void {
  getIdentity()
  loadRootKey()
  getVault()
}
