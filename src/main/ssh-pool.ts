import crypto from 'crypto'
import { Client, SFTPWrapper } from 'ssh2'
import { ServerConfig } from '../shared/types'
import { connect } from './ssh-config'

// Pooled SFTP connections: one SSH connection per (host, port, user, credentials),
// reused across operations and closed after a period of inactivity. Terminal
// sessions are NOT pooled — they own their connection (see ssh-manager).

const IDLE_MS = 30_000

interface Entry {
  key: string
  client: Client
  sftp: SFTPWrapper
  refs: number
  dead: boolean
  idleTimer?: NodeJS.Timeout
}

interface Slot {
  promise: Promise<Entry>
}

const pool = new Map<string, Slot>()

function poolKey(server: ServerConfig): string {
  const secret = server.authType === 'password'
    ? server.password ?? ''
    : `${server.privateKeyPath ?? ''}:${server.passphrase ?? ''}`
  // Credentials only participate as a hash so that changing them yields a new
  // connection instead of silently reusing one authenticated with the old ones.
  const fingerprint = crypto.createHash('sha256').update(secret).digest('hex').slice(0, 16)
  return [server.host, server.port, server.username, server.authType, fingerprint].join('|')
}

function openSftp(client: Client): Promise<SFTPWrapper> {
  return new Promise((resolve, reject) => {
    client.sftp((err, sftp) => (err ? reject(err) : resolve(sftp)))
  })
}

function createSlot(server: ServerConfig, key: string): Slot {
  const slot: Slot = {
    promise: (async () => {
      const { client } = await connect(server)
      let sftp: SFTPWrapper
      try {
        sftp = await openSftp(client)
      } catch (err) {
        client.end()
        throw err
      }

      const entry: Entry = { key, client, sftp, refs: 0, dead: false }
      const kill = () => {
        entry.dead = true
        if (entry.idleTimer) clearTimeout(entry.idleTimer)
        if (pool.get(key) === slot) pool.delete(key)
      }
      client.on('error', kill)
      client.on('close', kill)
      client.on('end', kill)
      sftp.on('error', kill)
      sftp.on('close', kill)

      return entry
    })(),
  }
  return slot
}

async function acquire(server: ServerConfig, allowRetry = true): Promise<Entry> {
  const key = poolKey(server)
  let slot = pool.get(key)
  if (!slot) {
    slot = createSlot(server, key)
    pool.set(key, slot)
  }

  let entry: Entry
  try {
    entry = await slot.promise
  } catch (err) {
    if (pool.get(key) === slot) pool.delete(key)
    throw err
  }

  if (entry.dead) {
    if (pool.get(key) === slot) pool.delete(key)
    if (!allowRetry) throw new Error('SFTP connection is not available')
    return acquire(server, false)
  }

  entry.refs++
  if (entry.idleTimer) {
    clearTimeout(entry.idleTimer)
    entry.idleTimer = undefined
  }
  return entry
}

function destroy(entry: Entry): void {
  entry.dead = true
  if (entry.idleTimer) clearTimeout(entry.idleTimer)
  if (pool.get(entry.key)) pool.delete(entry.key)
  try { entry.client.end() } catch { /* already gone */ }
}

function release(entry: Entry): void {
  entry.refs = Math.max(0, entry.refs - 1)
  if (entry.refs > 0 || entry.dead) return
  entry.idleTimer = setTimeout(() => destroy(entry), IDLE_MS)
  entry.idleTimer.unref?.()
}

function looksLikeDroppedConnection(entry: Entry, err: unknown): boolean {
  if (entry.dead) return true
  const msg = err instanceof Error ? err.message : String(err)
  return /ECONNRESET|EPIPE|ETIMEDOUT|not connected|no response from server|socket hang up|channel open failure|closed/i.test(msg)
}

/**
 * Runs `fn` with a pooled SFTP handle. A pooled connection that the server has
 * silently dropped is evicted and the operation retried once on a fresh one.
 */
export async function withSftp<T>(
  server: ServerConfig,
  fn: (sftp: SFTPWrapper) => Promise<T>,
  allowRetry = true
): Promise<T> {
  const entry = await acquire(server)
  try {
    return await fn(entry.sftp)
  } catch (err) {
    if (allowRetry && looksLikeDroppedConnection(entry, err)) {
      destroy(entry)
      return withSftp(server, fn, false)
    }
    throw err
  } finally {
    release(entry)
  }
}

export function closeAllConnections(): void {
  for (const slot of [...pool.values()]) {
    slot.promise.then(destroy, () => { /* never connected */ })
  }
  pool.clear()
}
