import { ServerConfig, SftpEntry } from '../shared/types'

declare global {
  interface Window {
    api: {
      listServers(): Promise<ServerConfig[]>
      saveServer(s: ServerConfig): Promise<void>
      deleteServer(id: string): Promise<void>

      sshConnect(server: ServerConfig, sessionId: string): Promise<{ success: boolean; error?: string; authError?: boolean }>
      sshConnectWithPassword(server: ServerConfig, password: string, sessionId: string): Promise<{ success: boolean; error?: string; authError?: boolean }>
      sshDisconnect(sessionId: string): void
      sshInput(sessionId: string, data: string): void
      sshResize(sessionId: string, cols: number, rows: number): void
      onSshData(cb: (sessionId: string, data: string) => void): void
      onSshClose(cb: (sessionId: string) => void): void
      offSshListeners(): void

      sftpHomeDir(server: ServerConfig): Promise<string>
      sftpStat(server: ServerConfig, remotePath: string): Promise<boolean>
      sftpList(server: ServerConfig, remotePath: string): Promise<SftpEntry[]>
      sftpDownload(server: ServerConfig, remotePath: string): Promise<void>
      sftpUpload(server: ServerConfig, remotePath: string): Promise<void>
      sftpMkdir(server: ServerConfig, remotePath: string): Promise<void>
      sftpDelete(server: ServerConfig, remotePath: string): Promise<void>
      sftpRename(server: ServerConfig, oldPath: string, newPath: string): Promise<void>

      fileOpen(server: ServerConfig, remotePath: string): Promise<{ localPath: string }>
      fileUploadAtomic(server: ServerConfig, localPath: string, remotePath: string): Promise<void>
      fileStopWatch(localPath: string): Promise<void>
      onFileChanged(cb: (localPath: string, remotePath: string, server: ServerConfig) => void): void
      offFileChanged(): void

      sftpStartDrag(server: ServerConfig, remotePath: string): Promise<void>
      sftpUploadWithProgress(server: ServerConfig, localPath: string, remotePath: string, uploadId: string): Promise<void>
      onUploadProgress(cb: (uploadId: string, pct: number, transferred: number, total: number) => void): void
      offUploadProgress(): void
    }
  }
}

export {}
