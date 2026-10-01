import fs from 'fs'
import path from 'path'
import os from 'os'
import { BrowserWindow } from 'electron'
import { ServerConfig } from '../shared/types'
import { sftpDownload, sftpUpload, sftpReplace } from './ssh-manager'

interface WatchedFile {
  localPath: string
  remotePath: string
  server: ServerConfig
  watcher: fs.FSWatcher
  lastMtime: number
  debounceTimer?: ReturnType<typeof setTimeout>
}

const UPLOAD_ATTEMPTS = 3
const watched = new Map<string, WatchedFile>()

export function getTempDir(): string {
  const dir = path.join(os.tmpdir(), 'ownssh')
  fs.mkdirSync(dir, { recursive: true })
  return dir
}

export async function openRemoteFile(
  server: ServerConfig,
  remotePath: string,
  win: BrowserWindow,
  onProgress?: (transferred: number, total: number) => void
): Promise<{ localPath: string }> {
  const filename = path.basename(remotePath)
  const safeServer = server.host.replace(/[^a-z0-9]/gi, '_')
  const dir = path.join(getTempDir(), safeServer)
  fs.mkdirSync(dir, { recursive: true })
  const localPath = path.join(dir, filename)

  await sftpDownload(server, remotePath, localPath, onProgress)

  const lastMtime = fs.statSync(localPath).mtimeMs

  stopWatching(localPath)

  const watcher = fs.watch(localPath, { persistent: false }, () => {
    const entry = watched.get(localPath)
    if (!entry) return
    clearTimeout(entry.debounceTimer)
    entry.debounceTimer = setTimeout(() => {
      try {
        const newStat = fs.statSync(localPath)
        if (newStat.mtimeMs !== entry.lastMtime) {
          entry.lastMtime = newStat.mtimeMs
          if (!win.isDestroyed()) win.webContents.send('file:changed', localPath, remotePath, server)
        }
      } catch { /* file vanished — nothing to report */ }
    }, 500)
  })

  watched.set(localPath, { localPath, remotePath, server, watcher, lastMtime })
  return { localPath }
}

/** Upload to a temporary name, then move it over the original. */
export async function uploadFileAtomic(
  server: ServerConfig,
  localPath: string,
  remotePath: string
): Promise<void> {
  const tmpRemote = remotePath + '.ownssh-tmp'
  let lastError: unknown

  for (let attempt = 1; attempt <= UPLOAD_ATTEMPTS; attempt++) {
    try {
      await sftpUpload(server, localPath, tmpRemote)
      await sftpReplace(server, tmpRemote, remotePath)
      return
    } catch (err) {
      lastError = err
      if (attempt < UPLOAD_ATTEMPTS) {
        await new Promise(resolve => setTimeout(resolve, 1000 * attempt))
      }
    }
  }

  throw lastError instanceof Error ? lastError : new Error(String(lastError))
}

/** Stops watching. The local copy is kept — the user may still have it open. */
export function stopWatching(localPath: string): void {
  const entry = watched.get(localPath)
  if (!entry) return
  clearTimeout(entry.debounceTimer)
  entry.watcher.close()
  watched.delete(localPath)
}

/** Called on quit: stop watching and remove the downloaded temp copies. */
export function cleanupAllWatchers(): void {
  for (const entry of watched.values()) {
    clearTimeout(entry.debounceTimer)
    entry.watcher.close()
    try { fs.unlinkSync(entry.localPath) } catch { /* still open or already gone */ }
  }
  watched.clear()
}
