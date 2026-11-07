import React, { useState, useEffect, useCallback, useMemo, useRef } from 'react'
import { createPortal } from 'react-dom'
import {
  ServerConfig, SftpEntry, DragTarget, TransferTarget, ConflictPolicy,
  NEVER_TRANSFERRED_DIRS, neverTransferredNote,
} from '../../shared/types'
import { FsBackend, remoteBackend, localBackend } from '../fs-backend'
import {
  REMOTE_DRAG_TYPE, RemoteDrag, beginRemoteDrag, endRemoteDrag,
  markHandledInApp, currentRemoteDrag,
} from '../drag-session'

interface Props {
  /** A remote pane. Exactly one of these two is given. */
  server?: ServerConfig
  /** A local pane, starting here or at the home directory. */
  localPath?: string
}

interface TransferItem {
  id: string
  direction: 'up' | 'down' | 'across'
  /** One file name, or "3 items" for a set. */
  label: string
  /** Where it is headed, or what stage it is at. */
  detail?: string
  pct: number
  status: 'running' | 'done' | 'skipped' | 'error'
  error?: string
  /** Bytes moved so far and the total the transfer was measured at. */
  transferred?: number
  total?: number
  /** File inside the folder that is moving right now. */
  currentFile?: string
  /** When this row last heard anything — one that has gone quiet can be hidden. */
  updatedAt: number
}

type ConflictChoice = ConflictPolicy | 'cancel'

interface ConflictPrompt {
  conflicting: string[]
  total: number
  /** Only a destination this app names itself can rename around a clash. */
  keepBoth: boolean
  resolve: (choice: ConflictChoice) => void
}

type SortColumn = 'name' | 'size' | 'mtime'
interface SortState {
  column: SortColumn
  dir: 'asc' | 'desc'
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`
  return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GB`
}

function formatDate(ts: number): string {
  return new Date(ts * 1000).toLocaleString()
}

const baseName = (p: string): string => p.split('/').filter(Boolean).pop() ?? p

/**
 * Splits off what is never transferred. The main process skips these too, but
 * only after the user has picked a destination — refusing here answers before
 * any dialog opens or a drag starts, and says why.
 */
function splitNeverTransferred<T extends { path: string }>(targets: T[]): { moving: T[]; refused: string[] } {
  const moving: T[] = []
  const refused: string[] = []
  for (const t of targets) {
    if (NEVER_TRANSFERRED_DIRS.has(baseName(t.path))) refused.push(baseName(t.path))
    else moving.push(t)
  }
  return { moving, refused }
}

const newId = (prefix: string) => `${prefix}-${Date.now()}-${Math.random().toString(36).slice(2)}`

/**
 * How long a running row may say nothing before it is offered a ✕. Generous on
 * purpose: one enormous file only reports on the whole percent, so a slow link
 * can genuinely be quiet for a while — and the ✕ only hides a row, so offering
 * it to a transfer that turns out to be alive costs nothing.
 */
const STALL_MS = 30_000

/** Identifies a set of drag targets together with the state the listing showed. */
const dragKey = (targets: DragTarget[]): string =>
  targets.map(t => `${t.path}:${t.size}:${t.mtime}`).join('|')

export default function FilePane({ server, localPath }: Props) {
  // Rebuilt every render so an edited server config takes effect at once; the
  // ref is what async callbacks read, and `backendId` is what effects key on.
  const backend: FsBackend = server ? remoteBackend(server) : localBackend(localPath)
  const backendId = backend.id
  const backendRef = useRef(backend)
  backendRef.current = backend

  const [currentPath, setCurrentPath] = useState<string | null>(null)
  const [pathInput, setPathInput] = useState('')
  const [entries, setEntries] = useState<SftpEntry[]>([])
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [newDirName, setNewDirName] = useState('')
  const [showNewDir, setShowNewDir] = useState(false)
  const [notifications, setNotifications] = useState<Array<{ id: string; localPath: string; remotePath: string; server: ServerConfig; filename: string }>>([])
  const [uploadingNotifs, setUploadingNotifs] = useState<Set<string>>(new Set())
  const [dragOver, setDragOver] = useState(false)
  const [renamingFile, setRenamingFile] = useState<string | null>(null)
  const [renameValue, setRenameValue] = useState('')
  const [transfers, setTransfers] = useState<TransferItem[]>([])
  const [conflicts, setConflicts] = useState<ConflictPrompt[]>([])
  const [listCtxMenu, setListCtxMenu] = useState<{ x: number; y: number } | null>(null)
  const [entryCtxMenu, setEntryCtxMenu] = useState<{ x: number; y: number; filename: string } | null>(null)
  const [pendingDelete, setPendingDelete] = useState<string[] | null>(null)
  const [deleting, setDeleting] = useState(false)
  const [sort, setSort] = useState<SortState>({ column: 'name', dir: 'asc' })
  const [roots, setRoots] = useState<string[]>([])

  // Track current path in a ref so async callbacks see the latest value
  const currentPathRef = useRef<string | null>(null)
  useEffect(() => { currentPathRef.current = currentPath }, [currentPath])

  // The entry a shift-range is measured from — see selectEntry
  const anchorRef = useRef<string | null>(null)
  const dropRef = useRef<HTMLDivElement>(null)

  // Identifies this pane to a drag, so dropping onto the pane it came from does
  // nothing instead of downloading a folder onto itself.
  const paneId = useRef(newId('pane'))

  // Sets already staged for a drop outside the app, keyed by dragKey — the
  // second drag of the same files starts instantly instead of fetching again.
  const stagedRef = useRef<Map<string, string[]>>(new Map())

  const showError = (e: unknown) => setError(e instanceof Error ? e.message : String(e))

  // ---- Listing ----

  const loadDir = useCallback(async (p: string) => {
    setLoading(true)
    setError('')
    try {
      const list = await backendRef.current.list(p)
      setEntries(list)
      setCurrentPath(p)
      setPathInput(p)
      setSelected(new Set())
      anchorRef.current = null
    } catch (e: unknown) {
      showError(e)
    } finally {
      setLoading(false)
    }
  }, [])

  const refreshIfStillHere = useCallback((targetPath: string) => {
    if (currentPathRef.current === targetPath) loadDir(targetPath)
  }, [loadDir])

  useEffect(() => {
    let cancelled = false
    const start = server?.initialPath?.trim()
    if (start) {
      loadDir(start)
      return
    }
    backendRef.current.homeDir()
      .then(home => { if (!cancelled) loadDir(home) })
      .catch(() => { if (!cancelled) loadDir('/') })
    return () => { cancelled = true }
  }, [backendId]) // eslint-disable-line react-hooks/exhaustive-deps

  // Drive letters only mean something on a local pane, and only on Windows
  useEffect(() => {
    if (backend.kind !== 'local') return
    window.api.localRoots().then(setRoots).catch(() => setRoots([]))
  }, [backend.kind])

  // ---- Transfer progress ----

  const patchTransfer = useCallback((id: string, patch: Partial<TransferItem>) => {
    setTransfers(prev => prev.map(t => (t.id === id ? { ...t, ...patch, updatedAt: Date.now() } : t)))
  }, [])

  const onProgress = useCallback((id: string, pct: number, transferred: number, total: number, file: string) => {
    setTransfers(prev => {
      // Every pane hears every transfer; returning the same array leaves the
      // ones that are not ours untouched instead of re-rendering on each tick.
      if (!prev.some(t => t.id === id)) return prev
      return prev.map(t => (t.id === id
        ? {
          ...t, pct, transferred, total, currentFile: file || undefined,
          status: 'running' as const, updatedAt: Date.now(),
        }
        : t))
    })
  }, [])

  useEffect(() => window.api.onTransferProgress(onProgress), [onProgress])
  useEffect(() => window.api.onUploadProgress(onProgress), [onProgress])

  /** Clears finished rows a few seconds after they stop moving. */
  const sweepTransfers = () => {
    setTimeout(() => {
      setTransfers(prev => prev.filter(t => t.status === 'error' || t.status === 'running'))
    }, 4000)
  }

  const startTransfer = (direction: TransferItem['direction'], label: string, detail?: string): string => {
    const id = newId('tx')
    setTransfers(prev => [...prev, {
      id, direction, label, detail, pct: 0, status: 'running', updatedAt: Date.now(),
    }])
    return id
  }

  // A row that has gone quiet gets a way out, so nothing can sit on screen for
  // good. The clock only runs while something is still supposed to be moving,
  // and it is what makes the ✕ appear without anything being clicked first.
  const [now, setNow] = useState(() => Date.now())
  const anyRunning = transfers.some(t => t.status === 'running')
  useEffect(() => {
    if (!anyRunning) return
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [anyRunning])

  useEffect(() => window.api.onFileChanged((changedLocal, remotePath, srv) => {
    if (!server || srv.id !== server.id) return
    setNotifications(prev => {
      if (prev.find(n => n.localPath === changedLocal)) return prev
      return [...prev, { id: newId('n'), localPath: changedLocal, remotePath, server: srv, filename: baseName(remotePath) }]
    })
  }), [server?.id]) // eslint-disable-line react-hooks/exhaustive-deps

  // ---- Navigation ----

  const goUp = () => {
    if (!currentPath) return
    const up = backend.parent(currentPath)
    if (up) loadDir(up)
  }

  const handleDoubleClick = async (entry: SftpEntry) => {
    if (!currentPath) return
    const full = backend.join(currentPath, entry.filename)
    if (entry.isDirectory) {
      loadDir(full)
      return
    }
    if (!server) {
      try { await backend.open(full) } catch (e: unknown) { showError(e) }
      return
    }
    // Opening a remote file is a download first, so it gets a row like one
    const id = startTransfer('down', entry.filename, 'Opening…')
    try {
      await window.api.fileOpen(server, full, id)
      patchTransfer(id, { pct: 100, status: 'done', detail: undefined })
      sweepTransfers()
    } catch (err: unknown) {
      patchTransfer(id, { status: 'error', error: err instanceof Error ? err.message : String(err) })
    }
  }

  // ---- Toolbar actions ----

  /** Everything selected, folders included — a folder is fetched recursively. */
  const selectedTargets = (): TransferTarget[] => {
    if (!currentPath) return []
    return sortedEntries
      .filter(en => selected.has(en.filename))
      .map(en => ({ path: backend.join(currentPath, en.filename), isDirectory: en.isDirectory }))
  }

  const handleDownload = async () => {
    if (!server) return
    const { moving: targets, refused } = splitNeverTransferred(selectedTargets())
    setError(refused.length > 0 ? neverTransferredNote(refused) : '')
    if (targets.length === 0) return

    const label = targets.length === 1 ? baseName(targets[0].path) : `${targets.length} items`
    const id = startTransfer('down', label)
    try {
      const result = await window.api.sftpDownload(server, targets, id)
      // Nothing saved and nothing skipped means the dialog was dismissed
      if (result.saved === 0 && result.skipped === 0) {
        setTransfers(prev => prev.filter(t => t.id !== id))
        return
      }
      patchTransfer(id, {
        pct: 100,
        status: result.saved === 0 ? 'skipped' : 'done',
        detail: result.skipped > 0 ? `${result.skipped} skipped` : undefined,
      })
      sweepTransfers()
    } catch (err: unknown) {
      patchTransfer(id, { status: 'error', error: err instanceof Error ? err.message : String(err) })
    }
  }

  const handleUpload = async () => {
    if (!currentPath || !server) return
    const snap = currentPath
    await window.api.sftpUpload(server, currentPath)
    refreshIfStillHere(snap)
  }

  /** Opens the confirmation for whatever is selected (or a single entry). */
  const requestDelete = (names: string[]) => {
    if (names.length > 0 && currentPath) setPendingDelete(names)
  }

  const performDelete = async () => {
    const names = pendingDelete
    setPendingDelete(null)
    if (!names || !currentPath) return

    const snap = currentPath
    setDeleting(true)
    const failed: string[] = []

    for (const name of names) {
      try {
        await backend.remove(backend.join(snap, name))
      } catch (e: unknown) {
        failed.push(`${name}: ${e instanceof Error ? e.message : String(e)}`)
      }
    }

    setDeleting(false)
    setSelected(new Set())
    setError(failed.length > 0 ? `Could not delete — ${failed.join('; ')}` : '')
    refreshIfStillHere(snap)
  }

  const handleMkdir = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!newDirName.trim() || !currentPath) return
    const snap = currentPath
    try {
      await backend.mkdir(backend.join(snap, newDirName.trim()))
      setNewDirName('')
      setShowNewDir(false)
      refreshIfStillHere(snap)
    } catch (e: unknown) { showError(e) }
  }

  const commitRename = async () => {
    if (!renamingFile || !renameValue.trim() || renameValue === renamingFile || !currentPath) {
      setRenamingFile(null)
      return
    }
    const snap = currentPath
    try {
      await backend.rename(backend.join(snap, renamingFile), backend.join(snap, renameValue.trim()))
    } catch (e: unknown) { showError(e) }
    setRenamingFile(null)
    refreshIfStillHere(snap)
  }

  // ---- Conflicts ----

  /**
   * Queues a question and waits for its answer. Transfers arrive whenever they
   * arrive, so two of them can need asking at once — with a single slot the
   * second question replaced the first, and whatever was waiting on the replaced
   * one never heard back and sat at 0% for good.
   */
  const askConflict = (prompt: Omit<ConflictPrompt, 'resolve'>): Promise<ConflictChoice> =>
    new Promise<ConflictChoice>(resolve => setConflicts(prev => [...prev, { ...prompt, resolve }]))

  /** Answers the question on screen and lets the next one through. */
  const answerConflict = (choice: ConflictChoice) => {
    const current = conflicts[0]
    setConflicts(prev => prev.slice(1))
    current?.resolve(choice)
  }

  /**
   * Asks once for the whole set, or returns 'replace' when nothing clashes. An
   * upload does its own, because it needs the per-file answers rather than one
   * verdict.
   *
   * `side` is where `dir` lives, said by the caller rather than read off this
   * pane: a drop into Explorer is run by the server pane it was dragged out of,
   * and asking that server about `D:/…` only ever got back "No such file".
   */
  const resolveConflicts = async (side: 'local' | 'remote', dir: string, names: string[]): Promise<ConflictChoice> => {
    if (side === 'remote' && !server) throw new Error('No server to check against')
    const clashes = side === 'local'
      ? await window.api.localConflicts(dir, names)
      : await window.api.sftpConflicts(server!, dir, names)

    if (clashes.length === 0) return 'replace'
    return askConflict({ conflicting: clashes, total: names.length, keepBoth: true })
  }

  // ---- Drag out of this pane ----
  //
  // Nothing is fetched when the drag starts. A drop onto a local pane knows its
  // own destination, so it downloads straight there — that is the lazy path,
  // and it is the one that handles conflicts and shows progress.
  //
  // A drop outside the window has no destination to offer: the OS only accepts
  // files that already exist and never says where the drop landed. So the
  // question is asked the other way round — which folder is the window under
  // the pointer showing? — and the answer is downloaded into directly. Only
  // when nothing can be identified does it fall back to staging copies for a
  // second drag.

  const dragTargets = (entry: SftpEntry): DragTarget[] => {
    if (!currentPath) return []
    // Pressing an entry does not select it — the click never lands once a drag
    // starts — so an entry outside the selection stands for itself, the way it
    // does in a file manager.
    const chosen = selected.has(entry.filename)
      ? sortedEntries.filter(en => selected.has(en.filename))
      : [entry]
    return chosen.map(en => ({
      path: backend.join(currentPath, en.filename),
      isDirectory: en.isDirectory,
      size: en.attrs.size,
      mtime: en.attrs.mtime,
    }))
  }

  const handleDragStart = (e: React.DragEvent, entry: SftpEntry) => {
    let targets = dragTargets(entry)
    if (targets.length === 0) return

    // A local pane already holds the bytes — the OS can have them right away.
    if (backend.kind === 'local') {
      e.preventDefault()
      window.api.sftpStartDrag(targets.map(t => t.path)).catch(showError)
      return
    }

    // Whatever is never transferred does not ride along. With nothing else
    // picked up there is no drag at all, only the reason.
    const { moving, refused } = splitNeverTransferred(targets)
    setError(refused.length > 0 ? neverTransferredNote(refused) : '')
    if (moving.length === 0) {
      e.preventDefault()
      return
    }
    targets = moving

    const staged = stagedRef.current.get(dragKey(targets))
    if (staged) {
      e.preventDefault()
      window.api.sftpStartDrag(staged).catch(showError)
      return
    }

    // The drag carries a description of what was picked up, nothing more;
    // whoever accepts it decides what actually has to be transferred.
    e.dataTransfer.setData(REMOTE_DRAG_TYPE, String(targets.length))
    e.dataTransfer.effectAllowed = 'copy'
    beginRemoteDrag({ server: server!, originId: paneId.current, targets })
  }

  const dragLabel = (drag: RemoteDrag): string =>
    drag.targets.length === 1 ? baseName(drag.targets[0].path) : `${drag.targets.length} items`

  const handleDragEnd = (e: React.DragEvent) => {
    const { drag, handledInApp } = endRemoteDrag()
    if (!drag || handledInApp) return
    // A drag let go or escaped inside the app ends on these coordinates and
    // fetches nothing. Only one that left the window was aimed at something.
    const outside = e.clientX <= 0 || e.clientY <= 0
      || e.clientX >= window.innerWidth || e.clientY >= window.innerHeight
    if (!outside) return
    // Read here: these belong to the event, not to the async work below
    deliverOutside(drag, e.screenX, e.screenY)
  }

  /**
   * The destination was already pointed at, so it does not get asked for a
   * second time. If the window let go over is showing a folder, the files go
   * straight into it; only a target that cannot be identified falls back to
   * staging copies for another drag. The row goes up before the lookup — a
   * silent second after letting go is what makes anyone drag again.
   */
  const deliverOutside = async (drag: RemoteDrag, screenX: number, screenY: number) => {
    const id = startTransfer('down', dragLabel(drag), 'Finding where you dropped it…')
    const folder = await window.api.dropFolderAt(screenX, screenY).catch(() => null)
    if (folder) await downloadInto(drag, folder, id)
    else await stageForOsDrag(drag, id)
  }

  const stageForOsDrag = async (drag: RemoteDrag, existingId?: string) => {
    const key = dragKey(drag.targets)
    const id = existingId ?? startTransfer('down', dragLabel(drag))
    const ready = { pct: 100, status: 'done' as const, detail: 'Ready — drag it out again to drop it' }

    const alreadyStaged = await window.api.sftpDragReady(drag.server.id, drag.targets).catch(() => null)
    if (alreadyStaged) {
      stagedRef.current.set(key, alreadyStaged)
      patchTransfer(id, ready)
      sweepTransfers()
      return
    }

    patchTransfer(id, { detail: 'Could not tell where that landed — preparing a copy' })
    try {
      const localPaths = await window.api.sftpStageDrag(drag.server, drag.targets, id)
      stagedRef.current.set(key, localPaths)
      patchTransfer(id, ready)
      sweepTransfers()
    } catch (err: unknown) {
      patchTransfer(id, { status: 'error', error: err instanceof Error ? err.message : String(err) })
    }
  }

  // ---- Drop into this pane ----

  const acceptsDrag = (e: React.DragEvent): boolean => {
    const types = e.dataTransfer.types
    // Either side can take what a remote pane picked up: a local pane downloads
    // it, another server has it relayed through here. Whether this particular
    // drop makes sense is settled on the drop, where the payload is readable.
    if (types.includes(REMOTE_DRAG_TYPE)) return true
    return types.includes('Files')
  }

  const handleDragOverPanel = (e: React.DragEvent) => {
    if (!acceptsDrag(e)) return
    e.preventDefault()
    e.dataTransfer.dropEffect = 'copy'
    setDragOver(true)
  }

  const handleDragLeavePanel = (e: React.DragEvent) => {
    if (!dropRef.current?.contains(e.relatedTarget as Node)) setDragOver(false)
  }

  const handleDropPanel = async (e: React.DragEvent) => {
    if (!acceptsDrag(e)) return
    e.preventDefault()
    setDragOver(false)
    if (!currentPath) return

    const remote = currentRemoteDrag()
    if (remote) {
      markHandledInApp()
      await receiveRemoteDrop(remote, currentPath)
      return
    }

    const files = Array.from(e.dataTransfer.files)
    if (files.length === 0) return
    if (backend.kind === 'local') await receiveLocalCopy(files, currentPath)
    else await receiveUpload(files, currentPath)
  }

  /** Files picked up in a remote pane, dropped here — fetched now, not before. */
  const receiveRemoteDrop = async (drag: RemoteDrag, destPath: string) => {
    if (drag.originId === paneId.current) return

    if (backend.kind === 'local') {
      await downloadInto(drag, destPath)
      refreshIfStillHere(destPath)
      return
    }

    const refusal = refuseSelfCopy(drag, destPath)
    if (refusal) { setError(refusal); return }
    await copyInto(drag, destPath)
    refreshIfStillHere(destPath)
  }

  /**
   * A copy that would read and write the same paths. Landing an entry back in
   * the folder it came from would overwrite it with itself, and a folder
   * dropped inside its own tree would copy a snapshot of itself into itself —
   * neither is what the gesture meant.
   */
  const refuseSelfCopy = (drag: RemoteDrag, destPath: string): string | null => {
    if (!server || drag.server.id !== server.id) return null

    const parentOf = (p: string) => p.slice(0, p.lastIndexOf('/')) || '/'
    if (drag.targets.some(t => parentOf(t.path) === destPath)) {
      return 'Those are already in this folder.'
    }
    const inside = drag.targets.find(t => t.isDirectory && destPath.startsWith(t.path + '/'))
    if (inside) return baseName(inside.path) + ' cannot be copied into itself.'
    return null
  }

  /** Server to server — relayed through this machine, never touching the disk. */
  const copyInto = async (drag: RemoteDrag, destPath: string) => {
    if (!server) return
    const id = startTransfer('across', dragLabel(drag), drag.server.name + ' -> ' + destPath)
    const names = drag.targets.map(t => baseName(t.path))

    let choice: ConflictChoice
    try {
      choice = await resolveConflicts('remote', destPath, names)
    } catch (err: unknown) {
      patchTransfer(id, { status: 'error', error: err instanceof Error ? err.message : String(err) })
      return
    }
    if (choice === 'cancel') {
      setTransfers(prev => prev.filter(t => t.id !== id))
      return
    }

    try {
      const result = await window.api.sftpCopyRemote(
        drag.server, drag.targets, server, destPath, choice, id
      )
      patchTransfer(id, {
        pct: 100,
        status: result.saved === 0 ? 'skipped' : 'done',
        detail: result.skipped > 0 ? destPath + ' · ' + result.skipped + ' skipped' : destPath,
      })
      sweepTransfers()
    } catch (err: unknown) {
      patchTransfer(id, { status: 'error', error: err instanceof Error ? err.message : String(err) })
    }
  }

  /**
   * Fetches what a drag was carrying into a folder on this machine. A drop that
   * left the window already has a row on screen and hands its id in, so the
   * "where did that land" line turns into the transfer instead of stacking.
   */
  const downloadInto = async (drag: RemoteDrag, destPath: string, existingId?: string) => {
    const id = existingId ?? startTransfer('down', dragLabel(drag), destPath)
    // Where it is headed is named before anything is asked: a row still saying
    // it is looking for the drop while a question waits behind it reads as a
    // hang, which is exactly what a lost question used to be.
    patchTransfer(id, { detail: destPath })

    const names = drag.targets.map(t => baseName(t.path))
    let choice: ConflictChoice
    try {
      // A download always lands on this machine, whichever pane runs it
      choice = await resolveConflicts('local', destPath, names)
    } catch (err: unknown) {
      patchTransfer(id, { status: 'error', error: err instanceof Error ? err.message : String(err) })
      return
    }
    if (choice === 'cancel') {
      setTransfers(prev => prev.filter(t => t.id !== id))
      return
    }

    try {
      const result = await window.api.sftpDownloadTo(drag.server, drag.targets, destPath, choice, id)
      patchTransfer(id, {
        pct: 100,
        status: result.saved === 0 ? 'skipped' : 'done',
        detail: result.skipped > 0 ? `${destPath} · ${result.skipped} skipped` : destPath,
      })
      sweepTransfers()
    } catch (err: unknown) {
      patchTransfer(id, { status: 'error', error: err instanceof Error ? err.message : String(err) })
    }
  }

  /** OS files dropped onto a local pane — a plain copy. */
  const receiveLocalCopy = async (files: File[], destPath: string) => {
    const sources = files.map(f => f.path).filter(Boolean)
    if (sources.length === 0) return

    let choice: ConflictChoice
    try {
      choice = await resolveConflicts('local', destPath, sources.map(baseName))
    } catch (e: unknown) { showError(e); return }
    if (choice === 'cancel') return

    const label = sources.length === 1 ? baseName(sources[0]) : `${sources.length} items`
    const id = startTransfer('down', label, destPath)
    try {
      const result = await window.api.localCopyIn(destPath, sources, choice, id)
      patchTransfer(id, {
        pct: 100,
        status: result.saved === 0 ? 'skipped' : 'done',
        detail: result.skipped > 0 ? `${destPath} · ${result.skipped} skipped` : destPath,
      })
      sweepTransfers()
    } catch (err: unknown) {
      patchTransfer(id, { status: 'error', error: err instanceof Error ? err.message : String(err) })
    }
    refreshIfStillHere(destPath)
  }

  /** OS files dropped onto a remote pane — conflicts once, then all in parallel. */
  const receiveUpload = async (files: File[], destPath: string) => {
    if (!server) return

    const dropped = files.map(f => ({
      id: newId('upload'),
      localPath: f.path,
      filename: f.name,
      remotePath: backend.join(destPath, f.name),
    }))

    // One dropped on its own is turned away for the same reason the recursive
    // upload leaves behind every one it meets inside a tree
    const refused = dropped.filter(f => NEVER_TRANSFERRED_DIRS.has(f.filename))
    const candidates = dropped.filter(f => !NEVER_TRANSFERRED_DIRS.has(f.filename))
    setError(refused.length > 0 ? neverTransferredNote(refused.map(f => f.filename)) : '')
    if (candidates.length === 0) return

    const existing = await Promise.all(candidates.map(f => backend.exists(f.remotePath)))
    const conflicting = candidates.filter((_, i) => existing[i]).map(f => f.filename)

    let choice: ConflictChoice = 'replace'
    if (conflicting.length > 0) {
      choice = await askConflict({ conflicting, total: candidates.length, keepBoth: false })
      if (choice === 'cancel') return
    }

    // Uploads have no rename-around, so "keep both" is not offered on this side
    const toUpload = candidates.filter((_, i) => !existing[i] || choice === 'replace')
    const toSkip = candidates.filter((_, i) => existing[i] && choice === 'skip')

    setTransfers(prev => [
      ...prev,
      ...toUpload.map(f => ({
        id: f.id, direction: 'up' as const, label: f.filename, detail: destPath,
        pct: 0, status: 'running' as const, updatedAt: Date.now(),
      })),
      ...[...toSkip, ...refused].map(f => ({
        id: f.id, direction: 'up' as const, label: f.filename,
        pct: 100, status: 'skipped' as const, updatedAt: Date.now(),
      })),
    ])

    await Promise.all(toUpload.map(async f => {
      try {
        await window.api.sftpUploadWithProgress(server, f.localPath, f.remotePath, f.id)
        patchTransfer(f.id, { pct: 100, status: 'done' })
      } catch (err: unknown) {
        patchTransfer(f.id, { status: 'error', error: err instanceof Error ? err.message : String(err) })
      }
    }))

    refreshIfStillHere(destPath)
    sweepTransfers()
  }

  // ---- Notification upload ----
  const uploadNotif = async (notif: typeof notifications[0]) => {
    setUploadingNotifs(prev => new Set([...prev, notif.id]))
    const snap = currentPath
    try {
      await window.api.fileUploadAtomic(notif.server, notif.localPath, notif.remotePath)
      setNotifications(prev => prev.filter(n => n.id !== notif.id))
      if (snap) refreshIfStillHere(snap)
    } catch (e: unknown) {
      showError(e)
    } finally {
      setUploadingNotifs(prev => { const s = new Set(prev); s.delete(notif.id); return s })
    }
  }

  // ---- Sorting ----
  // Directories stay grouped first regardless of the column, the way file
  // managers do it; the chosen column orders within each group.
  const sortedEntries = useMemo(() => {
    const dir = sort.dir === 'asc' ? 1 : -1
    const byName = (a: SftpEntry, b: SftpEntry) =>
      a.filename.localeCompare(b.filename, undefined, { numeric: true, sensitivity: 'base' })
    return [...entries].sort((a, b) => {
      if (a.isDirectory !== b.isDirectory) return a.isDirectory ? -1 : 1
      switch (sort.column) {
        // Ties (directories have no size) fall back to the name so the order
        // stays predictable instead of following the listing order.
        case 'size': return (a.attrs.size - b.attrs.size) * dir || byName(a, b)
        case 'mtime': return (a.attrs.mtime - b.attrs.mtime) * dir || byName(a, b)
        default: return byName(a, b) * dir
      }
    })
  }, [entries, sort])

  const toggleSort = (column: SortColumn) => {
    setSort(prev => prev.column === column
      ? { column, dir: prev.dir === 'asc' ? 'desc' : 'asc' }
      // Newest and biggest first are the useful defaults for those columns
      : { column, dir: column === 'name' ? 'asc' : 'desc' })
  }

  // ---- Selection ----
  // Lives below the sorting because a shift-range covers what is on screen, so
  // it is measured over the sorted order rather than the listing order.
  // Plain and ctrl clicks move the anchor, shift ones leave it where it is —
  // that is what lets the same range be stretched and shrunk from one end.
  const selectEntry = (filename: string, e: React.MouseEvent) => {
    const additive = e.ctrlKey || e.metaKey
    const from = sortedEntries.findIndex(en => en.filename === anchorRef.current)
    const to = sortedEntries.findIndex(en => en.filename === filename)

    if (e.shiftKey && from !== -1 && to !== -1) {
      const range = sortedEntries.slice(Math.min(from, to), Math.max(from, to) + 1).map(en => en.filename)
      setSelected(prev => new Set(additive ? [...prev, ...range] : range))
      return
    }

    anchorRef.current = filename
    if (additive) {
      setSelected(prev => { const s = new Set(prev); s.has(filename) ? s.delete(filename) : s.add(filename); return s })
    } else {
      setSelected(new Set([filename]))
    }
  }

  // ---- Context menus (rendered via portal to avoid clipping) ----

  const listCtxItems = [
    { icon: '📁', label: 'New folder', action: () => { setShowNewDir(true); setListCtxMenu(null) } },
    ...(backend.kind === 'remote'
      ? [{ icon: '↑', label: 'Upload file', action: () => { handleUpload(); setListCtxMenu(null) } }]
      : []),
    { icon: '↺', label: 'Refresh', action: () => { if (currentPath) loadDir(currentPath); setListCtxMenu(null) } },
  ]

  const ctxMenuEl = listCtxMenu ? createPortal(
    <>
      <div style={{ position: 'fixed', inset: 0, zIndex: 9998 }}
        onClick={() => setListCtxMenu(null)}
        onContextMenu={e => { e.preventDefault(); setListCtxMenu(null) }}
      />
      <div className="ctx-menu" style={{ position: 'fixed', left: listCtxMenu.x, top: listCtxMenu.y, zIndex: 9999, minWidth: 190 }}>
        {listCtxItems.map(item => (
          <button key={item.label} onClick={item.action} className="ctx-item">
            <span style={{ width: 18, textAlign: 'center', flexShrink: 0, color: 'var(--text-dim)' }}>{item.icon}</span>
            {item.label}
          </button>
        ))}
      </div>
    </>,
    document.body
  ) : null

  // Right-clicking an entry acts on the whole selection when the entry is part
  // of it, and on that single entry otherwise — the usual file manager rule.
  const entryMenuTargets = entryCtxMenu
    ? (selected.has(entryCtxMenu.filename) ? Array.from(selected) : [entryCtxMenu.filename])
    : []

  const entryCtxMenuEl = entryCtxMenu ? createPortal(
    <>
      <div style={{ position: 'fixed', inset: 0, zIndex: 9998 }}
        onClick={() => setEntryCtxMenu(null)}
        onContextMenu={e => { e.preventDefault(); setEntryCtxMenu(null) }}
      />
      <div className="ctx-menu" style={{ position: 'fixed', left: entryCtxMenu.x, top: entryCtxMenu.y, zIndex: 9999, minWidth: 200 }}>
        {backend.kind === 'remote' && (
          <button
            className="ctx-item"
            onClick={() => { setEntryCtxMenu(null); handleDownload() }}
          >
            <span style={{ width: 18, textAlign: 'center', flexShrink: 0, color: 'var(--text-dim)' }}>↓</span>
            {entryMenuTargets.length > 1 ? `Download ${entryMenuTargets.length} items` : 'Download'}
          </button>
        )}
        <button
          className="ctx-item"
          disabled={entryMenuTargets.length > 1}
          onClick={() => {
            setRenamingFile(entryCtxMenu.filename)
            setRenameValue(entryCtxMenu.filename)
            setEntryCtxMenu(null)
          }}
        >
          <span style={{ width: 18, textAlign: 'center', flexShrink: 0, color: 'var(--text-dim)' }}>✎</span>
          Rename
        </button>
        <button
          className="ctx-item"
          onClick={() => { if (currentPath) loadDir(currentPath); setEntryCtxMenu(null) }}
        >
          <span style={{ width: 18, textAlign: 'center', flexShrink: 0, color: 'var(--text-dim)' }}>↺</span>
          Refresh folder
        </button>
        <div style={{ margin: '4px 8px', borderTop: '1px solid var(--border)' }} />
        <button
          className="ctx-item danger"
          onClick={() => { const targets = entryMenuTargets; setEntryCtxMenu(null); requestDelete(targets) }}
        >
          <span style={{ width: 18, textAlign: 'center', flexShrink: 0 }}>✕</span>
          {entryMenuTargets.length > 1 ? `Delete ${entryMenuTargets.length} items` : 'Delete'}
        </button>
      </div>
    </>,
    document.body
  ) : null

  const dropLabel = currentRemoteDrag()
    ? `Drop to ${backend.kind === 'local' ? 'download' : 'copy'} → ${currentPath ?? '…'}`
    : `Drop to ${backend.kind === 'local' ? 'copy' : 'upload'} → ${currentPath ?? '…'}`

  return (
    <div ref={dropRef} className="sftp-view" style={{ position: 'relative' }}
      onDragOver={handleDragOverPanel}
      onDragLeave={handleDragLeavePanel}
      onDrop={handleDropPanel}
    >
      {/* Loading overlay */}
      {(loading || deleting) && (
        <div style={{
          position: 'absolute', inset: 0, zIndex: 60,
          background: 'rgba(22,22,30,0.55)',
          display: 'flex', alignItems: 'center', justifyContent: 'center',
          cursor: 'wait', backdropFilter: 'blur(1px)',
        }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, color: 'var(--text-dim)', fontSize: 13 }}>
            <Spinner /> {deleting ? 'Deleting…' : 'Loading…'}
          </div>
        </div>
      )}

      {/* Drop overlay */}
      {dragOver && (
        <div style={{
          position: 'absolute', inset: 0, zIndex: 50,
          background: 'rgba(122,162,247,0.1)', border: '2px dashed var(--accent)',
          borderRadius: 4, display: 'flex', alignItems: 'center', justifyContent: 'center', pointerEvents: 'none',
        }}>
          <div style={{ fontSize: 20, color: 'var(--accent)', fontWeight: 600 }}>{dropLabel}</div>
        </div>
      )}

      {/* Conflict dialog — asked one at a time, the rest of the queue behind it */}
      {conflicts.length > 0 && (
        <ConflictDialog prompt={conflicts[0]} waiting={conflicts.length - 1} onAnswer={answerConflict} />
      )}

      {/* File change notifications */}
      {notifications.length > 0 && (
        <div style={{ padding: '4px 8px', display: 'flex', flexDirection: 'column', gap: 3 }}>
          {notifications.map(n => (
            <div key={n.id} className="sftp-notification" style={{
              display: 'flex', alignItems: 'center', gap: 8, padding: '6px 11px',
              background: 'rgba(224,175,104,0.1)', border: '1px solid rgba(224,175,104,0.25)',
              borderRadius: 'var(--r-md)', fontSize: 12,
            }}>
              <span style={{ color: 'var(--yellow)' }}>⚡</span>
              <span style={{ flex: 1 }}><b>{n.filename}</b> modified locally</span>
              <button className="btn btn-primary" style={{ padding: '2px 10px', fontSize: 11 }}
                disabled={uploadingNotifs.has(n.id)} onClick={() => uploadNotif(n)}>
                {uploadingNotifs.has(n.id) ? 'Uploading…' : '↑ Upload'}
              </button>
              <button className="btn" style={{ padding: '2px 8px', fontSize: 11 }}
                onClick={() => { setNotifications(p => p.filter(x => x.id !== n.id)); window.api.fileStopWatch(n.localPath) }}>
                Dismiss
              </button>
            </div>
          ))}
        </div>
      )}

      {/* Transfer queue */}
      {transfers.length > 0 && (
        <div style={{ padding: '4px 8px', display: 'flex', flexDirection: 'column', gap: 3 }}>
          {transfers.map(t => (
            <TransferRow
              key={t.id}
              item={t}
              stalled={t.status === 'running' && now - t.updatedAt > STALL_MS}
              onDismiss={id => setTransfers(p => p.filter(x => x.id !== id))}
            />
          ))}
        </div>
      )}

      {/* Toolbar */}
      <div className="sftp-toolbar">
        <button className="btn" onClick={goUp} disabled={!currentPath || !backend.parent(currentPath)}>↑</button>
        <button className="btn" onClick={() => currentPath && loadDir(currentPath)} title="Refresh">↺</button>
        {roots.length > 1 && (
          <select
            className="btn"
            value={roots.find(r => currentPath?.toUpperCase().startsWith(r.toUpperCase())) ?? ''}
            onChange={e => e.target.value && loadDir(e.target.value)}
            title="Drive"
            style={{ padding: '0 4px' }}
          >
            <option value="" disabled>Drive</option>
            {roots.map(r => <option key={r} value={r}>{r}</option>)}
          </select>
        )}
        <form onSubmit={e => { e.preventDefault(); loadDir(pathInput) }} style={{ flex: 1, display: 'flex' }}>
          <input className="sftp-path" value={pathInput} onChange={e => setPathInput(e.target.value)} />
        </form>
        {backend.kind === 'remote' && <button className="btn" onClick={handleUpload}>↑ Upload</button>}
        {backend.kind === 'remote' && (
          <button className="btn" onClick={handleDownload} disabled={selected.size === 0}>↓ Download</button>
        )}
        <button className="btn" onClick={() => setShowNewDir(v => !v)}>+ Folder</button>
        <button
          className="btn btn-danger"
          onClick={() => requestDelete(Array.from(selected))}
          disabled={selected.size === 0}
          title="Delete selected"
        >✕</button>
      </div>

      {showNewDir && (
        <form onSubmit={handleMkdir} style={{ display: 'flex', gap: 8, padding: '8px 12px', background: 'var(--bg3)', borderBottom: '1px solid var(--border)' }}>
          <input value={newDirName} onChange={e => setNewDirName(e.target.value)} placeholder="Folder name" autoFocus style={{ flex: 1 }} />
          <button type="submit" className="btn btn-primary">Create</button>
          <button type="button" className="btn" onClick={() => setShowNewDir(false)}>Cancel</button>
        </form>
      )}

      {error && (
        <div style={{ padding: '6px 14px', color: 'var(--red)', fontSize: 12, background: 'rgba(247,118,142,0.08)', display: 'flex', justifyContent: 'space-between' }}>
          <span>{error}</span>
          <button onClick={() => setError('')} style={{ color: 'var(--text-dim)', fontSize: 12 }}>✕</button>
        </div>
      )}

      <div
        className="sftp-list"
        onContextMenu={e => {
          if ((e.target as HTMLElement).closest('.sftp-entry')) return
          e.preventDefault()
          setListCtxMenu({ x: e.clientX, y: e.clientY })
          setSelected(new Set())
        }}
      >
        {!loading && entries.length === 0 && (
          <div className="empty-state">
            <div className="empty-icon">📂</div>
            <div>Empty directory</div>
            <div style={{ marginTop: 8, display: 'flex', gap: 8 }}>
              <button className="btn" onClick={() => setShowNewDir(true)}>+ New folder</button>
              {backend.kind === 'remote' && <button className="btn" onClick={handleUpload}>↑ Upload</button>}
              <button className="btn" onClick={() => currentPath && loadDir(currentPath)}>↺ Refresh</button>
            </div>
          </div>
        )}
        {entries.length > 0 && (
          <div className="sftp-head">
            <SortHeader label="Name" column="name" sort={sort} onSort={toggleSort} />
            <SortHeader label="Size" column="size" sort={sort} onSort={toggleSort} align="right" />
            <SortHeader label="Modified" column="mtime" sort={sort} onSort={toggleSort} align="right" />
          </div>
        )}
        {sortedEntries.map(entry => (
          <div
            key={entry.filename}
            className={`sftp-entry ${selected.has(entry.filename) ? 'selected' : ''}`}
            draggable
            onClick={e => selectEntry(entry.filename, e)}
            onDoubleClick={() => handleDoubleClick(entry)}
            onDragStart={e => handleDragStart(e, entry)}
            onDragEnd={handleDragEnd}
            onContextMenu={e => {
              e.preventDefault()
              e.stopPropagation()
              // Keep a multi-selection intact, otherwise select what was clicked
              if (!selected.has(entry.filename)) {
                setSelected(new Set([entry.filename]))
                anchorRef.current = entry.filename
              }
              setEntryCtxMenu({ x: e.clientX, y: e.clientY, filename: entry.filename })
            }}
            title="Double-click to open • Drag to a local pane to download • Right-click for actions"
          >
            <span className="sftp-entry-icon">{entry.isDirectory ? '📁' : getFileIcon(entry.filename)}</span>
            {renamingFile === entry.filename ? (
              <input autoFocus value={renameValue} onChange={e => setRenameValue(e.target.value)}
                onBlur={commitRename}
                onKeyDown={e => { if (e.key === 'Enter') commitRename(); if (e.key === 'Escape') setRenamingFile(null) }}
                onClick={e => e.stopPropagation()}
                style={{ flex: 1, fontSize: 13 }}
              />
            ) : (
              <span className="sftp-entry-name">{entry.filename}</span>
            )}
            <span className="sftp-entry-size">{entry.isDirectory ? '—' : formatSize(entry.attrs.size)}</span>
            <span className="sftp-entry-date">{formatDate(entry.attrs.mtime)}</span>
          </div>
        ))}
      </div>

      {ctxMenuEl}
      {entryCtxMenuEl}

      {pendingDelete && (
        <DeleteConfirmDialog
          names={pendingDelete}
          entries={entries}
          onCancel={() => setPendingDelete(null)}
          onConfirm={performDelete}
        />
      )}
    </div>
  )
}

// ---- Delete confirmation ----
function DeleteConfirmDialog({ names, entries, onCancel, onConfirm }: {
  names: string[]
  entries: SftpEntry[]
  onCancel: () => void
  onConfirm: () => void
}) {
  const folders = names.filter(n => entries.find(e => e.filename === n)?.isDirectory).length
  const files = names.length - folders
  const parts = [
    folders > 0 ? `${folders} folder${folders !== 1 ? 's' : ''}` : null,
    files > 0 ? `${files} file${files !== 1 ? 's' : ''}` : null,
  ].filter(Boolean).join(' and ')

  return (
    <div className="modal-overlay" style={{ position: 'absolute', zIndex: 120 }} onClick={e => e.target === e.currentTarget && onCancel()}>
      <div className="modal" style={{ width: 400 }}>
        <h2 style={{ color: 'var(--red)' }}>Delete {parts}?</h2>

        <div style={{ background: 'var(--bg2)', border: '1px solid var(--border)', borderRadius: 'var(--r-md)', padding: '8px 10px', marginBottom: 14, maxHeight: 120, overflowY: 'auto', fontSize: 12 }}>
          {names.slice(0, 6).map(name => (
            <div key={name} style={{ padding: '2px 0', fontFamily: 'var(--font-mono)', fontSize: 11.5 }}>
              {entries.find(e => e.filename === name)?.isDirectory ? '📁' : '📄'} {name}
            </div>
          ))}
          {names.length > 6 && (
            <div style={{ padding: '2px 0', color: 'var(--text-dim)' }}>…and {names.length - 6} more</div>
          )}
        </div>

        <div style={{ fontSize: 12, color: 'var(--text-dim)', marginBottom: 4 }}>
          {folders > 0
            ? 'Folders are deleted with everything inside them. This cannot be undone.'
            : 'This cannot be undone.'}
        </div>

        <div className="form-actions">
          <button className="btn" autoFocus onClick={onCancel}>Cancel</button>
          <button className="btn btn-danger" onClick={onConfirm}>Delete</button>
        </div>
      </div>
    </div>
  )
}

// ---- Sortable column header ----
function SortHeader({ label, column, sort, onSort, align }: {
  label: string
  column: SortColumn
  sort: SortState
  onSort: (column: SortColumn) => void
  align?: 'right'
}) {
  const active = sort.column === column
  return (
    <button
      className={`sftp-head-btn${active ? ' active' : ''}`}
      style={{ justifyContent: align === 'right' ? 'flex-end' : 'flex-start' }}
      onClick={() => onSort(column)}
      title={`Sort by ${label.toLowerCase()}`}
    >
      {label}
      <span className="sftp-sort-arrow">{active ? (sort.dir === 'asc' ? '▲' : '▼') : ''}</span>
    </button>
  )
}

// ---- Transfer progress row ----
function TransferRow({ item, stalled, onDismiss }: {
  item: TransferItem
  /** Running, but nothing has been reported for a while — see STALL_MS. */
  stalled: boolean
  onDismiss: (id: string) => void
}) {
  const color = item.status === 'error' ? 'var(--red)'
    : item.status === 'skipped' ? 'var(--text-dim)'
    : item.status === 'done' ? 'var(--green)'
    : stalled ? 'var(--text-dim)' : 'var(--accent)'
  const icon = item.status === 'done' ? '✓'
    : item.status === 'error' ? '✕'
    : item.status === 'skipped' ? '⊘'
    : item.direction === 'up' ? '↑'
    : item.direction === 'across' ? '→' : '↓'
  const label = item.status === 'error' ? `Error: ${item.error}`
    : item.status === 'skipped' ? 'Skipped'
    : item.status === 'done' ? 'Done' : `${item.pct}%`

  // What is left of the total the transfer was measured at. A file can grow
  // while it is being read, so the remainder is floored instead of going below zero.
  const remaining = item.status === 'running' && item.total !== undefined && item.transferred !== undefined
    ? Math.max(0, item.total - item.transferred)
    : null

  // The name of the file inside a folder wins over the standing detail line
  const sub = (item.status === 'running' && item.currentFile) || item.detail

  return (
    <div className="sftp-notification" style={{ display: 'flex', alignItems: 'center', gap: 8, padding: '6px 11px', background: 'var(--bg3)', border: '1px solid var(--border)', borderRadius: 'var(--r-md)', fontSize: 12 }}>
      <span style={{ color, width: 16, textAlign: 'center', flexShrink: 0 }}>{icon}</span>
      <div style={{ flex: 1, minWidth: 0, display: 'flex', flexDirection: 'column', gap: 1 }}>
        <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{item.label}</span>
        {sub && (
          <span
            title={sub}
            style={{
              fontSize: 11, color: 'var(--text-dim)', fontFamily: 'var(--font-mono)',
              overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap',
            }}
          >{sub}</span>
        )}
      </div>
      {item.status === 'running' && (
        <div style={{ width: 120, height: 6, background: 'var(--border)', borderRadius: 3, overflow: 'hidden', flexShrink: 0 }}>
          <div style={{ height: '100%', width: `${item.pct}%`, background: 'var(--accent)', borderRadius: 3, transition: 'width 0.2s' }} />
        </div>
      )}
      {/* The size sits in its own column so a long file name cannot crowd it out */}
      <div style={{ flexShrink: 0, minWidth: 62, display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: 1 }}>
        <span style={{ color }}>{label}</span>
        {remaining !== null && (
          <span style={{ fontSize: 11, color: 'var(--text-dim)', fontVariantNumeric: 'tabular-nums' }}>
            {formatSize(remaining)} left
          </span>
        )}
      </div>
      {/* A row that has gone quiet can be cleared too — it only hides the row,
          so the wording says as much rather than promising a cancel. */}
      {(item.status !== 'running' || stalled) && (
        <button
          onClick={() => onDismiss(item.id)}
          title={stalled ? 'Nothing reported for a while — hide this row (it does not stop the transfer)' : 'Hide'}
          style={{ color: 'var(--text-dim)', fontSize: 11, flexShrink: 0 }}
        >✕</button>
      )}
    </div>
  )
}

// ---- Conflict dialog ----
// "Keep both" is offered wherever this app picks the name it writes under; an
// upload hands the name straight to the server, so it has no equivalent.
//
// Rendered through a portal over the whole window rather than inside the pane:
// a transfer cannot move until this is answered, and a pane squeezed short
// enough to clip the question would leave it waiting on something invisible.
function ConflictDialog({ prompt, waiting, onAnswer }: {
  prompt: ConflictPrompt
  /** How many more of these are queued behind this one. */
  waiting: number
  onAnswer: (choice: ConflictChoice) => void
}) {
  const allowKeepBoth = prompt.keepBoth
  const extra = prompt.conflicting.length - 3
  return createPortal(
    <div style={{
      position: 'fixed', inset: 0, zIndex: 10000,
      background: 'rgba(0,0,0,0.6)', display: 'flex', alignItems: 'center', justifyContent: 'center',
      overflow: 'auto',
    }}>
      <div style={{
        background: 'var(--bg3)', border: '1px solid var(--border)', borderRadius: 10,
        padding: 24, width: 400, boxShadow: '0 20px 60px rgba(0,0,0,0.6)',
      }}>
        <div style={{ fontSize: 15, fontWeight: 700, marginBottom: 6 }}>
          {prompt.conflicting.length} item{prompt.conflicting.length !== 1 ? 's' : ''} already there
        </div>
        <div style={{ fontSize: 12, color: 'var(--text-dim)', marginBottom: 4 }}>
          {prompt.conflicting.length} of {prompt.total} would overwrite something at the destination:
        </div>
        <div style={{ marginBottom: 16, background: 'var(--bg2)', borderRadius: 6, padding: '8px 10px', fontSize: 12, maxHeight: 100, overflowY: 'auto' }}>
          {prompt.conflicting.slice(0, 3).map(name => (
            <div key={name} style={{ color: 'var(--yellow)', padding: '2px 0' }}>• {name}</div>
          ))}
          {extra > 0 && <div style={{ color: 'var(--text-dim)', padding: '2px 0' }}>…and {extra} more</div>}
        </div>
        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 8 }}>
          {allowKeepBoth && (
            <button className="btn btn-primary" style={{ padding: '8px 0', gridColumn: '1 / -1' }} onClick={() => onAnswer('keep-both')}>
              Keep both — add “(2)” to the new one
            </button>
          )}
          <button className={`btn${allowKeepBoth ? '' : ' btn-primary'}`} style={{ padding: '8px 0' }} onClick={() => onAnswer('replace')}>
            Replace
          </button>
          <button className="btn" style={{ padding: '8px 0' }} onClick={() => onAnswer('skip')}>
            Skip those
          </button>
          <button className="btn btn-danger" style={{ padding: '8px 0', gridColumn: '1 / -1' }} onClick={() => onAnswer('cancel')}>
            Cancel
          </button>
        </div>
        {waiting > 0 && (
          <div style={{ marginTop: 10, fontSize: 11, color: 'var(--text-dim)', textAlign: 'center' }}>
            {waiting} more transfer{waiting !== 1 ? 's' : ''} waiting to ask
          </div>
        )}
      </div>
    </div>,
    document.body
  )
}

// ---- Spinner ----
function Spinner() {
  return (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" style={{ animation: 'spin 0.7s linear infinite' }}>
      <circle cx="8" cy="8" r="6" stroke="var(--border)" strokeWidth="2" />
      <path d="M8 2 A6 6 0 0 1 14 8" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" />
      <style>{`@keyframes spin { to { transform: rotate(360deg); } }`}</style>
    </svg>
  )
}

function getFileIcon(filename: string): string {
  const ext = filename.split('.').pop()?.toLowerCase() ?? ''
  const map: Record<string, string> = {
    js: '📜', ts: '📜', tsx: '⚛️', jsx: '⚛️', py: '🐍', sh: '⚙️', bash: '⚙️', zsh: '⚙️',
    json: '{}', yaml: '📋', yml: '📋', toml: '📋', md: '📝', txt: '📝', log: '📋',
    png: '🖼️', jpg: '🖼️', jpeg: '🖼️', gif: '🖼️', svg: '🖼️',
    zip: '📦', tar: '📦', gz: '📦', bz2: '📦',
    pdf: '📄', doc: '📄', docx: '📄', mp3: '🎵', mp4: '🎬', wav: '🎵',
    html: '🌐', css: '🎨', go: '🐹', rs: '🦀', rb: '💎', php: '🐘', java: '☕',
    conf: '⚙️', config: '⚙️', env: '⚙️',
  }
  return map[ext] ?? '📄'
}
