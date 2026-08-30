import fs from 'fs'
import path from 'path'
import { SFTPWrapper } from 'ssh2'
import { ServerConfig, NEVER_TRANSFERRED_DIRS } from '../shared/types'
import { withSftp } from './ssh-pool'

/**
 * Recursive downloads. `sftpDownload` in ssh-manager moves one file; a folder
 * needs the tree walked first so the progress bar has a total it can actually
 * reach, and so every directory exists before a file is written into it.
 */

const S_IFMT = 0o170000
const S_IFDIR = 0o040000

export interface DownloadItem {
  remote: string
  local: string
  size: number
}

export interface DownloadPlan {
  files: DownloadItem[]
  /** Directories to create, parents first — an empty one has no file to make it. */
  dirs: string[]
  bytes: number
  /** Targets left where they are because they are regenerated build junk. */
  skipped: number
}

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

async function walkInto(
  sftp: SFTPWrapper,
  remoteDir: string,
  localDir: string,
  plan: DownloadPlan
): Promise<void> {
  plan.dirs.push(localDir)
  for (const item of await readdirP(sftp, remoteDir)) {
    const remote = `${remoteDir === '/' ? '' : remoteDir}/${item.filename}`
    const local = path.join(localDir, item.filename)
    // readdir reports the link itself, so a symlink is fetched as the file it
    // points at and never walked into — that is what keeps a link pointing back
    // up its own tree from turning the walk into an endless one.
    if (((item.attrs.mode ?? 0) & S_IFMT) === S_IFDIR) {
      // Build junk is left on the server for the same reason an upload leaves
      // it behind: what arrives is bytecode for somebody else's interpreter.
      if (NEVER_TRANSFERRED_DIRS.has(item.filename)) continue
      await walkInto(sftp, remote, local, plan)
    } else {
      plan.files.push({ remote, local, size: item.attrs.size ?? 0 })
    }
  }
}

/** What downloading `targets` would write locally, and how many bytes that is. */
export function planDownload(
  server: ServerConfig,
  targets: Array<{ remote: string; local: string }>
): Promise<DownloadPlan> {
  return withSftp(server, async sftp => {
    const plan: DownloadPlan = { files: [], dirs: [], bytes: 0, skipped: 0 }
    for (const target of targets) {
      // One picked on its own is turned away too, so selecting it explicitly
      // does not quietly do what walking into it refuses to.
      if (NEVER_TRANSFERRED_DIRS.has(path.basename(target.remote))) {
        plan.skipped += 1
        continue
      }
      const st = await statP(sftp, target.remote)
      if (st.isDirectory) await walkInto(sftp, target.remote, target.local, plan)
      else plan.files.push({ remote: target.remote, local: target.local, size: st.size })
    }
    plan.bytes = plan.files.reduce((sum, f) => sum + f.size, 0)
    return plan
  })
}

/**
 * Runs a plan. `onProgress` is handed the running byte total and the file that
 * is moving right now, named relative to `relativeTo` so a folder download
 * reports `releases/nginx.conf` rather than the whole path from the drive root.
 */
export async function runDownload(
  server: ServerConfig,
  plan: DownloadPlan,
  relativeTo: string,
  onProgress: (transferred: number, total: number, currentFile: string) => void
): Promise<void> {
  for (const dir of plan.dirs) fs.mkdirSync(dir, { recursive: true })

  let done = 0
  await withSftp(server, async sftp => {
    for (const file of plan.files) {
      fs.mkdirSync(path.dirname(file.local), { recursive: true })
      const label = path.relative(relativeTo, file.local).split(path.sep).join('/')

      await new Promise<void>((resolve, reject) => {
        sftp.fastGet(
          file.remote,
          file.local,
          { step: (transferred: number) => onProgress(done + transferred, plan.bytes, label) },
          err => (err ? reject(err) : resolve())
        )
      })

      // Counted from the plan rather than from what arrived: a file that grew
      // since the walk would otherwise push the running total past the bar.
      done += file.size
      onProgress(done, plan.bytes, label)
    }
  })
  onProgress(plan.bytes, plan.bytes, '')
}
