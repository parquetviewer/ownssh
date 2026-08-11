import React, { useState } from 'react'
import { Tab } from '../store/usePaneStore'
import { ServerConfig } from '../../shared/types'

interface TabContextMenu {
  tabId: string
  serverId: string
  type: 'terminal' | 'sftp'
  x: number
  y: number
}

interface Props {
  paneId: string
  tabs: Tab[]
  activeTabId: string | null
  servers: ServerConfig[]
  isActivePane: boolean
  onSetActive: (tabId: string) => void
  onClose: (tabId: string) => void
  onSplitH: () => void
  onSplitV: () => void
  onClosePane: () => void
  onOpenSftpHere: (serverId: string) => void
  onOpenSftpSplitH: (serverId: string) => void
  onOpenSftpSplitV: (serverId: string) => void
}

export default function TabBar({
  paneId, tabs, activeTabId, servers, isActivePane,
  onSetActive, onClose, onSplitH, onSplitV, onClosePane,
  onOpenSftpHere, onOpenSftpSplitH, onOpenSftpSplitV,
}: Props) {
  const [ctxMenu, setCtxMenu] = useState<TabContextMenu | null>(null)

  const closeCtx = () => setCtxMenu(null)

  return (
    <>
      <div style={{
        display: 'flex', alignItems: 'center',
        background: 'var(--bg2)',
        borderBottom: `1px solid ${isActivePane ? 'var(--accent)' : 'var(--border)'}`,
        height: 36, overflow: 'hidden', flexShrink: 0,
      }}>
        {/* Tabs */}
        <div style={{ display: 'flex', flex: 1, overflow: 'hidden', height: '100%' }}>
          {tabs.map(tab => {
            const server = servers.find(s => s.id === tab.serverId)
            const isActive = tab.id === activeTabId
            return (
              <div
                key={tab.id}
                draggable
                onDragStart={e => {
                  e.dataTransfer.setData('tab-id', tab.id)
                  e.dataTransfer.setData('pane-id', paneId)
                  e.dataTransfer.effectAllowed = 'move'
                }}
                onClick={() => onSetActive(tab.id)}
                onContextMenu={e => {
                  e.preventDefault()
                  setCtxMenu({ tabId: tab.id, serverId: tab.serverId, type: tab.type, x: e.clientX, y: e.clientY })
                }}
                style={{
                  display: 'flex', alignItems: 'center', gap: 5,
                  padding: '0 10px 0 12px', height: '100%', cursor: 'pointer',
                  background: isActive ? 'var(--bg)' : 'transparent',
                  borderRight: '1px solid var(--border)',
                  borderBottom: isActive ? `2px solid ${server?.color ?? 'var(--accent)'}` : '2px solid transparent',
                  color: isActive ? 'var(--text)' : 'var(--text-dim)',
                  fontSize: 12, whiteSpace: 'nowrap', minWidth: 0, maxWidth: 160,
                  transition: 'background 0.1s', userSelect: 'none',
                }}
                onMouseEnter={e => { if (!isActive) e.currentTarget.style.background = 'var(--surface)' }}
                onMouseLeave={e => { if (!isActive) e.currentTarget.style.background = 'transparent' }}
              >
                <span style={{ width: 6, height: 6, borderRadius: '50%', flexShrink: 0, background: server?.color ?? 'var(--accent)' }} />
                <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', flex: 1 }}>
                  {server?.name ?? '?'}
                </span>
                <span style={{ fontSize: 10, color: 'var(--text-dim)', background: 'var(--surface)', padding: '1px 4px', borderRadius: 3, flexShrink: 0 }}>
                  {tab.type === 'terminal' ? 'SSH' : 'SFTP'}
                </span>
                <button
                  onClick={e => { e.stopPropagation(); onClose(tab.id) }}
                  style={{
                    width: 16, height: 16, borderRadius: 3, flexShrink: 0,
                    display: 'flex', alignItems: 'center', justifyContent: 'center',
                    color: 'var(--text-dim)', fontSize: 11, transition: 'background 0.1s, color 0.1s', marginLeft: 2,
                  }}
                  onMouseEnter={e => { e.currentTarget.style.background = 'rgba(247,118,142,0.15)'; e.currentTarget.style.color = 'var(--red)' }}
                  onMouseLeave={e => { e.currentTarget.style.background = ''; e.currentTarget.style.color = 'var(--text-dim)' }}
                >×</button>
              </div>
            )
          })}
        </div>

        {/* Pane action buttons */}
        <div style={{ display: 'flex', alignItems: 'center', padding: '0 4px', gap: 1, flexShrink: 0 }}>
          <PaneBtn title="Split right" onClick={onSplitH}><SplitHIcon /></PaneBtn>
          <PaneBtn title="Split down" onClick={onSplitV}><SplitVIcon /></PaneBtn>
          <PaneBtn title="Close pane" onClick={onClosePane} danger>✕</PaneBtn>
        </div>
      </div>

      {/* Tab context menu */}
      {ctxMenu && (
        <>
          <div style={{ position: 'fixed', inset: 0, zIndex: 999 }} onClick={closeCtx} onContextMenu={e => { e.preventDefault(); closeCtx() }} />
          <div style={{
            position: 'fixed', left: ctxMenu.x, top: ctxMenu.y,
            background: 'var(--bg3)', border: '1px solid var(--border)',
            borderRadius: 8, padding: 4, zIndex: 1000,
            boxShadow: '0 8px 32px rgba(0,0,0,0.5)', minWidth: 200,
          }}>
            {ctxMenu.type === 'terminal' && <>
              <CtxItem
                icon="📁"
                label="Open SFTP (this pane)"
                onClick={() => { onOpenSftpHere(ctxMenu.serverId); closeCtx() }}
              />
              <CtxItem
                icon={<SplitHIcon />}
                label="Open SFTP → split right"
                onClick={() => { onOpenSftpSplitH(ctxMenu.serverId); closeCtx() }}
              />
              <CtxItem
                icon={<SplitVIcon />}
                label="Open SFTP ↓ split down"
                onClick={() => { onOpenSftpSplitV(ctxMenu.serverId); closeCtx() }}
              />
              <div style={{ margin: '3px 8px', borderTop: '1px solid var(--border)' }} />
            </>}
            {ctxMenu.type === 'sftp' && <>
              <CtxItem
                icon="⬛"
                label="Open Terminal (this pane)"
                onClick={() => { onOpenSftpHere(ctxMenu.serverId); closeCtx() }}
              />
              <CtxItem
                icon={<SplitHIcon />}
                label="Open Terminal → split right"
                onClick={() => { onOpenSftpSplitH(ctxMenu.serverId); closeCtx() }}
              />
              <CtxItem
                icon={<SplitVIcon />}
                label="Open Terminal ↓ split down"
                onClick={() => { onOpenSftpSplitV(ctxMenu.serverId); closeCtx() }}
              />
              <div style={{ margin: '3px 8px', borderTop: '1px solid var(--border)' }} />
            </>}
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

function CtxItem({ icon, label, onClick, danger }: {
  icon: React.ReactNode; label: string; onClick: () => void; danger?: boolean
}) {
  return (
    <button
      onClick={onClick}
      style={{
        display: 'flex', alignItems: 'center', gap: 10,
        width: '100%', padding: '7px 12px', borderRadius: 5,
        fontSize: 13, color: danger ? 'var(--red)' : 'var(--text)',
        transition: 'background 0.1s', textAlign: 'left',
      }}
      onMouseEnter={e => (e.currentTarget.style.background = 'var(--surface)')}
      onMouseLeave={e => (e.currentTarget.style.background = '')}
    >
      <span style={{ width: 16, display: 'flex', alignItems: 'center', justifyContent: 'center', flexShrink: 0, color: danger ? 'var(--red)' : 'var(--text-dim)' }}>
        {icon}
      </span>
      {label}
    </button>
  )
}

function PaneBtn({ title, onClick, danger, children }: { title: string; onClick: () => void; danger?: boolean; children: React.ReactNode }) {
  return (
    <button
      title={title} onClick={onClick}
      style={{ width: 22, height: 22, borderRadius: 4, display: 'flex', alignItems: 'center', justifyContent: 'center', color: 'var(--text-dim)', fontSize: 11, transition: 'background 0.1s, color 0.1s' }}
      onMouseEnter={e => { e.currentTarget.style.background = danger ? 'rgba(247,118,142,0.15)' : 'var(--surface)'; e.currentTarget.style.color = danger ? 'var(--red)' : 'var(--text)' }}
      onMouseLeave={e => { e.currentTarget.style.background = ''; e.currentTarget.style.color = 'var(--text-dim)' }}
    >{children}</button>
  )
}

function SplitHIcon() {
  return (
    <svg width="12" height="12" viewBox="0 0 12 12" fill="none">
      <rect x="0.5" y="0.5" width="11" height="11" rx="1" stroke="currentColor" strokeWidth="1"/>
      <line x1="6" y1="1" x2="6" y2="11" stroke="currentColor" strokeWidth="1"/>
    </svg>
  )
}

function SplitVIcon() {
  return (
    <svg width="12" height="12" viewBox="0 0 12 12" fill="none">
      <rect x="0.5" y="0.5" width="11" height="11" rx="1" stroke="currentColor" strokeWidth="1"/>
      <line x1="1" y1="6" x2="11" y2="6" stroke="currentColor" strokeWidth="1"/>
    </svg>
  )
}
