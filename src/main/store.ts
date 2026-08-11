import { ServerConfig } from '../shared/types'
import { getVault, setVault } from './vault'

// Thin CRUD over the encrypted vault — see vault.ts for how it is stored.

export function getServers(): ServerConfig[] {
  return getVault().servers
}

export function saveServer(server: ServerConfig): void {
  const vault = getVault()
  const servers = [...vault.servers]
  const idx = servers.findIndex(s => s.id === server.id)
  if (idx >= 0) {
    servers[idx] = server
  } else {
    servers.push(server)
  }
  setVault({ ...vault, servers })
}

export function deleteServer(id: string): void {
  const vault = getVault()
  setVault({ ...vault, servers: vault.servers.filter(s => s.id !== id) })
}
