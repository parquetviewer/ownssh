import ElectronStore from 'electron-store'
import { ServerConfig } from '../shared/types'

interface StoreSchema {
  servers: ServerConfig[]
}

const store = new ElectronStore<StoreSchema>({
  defaults: { servers: [] },
  encryptionKey: 'ownssh-secret-key-v1',
})

export function getServers(): ServerConfig[] {
  return store.get('servers')
}

export function saveServer(server: ServerConfig): void {
  const servers = getServers()
  const idx = servers.findIndex(s => s.id === server.id)
  if (idx >= 0) {
    servers[idx] = server
  } else {
    servers.push(server)
  }
  store.set('servers', servers)
}

export function deleteServer(id: string): void {
  const servers = getServers().filter(s => s.id !== id)
  store.set('servers', servers)
}
