import { contextBridge, ipcRenderer } from 'electron'
import { ServerConfig, SftpEntry } from '../shared/types'

contextBridge.exposeInMainWorld('api', {
  // Servers
  listServers: (): Promise<ServerConfig[]> => ipcRenderer.invoke('servers:list'),
  saveServer: (s: ServerConfig): Promise<void> => ipcRenderer.invoke('servers:save', s),
  deleteServer: (id: string): Promise<void> => ipcRenderer.invoke('servers:delete', id),

  // SSH Terminal
  sshConnect: (server: ServerConfig, sessionId: string) =>
    ipcRenderer.invoke('ssh:connect', server, sessionId),
  sshConnectWithPassword: (server: ServerConfig, password: string, sessionId: string) =>
    ipcRenderer.invoke('ssh:connectWithPassword', server, password, sessionId),
  sshDisconnect: (sessionId: string) => ipcRenderer.invoke('ssh:disconnect', sessionId),
  sshInput: (sessionId: string, data: string) => ipcRenderer.send('ssh:input', sessionId, data),
  sshResize: (sessionId: string, cols: number, rows: number) =>
    ipcRenderer.send('ssh:resize', sessionId, cols, rows),
  onSshData: (cb: (sessionId: string, data: string) => void) => {
    ipcRenderer.on('ssh:data', (_e, sessionId, data) => cb(sessionId, data))
  },
  onSshClose: (cb: (sessionId: string) => void) => {
    ipcRenderer.on('ssh:close', (_e, sessionId) => cb(sessionId))
  },
  offSshListeners: () => {
    ipcRenderer.removeAllListeners('ssh:data')
    ipcRenderer.removeAllListeners('ssh:close')
  },

  // SFTP
  sftpHomeDir: (server: ServerConfig): Promise<string> =>
    ipcRenderer.invoke('sftp:homeDir', server),
  sftpStat: (server: ServerConfig, remotePath: string): Promise<boolean> =>
    ipcRenderer.invoke('sftp:stat', server, remotePath),
  sftpList: (server: ServerConfig, remotePath: string): Promise<SftpEntry[]> =>
    ipcRenderer.invoke('sftp:list', server, remotePath),
  sftpDownload: (server: ServerConfig, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:download', server, remotePath),
  sftpUpload: (server: ServerConfig, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:upload', server, remotePath),
  sftpMkdir: (server: ServerConfig, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:mkdir', server, remotePath),
  sftpDelete: (server: ServerConfig, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:delete', server, remotePath),
  sftpRename: (server: ServerConfig, oldPath: string, newPath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:rename', server, oldPath, newPath),

  // File open/watch/upload
  fileOpen: (server: ServerConfig, remotePath: string): Promise<{ localPath: string }> =>
    ipcRenderer.invoke('file:open', server, remotePath),
  fileUploadAtomic: (server: ServerConfig, localPath: string, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('file:uploadAtomic', server, localPath, remotePath),
  fileStopWatch: (localPath: string): Promise<void> =>
    ipcRenderer.invoke('file:stopWatch', localPath),
  onFileChanged: (cb: (localPath: string, remotePath: string, server: ServerConfig) => void) => {
    ipcRenderer.on('file:changed', (_e, localPath, remotePath, server) => cb(localPath, remotePath, server))
  },
  offFileChanged: () => ipcRenderer.removeAllListeners('file:changed'),

  // Drag SFTP → OS
  sftpStartDrag: (server: ServerConfig, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:startDrag', server, remotePath),

  // Upload with progress
  sftpUploadWithProgress: (server: ServerConfig, localPath: string, remotePath: string, uploadId: string): Promise<void> =>
    ipcRenderer.invoke('sftp:uploadWithProgress', server, localPath, remotePath, uploadId),
  onUploadProgress: (cb: (uploadId: string, pct: number, transferred: number, total: number) => void) => {
    ipcRenderer.on('sftp:uploadProgress', (_e, uploadId, pct, transferred, total) => cb(uploadId, pct, transferred, total))
  },
  offUploadProgress: () => ipcRenderer.removeAllListeners('sftp:uploadProgress'),
})
