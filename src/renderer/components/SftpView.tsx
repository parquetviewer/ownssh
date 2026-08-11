import React, { useState, useEffect, useCallback, useRef } from 'react'
import { createPortal } from 'react-dom'
import { ServerConfig, SftpEntry } from '../../shared/types'

interface Props {
  server: ServerConfig
  paneId: string
}

interface UploadItem {
  id: string
  localPath: string
  filename: string
  remotePath: string
  pct: number
  status: 'pending' | 'uploading' | 'done' | 'skipped' | 'error'
  error?: string
}

type BulkConflictChoice = 'replace-all' | 'skip-all' | 'cancel'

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

  // Track current path in a ref so async callbacks see latest value without re-creating
  const currentPathRef = useRef<string | null>(null)
  useEffect(() => { currentPathRef.current = currentPath }, [currentPath])

  const dropRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    let cancelled = false
    window.api.sftpHomeDir(server)
      .then(home => { if (!cancelled) loadDir(home) })
      .catch(() => { if (!cancelled) loadDir('/') })
    return () => { cancelled = true }
  }, [server.id]) // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    window.api.onUploadProgress((uploadId, pct) => {
      setUploads(prev => prev.map(u => u.id === uploadId ? { ...u, pct, status: 'uploading' } : u))
    })
    return () => window.api.offUploadProgress()
  }, [])

  useEffect(() => {
    window.api.onFileChanged((localPath, remotePath, srv) => {
      if (srv.id !== server.id) return
      setNotifications(prev => {
        if (prev.find(n => n.localPath === localPath)) return prev
        return [...prev, { id: `n-${Date.now()}`, localPath, remotePath, server: srv, filename: remotePath.split('/').pop() ?? remotePath }]
      })
    })
    return () => window.api.offFileChanged()
  }, [server.id])

  const loadDir = useCallback(async (p: string) => {
    setLoading(true)
    setError('')
    try {
      const list = await window.api.sftpList(server, p)
      setEntries(list)
      setCurrentPath(p)
      setPathInput(p)
      setSelected(new Set())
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

  const toggleSelect = (filename: string, e: React.MouseEvent) => {
    if (e.shiftKey || e.ctrlKey || e.metaKey) {
      setSelected(prev => { const s = new Set(prev); s.has(filename) ? s.delete(filename) : s.add(filename); return s })
    } else {
      setSelected(new Set([filename]))
    }
  }

  const handleDownload = async () => {
    for (const name of selected) {
      const entry = entries.find(e => e.filename === name)
      if (!entry || entry.isDirectory) continue
      await window.api.sftpDownload(server, `${currentPath === '/' ? '' : currentPath}/${name}`)
    }
  }

  const handleUpload = async () => {
    if (!currentPath) return
    const snap = currentPath
    await window.api.sftpUpload(server, currentPath)
    refreshIfStillHere(snap)
  }

  const handleDelete = async () => {
    if (selected.size === 0 || !currentPath) return
    if (!confirm(`Delete ${selected.size} item(s)?`)) return
    const snap = currentPath
    for (const name of selected) {
      await window.api.sftpDelete(server, `${snap === '/' ? '' : snap}/${name}`)
    }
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
  const handleDragStart = async (e: React.DragEvent, entry: SftpEntry) => {
    if (entry.isDirectory) return
    e.preventDefault()
    const fullPath = `${currentPath === '/' ? '' : currentPath}/${entry.filename}`
    try { await window.api.sftpStartDrag(server, fullPath) } catch {}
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

    // Build file info list
    const fileInfos = files.map(f => ({
      localPath: f.path,
      filename: f.name,
      remotePath: `${base}/${f.name}`,
      uploadId: `upload-${Date.now()}-${Math.random().toString(36).slice(2)}`,
    }))

    // Check all conflicts simultaneously
    const existsResults = await Promise.all(
      fileInfos.map(f => window.api.sftpStat(server, f.remotePath))
    )
    const conflicting = fileInfos.filter((_, i) => existsResults[i]).map(f => f.filename)

    let globalChoice: 'replace-all' | 'skip-all' | null = null

    if (conflicting.length > 0) {
      globalChoice = await new Promise<BulkConflictChoice>(resolve =>
        setBulkConflict({ conflicting, total: fileInfos.length, resolve })
      )
      setBulkConflict(null)
      if (globalChoice === 'cancel') return
    }

    // Decide which files to upload
    const toUpload = fileInfos.filter((f, i) => {
      if (!existsResults[i]) return true           // no conflict → upload
      return globalChoice === 'replace-all'         // conflict → only if replace
    })
    const toSkip = fileInfos.filter((f, i) => existsResults[i] && globalChoice === 'skip-all')

    // Add all to queue immediately
    setUploads(prev => [
      ...prev,
      ...toUpload.map(f => ({ ...f, pct: 0, status: 'uploading' as const })),
      ...toSkip.map(f => ({ ...f, pct: 100, status: 'skipped' as const })),
    ])

    // Upload all in parallel
    await Promise.all(
      toUpload.map(async f => {
        try {
          await window.api.sftpUploadWithProgress(server, f.localPath, f.remotePath, f.uploadId)
          setUploads(prev => prev.map(u => u.id === f.uploadId ? { ...u, pct: 100, status: 'done' } : u))
        } catch (err: unknown) {
          const msg = err instanceof Error ? err.message : String(err)
          setUploads(prev => prev.map(u => u.id === f.uploadId ? { ...u, status: 'error', error: msg } : u))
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

  // ---- Context menu (rendered via portal to avoid clipping) ----
  const ctxMenuEl = listCtxMenu ? createPortal(
    <>
      <div style={{ position: 'fixed', inset: 0, zIndex: 9998 }}
        onClick={() => setListCtxMenu(null)}
        onContextMenu={e => { e.preventDefault(); setListCtxMenu(null) }}
      />
      <div style={{
        position: 'fixed', left: listCtxMenu.x, top: listCtxMenu.y,
        background: 'var(--bg3)', border: '1px solid var(--border)',
        borderRadius: 8, padding: 4, zIndex: 9999,
        boxShadow: '0 8px 32px rgba(0,0,0,0.5)', minWidth: 180,
      }}>
        {[
          { icon: '📁', label: 'New folder', action: () => { setShowNewDir(true); setListCtxMenu(null) } },
          { icon: '↑', label: 'Upload file', action: () => { handleUpload(); setListCtxMenu(null) } },
          { icon: '↺', label: 'Refresh', action: () => { if (currentPath) loadDir(currentPath); setListCtxMenu(null) } },
        ].map(item => (
          <button key={item.label} onClick={item.action} style={{
            display: 'flex', alignItems: 'center', gap: 10,
            width: '100%', padding: '7px 12px', borderRadius: 5,
            fontSize: 13, color: 'var(--text)', transition: 'background 0.1s', textAlign: 'left',
          }}
            onMouseEnter={e => (e.currentTarget.style.background = 'var(--surface)')}
            onMouseLeave={e => (e.currentTarget.style.background = '')}
          >
            <span style={{ width: 18, textAlign: 'center', flexShrink: 0 }}>{item.icon}</span>
            {item.label}
          </button>
        ))}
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
      {loading && (
        <div style={{
          position: 'absolute', inset: 0, zIndex: 60,
          background: 'rgba(22,22,30,0.55)',
          display: 'flex', alignItems: 'center', justifyContent: 'center',
          cursor: 'wait', backdropFilter: 'blur(1px)',
        }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, color: 'var(--text-dim)', fontSize: 13 }}>
            <Spinner /> Loading…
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

      {/* Bulk conflict dialog */}
      {bulkConflict && <BulkConflictDialog prompt={bulkConflict} />}

      {/* File change notifications */}
      {notifications.length > 0 && (
        <div style={{ padding: '4px 8px', display: 'flex', flexDirection: 'column', gap: 3 }}>
          {notifications.map(n => (
            <div key={n.id} style={{
              display: 'flex', alignItems: 'center', gap: 8, padding: '5px 10px',
              background: 'rgba(224,175,104,0.1)', border: '1px solid rgba(224,175,104,0.25)',
              borderRadius: 6, fontSize: 12,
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
        <button className="btn btn-danger" onClick={handleDelete} disabled={selected.size === 0}>✕</button>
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
          <div style={{ display: 'grid', gridTemplateColumns: '1fr 80px 140px', padding: '4px 14px', fontSize: 11, color: 'var(--text-dim)', borderBottom: '1px solid var(--border)', textTransform: 'uppercase', letterSpacing: '0.5px' }}>
            <span>Name</span><span style={{ textAlign: 'right' }}>Size</span><span style={{ textAlign: 'right' }}>Modified</span>
          </div>
        )}
        {entries.map(entry => (
          <div
            key={entry.filename}
            className={`sftp-entry ${selected.has(entry.filename) ? 'selected' : ''}`}
            draggable={!entry.isDirectory}
            onClick={e => toggleSelect(entry.filename, e)}
            onDoubleClick={() => handleDoubleClick(entry)}
            onDragStart={e => handleDragStart(e, entry)}
            onContextMenu={e => {
              e.preventDefault()
              e.stopPropagation()
              toggleSelect(entry.filename, e)
              setRenamingFile(entry.filename)
              setRenameValue(entry.filename)
            }}
            title="Double-click to open/edit • Right-click to rename"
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
    </div>
  )
}

// ---- Upload progress row ----
function UploadRow({ item, onDismiss }: { item: UploadItem; onDismiss: (id: string) => void }) {
  const color = item.status === 'error' ? 'var(--red)' : item.status === 'skipped' ? 'var(--text-dim)' : item.status === 'done' ? 'var(--green)' : 'var(--accent)'
  const icon = item.status === 'done' ? '✓' : item.status === 'error' ? '✕' : item.status === 'skipped' ? '⊘' : '↑'
  const label = item.status === 'error' ? `Error: ${item.error}` : item.status === 'skipped' ? 'Skipped' : item.status === 'done' ? 'Done' : `${item.pct}%`

  return (
    <div style={{ display: 'flex', alignItems: 'center', gap: 8, padding: '5px 10px', background: 'var(--bg3)', borderRadius: 6, fontSize: 12 }}>
      <span style={{ color, width: 16, textAlign: 'center', flexShrink: 0 }}>{icon}</span>
      <span style={{ flex: 1, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{item.filename}</span>
      {item.status === 'uploading' && (
        <div style={{ width: 120, height: 6, background: 'var(--border)', borderRadius: 3, overflow: 'hidden', flexShrink: 0 }}>
          <div style={{ height: '100%', width: `${item.pct}%`, background: 'var(--accent)', borderRadius: 3, transition: 'width 0.2s' }} />
        </div>
      )}
      <span style={{ color, flexShrink: 0, minWidth: 36, textAlign: 'right' }}>{label}</span>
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
