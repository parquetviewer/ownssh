import {
  ServerConfig, SftpEntry, SshConnectResult, HostKeyRequest, KnownHostEntry,
  TerminalSize, DeviceInfo, SyncStatus, SyncResult,
  TransferTarget, TransferResult, ConflictPolicy, DragTarget,
} from '../shared/types'

// Mirror of the contextBridge surface in src/main/preload.ts — keep both in sync.
// Every on*() subscription returns its own unsubscribe function.

declare global {
  interface Window {
    api: {
      platform: string

      listServers(): Promise<ServerConfig[]>
      saveServer(s: ServerConfig): Promise<void>
      deleteServer(id: string): Promise<void>

      sshConnect(server: ServerConfig, sessionId: string, size?: TerminalSize): Promise<SshConnectResult>
      sshConnectWithPassword(server: ServerConfig, password: string, sessionId: string, size?: TerminalSize): Promise<SshConnectResult>
      sshDisconnect(sessionId: string): void
      sshInput(sessionId: string, data: string): void
      sshResize(sessionId: string, cols: number, rows: number): void
      onSshData(cb: (sessionId: string, data: string) => void): () => void
      onSshClose(cb: (sessionId: string) => void): () => void

      syncState(): Promise<SyncStatus>
      syncSetTarget(serverId: string | null, remotePath: string): Promise<void>
      syncRun(): Promise<SyncResult>
      onServersChanged(cb: () => void): () => void

      syncDevice(): Promise<DeviceInfo>
      syncPairingCode(): Promise<string>
      syncAdopt(code: string): Promise<{ servers: number; replacedKey: boolean }>

      onHostKeyPrompt(cb: (request: HostKeyRequest) => void): () => void
      hostKeyRespond(promptId: string, trust: boolean): Promise<void>
      listKnownHosts(): Promise<KnownHostEntry[]>
      forgetHost(host: string, port: number): Promise<void>

      sftpHomeDir(server: ServerConfig): Promise<string>
      sftpStat(server: ServerConfig, remotePath: string): Promise<boolean>
      sftpList(server: ServerConfig, remotePath: string): Promise<SftpEntry[]>
      /** One file asks where to save it; a folder or a selection asks once for a destination. */
      sftpDownload(server: ServerConfig, targets: TransferTarget[], transferId: string): Promise<TransferResult>
      /** The destination is already known — a drop onto a local pane. */
      sftpDownloadTo(server: ServerConfig, targets: TransferTarget[], destDir: string, policy: ConflictPolicy, transferId: string): Promise<TransferResult>
      /** Which of `names` are already in that directory on the server. */
      sftpConflicts(server: ServerConfig, dir: string, names: string[]): Promise<string[]>
      /** Server to server, relayed through this machine. */
      sftpCopyRemote(sourceServer: ServerConfig, targets: TransferTarget[], targetServer: ServerConfig, destDir: string, policy: ConflictPolicy, transferId: string): Promise<TransferResult>
      sftpUpload(server: ServerConfig, remotePath: string): Promise<void>
      sftpMkdir(server: ServerConfig, remotePath: string): Promise<void>
      sftpDelete(server: ServerConfig, remotePath: string): Promise<void>
      sftpRename(server: ServerConfig, oldPath: string, newPath: string): Promise<void>

      /** Fetches, opens and watches a copy; with a transferId the fetch reports on onTransferProgress. */
      fileOpen(server: ServerConfig, remotePath: string, transferId?: string): Promise<{ localPath: string }>
      fileUploadAtomic(server: ServerConfig, localPath: string, remotePath: string): Promise<void>
      fileStopWatch(localPath: string): Promise<void>
      onFileChanged(cb: (localPath: string, remotePath: string, server: ServerConfig) => void): () => void

      /** Local paths for a drag that can start now, or null when something still has to be fetched. */
      sftpDragReady(serverId: string, targets: DragTarget[]): Promise<string[] | null>
      /** Fetches the copies a drag to the OS needs, reporting on onTransferProgress. */
      sftpStageDrag(server: ServerConfig, targets: DragTarget[], stageId: string): Promise<string[]>
      /** The folder shown by the window at those screen coordinates, if it is one. */
      dropFolderAt(x: number, y: number): Promise<string | null>
      /** Hands prepared local files to the OS drag — call it while the gesture is live. */
      sftpStartDrag(localPaths: string[]): Promise<void>

      sftpUploadWithProgress(server: ServerConfig, localPath: string, remotePath: string, uploadId: string): Promise<void>
      /** `file` is the path inside the uploaded folder, empty for a single-file upload. */
      onUploadProgress(cb: (uploadId: string, pct: number, transferred: number, total: number, file: string) => void): () => void

      localHomeDir(): Promise<string>
      /** Drive roots on Windows, `/` elsewhere. */
      localRoots(): Promise<string[]>
      localList(dirPath: string): Promise<SftpEntry[]>
      localExists(p: string): Promise<boolean>
      localMkdir(p: string): Promise<void>
      localDelete(p: string): Promise<void>
      localRename(from: string, to: string): Promise<void>
      localOpen(p: string): Promise<void>
      /** Which of `names` are already in `dir`. */
      localConflicts(dir: string, names: string[]): Promise<string[]>
      localPickDir(startPath?: string): Promise<string | null>
      localCopyIn(destDir: string, sources: string[], policy: ConflictPolicy, transferId: string): Promise<TransferResult>

      /** Downloads, drag staging and local copies all report here. */
      onTransferProgress(cb: (transferId: string, pct: number, transferred: number, total: number, file: string) => void): () => void
    }
  }
}

export {}
