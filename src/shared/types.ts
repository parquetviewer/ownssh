export interface ServerConfig {
  id: string
  name: string
  host: string
  port: number
  username: string
  authType: 'password' | 'key'
  password?: string
  privateKeyPath?: string
  color?: string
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

export interface IpcChannels {
  // Servers
  'servers:list': () => ServerConfig[]
  'servers:save': (server: ServerConfig) => void
  'servers:delete': (id: string) => void

  // SSH Terminal
  'ssh:connect': (serverId: string, sessionId: string) => { success: boolean; error?: string }
  'ssh:disconnect': (sessionId: string) => void
  'ssh:input': (sessionId: string, data: string) => void
  'ssh:resize': (sessionId: string, cols: number, rows: number) => void

  // SFTP
  'sftp:list': (serverId: string, path: string) => SftpEntry[]
  'sftp:download': (serverId: string, remotePath: string, localPath: string) => void
  'sftp:upload': (serverId: string, localPath: string, remotePath: string) => void
  'sftp:mkdir': (serverId: string, path: string) => void
  'sftp:delete': (serverId: string, path: string) => void
  'sftp:rename': (serverId: string, oldPath: string, newPath: string) => void
}
