import { ServerConfig } from '../shared/types'

// How two devices agree on one list of servers without a coordinator.
//
// Every server is a record carrying who touched it last and when; merging two
// sets keeps the newer record for each id, deletion being an ordinary record
// with `deleted`. That makes the merge commutative and idempotent — the order
// files arrive in does not matter and re-syncing changes nothing.
//
// Pure module: no electron, no fs, no network.

/** Everything about a server that is the same on every device. */
export type SyncedServer = Omit<ServerConfig, 'privateKeyPath' | 'passphrase'>

/** Fields that mean different things per machine and never travel. */
export interface LocalSecrets {
  privateKeyPath?: string
  passphrase?: string
}

export interface ServerRecord {
  updatedAt: number
  /** Device id, breaks ties so both sides pick the same winner. */
  updatedBy: string
  deleted?: boolean
  data?: SyncedServer
}

export type Records = Record<string, ServerRecord>

export const TOMBSTONE_TTL_MS = 90 * 24 * 60 * 60 * 1000

function isNewer(a: ServerRecord, b: ServerRecord): boolean {
  if (a.updatedAt !== b.updatedAt) return a.updatedAt > b.updatedAt
  return a.updatedBy > b.updatedBy
}

/** Clock that never goes backwards relative to what we have already seen. */
export function nextTimestamp(records: Records, now = Date.now()): number {
  let max = 0
  for (const record of Object.values(records)) {
    if (record.updatedAt > max) max = record.updatedAt
  }
  return Math.max(now, max + 1)
}

export function mergeRecords(...sets: Records[]): Records {
  const merged: Records = {}
  for (const set of sets) {
    for (const [id, record] of Object.entries(set)) {
      const current = merged[id]
      if (!current || isNewer(record, current)) merged[id] = record
    }
  }
  return merged
}

export function upsertRecord(records: Records, server: ServerConfig, deviceId: string, now = Date.now()): Records {
  const { privateKeyPath: _p, passphrase: _s, ...synced } = server
  return {
    ...records,
    [server.id]: {
      updatedAt: nextTimestamp(records, now),
      updatedBy: deviceId,
      data: synced,
    },
  }
}

export function tombstoneRecord(records: Records, id: string, deviceId: string, now = Date.now()): Records {
  return {
    ...records,
    [id]: {
      updatedAt: nextTimestamp(records, now),
      updatedBy: deviceId,
      deleted: true,
    },
  }
}

/** Drops tombstones nobody needs any more; live records are never touched. */
export function gcTombstones(records: Records, now = Date.now(), ttl = TOMBSTONE_TTL_MS): Records {
  const kept: Records = {}
  for (const [id, record] of Object.entries(records)) {
    if (record.deleted && now - record.updatedAt > ttl) continue
    kept[id] = record
  }
  return kept
}

/** The list the app works with: live records plus this device's own secrets. */
export function toServers(records: Records, secrets: Record<string, LocalSecrets>): ServerConfig[] {
  return Object.values(records)
    .filter((record): record is ServerRecord & { data: SyncedServer } => !record.deleted && !!record.data)
    .map(record => ({ ...record.data, ...(secrets[record.data.id] ?? {}) }))
    .sort((a, b) => a.createdAt - b.createdAt)
}

export function recordsFromServers(servers: ServerConfig[], deviceId: string, now = Date.now()): Records {
  const records: Records = {}
  for (const server of servers) {
    const { privateKeyPath: _p, passphrase: _s, ...synced } = server
    records[server.id] = { updatedAt: server.updatedAt || now, updatedBy: deviceId, data: synced }
  }
  return records
}

export function secretsFromServers(servers: ServerConfig[]): Record<string, LocalSecrets> {
  const secrets: Record<string, LocalSecrets> = {}
  for (const server of servers) {
    if (server.privateKeyPath || server.passphrase) {
      secrets[server.id] = {
        ...(server.privateKeyPath ? { privateKeyPath: server.privateKeyPath } : {}),
        ...(server.passphrase ? { passphrase: server.passphrase } : {}),
      }
    }
  }
  return secrets
}
