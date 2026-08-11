import fs from 'fs'
import path from 'path'
import os from 'os'
import { BrowserWindow } from 'electron'
import { ServerConfig } from '../shared/types'
import { Client } from 'ssh2'

interface WatchedFile {
  localPath: string
  remotePath: string
  server: ServerConfig
  watcher: fs.FSWatcher
  lastMtime: number
  debounceTimer?: ReturnType<typeof setTimeout>
}

const watched = new Map<string, WatchedFile>()

export function getTempDir(): string {
  const dir = path.join(os.tmpdir(), 'ownssh')
  fs.mkdirSync(dir, { recursive: true })
  return dir
}

export async function openRemoteFile(
  server: ServerConfig,
  remotePath: string,
  win: BrowserWindow
): Promise<{ localPath: string }> {
  const filename = path.basename(remotePath)
  const safeServer = server.host.replace(/[^a-z0-9]/gi, '_')
  const dir = path.join(getTempDir(), safeServer)
  fs.mkdirSync(dir, { recursive: true })
  const localPath = path.join(dir, filename)

  await sftpDownloadDirect(server, remotePath, localPath)

  const stat = fs.statSync(localPath)
  const lastMtime = stat.mtimeMs

  const existing = watched.get(localPath)
  if (existing) {
    existing.watcher.close()
    watched.delete(localPath)
  }

  const watcher = fs.watch(localPath, { persistent: false }, () => {
    const entry = watched.get(localPath)
    if (!entry) return
    clearTimeout(entry.debounceTimer)
    entry.debounceTimer = setTimeout(() => {
      try {
        const newStat = fs.statSync(localPath)
        if (newStat.mtimeMs !== entry.lastMtime) {
          entry.lastMtime = newStat.mtimeMs
          win.webContents.send('file:changed', localPath, remotePath, server)
        }
      } catch {}
    }, 500)
  })

  watched.set(localPath, { localPath, remotePath, server, watcher, lastMtime })
  return { localPath }
}

export async function uploadFileAtomic(
  server: ServerConfig,
  localPath: string,
  remotePath: string
): Promise<void> {
  const tmpRemote = remotePath + '.ownssh-tmp'

  await sftpUploadDirect(server, localPath, tmpRemote)
  await sftpRenameDirect(server, tmpRemote, remotePath)
}

export function stopWatching(localPath: string): void {
  const entry = watched.get(localPath)
  if (entry) {
    entry.watcher.close()
    watched.delete(localPath)
    try { fs.unlinkSync(entry.localPath) } catch {}
  }
}

export function cleanupAllWatchers(): void {
  for (const [, entry] of watched) {
    entry.watcher.close()
    try { fs.unlinkSync(entry.localPath) } catch {}
  }
  watched.clear()
}

// --- direct SFTP helpers (own connection each time) ---

function buildConnectConfig(server: ServerConfig): Parameters<Client['connect']>[0] {
  const cfg: Parameters<Client['connect']>[0] = {
    host: server.host,
    port: server.port,
    username: server.username,
    readyTimeout: 10000,
  }
  if (server.authType === 'password' && server.password) {
    cfg.password = server.password
  } else if (server.authType === 'key' && server.privateKeyPath) {
    cfg.privateKey = fs.readFileSync(server.privateKeyPath)
  }
  return cfg
}

function sftpDownloadDirect(server: ServerConfig, remote: string, local: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.fastGet(remote, local, err2 => {
          client.end()
          err2 ? reject(err2) : resolve()
        })
      })
    })
    client.on('error', reject)
    client.connect(buildConnectConfig(server))
  })
}

function sftpUploadDirect(server: ServerConfig, local: string, remote: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    let attempts = 0
    const tryConnect = () => {
      client.connect(buildConnectConfig(server))
    }
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.fastPut(local, remote, err2 => {
          client.end()
          if (err2) {
            attempts++
            if (attempts < 3) {
              setTimeout(tryConnect, 1000 * attempts)
            } else {
              reject(err2)
            }
          } else {
            resolve()
          }
        })
      })
    })
    client.on('error', err => {
      attempts++
      if (attempts < 3) {
        setTimeout(tryConnect, 1000 * attempts)
      } else {
        reject(err)
      }
    })
    tryConnect()
  })
}

function sftpRenameDirect(server: ServerConfig, from: string, to: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.rename(from, to, err2 => {
          client.end()
          err2 ? reject(err2) : resolve()
        })
      })
    })
    client.on('error', reject)
    client.connect(buildConnectConfig(server))
  })
}
