import { ServerConfig } from '../shared/types'
import { getVault, setVault, getIdentity } from './vault'
import { toServers, upsertRecord, tombstoneRecord } from './sync-model'

// CRUD over the vault. Every change is recorded with who made it and when, so
// the sync engine can merge two devices without asking anyone which is right.

export function getServers(): ServerConfig[] {
  const vault = getVault()
  return toServers(vault.records, vault.secrets)
}

export function saveServer(server: ServerConfig): void {
  const vault = getVault()
  const deviceId = getIdentity().deviceId

  const secrets = { ...vault.secrets }
  if (server.privateKeyPath || server.passphrase) {
    secrets[server.id] = {
      ...(server.privateKeyPath ? { privateKeyPath: server.privateKeyPath } : {}),
      ...(server.passphrase ? { passphrase: server.passphrase } : {}),
    }
  } else {
    delete secrets[server.id]
  }

  setVault({
    ...vault,
    records: upsertRecord(vault.records, server, deviceId),
    secrets,
  })
}

export function deleteServer(id: string): void {
  const vault = getVault()
  const secrets = { ...vault.secrets }
  delete secrets[id]

  setVault({
    ...vault,
    records: tombstoneRecord(vault.records, id, getIdentity().deviceId),
    secrets,
  })
}
