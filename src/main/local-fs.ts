import fs from 'fs'
import os from 'os'
import path from 'path'
import { shell } from 'electron'
import { SftpEntry } from '../shared/types'

/**
 * The local side of a file pane. Mirrors the SFTP operations in ssh-manager so
 * one view can drive either, and speaks the same `SftpEntry` shape back.
 *
 * Paths cross the bridge in forward slashes on every platform — the renderer
 * splits and joins them the same way for both panes, and only this file knows
 * that `C:/Users/me` has to become `C:\Users\me` before Node sees it. Node
 * itself accepts either separator on Windows; it is the text the user reads,
 * and the string comparisons the renderer makes, that have to stay consistent.
 */

// ---- Path shape ----

export function toDisplayPath(p: string): string {
  return p.split(path.sep).join('/')
}

/** Back to whatever this OS calls a path. */
function native(p: string): string {
  return path.normalize(p)
}

// ---- Reading ----

export function localHomeDir(): string {
  return toDisplayPath(os.homedir())
}

/**
 * Drive roots on Windows, `/` everywhere else. Probing A–Z is what the shell
 * does too; a spun-down or empty removable drive simply fails the check.
 */
export function localRoots(): string[] {
  if (process.platform !== 'win32') return ['/']
  const roots: string[] = []
  for (let i = 0; i < 26; i++) {
    const letter = String.fromCharCode(65 + i)
    try { if (fs.existsSync(`${letter}:\\`)) roots.push(`${letter}:/`) } catch { /* not ready */ }
  }
  return roots
}

export function localList(dirPath: string): SftpEntry[] {
  const dir = native(dirPath)
  const entries: SftpEntry[] = []

  for (const filename of fs.readdirSync(dir)) {
    const full = path.join(dir, filename)
    let st: fs.Stats
    try {
      // stat, not lstat: a link shows what it points at, the way the remote
      // listing does. A broken one still earns a row rather than vanishing.
      st = fs.statSync(full)
    } catch {
      try { st = fs.lstatSync(full) } catch { continue }
    }
    entries.push({
      filename,
      longname: filename,
      attrs: {
        mode: st.mode,
        size: st.size,
        atime: Math.floor(st.atimeMs / 1000),
        mtime: Math.floor(st.mtimeMs / 1000),
      },
      isDirectory: st.isDirectory(),
    })
  }

  return entries.sort((a, b) => {
    if (a.isDirectory !== b.isDirectory) return a.isDirectory ? -1 : 1
    return a.filename.localeCompare(b.filename)
  })
}

export function localExists(p: string): boolean {
  try { return fs.existsSync(native(p)) } catch { return false }
}

export function localIsDirectory(p: string): boolean {
  try { return fs.statSync(native(p)).isDirectory() } catch { return false }
}

/** Which of `names` are already in `dir` — the conflict check before a drop. */
export function localConflicts(dir: string, names: string[]): string[] {
  return names.filter(n => localExists(path.join(native(dir), n)))
}

// ---- Writing ----

export function localMkdir(p: string): void {
  fs.mkdirSync(native(p), { recursive: true })
}

export function localDelete(p: string): void {
  // A link is unlinked, never followed — deleting a shortcut to a folder must
  // not take the folder with it. Matches removeEntry() on the remote side.
  const target = native(p)
  const st = fs.lstatSync(target)
  if (st.isDirectory()) fs.rmSync(target, { recursive: true, force: true })
  else fs.unlinkSync(target)
}

export function localRename(from: string, to: string): void {
  fs.renameSync(native(from), native(to))
}

export async function localOpen(p: string): Promise<void> {
  const error = await shell.openPath(native(p))
  if (error) throw new Error(error)
}

/**
 * `report.txt` beside an existing `report.txt` becomes `report (2).txt`, and a
 * folder keeps its whole name — `my.backup` must not turn into `my (2).backup`.
 */
export function localUniqueName(dir: string, name: string): string {
  const base = native(dir)
  if (!fs.existsSync(path.join(base, name))) return name

  const isDir = localIsDirectory(path.join(base, name))
  const ext = isDir ? '' : path.extname(name)
  const stem = name.slice(0, name.length - ext.length)

  for (let i = 2; i < 1000; i++) {
    const candidate = `${stem} (${i})${ext}`
    if (!fs.existsSync(path.join(base, candidate))) return candidate
  }
  return `${stem} (${Date.now()})${ext}`
}

// ---- Local → local copy (files dropped from the OS onto a local pane) ----

/** Every file under `source`, with the destination each one is headed for. */
function planCopy(source: string, dest: string): Array<{ from: string; to: string; size: number }> {
  const st = fs.statSync(source)
  if (!st.isDirectory()) return [{ from: source, to: dest, size: st.size }]

  const out: Array<{ from: string; to: string; size: number }> = []
  for (const name of fs.readdirSync(source)) {
    out.push(...planCopy(path.join(source, name), path.join(dest, name)))
  }
  // An empty directory has no files to carry it, so it is created up front.
  if (out.length === 0) fs.mkdirSync(dest, { recursive: true })
  return out
}

function copyFileStream(
  from: string,
  to: string,
  onProgress: (bytes: number) => void
): Promise<void> {
  return new Promise((resolve, reject) => {
    fs.mkdirSync(path.dirname(to), { recursive: true })
    const read = fs.createReadStream(from)
    const write = fs.createWriteStream(to)
    let settled = false

    const fail = (err: Error) => {
      if (settled) return
      settled = true
      read.destroy()
      write.destroy()
      reject(err)
    }

    read.on('data', (chunk: string | Buffer) => onProgress(chunk.length))
    read.on('error', fail)
    write.on('error', fail)
    write.on('close', () => { if (!settled) { settled = true; resolve() } })
    read.pipe(write)
  })
}

export async function localCopy(
  sources: string[],
  destDir: string,
  names: string[],
  onProgress: (transferred: number, total: number, currentFile: string) => void
): Promise<void> {
  const base = native(destDir)
  const jobs: Array<{ from: string; to: string; size: number }> = []
  sources.forEach((src, i) => jobs.push(...planCopy(native(src), path.join(base, names[i]))))

  const total = jobs.reduce((sum, j) => sum + j.size, 0)
  let transferred = 0

  for (const job of jobs) {
    const label = toDisplayPath(path.relative(base, job.to))
    await copyFileStream(job.from, job.to, bytes => {
      transferred += bytes
      onProgress(transferred, total, label)
    })
  }
  onProgress(total, total, '')
}
