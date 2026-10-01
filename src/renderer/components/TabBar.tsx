import React, { useState } from 'react'
import { Tab, TabType } from '../store/usePaneStore'
import { ServerConfig } from '../../shared/types'

type TabKind = 'terminal' | 'sftp'

interface TabContextMenu {
  tabId: string
  serverId: string
  type: TabType
  x: number
  y: number
}

const KIND_LABEL: Record<TabType, string> = { terminal: 'SSH', sftp: 'SFTP', local: 'LOCAL' }

/** The folder a local tab sits in, or a plain name before one is chosen. */
function localLabel(tab: Tab): string {
  const parts = (tab.localPath ?? '').split('/').filter(Boolean)
  return parts[parts.length - 1] ?? 'This PC'
}

interface Props {
  paneId: string
  tabs: Tab[]
  activeTabId: string | null
  servers: ServerConfig[]
  isActivePane: boolean
  onSetActive: (tabId: string) => void
  /** A tab let go over this strip, to land at `index` — from this pane or another. */
  onDropTab: (tabId: string, fromPane: string, index: number) => void
  onClose: (tabId: string) => void
  onSplitH: () => void
  onSplitV: () => void
  onClosePane: () => void
  /** Opens the other view (SSH ↔ SFTP) for the same server. */
  onOpenCompanion: (serverId: string, type: TabKind, split: 'here' | 'h' | 'v') => void
  /** Opens a folder from this machine, here or in a fresh split. */
  onOpenLocal: (split?: 'h' | 'v') => void
}

export default function TabBar({
  paneId, tabs, activeTabId, servers, isActivePane,
  onSetActive, onDropTab, onClose, onSplitH, onSplitV, onClosePane, onOpenCompanion, onOpenLocal,
}: Props) {
  const [ctxMenu, setCtxMenu] = useState<TabContextMenu | null>(null)
  // Where a dragged tab would land: before the tab at this index, or after the
  // last one when it equals tabs.length. Null while nothing is dragged over.
  const [dropIndex, setDropIndex] = useState<number | null>(null)

  const closeCtx = () => setCtxMenu(null)

  const isTabDrag = (e: React.DragEvent) => e.dataTransfer.types.includes('tab-id')

  /** Over a tab: its left half means "before it", its right half "after it". */
  const handleTabDragOver = (e: React.DragEvent<HTMLDivElement>, index: number) => {
    if (!isTabDrag(e)) return
    e.preventDefault()
    e.stopPropagation()
    e.dataTransfer.dropEffect = 'move'
    const rect = e.currentTarget.getBoundingClientRect()
    setDropIndex(e.clientX > rect.left + rect.width / 2 ? index + 1 : index)
  }

  /** The empty stretch past the last tab puts it at the end. */
  const handleStripDragOver = (e: React.DragEvent) => {
    if (!isTabDrag(e)) return
    e.preventDefault()
    e.dataTransfer.dropEffect = 'move'
    setDropIndex(tabs.length)
  }

  const handleStripDragLeave = (e: React.DragEvent<HTMLDivElement>) => {
    if (!e.currentTarget.contains(e.relatedTarget as Node)) setDropIndex(null)
  }

  // The strip settles the drop itself and keeps it from reaching the pane,
  // which would otherwise move the tab a second time — to the end.
  const handleStripDrop = (e: React.DragEvent) => {
    if (!isTabDrag(e)) return
    e.preventDefault()
    e.stopPropagation()
    const index = dropIndex ?? tabs.length
    setDropIndex(null)
    const tabId = e.dataTransfer.getData('tab-id')
    const fromPane = e.dataTransfer.getData('pane-id')
    if (tabId && fromPane) onDropTab(tabId, fromPane, index)
  }

  return (
    <>
      <div className={`tab-bar${isActivePane ? ' pane-active' : ''}`}>
        <div
          style={{ display: 'flex', flex: 1, overflow: 'hidden', height: '100%' }}
          onDragOver={handleStripDragOver}
          onDragLeave={handleStripDragLeave}
          onDrop={handleStripDrop}
        >
          {tabs.map((tab, index) => {
            const server = servers.find(s => s.id === tab.serverId)
            const isActive = tab.id === activeTabId
            const marker = dropIndex === index ? ' drop-before'
              : dropIndex === tabs.length && index === tabs.length - 1 ? ' drop-after'
              : ''
            return (
              <div
                key={tab.id}
                className={`tab${isActive ? ' active' : ''}${marker}`}
                style={{
                  '--tab-color': tab.type === 'local'
                    ? 'var(--text-mid)'
                    : server?.color ?? 'var(--accent)',
                } as React.CSSProperties}
                draggable
                onDragStart={e => {
                  e.dataTransfer.setData('tab-id', tab.id)
                  e.dataTransfer.setData('pane-id', paneId)
                  e.dataTransfer.effectAllowed = 'move'
                }}
                onDragOver={e => handleTabDragOver(e, index)}
                onDragEnd={() => setDropIndex(null)}
                onClick={() => onSetActive(tab.id)}
                onContextMenu={e => {
                  e.preventDefault()
                  setCtxMenu({ tabId: tab.id, serverId: tab.serverId, type: tab.type, x: e.clientX, y: e.clientY })
                }}
              >
                <span className="tab-dot" />
                <span className="tab-label">
                  {tab.type === 'local' ? localLabel(tab) : server?.name ?? '?'}
                </span>
                <span className="tab-kind">{KIND_LABEL[tab.type]}</span>
                <button
                  className="tab-close"
                  title="Close tab"
                  onClick={e => { e.stopPropagation(); onClose(tab.id) }}
                >×</button>
              </div>
            )
          })}
        </div>

        <div style={{ display: 'flex', alignItems: 'center', padding: '0 5px', gap: 2, flexShrink: 0 }}>
          <PaneBtn title="Split right" onClick={onSplitH}><SplitHIcon /></PaneBtn>
          <PaneBtn title="Split down" onClick={onSplitV}><SplitVIcon /></PaneBtn>
          <PaneBtn title="Close pane" onClick={onClosePane} danger>✕</PaneBtn>
        </div>
      </div>

      {ctxMenu && (
        <>
          <div style={{ position: 'fixed', inset: 0, zIndex: 999 }} onClick={closeCtx} onContextMenu={e => { e.preventDefault(); closeCtx() }} />
          <div className="ctx-menu" style={{ position: 'fixed', left: ctxMenu.x, top: ctxMenu.y, zIndex: 1000, minWidth: 210 }}>
            {ctxMenu.type !== 'local' && (
              <CompanionItems
                companion={ctxMenu.type === 'terminal' ? 'sftp' : 'terminal'}
                onOpen={split => { onOpenCompanion(ctxMenu.serverId, ctxMenu.type === 'terminal' ? 'sftp' : 'terminal', split); closeCtx() }}
              />
            )}
            <CtxItem
              icon="💻"
              label="Open a local folder (this pane)"
              onClick={() => { onOpenLocal(); closeCtx() }}
            />
            <CtxItem
              icon={<SplitHIcon />}
              label="Open a local folder → split right"
              onClick={() => { onOpenLocal('h'); closeCtx() }}
            />
            <div style={{ margin: '4px 8px', borderTop: '1px solid var(--border)' }} />
            <CtxItem
              icon="×"
              label="Close tab"
              onClick={() => { onClose(ctxMenu.tabId); closeCtx() }}
              danger
            />
          </div>
        </>
      )}
    </>
  )
}

/** "Open the other view for this server" — SFTP next to a terminal and vice versa. */
function CompanionItems({ companion, onOpen }: {
  companion: TabKind
  onOpen: (split: 'here' | 'h' | 'v') => void
}) {
  const label = companion === 'sftp' ? 'SFTP' : 'Terminal'
  return (
    <>
      <CtxItem
        icon={companion === 'sftp' ? '📁' : '⬛'}
        label={`Open ${label} (this pane)`}
        onClick={() => onOpen('here')}
      />
      <CtxItem
        icon={<SplitHIcon />}
        label={`Open ${label} → split right`}
        hint={window.api.platform === 'darwin' ? '⌘⇧E' : 'Ctrl+Shift+E'}
        onClick={() => onOpen('h')}
      />
      <CtxItem
        icon={<SplitVIcon />}
        label={`Open ${label} ↓ split down`}
        onClick={() => onOpen('v')}
      />
      <div style={{ margin: '4px 8px', borderTop: '1px solid var(--border)' }} />
    </>
  )
}

function CtxItem({ icon, label, onClick, danger, hint }: {
  icon: React.ReactNode; label: string; onClick: () => void; danger?: boolean; hint?: string
}) {
  return (
    <button className={`ctx-item${danger ? ' danger' : ''}`} onClick={onClick}>
      <span style={{
        width: 16, display: 'flex', alignItems: 'center', justifyContent: 'center',
        flexShrink: 0, color: danger ? 'var(--red)' : 'var(--text-dim)',
      }}>
        {icon}
      </span>
      {label}
      {hint && <span className="ctx-hint">{hint}</span>}
    </button>
  )
}

function PaneBtn({ title, onClick, danger, children }: {
  title: string; onClick: () => void; danger?: boolean; children: React.ReactNode
}) {
  return (
    <button className={`pane-btn${danger ? ' danger' : ''}`} title={title} onClick={onClick}>
      {children}
    </button>
  )
}

function SplitHIcon() {
  return (
    <svg width="12" height="12" viewBox="0 0 12 12" fill="none">
      <rect x="0.5" y="0.5" width="11" height="11" rx="2" stroke="currentColor" strokeWidth="1"/>
      <line x1="6" y1="1" x2="6" y2="11" stroke="currentColor" strokeWidth="1"/>
    </svg>
  )
}

function SplitVIcon() {
  return (
    <svg width="12" height="12" viewBox="0 0 12 12" fill="none">
      <rect x="0.5" y="0.5" width="11" height="11" rx="2" stroke="currentColor" strokeWidth="1"/>
      <line x1="1" y1="6" x2="11" y2="6" stroke="currentColor" strokeWidth="1"/>
    </svg>
  )
}
