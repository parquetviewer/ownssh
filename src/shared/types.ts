/**
 * Directory names that never travel in either direction, at any depth of a
 * transfer. Everything here is rebuilt by a command at the destination: it
 * costs minutes on the wire — node_modules alone is tens of thousands of
 * files — and wherever it lands it is worse than useless, holding binaries
 * and bytecode built for another machine, OS or interpreter.
 *
 * Only names that mean nothing else. `build`, `dist`, `target`, `env` or
 * `.cache` can just as well be somebody's real data, so they still move.
 */
export const NEVER_TRANSFERRED_DIRS: ReadonlySet<string> = new Set([
  // JavaScript: `npm install` / `yarn` / `pnpm install`
  'node_modules',
  'bower_components',
  // Framework build caches, rebuilt on the next dev or build run
  '.next',
  '.nuxt',
  '.svelte-kit',
  '.turbo',
  '.parcel-cache',
  // Python: `python -m venv` + `pip install -r requirements.txt`
  'venv',
  '.venv',
  '__pycache__',
  '.pytest_cache',
  '.mypy_cache',
  '.ruff_cache',
  '.tox',
  '.nox',
  '.ipynb_checkpoints',
])

/** Shown when a transfer leaves some of these behind. */
export function neverTransferredNote(names: string[]): string {
  const list = names.join(', ')
  return `${list} ${names.length === 1 ? 'is' : 'are'} not transferred — `
    + 'rebuild it where it is needed (npm install, pip install -r requirements.txt …)'
}

export interface ServerConfig {
  id: string
  name: string
  host: string
  port: number
  username: string
  authType: 'password' | 'key'
  password?: string
  privateKeyPath?: string
  /** Passphrase for an encrypted private key. */
  passphrase?: string
  /** Directory both the shell and the SFTP panel start in. Empty = server default. */
  initialPath?: string
  color?: string
  /** Glyph id from ServerIcon; falls back to one derived from the server id. */
  icon?: string
  group?: string
  createdAt: number
  updatedAt: number
}

export interface SftpEntry {
  filename: string
  longname: string
  attrs: {
    mode: number
    size: number
    atime: number
    mtime: number
  }
  isDirectory: boolean
}

export interface TerminalSize {
  cols: number
  rows: number
}

export interface SshConnectResult {
  success: boolean
  error?: string
  /** Credentials were rejected — the UI offers a password retry. */
  authError?: boolean
  /** The host key was rejected or unverified — retrying with a password will not help. */
  hostKeyError?: boolean
  /** Local proxy the connection went through ("127.0.0.1:2081"), or null for direct. */
  proxy?: string | null
}

/** Sent to the renderer when a host key needs the user's decision. */
export interface HostKeyRequest {
  promptId: string
  host: string
  port: number
  fingerprint: string
  /** True when a different key was already trusted for this host. */
  changed: boolean
  knownFingerprint?: string
}

export interface DeviceInfo {
  deviceId: string
  name: string
  createdAt: number
  /** Vault writes made by this device — monotonic. */
  seq: number
}

export interface SyncStatus {
  target?: { serverId: string; remotePath: string }
  peers: Record<string, { lastSeq: number; lastWrittenAt: number }>
  lastSyncAt?: number
  lastError?: string
  /** Peers plus this device. */
  deviceCount: number
}

export interface SyncResult {
  /** Records that changed on this device as a result of the merge. */
  pulled: number
  pushed: boolean
  peers: number
  rejected: string[]
  servers: number
}

export interface KnownHostEntry {
  id: string
  fingerprint: string
  addedAt: number
}

/** An entry a transfer acts on. `isDirectory` comes from the listing, so the
 *  main process does not have to stat it again just to pick a dialog. */
export interface TransferTarget {
  path: string
  isDirectory: boolean
}

/** What to do about a name that is already at the destination. */
export type ConflictPolicy = 'replace' | 'keep-both' | 'skip'

export interface TransferResult {
  saved: number
  skipped: number
}

/** A drag target carries what the listing showed, so whether a staged copy is
 *  still current can be answered without asking the server. */
export interface DragTarget extends TransferTarget {
  size: number
  mtime: number
}
