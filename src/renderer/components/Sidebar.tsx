import React, { useState, useMemo, useEffect } from 'react'
import { ServerConfig } from '../../shared/types'
import ServerForm from './ServerForm'
import SyncSettings from './SyncSettings'
import ServerIcon from './ServerIcon'

interface Props {
  servers: ServerConfig[]
  activeServerId?: string
  onOpenTab: (server: ServerConfig, type: 'terminal' | 'sftp') => void
  /** Opens a folder from this machine in the active pane. */
  onOpenLocal: () => void
  onSaveServer: (s: ServerConfig) => void
  onDeleteServer: (id: string) => void
  /** Re-reads the list after the vault changed underneath us (key adoption). */
  onReloadServers: () => void
}

function smartFilter(servers: ServerConfig[], query: string): ServerConfig[] {
  const q = query.trim().toLowerCase()
  if (!q) return servers

  // IP pattern: digits and dots
  if (/^[\d.]+$/.test(q)) {
    return servers.filter(s => s.host.includes(q))
  }
  // user@host pattern
  if (q.includes('@')) {
    const [user, host] = q.split('@')
    return servers.filter(s =>
      s.username.toLowerCase().includes(user) &&
      s.host.toLowerCase().includes(host ?? '')
    )
  }
  // :port pattern
  if (q.startsWith(':')) {
    const port = q.slice(1)
    return servers.filter(s => String(s.port).includes(port))
  }
  // Default: fuzzy search name + host + group
  return servers.filter(s =>
    s.name.toLowerCase().includes(q) ||
    s.host.toLowerCase().includes(q) ||
    (s.group ?? '').toLowerCase().includes(q) ||
    s.username.toLowerCase().includes(q)
  )
}

export default function Sidebar({ servers, activeServerId, onOpenTab, onSaveServer, onDeleteServer, onReloadServers, onOpenLocal }: Props) {
  const [formOpen, setFormOpen] = useState(false)
  const [syncOpen, setSyncOpen] = useState(false)
  const [width, setWidth] = useState(() => Number(localStorage.getItem('sidebar-width')) || 232)

  useEffect(() => { localStorage.setItem('sidebar-width', String(width)) }, [width])

  // Wide enough for two columns — switch from rows to cards
  const grid = width >= 380

  const startResize = (e: React.MouseEvent) => {
    e.preventDefault()
    const startX = e.clientX
    const startWidth = width

    const onMove = (ev: MouseEvent) => {
      const max = Math.min(window.innerWidth * 0.6, 900)
      setWidth(Math.max(190, Math.min(max, startWidth + ev.clientX - startX)))
    }
    const onUp = () => {
      window.removeEventListener('mousemove', onMove)
      window.removeEventListener('mouseup', onUp)
      document.body.style.cursor = ''
      document.body.style.userSelect = ''
    }

    document.body.style.cursor = 'col-resize'
    document.body.style.userSelect = 'none'
    window.addEventListener('mousemove', onMove)
    window.addEventListener('mouseup', onUp)
  }
  const [editServer, setEditServer] = useState<ServerConfig | null>(null)
  const [contextMenu, setContextMenu] = useState<{ server: ServerConfig; x: number; y: number } | null>(null)
  const [search, setSearch] = useState('')

  const filtered = useMemo(() => smartFilter(servers, search), [servers, search])

  const searchHint = useMemo(() => {
    const q = search.trim()
    if (!q) return null
    if (/^[\d.]+$/.test(q)) return 'searching by IP'
    if (q.includes('@')) return 'searching by user@host'
    if (q.startsWith(':')) return 'searching by port'
    return 'searching by name'
  }, [search])

  const closeCtx = () => setContextMenu(null)

  return (
    <aside className="sidebar" style={{ width }}>
      <div
        className="sidebar-resizer"
        onMouseDown={startResize}
        onDoubleClick={() => setWidth(w => (w >= 380 ? 232 : 460))}
        title="Drag to resize · double-click to switch layout"
      />
      <div className="sidebar-header">
        <div className="sidebar-title">
          <div className="app-mark">❯</div>
          <h1>OwnSSH</h1>
        </div>
        <div style={{ display: 'flex', gap: 2 }}>
          <button className="btn-icon" title="Sync between devices" onClick={() => setSyncOpen(true)}>
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
              <path d="M2.5 8a5.5 5.5 0 0 1 9.2-4.1M13.5 8a5.5 5.5 0 0 1-9.2 4.1" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round"/>
              <path d="M11.5 1.4v2.6H8.9M4.5 14.6V12h2.6" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round"/>
            </svg>
          </button>
          <button className="btn-icon" title="Open a local folder" onClick={onOpenLocal}>
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
              <path d="M1.6 4.2a1 1 0 0 1 1-1h3.1l1.4 1.6h5.3a1 1 0 0 1 1 1v6.4a1 1 0 0 1-1 1H2.6a1 1 0 0 1-1-1V4.2Z"
                stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round"/>
            </svg>
          </button>
          <button className="btn-icon" title="Add server" onClick={() => setFormOpen(true)}>
            <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
              <path d="M7 1v12M1 7h12" stroke="currentColor" strokeWidth="2" strokeLinecap="round"/>
            </svg>
          </button>
        </div>
      </div>

      {/* Search box */}
      <div className="sidebar-search">
        <div style={{ position: 'relative' }}>
          <svg
            width="12" height="12" viewBox="0 0 16 16" fill="none"
            style={{ position: 'absolute', left: 10, top: '50%', transform: 'translateY(-50%)', color: 'var(--text-dim)', pointerEvents: 'none' }}
          >
            <circle cx="7" cy="7" r="4.5" stroke="currentColor" strokeWidth="1.6" />
            <path d="M10.5 10.5 14 14" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
          </svg>
          <input
            value={search}
            onChange={e => setSearch(e.target.value)}
            placeholder="Search servers…"
            style={{ paddingLeft: 28, fontSize: 12, height: 30 }}
          />
        </div>
        {searchHint && (
          <div style={{ fontSize: 10, color: 'var(--text-dim)', marginTop: 5, paddingLeft: 4, letterSpacing: '0.2px' }}>
            {searchHint} · {filtered.length} result{filtered.length !== 1 ? 's' : ''}
          </div>
        )}
      </div>

      <div className={`server-list${grid ? ' as-grid' : ''}`} onClick={closeCtx}>
        {servers.length === 0 && (
          <div style={{ padding: '20px 12px', color: 'var(--text-dim)', fontSize: 12, textAlign: 'center' }}>
            No servers yet.<br/>Click + to add one.
          </div>
        )}
        {servers.length > 0 && filtered.length === 0 && (
          <div style={{ padding: '16px 12px', color: 'var(--text-dim)', fontSize: 12, textAlign: 'center' }}>
            No results for "{search}"
          </div>
        )}
        {filtered.map(s => (
          <div
            key={s.id}
            draggable
            onDragStart={e => {
              e.dataTransfer.setData('server-id', s.id)
              e.dataTransfer.setData('server-type', 'terminal')
              e.dataTransfer.effectAllowed = 'copy'
            }}
            className={`${grid ? 'server-card' : 'server-item'} ${activeServerId === s.id ? 'active' : ''}`}
            onClick={() => onOpenTab(s, 'terminal')}
            onContextMenu={e => { e.preventDefault(); setContextMenu({ server: s, x: e.clientX, y: e.clientY }) }}
          >
            <ServerIcon icon={s.icon} seed={s.id} color={s.color} size={grid ? 36 : 26} />
            <div className="server-info">
              <div className="server-name">
                <HighlightMatch text={s.name} query={search} />
              </div>
              <div className="server-host">
                <HighlightMatch text={grid ? `${s.username}@${s.host}` : `${s.username}@${s.host}:${s.port}`} query={search} />
              </div>
            </div>
            <div className="server-item-actions">
              <button
                className="btn-icon" title="SFTP" style={{ width: 22, height: 22 }}
                onClick={e => { e.stopPropagation(); onOpenTab(s, 'sftp') }}
              >
                <svg width="12" height="12" viewBox="0 0 16 16" fill="currentColor">
                  <path d="M2 2h5l2 2h5v10H2V2zm0 0"/>
                </svg>
              </button>
              <button
                className="btn-icon" title="Edit" style={{ width: 22, height: 22 }}
                onClick={e => { e.stopPropagation(); setEditServer(s) }}
              >
                <svg width="11" height="11" viewBox="0 0 16 16" fill="currentColor">
                  <path d="M11.013 1.427a1.75 1.75 0 0 1 2.474 0l1.086 1.086a1.75 1.75 0 0 1 0 2.474l-8.61 8.61c-.21.21-.47.364-.756.445l-3.251.93a.75.75 0 0 1-.927-.928l.929-3.25c.081-.286.235-.547.445-.758l8.61-8.61zm1.414 1.06a.25.25 0 0 0-.354 0L10.811 3.75l1.439 1.44 1.263-1.263a.25.25 0 0 0 0-.354l-1.086-1.086zM11.189 6.25 9.75 4.81l-6.286 6.287a.25.25 0 0 0-.064.108l-.558 1.953 1.953-.558a.249.249 0 0 0 .108-.064l6.286-6.286z"/>
                </svg>
              </button>
            </div>
          </div>
        ))}
      </div>

      {contextMenu && (
        <>
          <div style={{ position: 'fixed', inset: 0, zIndex: 999 }} onClick={closeCtx} />
          <div className="ctx-menu" style={{ position: 'fixed', left: contextMenu.x, top: contextMenu.y, zIndex: 1000, minWidth: 170 }}>
            {[
              { label: 'Open Terminal', icon: '⬛', action: () => { onOpenTab(contextMenu.server, 'terminal'); closeCtx() } },
              { label: 'Open SFTP', icon: '📁', action: () => { onOpenTab(contextMenu.server, 'sftp'); closeCtx() } },
              { label: 'Edit', icon: '✎', action: () => { setEditServer(contextMenu.server); closeCtx() } },
              { label: 'Delete', icon: '✕', action: () => { onDeleteServer(contextMenu.server.id); closeCtx() }, danger: true },
            ].map(item => (
              <button key={item.label} onClick={item.action} className={`ctx-item${item.danger ? ' danger' : ''}`}>
                <span style={{ width: 16, textAlign: 'center', fontSize: 12, color: item.danger ? 'var(--red)' : 'var(--text-dim)' }}>
                  {item.icon}
                </span>
                {item.label}
              </button>
            ))}
          </div>
        </>
      )}

      {(formOpen || editServer) && (
        <ServerForm
          initial={editServer ?? undefined}
          servers={servers}
          onSave={s => { onSaveServer(s); setFormOpen(false); setEditServer(null) }}
          onClose={() => { setFormOpen(false); setEditServer(null) }}
        />
      )}

      {syncOpen && (
        <SyncSettings servers={servers} onClose={() => setSyncOpen(false)} onServersChanged={onReloadServers} />
      )}
    </aside>
  )
}

function HighlightMatch({ text, query }: { text: string; query: string }) {
  if (!query.trim()) return <>{text}</>
  const q = query.trim().toLowerCase()
  const idx = text.toLowerCase().indexOf(q)
  if (idx < 0) return <>{text}</>
  return (
    <>
      {text.slice(0, idx)}
      <mark style={{ background: 'rgba(122,162,247,0.25)', color: 'var(--accent)', borderRadius: 2, padding: '0 1px' }}>
        {text.slice(idx, idx + q.length)}
      </mark>
      {text.slice(idx + q.length)}
    </>
  )
}
