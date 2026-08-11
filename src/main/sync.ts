import { SFTPWrapper } from 'ssh2'
import { ServerConfig } from '../shared/types'
import { getVault, setVault, getIdentity, syncKey, PeerState } from './vault'
import { seal, open, readMeta } from './vault-crypto'
import { Records, mergeRecords, gcTombstones } from './sync-model'
import { withSftp } from './ssh-pool'

// Exchanges server lists between devices through a directory on a server the
// user already owns.
//
// Each device writes exactly one file — its own merged view — and reads the
// others. Single writer per file means no locking and no write conflicts, and
// because merging is commutative the order of arrival does not matter. The
// files are the same sealed container as the local vault, so the host stores
// ciphertext it cannot read and cannot forge; the cleartext header lets a peer
// spot a rolled-back copy before decrypting anything.

const FILE_SUFFIX = '.ovault'
const PAYLOAD_SCHEMA = 1

export interface SyncResult {
  pulled: number
  pushed: boolean
  peers: number
  rejected: string[]
  servers: number
}

interface Payload {
  schema: number
  records: Records
}

let running: Promise<SyncResult> | null = null

// --- SFTP helpers (all inside one pooled connection) ---

function realpath(sftp: SFTPWrapper, remote: string): Promise<string> {
  return new Promise((resolve, reject) => {
    sftp.realpath(remote, (err, resolved) => (err ? reject(err) : resolve(resolved)))
  })
}

function readdirSafe(sftp: SFTPWrapper, dir: string): Promise<string[]> {
  return new Promise(resolve => {
    sftp.readdir(dir, (err, list) => resolve(err ? [] : list.map(entry => entry.filename)))
  })
}

function readFile(sftp: SFTPWrapper, file: string): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    sftp.readFile(file, (err, data) => (err ? reject(err) : resolve(data as Buffer)))
  })
}

function writeFile(sftp: SFTPWrapper, file: string, data: Buffer): Promise<void> {
  return new Promise((resolve, reject) => {
    sftp.writeFile(file, data, err => (err ? reject(err) : resolve()))
  })
}

function rename(sftp: SFTPWrapper, from: string, to: string): Promise<void> {
  return new Promise((resolve, reject) => {
    sftp.ext_openssh_rename(from, to, err => {
      if (!err) return resolve()
      sftp.rename(from, to, err2 => {
        if (!err2) return resolve()
        sftp.unlink(to, () => sftp.rename(from, to, err3 => (err3 ? reject(err3) : resolve())))
      })
    })
  })
}

/** mkdir -p, tolerating directories that already exist. */
async function ensureDir(sftp: SFTPWrapper, dir: string): Promise<void> {
  const parts = dir.split('/').filter(Boolean)
  let current = dir.startsWith('/') ? '' : '.'
  for (const part of parts) {
    current = current === '' ? `/${part}` : `${current}/${part}`
    const exists = await new Promise<boolean>(resolve => {
      sftp.stat(current, (err, stats) => resolve(!err && stats.isDirectory()))
    })
    if (exists) continue
    await new Promise<void>((resolve, reject) => {
      sftp.mkdir(current, err => (err ? reject(err) : resolve()))
    })
  }
}

async function resolveRemoteDir(sftp: SFTPWrapper, remotePath: string): Promise<string> {
  const trimmed = remotePath.trim().replace(/\/+$/, '') || '.'
  if (!trimmed.startsWith('~')) return trimmed
  const home = await realpath(sftp, '.')
  return trimmed === '~' ? home : `${home}/${trimmed.slice(2)}`
}

// --- The cycle ---

export function syncNow(): Promise<SyncResult> {
  // One cycle at a time: two of them would race to write the same file
  if (running) return running
  running = runSync().finally(() => { running = null })
  return running
}

export function isSyncConfigured(): boolean {
  return !!getVault().sync.target
}

async function runSync(): Promise<SyncResult> {
  const vault = getVault()
  const target = vault.sync.target
  if (!target) throw new Error('Sync target is not set')

  const server = findServer(target.serverId)
  if (!server) throw new Error('The server chosen for sync is no longer in the list')

  const identity = getIdentity()
  const key = syncKey()
  const ownFile = `${identity.deviceId}${FILE_SUFFIX}`

  const result: SyncResult = { pulled: 0, pushed: false, peers: 0, rejected: [], servers: 0 }
  const peers: Record<string, PeerState> = { ...vault.sync.peers }
  const incoming: Records[] = []

  await withSftp(server, async sftp => {
    const dir = await resolveRemoteDir(sftp, target.remotePath)
    await ensureDir(sftp, dir)

    for (const name of await readdirSafe(sftp, dir)) {
      if (!name.endsWith(FILE_SUFFIX) || name === ownFile) continue

      try {
        const container = await readFile(sftp, `${dir}/${name}`)
        const meta = readMeta(container)
        const seen = peers[meta.deviceId]

        // A lower counter than we already accepted means the host handed us an
        // older copy — resurrected servers, undone password changes.
        if (seen && meta.seq < seen.lastSeq) {
          result.rejected.push(`${name}: seq ${meta.seq} < ${seen.lastSeq}`)
          continue
        }

        const payload = JSON.parse(open(key, container).plaintext.toString('utf8')) as Payload
        if (payload.schema !== PAYLOAD_SCHEMA) {
          result.rejected.push(`${name}: unsupported payload schema ${payload.schema}`)
          continue
        }

        incoming.push(payload.records)
        peers[meta.deviceId] = { lastSeq: meta.seq, lastWrittenAt: meta.writtenAt }
        result.peers++
      } catch (err) {
        result.rejected.push(`${name}: ${err instanceof Error ? err.message : String(err)}`)
      }
    }

    const before = JSON.stringify(vault.records)
    const merged = gcTombstones(mergeRecords(vault.records, ...incoming))
    const changedLocally = JSON.stringify(merged) !== before
    result.pulled = countDifferences(vault.records, merged)
    result.servers = Object.values(merged).filter(r => !r.deleted).length

    // Publish the merged view: any single file is then a complete snapshot,
    // so losing one device's file costs nothing.
    const payload: Payload = { schema: PAYLOAD_SCHEMA, records: merged }
    const container = seal(key, Buffer.from(JSON.stringify(payload), 'utf8'), {
      deviceId: identity.deviceId,
      seq: identity.seq,
      writtenAt: Date.now(),
    })

    const tmp = `${dir}/${ownFile}.tmp`
    await writeFile(sftp, tmp, container)
    await rename(sftp, tmp, `${dir}/${ownFile}`)
    result.pushed = true

    const current = getVault()
    setVault({
      ...current,
      records: changedLocally ? merged : current.records,
      sync: { ...current.sync, peers, lastSyncAt: Date.now(), lastError: undefined },
    })
  })

  return result
}

function countDifferences(before: Records, after: Records): number {
  let changed = 0
  for (const [id, record] of Object.entries(after)) {
    const previous = before[id]
    if (!previous || previous.updatedAt !== record.updatedAt || previous.updatedBy !== record.updatedBy) changed++
  }
  return changed
}

function findServer(id: string): ServerConfig | undefined {
  const vault = getVault()
  const record = vault.records[id]
  if (!record || record.deleted || !record.data) return undefined
  return { ...record.data, ...(vault.secrets[id] ?? {}) }
}
