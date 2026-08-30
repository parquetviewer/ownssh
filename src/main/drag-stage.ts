import fs from 'fs'
import path from 'path'
import { createHash } from 'crypto'
import { ServerConfig, DragTarget, NEVER_TRANSFERRED_DIRS } from '../shared/types'
import { getTempDir } from './file-watcher'
import { planDownload, runDownload } from './sftp-transfer'

/**
 * Staging for drags that leave the app.
 *
 * The OS can only be handed a file that is already on disk, and it never tells
 * us where the drop landed — so a drag to Explorer cannot fetch on demand the
 * way a drop onto a local pane can. What it can do is never block the gesture:
 * the first drag stages in the background while the pointer stays free, and
 * every drag after that starts instantly from the copy left behind.
 *
 * Readiness is answered from this index alone, with no round trip to the
 * server: the renderer already knows the size and mtime the listing showed, so
 * a file whose numbers still match what was staged is good to hand over.
 */

/** How long a staged directory counts as current. */
const DIR_TTL_MS = 60_000

interface StagedEntry {
  localPath: string
  /** What the listing reported when this was staged. -1 for a directory. */
  size: number
  mtime: number
  stagedAt: number
}

const staged = new Map<string, StagedEntry>()

const indexKey = (serverId: string, remotePath: string) => `${serverId}:${remotePath}`

/**
 * Keyed by the full remote path — one host can hold same-named files in
 * different directories, and a drop must never hand over the wrong one.
 */
function stagingDir(serverId: string, remotePath: string): string {
  const hash = createHash('sha1').update(indexKey(serverId, remotePath)).digest('hex').slice(0, 12)
  return path.join(getTempDir(), 'drag', hash)
}

function isCurrent(entry: StagedEntry, target: DragTarget): boolean {
  if (!fs.existsSync(entry.localPath)) return false
  // A directory's own mtime says nothing about a change several levels down,
  // so a staged tree is only trusted for as long as it takes to drag it again.
  if (target.isDirectory) return Date.now() - entry.stagedAt < DIR_TTL_MS
  return entry.size === target.size && entry.mtime === target.mtime
}

/**
 * Local paths for a drag that can start right now, or null when anything in the
 * set still has to be fetched. Pure local bookkeeping — safe to call from the
 * live drag gesture.
 */
export function stagedPaths(serverId: string, targets: DragTarget[]): string[] | null {
  const out: string[] = []
  for (const target of targets) {
    const entry = staged.get(indexKey(serverId, target.path))
    if (!entry || !isCurrent(entry, target)) return null
    out.push(entry.localPath)
  }
  return out
}

/** Fetches everything in `targets` into the staging area and indexes it. */
export async function stageForDrag(
  server: ServerConfig,
  targets: DragTarget[],
  onProgress: (transferred: number, total: number, currentFile: string) => void
): Promise<string[]> {
  const jobs = targets
    // Build junk never leaves the server, so it never reaches the OS either
    .filter(target => !NEVER_TRANSFERRED_DIRS.has(path.basename(target.path)))
    .map(target => {
      const dir = stagingDir(server.id, target.path)
      return { target, dir, local: path.join(dir, path.basename(target.path)) }
    })
  if (jobs.length === 0) return []

  // Planned as one set so the progress bar is measured over the whole drag
  // rather than restarting at every file the user picked up.
  const plans = []
  let total = 0
  for (const job of jobs) {
    const plan = await planDownload(server, [{ remote: job.target.path, local: job.local }])
    plans.push(plan)
    total += plan.bytes
  }

  let done = 0
  for (let i = 0; i < jobs.length; i++) {
    const job = jobs[i]
    // A stale copy of the same path is replaced wholesale — a folder that lost
    // files on the server would otherwise keep them here and drag them along.
    fs.rmSync(job.dir, { recursive: true, force: true })
    fs.mkdirSync(job.dir, { recursive: true })

    const plan = plans[i]
    await runDownload(server, plan, job.dir, (transferred, _planTotal, file) =>
      onProgress(done + transferred, total, file)
    )
    done += plan.bytes

    staged.set(indexKey(server.id, job.target.path), {
      localPath: job.local,
      size: job.target.isDirectory ? -1 : job.target.size,
      mtime: job.target.isDirectory ? -1 : job.target.mtime,
      stagedAt: Date.now(),
    })
  }

  onProgress(total, total, '')
  return jobs.map(j => j.local)
}

/** Drops the whole staging area — called on the way out. */
export function clearDragStaging(): void {
  staged.clear()
  try { fs.rmSync(path.join(getTempDir(), 'drag'), { recursive: true, force: true }) } catch { /* going away anyway */ }
}
