import React, { useState, useEffect, useCallback, useMemo, useRef } from 'react'
import { createPortal } from 'react-dom'
import { ServerConfig, SftpEntry, NEVER_UPLOADED_DIRS } from '../../shared/types'

interface Props {
  server: ServerConfig
}

interface UploadItem {
  id: string
  localPath: string
  filename: string
  remotePath: string
  pct: number
  status: 'pending' | 'uploading' | 'done' | 'skipped' | 'error'
  error?: string
  /** Bytes sent so far and the total the upload was measured at. */
  transferred?: number
  total?: number
  /** File inside the uploaded folder that is going over right now. */
  currentFile?: string
}

type BulkConflictChoice = 'replace-all' | 'skip-all' | 'cancel'

type SortColumn = 'name' | 'size' | 'mtime'
interface SortState {
  column: SortColumn
  dir: 'asc' | 'desc'
}

interface BulkConflictPrompt {
  conflicting: string[]
  total: number
  resolve: (c: BulkConflictChoice) => void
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

export default function SftpView({ server }: Props) {
  const [currentPath, setCurrentPath] = useState<string | null>(null)
  const [pathInput, setPathInput] = useState('~')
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
  const [uploads, setUploads] = useState<UploadItem[]>([])
  const [bulkConflict, setBulkConflict] = useState<BulkConflictPrompt | null>(null)
  const [listCtxMenu, setListCtxMenu] = useState<{ x: number; y: number } | null>(null)
  const [entryCtxMenu, setEntryCtxMenu] = useState<{ x: number; y: number; filename: string } | null>(null)
  const [pendingDelete, setPendingDelete] = useState<string[] | null>(null)
  const [deleting, setDeleting] = useState(false)
  const [sort, setSort] = useState<SortState>({ column: 'name', dir: 'asc' })
  // `label` is one file name, or "3 files" when a selection is being dragged
  const [dragPrep, setDragPrep] = useState<{ label: string; ready: boolean } | null>(null)

  // Track current path in a ref so async callbacks see latest value without re-creating
  const currentPathRef = useRef<string | null>(null)
  useEffect(() => { currentPathRef.current = currentPath }, [currentPath])

  // The entry a shift-range is measured from — see selectEntry
  const anchorRef = useRef<string | null>(null)

  const dropRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    let cancelled = false
    const start = server.initialPath?.trim()
    if (start) {
      loadDir(start)
      return
    }
    window.api.sftpHomeDir(server)
      .then(home => { if (!cancelled) loadDir(home) })
      .catch(() => { if (!cancelled) loadDir('/') })
    return () => { cancelled = true }
  }, [server.id]) // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => window.api.onUploadProgress((uploadId, pct, transferred, total, file) => {
    setUploads(prev => prev.map(u => u.id === uploadId
      ? { ...u, pct, transferred, total, currentFile: file || undefined, status: 'uploading' }
      : u))
  }), [])

  useEffect(() => window.api.onFileChanged((localPath, remotePath, srv) => {
    if (srv.id !== server.id) return
    setNotifications(prev => {
      if (prev.find(n => n.localPath === localPath)) return prev
      return [...prev, { id: `n-${Date.now()}`, localPath, remotePath, server: srv, filename: remotePath.split('/').pop() ?? remotePath }]
    })
  }), [server.id])

  const loadDir = useCallback(async (p: string) => {
    setLoading(true)
    setError('')
    try {
      const list = await window.api.sftpList(server, p)
      setEntries(list)
      setCurrentPath(p)
      setPathInput(p)
      setSelected(new Set())
      anchorRef.current = null
    } catch (e: unknown) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [server])

  const refreshIfStillHere = useCallback((targetPath: string) => {
    // Only refresh the listing if user hasn't navigated away
    if (currentPathRef.current === targetPath) loadDir(targetPath)
  }, [loadDir])

  const goUp = () => {
    if (!currentPath || currentPath === '/') return
    const parts = currentPath.split('/').filter(Boolean)
    parts.pop()
    loadDir(parts.length === 0 ? '/' : '/' + parts.join('/'))
  }

  const handleDoubleClick = async (entry: SftpEntry) => {
    if (entry.isDirectory) {
      const newPath = currentPath === '/' ? `/${entry.filename}` : `${currentPath}/${entry.filename}`
      loadDir(newPath)
      return
    }
    const fullPath = `${currentPath === '/' ? '' : currentPath}/${entry.filename}`
    try { await window.api.fileOpen(server, fullPath) }
    catch (e: unknown) { setError(e instanceof Error ? e.message : String(e)) }
  }

  const handleDownload = async () => {
    const base = currentPath === '/' ? '' : currentPath
    // Handed over in one call: the main process asks for a destination once for
    // the whole set instead of once per file. Folders are not downloadable.
    const paths = entries
      .filter(e => !e.isDirectory && selected.has(e.filename))
      .map(e => `${base}/${e.filename}`)
    if (paths.length === 0) return
    try { await window.api.sftpDownload(server, paths) }
    catch (err: unknown) { setError(err instanceof Error ? err.message : String(err)) }
  }

  const handleUpload = async () => {
    if (!currentPath) return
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
    const base = snap === '/' ? '' : snap
    setDeleting(true)
    const failed: string[] = []

    for (const name of names) {
      try {
        await window.api.sftpDelete(server, `${base}/${name}`)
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
    await window.api.sftpMkdir(server, `${snap === '/' ? '' : snap}/${newDirName.trim()}`)
    setNewDirName('')
    setShowNewDir(false)
    refreshIfStillHere(snap)
  }

  const commitRename = async () => {
    if (!renamingFile || !renameValue.trim() || renameValue === renamingFile || !currentPath) { setRenamingFile(null); return }
    const snap = currentPath
    const base = snap === '/' ? '' : snap
    await window.api.sftpRename(server, `${base}/${renamingFile}`, `${base}/${renameValue.trim()}`)
    setRenamingFile(null)
    refreshIfStillHere(snap)
  }

  // ---- Drag from SFTP → OS ----
  // The OS drags files, not remote paths, so the file has to be fetched before
  // the drag can start — and it can only start while the button is still held.
  // Small files make it in time and the drag begins under the pointer. Bigger
  // ones outlive the gesture: the copy is kept, so the same file dragged again
  // starts at once, and the hint below says so.
  const dragHeld = useRef(false)

  useEffect(() => {
    const release = () => { dragHeld.current = false }
    window.addEventListener('mouseup', release)
    return () => window.removeEventListener('mouseup', release)
  }, [])

  /** Files a drag or a download acts on: the selection, or the entry outside it. */
  const targetFiles = (entry: SftpEntry): string[] => {
    // Pressing an entry does not select it — the click never lands once a drag
    // starts — so an entry outside the selection stands for itself, the way it
    // does in a file manager.
    const names = selected.has(entry.filename)
      ? entries.filter(en => !en.isDirectory && selected.has(en.filename)).map(en => en.filename)
      : [entry.filename]
    const base = currentPath === '/' ? '' : currentPath
    return names.map(n => `${base}/${n}`)
  }

  const handleDragStart = async (e: React.DragEvent, entry: SftpEntry) => {
    if (entry.isDirectory) return
    // The HTML5 drag carries nothing the OS can drop; the native one replaces it
    e.preventDefault()
    const paths = targetFiles(entry)
    const label = paths.length > 1 ? `${paths.length} files` : entry.filename
    dragHeld.current = true
    setDragPrep({ label, ready: false })
    try {
      const localPaths = await window.api.sftpPrepareDrag(server, paths)
      if (dragHeld.current) {
        setDragPrep(null)
        await window.api.sftpStartDrag(localPaths)
      } else {
        // Button already released — starting the drag now would drop the files
        // wherever the pointer happens to sit.
        setDragPrep({ label, ready: true })
        setTimeout(() => setDragPrep(prev => prev?.ready ? null : prev), 6000)
      }
    } catch (err: unknown) {
      setDragPrep(null)
      setError(err instanceof Error ? err.message : String(err))
    }
  }

  const handleDragOverPanel = (e: React.DragEvent) => {
    if (e.dataTransfer.types.includes('Files')) {
      e.preventDefault()
      e.dataTransfer.dropEffect = 'copy'
      setDragOver(true)
    }
  }

  const handleDragLeavePanel = (e: React.DragEvent) => {
    if (!dropRef.current?.contains(e.relatedTarget as Node)) setDragOver(false)
  }

  // ---- Drop OS files → SFTP ----
  // Phase 1: check ALL conflicts in parallel, show ONE dialog
  // Phase 2: upload all allowed files in parallel
  const handleDropPanel = async (e: React.DragEvent) => {
    e.preventDefault()
    setDragOver(false)
    if (!currentPath) return

    const uploadTargetPath = currentPath  // snapshot — user may navigate away
    const files = Array.from(e.dataTransfer.files)
    if (files.length === 0) return

    const base = uploadTargetPath === '/' ? '' : uploadTargetPath

    // Build file info list — `id` doubles as the upload id the main process reports on
    const dropped = files.map(f => ({
      id: `upload-${Date.now()}-${Math.random().toString(36).slice(2)}`,
      localPath: f.path,
      filename: f.name,
      remotePath: `${base}/${f.name}`,
    }))

    // One dropped on its own is turned away for the same reason the recursive
    // upload leaves behind every one it meets inside a tree
    const refused = dropped.filter(f => NEVER_UPLOADED_DIRS.has(f.filename))
    const fileInfos = dropped.filter(f => !NEVER_UPLOADED_DIRS.has(f.filename))

    // Check all conflicts simultaneously
    const existsResults = await Promise.all(
      fileInfos.map(f => window.api.sftpStat(server, f.remotePath))
    )
    const conflicting = fileInfos.filter((_, i) => existsResults[i]).map(f => f.filename)

    let globalChoice: BulkConflictChoice | null = null

    if (conflicting.length > 0) {
      globalChoice = await new Promise<BulkConflictChoice>(resolve =>
        setBulkConflict({ conflicting, total: fileInfos.length, resolve })
      )
      setBulkConflict(null)
      if (globalChoice === 'cancel') return
    }

    // Decide which files to upload
    const toUpload = fileInfos.filter((_, i) =>
      !existsResults[i] || globalChoice === 'replace-all'
    )
    const toSkip = fileInfos.filter((_, i) => existsResults[i] && globalChoice === 'skip-all')

    // Add all to queue immediately
    setUploads(prev => [
      ...prev,
      ...toUpload.map(f => ({ ...f, pct: 0, status: 'uploading' as const })),
      ...toSkip.map(f => ({ ...f, pct: 100, status: 'skipped' as const })),
      ...refused.map(f => ({ ...f, pct: 100, status: 'skipped' as const })),
    ])

    // Upload all in parallel
    await Promise.all(
      toUpload.map(async f => {
        try {
          await window.api.sftpUploadWithProgress(server, f.localPath, f.remotePath, f.id)
          setUploads(prev => prev.map(u => u.id === f.id ? { ...u, pct: 100, status: 'done' } : u))
        } catch (err: unknown) {
          const msg = err instanceof Error ? err.message : String(err)
          setUploads(prev => prev.map(u => u.id === f.id ? { ...u, status: 'error', error: msg } : u))
        }
      })
    )

    // Refresh listing only if user is still in the upload destination folder
    refreshIfStillHere(uploadTargetPath)

    setTimeout(() => {
      setUploads(prev => prev.filter(u => u.status === 'error' || u.status === 'uploading'))
    }, 4000)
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
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setUploadingNotifs(prev => { const s = new Set(prev); s.delete(notif.id); return s })
    }
  }

  const canDownload = Array.from(selected).some(name => !entries.find(e => e.filename === name)?.isDirectory)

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
        // stays predictable instead of following the server's listing order.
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
  // it is measured over the sorted order rather than the server's listing.
  // Plain and ctrl clicks move the anchor, shift ones leave it where it is —
  // that is what lets the same range be stretched and shrunk from one end.
  const selectEntry = (filename: string, e: React.MouseEvent) => {
    const additive = e.ctrlKey || e.metaKey
    const from = sortedEntries.findIndex(en => en.filename === anchorRef.current)
    const to = sortedEntries.findIndex(en => en.filename === filename)

    // Shift with no anchor to measure from — first click in a folder, or the
    // anchor is gone after a refresh — has no range to draw and starts one.
    if (e.shiftKey && from !== -1 && to !== -1) {
      const range = sortedEntries.slice(Math.min(from, to), Math.max(from, to) + 1).map(en => en.filename)
      // Ctrl+Shift adds the range to the selection, plain Shift replaces it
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

  // ---- Context menu (rendered via portal to avoid clipping) ----
  const ctxMenuEl = listCtxMenu ? createPortal(
    <>
      <div style={{ position: 'fixed', inset: 0, zIndex: 9998 }}
        onClick={() => setListCtxMenu(null)}
        onContextMenu={e => { e.preventDefault(); setListCtxMenu(null) }}
      />
      <div className="ctx-menu" style={{ position: 'fixed', left: listCtxMenu.x, top: listCtxMenu.y, zIndex: 9999, minWidth: 190 }}>
        {[
          { icon: '📁', label: 'New folder', action: () => { setShowNewDir(true); setListCtxMenu(null) } },
          { icon: '↑', label: 'Upload file', action: () => { handleUpload(); setListCtxMenu(null) } },
          { icon: '↺', label: 'Refresh', action: () => { if (currentPath) loadDir(currentPath); setListCtxMenu(null) } },
        ].map(item => (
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
          <div style={{ fontSize: 20, color: 'var(--accent)', fontWeight: 600 }}>
            Drop to upload → {currentPath ?? '…'}
          </div>
        </div>
      )}

      {/* Drag preparation hint — floats so the list does not shift mid-drag */}
      {dragPrep && (
        <div style={{
          position: 'absolute', bottom: 14, left: 0, right: 0, zIndex: 55,
          display: 'flex', justifyContent: 'center', pointerEvents: 'none',
        }}>
          <div style={{
            display: 'flex', alignItems: 'center', gap: 8, padding: '7px 14px',
            background: 'var(--bg3)', border: '1px solid var(--border)',
            borderRadius: 'var(--r-md)', fontSize: 12,
            boxShadow: '0 8px 24px rgba(0,0,0,0.45)',
          }}>
            {dragPrep.ready
              ? <><span style={{ color: 'var(--green)' }}>✓</span><span><b>{dragPrep.label}</b> — ready, drag again to drop</span></>
              : <><Spinner /><span>Fetching <b>{dragPrep.label}</b> — keep holding to drop</span></>}
          </div>
        </div>
      )}

      {/* Bulk conflict dialog */}
      {bulkConflict && <BulkConflictDialog prompt={bulkConflict} />}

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

      {/* Upload queue */}
      {uploads.length > 0 && (
        <div style={{ padding: '4px 8px', display: 'flex', flexDirection: 'column', gap: 3 }}>
          {uploads.map(u => (
            <UploadRow key={u.id} item={u} onDismiss={id => setUploads(p => p.filter(x => x.id !== id))} />
          ))}
        </div>
      )}

      {/* Toolbar */}
      <div className="sftp-toolbar">
        <button className="btn" onClick={goUp} disabled={!currentPath || currentPath === '/'}>↑</button>
        <button className="btn" onClick={() => currentPath && loadDir(currentPath)} title="Refresh (F5)">↺</button>
        <form onSubmit={e => { e.preventDefault(); loadDir(pathInput) }} style={{ flex: 1, display: 'flex' }}>
          <input className="sftp-path" value={pathInput} onChange={e => setPathInput(e.target.value)} />
        </form>
        <button className="btn" onClick={handleUpload}>↑ Upload</button>
        <button className="btn" onClick={handleDownload} disabled={!canDownload}>↓ Download</button>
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
              <button className="btn" onClick={handleUpload}>↑ Upload</button>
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
            draggable={!entry.isDirectory}
            onClick={e => selectEntry(entry.filename, e)}
            onDoubleClick={() => handleDoubleClick(entry)}
            onDragStart={e => handleDragStart(e, entry)}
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
            title="Double-click to open/edit • Right-click for actions"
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

// ---- Upload progress row ----
function UploadRow({ item, onDismiss }: { item: UploadItem; onDismiss: (id: string) => void }) {
  const color = item.status === 'error' ? 'var(--red)' : item.status === 'skipped' ? 'var(--text-dim)' : item.status === 'done' ? 'var(--green)' : 'var(--accent)'
  const icon = item.status === 'done' ? '✓' : item.status === 'error' ? '✕' : item.status === 'skipped' ? '⊘' : '↑'
  const label = item.status === 'error' ? `Error: ${item.error}` : item.status === 'skipped' ? 'Skipped' : item.status === 'done' ? 'Done' : `${item.pct}%`

  // What is left of the total the upload was measured at. A file can grow while
  // it is being read, so the remainder is floored instead of going negative.
  const remaining = item.status === 'uploading' && item.total !== undefined && item.transferred !== undefined
    ? Math.max(0, item.total - item.transferred)
    : null

  return (
    <div className="sftp-notification" style={{ display: 'flex', alignItems: 'center', gap: 8, padding: '6px 11px', background: 'var(--bg3)', border: '1px solid var(--border)', borderRadius: 'var(--r-md)', fontSize: 12 }}>
      <span style={{ color, width: 16, textAlign: 'center', flexShrink: 0 }}>{icon}</span>
      <div style={{ flex: 1, minWidth: 0, display: 'flex', flexDirection: 'column', gap: 1 }}>
        <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{item.filename}</span>
        {/* Only a folder upload names a file — a single one is the row itself */}
        {item.currentFile && item.status === 'uploading' && (
          <span
            title={item.currentFile}
            style={{
              fontSize: 11, color: 'var(--text-dim)', fontFamily: 'var(--font-mono)',
              overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap',
            }}
          >{item.currentFile}</span>
        )}
      </div>
      {item.status === 'uploading' && (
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
      {item.status !== 'uploading' && (
        <button onClick={() => onDismiss(item.id)} style={{ color: 'var(--text-dim)', fontSize: 11, flexShrink: 0 }}>✕</button>
      )}
    </div>
  )
}

// ---- Bulk conflict dialog ----
function BulkConflictDialog({ prompt }: { prompt: BulkConflictPrompt }) {
  const extra = prompt.conflicting.length - 3
  return (
    <div style={{
      position: 'absolute', inset: 0, zIndex: 100,
      background: 'rgba(0,0,0,0.6)', display: 'flex', alignItems: 'center', justifyContent: 'center',
    }}>
      <div style={{
        background: 'var(--bg3)', border: '1px solid var(--border)', borderRadius: 10,
        padding: 24, width: 400, boxShadow: '0 20px 60px rgba(0,0,0,0.6)',
      }}>
        <div style={{ fontSize: 15, fontWeight: 700, marginBottom: 6 }}>
          {prompt.conflicting.length} file{prompt.conflicting.length !== 1 ? 's' : ''} already exist
        </div>
        <div style={{ fontSize: 12, color: 'var(--text-dim)', marginBottom: 4 }}>
          {prompt.conflicting.length} of {prompt.total} items will overwrite existing files:
        </div>
        <div style={{ marginBottom: 16, background: 'var(--bg2)', borderRadius: 6, padding: '8px 10px', fontSize: 12, maxHeight: 100, overflowY: 'auto' }}>
          {prompt.conflicting.slice(0, 3).map(name => (
            <div key={name} style={{ color: 'var(--yellow)', padding: '2px 0' }}>• {name}</div>
          ))}
          {extra > 0 && <div style={{ color: 'var(--text-dim)', padding: '2px 0' }}>…and {extra} more</div>}
        </div>
        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 8 }}>
          <button className="btn btn-primary" style={{ padding: '8px 0' }} onClick={() => prompt.resolve('replace-all')}>
            Replace all
          </button>
          <button className="btn" style={{ padding: '8px 0' }} onClick={() => prompt.resolve('skip-all')}>
            Skip all conflicts
          </button>
          <button className="btn btn-danger" style={{ padding: '8px 0', gridColumn: '1 / -1' }} onClick={() => prompt.resolve('cancel')}>
            Cancel upload
          </button>
        </div>
      </div>
    </div>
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
