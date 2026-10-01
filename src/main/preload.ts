import { contextBridge, ipcRenderer } from 'electron'
import {
  ServerConfig, SftpEntry, SshConnectResult, HostKeyRequest, KnownHostEntry,
  TerminalSize, DeviceInfo, SyncStatus, SyncResult,
  TransferTarget, TransferResult, ConflictPolicy, DragTarget,
} from '../shared/types'

/**
 * Subscribes to a main→renderer channel and returns an unsubscribe function.
 * Never use removeAllListeners here: several panes listen on the same channel
 * and would take each other's listeners down.
 */
function subscribe<A extends unknown[]>(channel: string, cb: (...args: A) => void): () => void {
  const handler = (_e: Electron.IpcRendererEvent, ...args: unknown[]) => cb(...(args as A))
  ipcRenderer.on(channel, handler)
  return () => { ipcRenderer.removeListener(channel, handler) }
}

contextBridge.exposeInMainWorld('api', {
  // Host platform — the renderer adapts the window chrome to it (see styles.css)
  platform: process.platform,

  // Servers
  listServers: (): Promise<ServerConfig[]> => ipcRenderer.invoke('servers:list'),
  saveServer: (s: ServerConfig): Promise<void> => ipcRenderer.invoke('servers:save', s),
  deleteServer: (id: string): Promise<void> => ipcRenderer.invoke('servers:delete', id),

  // SSH Terminal
  sshConnect: (server: ServerConfig, sessionId: string, size?: TerminalSize): Promise<SshConnectResult> =>
    ipcRenderer.invoke('ssh:connect', server, sessionId, size),
  sshConnectWithPassword: (server: ServerConfig, password: string, sessionId: string, size?: TerminalSize): Promise<SshConnectResult> =>
    ipcRenderer.invoke('ssh:connectWithPassword', server, password, sessionId, size),
  sshDisconnect: (sessionId: string) => ipcRenderer.invoke('ssh:disconnect', sessionId),
  sshInput: (sessionId: string, data: string) => ipcRenderer.send('ssh:input', sessionId, data),
  sshResize: (sessionId: string, cols: number, rows: number) =>
    ipcRenderer.send('ssh:resize', sessionId, cols, rows),
  onSshData: (cb: (sessionId: string, data: string) => void) =>
    subscribe<[string, string]>('ssh:data', cb),
  onSshClose: (cb: (sessionId: string) => void) =>
    subscribe<[string]>('ssh:close', cb),

  // Sync
  syncState: (): Promise<SyncStatus> => ipcRenderer.invoke('sync:state'),
  syncSetTarget: (serverId: string | null, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('sync:setTarget', serverId, remotePath),
  syncRun: (): Promise<SyncResult> => ipcRenderer.invoke('sync:now'),
  onServersChanged: (cb: () => void) => subscribe<[]>('servers:changed', cb),

  // Device pairing
  syncDevice: (): Promise<DeviceInfo> => ipcRenderer.invoke('sync:device'),
  syncPairingCode: (): Promise<string> => ipcRenderer.invoke('sync:pairingCode'),
  syncAdopt: (code: string): Promise<{ servers: number; replacedKey: boolean }> =>
    ipcRenderer.invoke('sync:adopt', code),

  // Host keys
  onHostKeyPrompt: (cb: (request: HostKeyRequest) => void) =>
    subscribe<[HostKeyRequest]>('ssh:hostKeyPrompt', cb),
  hostKeyRespond: (promptId: string, trust: boolean): Promise<void> =>
    ipcRenderer.invoke('ssh:hostKeyResponse', promptId, trust),
  listKnownHosts: (): Promise<KnownHostEntry[]> => ipcRenderer.invoke('ssh:knownHosts'),
  forgetHost: (host: string, port: number): Promise<void> =>
    ipcRenderer.invoke('ssh:forgetHost', host, port),

  // SFTP
  sftpHomeDir: (server: ServerConfig): Promise<string> =>
    ipcRenderer.invoke('sftp:homeDir', server),
  sftpStat: (server: ServerConfig, remotePath: string): Promise<boolean> =>
    ipcRenderer.invoke('sftp:stat', server, remotePath),
  sftpList: (server: ServerConfig, remotePath: string): Promise<SftpEntry[]> =>
    ipcRenderer.invoke('sftp:list', server, remotePath),
  sftpDownload: (server: ServerConfig, targets: TransferTarget[], transferId: string): Promise<TransferResult> =>
    ipcRenderer.invoke('sftp:download', server, targets, transferId),
  sftpDownloadTo: (server: ServerConfig, targets: TransferTarget[], destDir: string, policy: ConflictPolicy, transferId: string): Promise<TransferResult> =>
    ipcRenderer.invoke('sftp:downloadTo', server, targets, destDir, policy, transferId),
  sftpConflicts: (server: ServerConfig, dir: string, names: string[]): Promise<string[]> =>
    ipcRenderer.invoke('sftp:conflicts', server, dir, names),
  sftpCopyRemote: (sourceServer: ServerConfig, targets: TransferTarget[], targetServer: ServerConfig, destDir: string, policy: ConflictPolicy, transferId: string): Promise<TransferResult> =>
    ipcRenderer.invoke('sftp:copyRemote', sourceServer, targets, targetServer, destDir, policy, transferId),
  sftpUpload: (server: ServerConfig, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:upload', server, remotePath),
  sftpMkdir: (server: ServerConfig, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:mkdir', server, remotePath),
  sftpDelete: (server: ServerConfig, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:delete', server, remotePath),
  sftpRename: (server: ServerConfig, oldPath: string, newPath: string): Promise<void> =>
    ipcRenderer.invoke('sftp:rename', server, oldPath, newPath),

  // File open/watch/upload
  fileOpen: (server: ServerConfig, remotePath: string, transferId?: string): Promise<{ localPath: string }> =>
    ipcRenderer.invoke('file:open', server, remotePath, transferId),
  fileUploadAtomic: (server: ServerConfig, localPath: string, remotePath: string): Promise<void> =>
    ipcRenderer.invoke('file:uploadAtomic', server, localPath, remotePath),
  fileStopWatch: (localPath: string): Promise<void> =>
    ipcRenderer.invoke('file:stopWatch', localPath),
  onFileChanged: (cb: (localPath: string, remotePath: string, server: ServerConfig) => void) =>
    subscribe<[string, string, ServerConfig]>('file:changed', cb),

  // Drag SFTP → OS: fetch the local copy, then hand it to the OS drag
  sftpDragReady: (serverId: string, targets: DragTarget[]): Promise<string[] | null> =>
    ipcRenderer.invoke('sftp:dragReady', serverId, targets),
  sftpStageDrag: (server: ServerConfig, targets: DragTarget[], stageId: string): Promise<string[]> =>
    ipcRenderer.invoke('sftp:stageDrag', server, targets, stageId),
  dropFolderAt: (x: number, y: number): Promise<string | null> =>
    ipcRenderer.invoke('drop:folderAt', x, y),
  sftpStartDrag: (localPaths: string[]): Promise<void> =>
    ipcRenderer.invoke('sftp:startDrag', localPaths),

  // Upload with progress
  sftpUploadWithProgress: (server: ServerConfig, localPath: string, remotePath: string, uploadId: string): Promise<void> =>
    ipcRenderer.invoke('sftp:uploadWithProgress', server, localPath, remotePath, uploadId),
  onUploadProgress: (cb: (uploadId: string, pct: number, transferred: number, total: number, file: string) => void) =>
    subscribe<[string, number, number, number, string]>('sftp:uploadProgress', cb),

  // Local filesystem — the other half of a file pane
  localHomeDir: (): Promise<string> => ipcRenderer.invoke('local:homeDir'),
  localRoots: (): Promise<string[]> => ipcRenderer.invoke('local:roots'),
  localList: (dirPath: string): Promise<SftpEntry[]> => ipcRenderer.invoke('local:list', dirPath),
  localExists: (p: string): Promise<boolean> => ipcRenderer.invoke('local:exists', p),
  localMkdir: (p: string): Promise<void> => ipcRenderer.invoke('local:mkdir', p),
  localDelete: (p: string): Promise<void> => ipcRenderer.invoke('local:delete', p),
  localRename: (from: string, to: string): Promise<void> => ipcRenderer.invoke('local:rename', from, to),
  localOpen: (p: string): Promise<void> => ipcRenderer.invoke('local:open', p),
  localConflicts: (dir: string, names: string[]): Promise<string[]> =>
    ipcRenderer.invoke('local:conflicts', dir, names),
  localPickDir: (startPath?: string): Promise<string | null> =>
    ipcRenderer.invoke('local:pickDir', startPath),
  localCopyIn: (destDir: string, sources: string[], policy: ConflictPolicy, transferId: string): Promise<TransferResult> =>
    ipcRenderer.invoke('local:copyIn', destDir, sources, policy, transferId),

  // Downloads, drag staging and local copies all report here
  onTransferProgress: (cb: (transferId: string, pct: number, transferred: number, total: number, file: string) => void) =>
    subscribe<[string, number, number, number, string]>('transfer:progress', cb),
})
