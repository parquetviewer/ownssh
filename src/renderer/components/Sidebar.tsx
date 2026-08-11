import React, { useState, useMemo } from 'react'
import { ServerConfig } from '../../shared/types'
import { TabType } from '../store/usePaneStore'
import ServerForm from './ServerForm'

interface Props {
  servers: ServerConfig[]
  activeServerId?: string
  onOpenTab: (server: ServerConfig, type: TabType) => void
  onSaveServer: (s: ServerConfig) => void
  onDeleteServer: (id: string) => void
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

export default function Sidebar({ servers, activeServerId, onOpenTab, onSaveServer, onDeleteServer }: Props) {
  const [formOpen, setFormOpen] = useState(false)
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
    <aside className="sidebar">
      <div className="sidebar-header">
        <h1>OwnSSH</h1>
        <button className="btn-icon" title="Add server" onClick={() => setFormOpen(true)}>
          <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
            <path d="M7 1v12M1 7h12" stroke="currentColor" strokeWidth="2" strokeLinecap="round"/>
          </svg>
        </button>
      </div>

      {/* Search box */}
      <div style={{ padding: '6px 10px', borderBottom: '1px solid var(--border)' }}>
        <div style={{ position: 'relative' }}>
          <span style={{
            position: 'absolute', left: 8, top: '50%', transform: 'translateY(-50%)',
            color: 'var(--text-dim)', fontSize: 12, pointerEvents: 'none',
          }}>🔍</span>
          <input
            value={search}
            onChange={e => setSearch(e.target.value)}
            placeholder="Search servers…"
            style={{ paddingLeft: 26, fontSize: 12, height: 28 }}
          />
        </div>
        {searchHint && (
          <div style={{ fontSize: 10, color: 'var(--text-dim)', marginTop: 3, paddingLeft: 4 }}>
            {searchHint} · {filtered.length} result{filtered.length !== 1 ? 's' : ''}
          </div>
        )}
      </div>

      <div className="server-list" onClick={closeCtx}>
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
            className={`server-item ${activeServerId === s.id ? 'active' : ''}`}
            onClick={() => onOpenTab(s, 'terminal')}
            onContextMenu={e => { e.preventDefault(); setContextMenu({ server: s, x: e.clientX, y: e.clientY }) }}
          >
            <div className="server-dot" style={{ background: s.color ?? '#7aa2f7' }} />
            <div className="server-info">
              <div className="server-name">
                <HighlightMatch text={s.name} query={search} />
              </div>
              <div className="server-host">
                <HighlightMatch text={`${s.username}@${s.host}:${s.port}`} query={search} />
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
          <div style={{
            position: 'fixed', left: contextMenu.x, top: contextMenu.y,
            background: 'var(--bg3)', border: '1px solid var(--border)',
            borderRadius: 8, padding: 4, zIndex: 1000,
            boxShadow: '0 8px 32px rgba(0,0,0,0.5)', minWidth: 160,
          }}>
            {[
              { label: 'Open Terminal', icon: '⬛', action: () => { onOpenTab(contextMenu.server, 'terminal'); closeCtx() } },
              { label: 'Open SFTP', icon: '📁', action: () => { onOpenTab(contextMenu.server, 'sftp'); closeCtx() } },
              { label: 'Edit', icon: '✎', action: () => { setEditServer(contextMenu.server); closeCtx() } },
              { label: 'Delete', icon: '✕', action: () => { onDeleteServer(contextMenu.server.id); closeCtx() }, danger: true },
            ].map(item => (
              <button
                key={item.label} onClick={item.action}
                style={{
                  display: 'flex', alignItems: 'center', gap: 8,
                  width: '100%', padding: '7px 12px', borderRadius: 5, fontSize: 13,
                  color: item.danger ? 'var(--red)' : 'var(--text)', transition: 'background 0.1s',
                }}
                onMouseEnter={e => (e.currentTarget.style.background = 'var(--surface)')}
                onMouseLeave={e => (e.currentTarget.style.background = '')}
              >
                <span style={{ width: 16, textAlign: 'center', fontSize: 12 }}>{item.icon}</span>
                {item.label}
              </button>
            ))}
          </div>
        </>
      )}

      {(formOpen || editServer) && (
        <ServerForm
          initial={editServer ?? undefined}
          onSave={s => { onSaveServer(s); setFormOpen(false); setEditServer(null) }}
          onClose={() => { setFormOpen(false); setEditServer(null) }}
        />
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
