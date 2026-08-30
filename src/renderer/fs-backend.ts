import { ServerConfig, SftpEntry } from '../shared/types'

/**
 * One file pane, two filesystems. Everything the view does that is not about
 * pixels goes through here, so the same component drives an SFTP directory on a
 * server and a folder on this machine.
 *
 * Paths are forward-slashed on both sides — the main process turns them back
 * into whatever Windows wants. Only `join` and `parent` differ, because a drive
 * root (`C:/`) is not the same shape as a POSIX one.
 */
export interface FsBackend {
  kind: 'remote' | 'local'
  /** Identity of the root this pane is bound to; effects key on it. */
  id: string
  /** The server behind a remote pane, absent on a local one. */
  server?: ServerConfig

  homeDir(): Promise<string>
  list(dir: string): Promise<SftpEntry[]>
  exists(p: string): Promise<boolean>
  mkdir(p: string): Promise<void>
  remove(p: string): Promise<void>
  rename(from: string, to: string): Promise<void>
  /** Opens the file the way this side opens files. */
  open(p: string): Promise<void>

  join(dir: string, name: string): string
  /** The directory above, or null at the root. */
  parent(dir: string): string | null
}

export function remoteBackend(server: ServerConfig): FsBackend {
  return {
    kind: 'remote',
    id: `remote:${server.id}`,
    server,
    homeDir: () => window.api.sftpHomeDir(server),
    list: dir => window.api.sftpList(server, dir),
    exists: p => window.api.sftpStat(server, p),
    mkdir: p => window.api.sftpMkdir(server, p),
    remove: p => window.api.sftpDelete(server, p),
    rename: (from, to) => window.api.sftpRename(server, from, to),
    // Fetches a copy, opens it, and watches it for a write-back — the remote
    // side of "open" is a round trip, not a shell call.
    open: p => window.api.fileOpen(server, p).then(() => undefined),
    join: (dir, name) => `${dir === '/' ? '' : dir}/${name}`,
    parent: dir => {
      if (dir === '/' || dir === '') return null
      const parts = dir.split('/').filter(Boolean)
      parts.pop()
      return parts.length === 0 ? '/' : '/' + parts.join('/')
    },
  }
}

export function localBackend(startPath?: string): FsBackend {
  return {
    kind: 'local',
    id: `local:${startPath ?? ''}`,
    homeDir: () => (startPath ? Promise.resolve(startPath) : window.api.localHomeDir()),
    list: dir => window.api.localList(dir),
    exists: p => window.api.localExists(p),
    mkdir: p => window.api.localMkdir(p),
    remove: p => window.api.localDelete(p),
    rename: (from, to) => window.api.localRename(from, to),
    open: p => window.api.localOpen(p),
    join: (dir, name) => `${dir.endsWith('/') ? dir : `${dir}/`}${name}`,
    parent: dir => {
      const trimmed = dir.replace(/\/+$/, '')
      const cut = trimmed.lastIndexOf('/')
      if (cut < 0) return null
      const head = trimmed.slice(0, cut)
      if (head === '') return '/'
      // C:/Users goes up to C:/ — a bare `C:` means "wherever that drive last
      // was" to Windows, which is not a directory anyone asked for.
      if (/^[A-Za-z]:$/.test(head)) return `${head}/`
      return head
    },
  }
}
