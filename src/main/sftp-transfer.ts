import fs from 'fs'
import path from 'path'
import { SFTPWrapper } from 'ssh2'
import { ServerConfig, NEVER_TRANSFERRED_DIRS } from '../shared/types'
import { withSftp } from './ssh-pool'

/**
 * Recursive transfers out of a server. `sftpDownload` in ssh-manager moves one
 * file; anything else needs the tree walked first, so the progress bar has a
 * total it can actually reach and every directory exists before a file is
 * written into it.
 *
 * The walk is the same whether the far side is this machine or another server —
 * only the shape of the destination path differs, which is what `join` is for.
 */

const S_IFMT = 0o170000
const S_IFDIR = 0o040000

export interface TransferItem {
  from: string
  to: string
  size: number
}

export interface TransferPlan {
  files: TransferItem[]
  /** Directories to create, parents first — an empty one has no file to make it. */
  dirs: string[]
  bytes: number
  /** Targets left where they are because they are regenerated build junk. */
  skipped: number
}

/** How a destination path is built. Local wants the OS separator, a server `/`. */
type Join = (dir: string, name: string) => string

export const posixJoin: Join = (dir, name) => `${dir === '/' ? '' : dir}/${name}`

export function posixDirname(p: string): string {
  const cut = p.lastIndexOf('/')
  return cut <= 0 ? '/' : p.slice(0, cut)
}

export function posixBase(p: string): string {
  return p.split('/').filter(Boolean).pop() ?? p
}

// ---- Reading the remote side ----

function readdirP(sftp: SFTPWrapper, remotePath: string) {
  return new Promise<Array<{ filename: string; attrs: { mode?: number; size?: number } }>>(
    (resolve, reject) => sftp.readdir(remotePath, (err, list) => (err ? reject(err) : resolve(list)))
  )
}

function statP(sftp: SFTPWrapper, remotePath: string) {
  return new Promise<{ isDirectory: boolean; size: number }>((resolve, reject) =>
    sftp.stat(remotePath, (err, stats) =>
      err ? reject(err) : resolve({ isDirectory: stats.isDirectory(), size: stats.size ?? 0 })
    )
  )
}

/** mkdir that treats "it is already a directory" as success, and nothing else. */
export function ensureRemoteDir(sftp: SFTPWrapper, remotePath: string): Promise<void> {
  return new Promise((resolve, reject) => {
    sftp.mkdir(remotePath, err => {
      if (!err) return resolve()
      sftp.stat(remotePath, (statErr, stats) => {
        if (!statErr && stats.isDirectory()) return resolve()
        reject(err)
      })
    })
  })
}

// ---- Planning ----

async function walkInto(
  sftp: SFTPWrapper,
  fromDir: string,
  toDir: string,
  plan: TransferPlan,
  join: Join
): Promise<void> {
  plan.dirs.push(toDir)
  for (const item of await readdirP(sftp, fromDir)) {
    const from = posixJoin(fromDir, item.filename)
    const to = join(toDir, item.filename)
    // readdir reports the link itself, so a symlink is carried as the file it
    // points at and never walked into — that is what keeps a link pointing back
    // up its own tree from turning the walk into an endless one.
    if (((item.attrs.mode ?? 0) & S_IFMT) === S_IFDIR) {
      // Build junk is left where it is for the same reason an upload leaves it
      // behind: what arrives is bytecode for somebody else's interpreter.
      if (NEVER_TRANSFERRED_DIRS.has(item.filename)) continue
      await walkInto(sftp, from, to, plan, join)
    } else {
      plan.files.push({ from, to, size: item.attrs.size ?? 0 })
    }
  }
}

function planTransfer(
  server: ServerConfig,
  targets: Array<{ from: string; to: string }>,
  join: Join
): Promise<TransferPlan> {
  return withSftp(server, async sftp => {
    const plan: TransferPlan = { files: [], dirs: [], bytes: 0, skipped: 0 }
    for (const target of targets) {
      // One picked on its own is turned away too, so selecting it explicitly
      // does not quietly do what walking into it refuses to.
      if (NEVER_TRANSFERRED_DIRS.has(posixBase(target.from))) {
        plan.skipped += 1
        continue
      }
      const st = await statP(sftp, target.from)
      if (st.isDirectory) await walkInto(sftp, target.from, target.to, plan, join)
      else plan.files.push({ from: target.from, to: target.to, size: st.size })
    }
    plan.bytes = plan.files.reduce((sum, f) => sum + f.size, 0)
    return plan
  })
}

/** What downloading `targets` would write on this machine. */
export function planDownload(
  server: ServerConfig,
  targets: Array<{ remote: string; local: string }>
): Promise<TransferPlan> {
  return planTransfer(server, targets.map(t => ({ from: t.remote, to: t.local })), path.join)
}

/** What copying `targets` would write on another server. */
export function planRemoteCopy(
  server: ServerConfig,
  targets: Array<{ from: string; to: string }>
): Promise<TransferPlan> {
  return planTransfer(server, targets, posixJoin)
}

// ---- Running ----

/**
 * The bar is measured against the plan, and the plan was made before anything
 * moved. A file that grew in between still reports its real bytes, so the
 * running figure is held at the total rather than sailing past 100%.
 */
function clampedTo(
  plan: TransferPlan,
  onProgress: (transferred: number, total: number, currentFile: string) => void
) {
  return (transferred: number, currentFile: string) =>
    onProgress(Math.min(transferred, plan.bytes), plan.bytes, currentFile)
}

/**
 * Runs a download. `onProgress` is handed the running byte total and the file
 * that is moving right now, named relative to `relativeTo` so a folder reports
 * `releases/nginx.conf` rather than the whole path from the drive root.
 */
export async function runDownload(
  server: ServerConfig,
  plan: TransferPlan,
  relativeTo: string,
  onProgress: (transferred: number, total: number, currentFile: string) => void
): Promise<void> {
  for (const dir of plan.dirs) fs.mkdirSync(dir, { recursive: true })

  const report = clampedTo(plan, onProgress)
  let done = 0
  await withSftp(server, async sftp => {
    for (const file of plan.files) {
      fs.mkdirSync(path.dirname(file.to), { recursive: true })
      const label = path.relative(relativeTo, file.to).split(path.sep).join('/')

      await new Promise<void>((resolve, reject) => {
        sftp.fastGet(
          file.from,
          file.to,
          { step: (transferred: number) => report(done + transferred, label) },
          err => (err ? reject(err) : resolve())
        )
      })

      // Counted from the plan rather than from what arrived: a file that grew
      // since the walk would otherwise push the running total past the bar.
      done += file.size
      report(done, label)
    }
  })
  report(plan.bytes, '')
}

/**
 * Copies between two servers by relaying through this machine — SFTP has no
 * way to tell one host to hand bytes to another, so the read stream from the
 * source is piped straight into a write stream on the target. Nothing touches
 * the local disk on the way.
 *
 * The pool hands out one shared handle per server rather than an exclusive
 * one, so a copy between two directories of the *same* server ends up reading
 * and writing over a single connection, which ssh2 multiplexes. It still costs
 * a round trip through here; there is no server-side copy to ask for.
 */
export async function runRemoteCopy(
  sourceServer: ServerConfig,
  targetServer: ServerConfig,
  plan: TransferPlan,
  relativeTo: string,
  onProgress: (transferred: number, total: number, currentFile: string) => void
): Promise<void> {
  const report = clampedTo(plan, onProgress)
  let done = 0

  await withSftp(targetServer, async target => {
    for (const dir of plan.dirs) await ensureRemoteDir(target, dir)

    await withSftp(sourceServer, async source => {
      for (const file of plan.files) {
        await ensureRemoteDir(target, posixDirname(file.to))
        const label = file.to.startsWith(`${relativeTo}/`)
          ? file.to.slice(relativeTo.length + 1)
          : posixBase(file.to)

        let sent = 0
        await pipeBetween(source, target, file, bytes => {
          sent += bytes
          report(done + sent, label)
        })

        // The plan's figure, not what actually went over: a file that grew
        // since the walk must not push the running total past the bar.
        done += file.size
        report(done, label)
      }
    })
  })

  report(plan.bytes, '')
}

function pipeBetween(
  source: SFTPWrapper,
  target: SFTPWrapper,
  file: TransferItem,
  onChunk: (bytes: number) => void
): Promise<void> {
  return new Promise((resolve, reject) => {
    const read = source.createReadStream(file.from)
    const write = target.createWriteStream(file.to)
    let settled = false

    const fail = (err: Error) => {
      if (settled) return
      settled = true
      read.destroy()
      write.destroy()
      reject(err)
    }

    read.on('data', (chunk: string | Buffer) => onChunk(chunk.length))
    read.on('error', fail)
    write.on('error', fail)
    // `close` rather than `finish`: the bytes are only on the far side once the
    // handle is shut, and a failure to close is a failure to transfer.
    write.on('close', () => { if (!settled) { settled = true; resolve() } })
    read.pipe(write)
  })
}
