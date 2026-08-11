import { Client } from 'ssh2'
import { BrowserWindow } from 'electron'
import { ServerConfig, SftpEntry } from '../shared/types'
import fs from 'fs'

interface Session {
  client: Client
  shell?: NodeJS.ReadWriteStream
}

const sessions = new Map<string, Session>()

const AUTH_ERR_PATTERNS = ['authentication', 'auth failed', 'permission denied', 'publickey', 'keyboard-interactive']
function isAuthError(msg: string) {
  const lower = msg.toLowerCase()
  return AUTH_ERR_PATTERNS.some(p => lower.includes(p))
}

export function connectSSH(
  server: ServerConfig,
  sessionId: string,
  win: BrowserWindow
): Promise<{ success: boolean; error?: string; authError?: boolean }> {
  return new Promise(resolve => {
    const client = new Client()

    client.on('ready', () => {
      client.shell({ term: 'xterm-256color' }, (err, stream) => {
        if (err) {
          resolve({ success: false, error: err.message })
          return
        }
        sessions.set(sessionId, { client, shell: stream })

        stream.on('data', (data: Buffer) => {
          win.webContents.send('ssh:data', sessionId, data.toString())
        })
        stream.stderr.on('data', (data: Buffer) => {
          win.webContents.send('ssh:data', sessionId, data.toString())
        })
        stream.on('close', () => {
          sessions.delete(sessionId)
          win.webContents.send('ssh:close', sessionId)
        })

        resolve({ success: true })
      })
    })

    client.on('error', err => {
      resolve({ success: false, error: err.message, authError: isAuthError(err.message) })
    })

    client.connect(buildConnectConfig(server))
  })
}

export function connectSSHWithPassword(
  server: ServerConfig,
  password: string,
  sessionId: string,
  win: BrowserWindow
): Promise<{ success: boolean; error?: string; authError?: boolean }> {
  return connectSSH({ ...server, authType: 'password', password }, sessionId, win)
}

export function disconnectSSH(sessionId: string): void {
  const session = sessions.get(sessionId)
  if (session) {
    session.client.end()
    sessions.delete(sessionId)
  }
}

export function writeSSH(sessionId: string, data: string): void {
  const session = sessions.get(sessionId)
  if (session?.shell) session.shell.write(data)
}

export function resizeSSH(sessionId: string, cols: number, rows: number): void {
  const session = sessions.get(sessionId)
  if (session?.shell) (session.shell as any).setWindow(rows, cols, 0, 0)
}

export function sftpGetHomeDir(server: ServerConfig): Promise<string> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.realpath('.', (err2, absPath) => {
          client.end()
          err2 ? reject(err2) : resolve(absPath)
        })
      })
    })
    client.on('error', reject)
    client.connect(buildConnectConfig(server))
  })
}

export function sftpList(server: ServerConfig, remotePath: string): Promise<SftpEntry[]> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.readdir(remotePath, (err2, list) => {
          client.end()
          if (err2) return reject(err2)
          const entries: SftpEntry[] = list.map(item => ({
            filename: item.filename,
            longname: item.longname,
            attrs: {
              mode: item.attrs.mode ?? 0,
              size: item.attrs.size ?? 0,
              atime: item.attrs.atime ?? 0,
              mtime: item.attrs.mtime ?? 0,
            },
            isDirectory: ((item.attrs.mode ?? 0) & 0o40000) !== 0,
          }))
          resolve(entries.sort((a, b) => {
            if (a.isDirectory !== b.isDirectory) return a.isDirectory ? -1 : 1
            return a.filename.localeCompare(b.filename)
          }))
        })
      })
    })
    client.on('error', reject)
    client.connect(buildConnectConfig(server))
  })
}

export function sftpStat(server: ServerConfig, remotePath: string): Promise<boolean> {
  return new Promise(resolve => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return resolve(false) }
        sftp.stat(remotePath, (err2) => {
          client.end()
          resolve(!err2)
        })
      })
    })
    client.on('error', () => resolve(false))
    client.connect(buildConnectConfig(server))
  })
}

export function sftpDownload(server: ServerConfig, remotePath: string, localPath: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.fastGet(remotePath, localPath, err2 => { client.end(); err2 ? reject(err2) : resolve() })
      })
    })
    client.on('error', reject)
    client.connect(buildConnectConfig(server))
  })
}

export function sftpUpload(server: ServerConfig, localPath: string, remotePath: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.fastPut(localPath, remotePath, err2 => { client.end(); err2 ? reject(err2) : resolve() })
      })
    })
    client.on('error', reject)
    client.connect(buildConnectConfig(server))
  })
}

export function sftpMkdir(server: ServerConfig, remotePath: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.mkdir(remotePath, err2 => { client.end(); err2 ? reject(err2) : resolve() })
      })
    })
    client.on('error', reject)
    client.connect(buildConnectConfig(server))
  })
}

export function sftpDelete(server: ServerConfig, remotePath: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.unlink(remotePath, err2 => { client.end(); err2 ? reject(err2) : resolve() })
      })
    })
    client.on('error', reject)
    client.connect(buildConnectConfig(server))
  })
}

export function sftpRename(server: ServerConfig, oldPath: string, newPath: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        sftp.rename(oldPath, newPath, err2 => { client.end(); err2 ? reject(err2) : resolve() })
      })
    })
    client.on('error', reject)
    client.connect(buildConnectConfig(server))
  })
}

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
