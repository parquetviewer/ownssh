import { BrowserWindow } from 'electron'
import { StringDecoder } from 'string_decoder'
import { Client, ClientChannel, FileEntry, SFTPWrapper, Stats } from 'ssh2'
import { ServerConfig, SftpEntry, SshConnectResult, TerminalSize } from '../shared/types'
import { connect, isAuthError, isHostKeyError } from './ssh-config'
import { withSftp } from './ssh-pool'
import { PROXY_LABEL } from './proxy'

interface Session {
  client: Client
  shell: ClientChannel
}

const sessions = new Map<string, Session>()

// Last size reported for a session id. The renderer can measure the terminal
// before the connection is ready, so the size is remembered and applied to the
// pty as soon as it exists — otherwise the shell stays at the 80x24 default and
// full-screen programs (btop, htop, vim) draw into a corner.
const sizes = new Map<string, TerminalSize>()

// --- Terminal sessions (one dedicated connection each) ---

function openShell(client: Client, size?: TerminalSize): Promise<ClientChannel> {
  const pty = { term: 'xterm-256color', cols: size?.cols, rows: size?.rows }
  return new Promise((resolve, reject) => {
    client.shell(pty, (err, stream) => (err ? reject(err) : resolve(stream)))
  })
}

export async function connectSSH(
  server: ServerConfig,
  sessionId: string,
  win: BrowserWindow,
  size?: TerminalSize
): Promise<SshConnectResult> {
  // A retry reuses the session id — drop the old connection but keep its size.
  disconnectSSH(sessionId)
  if (size) sizes.set(sessionId, size)

  try {
    const { client, proxy } = await connect(server)

    const requested = sizes.get(sessionId)
    let shell: ClientChannel
    try {
      shell = await openShell(client, requested)
    } catch (err) {
      client.end()
      throw err
    }

    // The renderer may have resized while we were connecting.
    const latest = sizes.get(sessionId)
    if (latest && (latest.cols !== requested?.cols || latest.rows !== requested?.rows)) {
      shell.setWindow(latest.rows, latest.cols, 0, 0)
    }

    const session: Session = { client, shell }
    sessions.set(sessionId, session)

    const send = (decoder: StringDecoder) => (data: Buffer) => {
      // Decode incrementally: a multi-byte character can be split across chunks.
      if (win.isDestroyed()) return
      win.webContents.send('ssh:data', sessionId, decoder.write(data))
    }
    shell.on('data', send(new StringDecoder('utf8')))
    shell.stderr.on('data', send(new StringDecoder('utf8')))

    const handleClose = () => {
      if (sessions.get(sessionId) !== session) return
      sessions.delete(sessionId)
      if (!win.isDestroyed()) win.webContents.send('ssh:close', sessionId)
    }
    shell.on('close', handleClose)
    client.on('close', handleClose)
    client.on('error', handleClose)

    // Optional per-server start directory. `clear` hides the cd itself, and a
    // failing cd stays visible because of the &&.
    const startDir = server.initialPath?.trim()
    if (startDir) {
      shell.write(`cd '${startDir.replace(/'/g, "'\\''")}' && clear\r`)
    }

    return { success: true, proxy }
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err)
    return {
      success: false,
      error: message,
      proxy: proxyNamedIn(message),
      authError: isAuthError(message),
      hostKeyError: isHostKeyError(message),
    }
  }
}

/** A failed connect says in its message whether it went through the proxy. */
function proxyNamedIn(message: string): string | null {
  return message.includes(PROXY_LABEL) ? PROXY_LABEL : null
}

export function connectSSHWithPassword(
  server: ServerConfig,
  password: string,
  sessionId: string,
  win: BrowserWindow,
  size?: TerminalSize
): Promise<SshConnectResult> {
  return connectSSH({ ...server, authType: 'password', password }, sessionId, win, size)
}

export function disconnectSSH(sessionId: string): void {
  const session = sessions.get(sessionId)
  if (!session) return
  sessions.delete(sessionId)
  try { session.client.end() } catch { /* already gone */ }
}

export function disconnectAllSessions(): void {
  for (const sessionId of [...sessions.keys()]) disconnectSSH(sessionId)
  sizes.clear()
}

export function writeSSH(sessionId: string, data: string): void {
  sessions.get(sessionId)?.shell.write(data)
}

export function resizeSSH(sessionId: string, cols: number, rows: number): void {
  if (cols < 2 || rows < 2) return
  const current = sizes.get(sessionId)
  // Re-sending the same size still raises SIGWINCH on the server and makes the
  // shell redraw its prompt — skip it.
  if (current && current.cols === cols && current.rows === rows) return
  sizes.set(sessionId, { cols, rows })
  sessions.get(sessionId)?.shell.setWindow(rows, cols, 0, 0)
}

export function forgetSession(sessionId: string): void {
  sizes.delete(sessionId)
}

// --- SFTP (pooled connections, see ssh-pool.ts) ---

export function sftpGetHomeDir(server: ServerConfig): Promise<string> {
  return withSftp(server, sftp => new Promise<string>((resolve, reject) => {
    sftp.realpath('.', (err, absPath) => (err ? reject(err) : resolve(absPath)))
  }))
}

export function sftpList(server: ServerConfig, remotePath: string): Promise<SftpEntry[]> {
  return withSftp(server, sftp => new Promise<SftpEntry[]>((resolve, reject) => {
    sftp.readdir(remotePath, (err, list) => {
      if (err) return reject(err)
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
  }))
}

/** Existence check — false for "missing" and for any failure to find out. */
export function sftpStat(server: ServerConfig, remotePath: string): Promise<boolean> {
  return withSftp(server, sftp => new Promise<boolean>(resolve => {
    sftp.stat(remotePath, err => resolve(!err))
  })).catch(() => false)
}

/** Size and mtime of a remote file, or null when it is missing or unreadable. */
export function sftpStatAttrs(
  server: ServerConfig,
  remotePath: string
): Promise<{ size: number; mtime: number } | null> {
  return withSftp(server, sftp => new Promise<{ size: number; mtime: number } | null>(resolve => {
    sftp.stat(remotePath, (err, stats) =>
      resolve(err ? null : { size: stats.size ?? 0, mtime: stats.mtime ?? 0 })
    )
  })).catch(() => null)
}

export function sftpIsDirectory(server: ServerConfig, remotePath: string): Promise<boolean> {
  return withSftp(server, sftp => new Promise<boolean>(resolve => {
    sftp.stat(remotePath, (err, stats) => resolve(!err && stats.isDirectory()))
  })).catch(() => false)
}

export function sftpDownload(
  server: ServerConfig,
  remotePath: string,
  localPath: string,
  onProgress?: (transferred: number, total: number) => void
): Promise<void> {
  return withSftp(server, sftp => new Promise<void>((resolve, reject) => {
    const step = onProgress ? (transferred: number, _chunk: number, total: number) => onProgress(transferred, total) : undefined
    sftp.fastGet(remotePath, localPath, { step }, err => (err ? reject(err) : resolve()))
  }))
}

export function sftpUpload(server: ServerConfig, localPath: string, remotePath: string): Promise<void> {
  return withSftp(server, sftp => new Promise<void>((resolve, reject) => {
    sftp.fastPut(localPath, remotePath, err => (err ? reject(err) : resolve()))
  }))
}

export function sftpMkdir(server: ServerConfig, remotePath: string): Promise<void> {
  return withSftp(server, sftp => new Promise<void>((resolve, reject) => {
    sftp.mkdir(remotePath, err => (err ? reject(err) : resolve()))
  }))
}

/** Deletes a file, or a directory with everything inside it. */
export function sftpDelete(server: ServerConfig, remotePath: string): Promise<void> {
  return withSftp(server, sftp => removeEntry(sftp, remotePath))
}

async function removeEntry(sftp: SFTPWrapper, remotePath: string): Promise<void> {
  // lstat, not stat: a symlink to a directory must be unlinked, not walked into
  const stats = await new Promise<Stats>((resolve, reject) => {
    sftp.lstat(remotePath, (err, s) => (err ? reject(err) : resolve(s)))
  })

  if (!stats.isDirectory()) {
    return new Promise<void>((resolve, reject) => {
      sftp.unlink(remotePath, err => (err ? reject(err) : resolve()))
    })
  }

  const entries = await new Promise<FileEntry[]>((resolve, reject) => {
    sftp.readdir(remotePath, (err, list) => (err ? reject(err) : resolve(list)))
  })

  const base = remotePath.endsWith('/') ? remotePath : remotePath + '/'
  for (const entry of entries) {
    await removeEntry(sftp, base + entry.filename)
  }

  return new Promise<void>((resolve, reject) => {
    sftp.rmdir(remotePath, err => (err ? reject(err) : resolve()))
  })
}

export function sftpRename(server: ServerConfig, oldPath: string, newPath: string): Promise<void> {
  return withSftp(server, sftp => new Promise<void>((resolve, reject) => {
    sftp.rename(oldPath, newPath, err => (err ? reject(err) : resolve()))
  }))
}

/**
 * Rename that overwrites an existing target. Plain SFTP v3 rename refuses to
 * clobber, so prefer OpenSSH's posix-rename and fall back to unlink + rename.
 */
export function sftpReplace(server: ServerConfig, oldPath: string, newPath: string): Promise<void> {
  return withSftp(server, sftp => new Promise<void>((resolve, reject) => {
    sftp.ext_openssh_rename(oldPath, newPath, err => {
      if (!err) return resolve()
      sftp.rename(oldPath, newPath, err2 => {
        if (!err2) return resolve()
        sftp.unlink(newPath, () => {
          sftp.rename(oldPath, newPath, err3 => (err3 ? reject(err3) : resolve()))
        })
      })
    })
  }))
}
