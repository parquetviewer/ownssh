import React, { useRef, useCallback } from 'react'
import { PaneNode, LeafPane, SplitPane } from '../store/usePaneStore'
import { ServerConfig } from '../../shared/types'
import { getSurface } from '../tab-surfaces'
import TabBar from './TabBar'

interface Props {
  node: PaneNode
  servers: ServerConfig[]
  activePaneId: string
  onSetActivePane: (id: string) => void
  onSplitPane: (paneId: string, dir: 'h' | 'v') => void
  onClosePane: (paneId: string) => void
  onSetRatio: (splitId: string, ratio: number) => void
  onCloseTab: (paneId: string, tabId: string) => void
  onSetActiveTab: (paneId: string, tabId: string) => void
  /** `toIndex` places the tab among the target's tabs; without it, it goes last. */
  onMoveTab: (tabId: string, fromPane: string, toPane: string, toIndex?: number) => void
  onDropServer: (paneId: string, serverId: string, type: 'terminal' | 'sftp') => void
  onOpenCompanion: (paneId: string, serverId: string, type: 'terminal' | 'sftp', split: 'here' | 'h' | 'v') => void
  /** Opens a folder from this machine, here or in a fresh split. */
  onOpenLocal: (paneId: string, split?: 'h' | 'v') => void
}

export default function PaneLayout(props: Props) {
  const { node } = props
  if (node.type === 'split') {
    return <SplitView {...props} node={node} />
  }
  return <LeafView {...props} node={node} />
}

function SplitView({ node, ...rest }: Props & { node: SplitPane }) {
  const containerRef = useRef<HTMLDivElement>(null)
  const dragging = useRef(false)

  const onMouseDown = useCallback((e: React.MouseEvent) => {
    e.preventDefault()
    dragging.current = true
    const el = containerRef.current
    if (!el) return

    const onMove = (ev: MouseEvent) => {
      if (!dragging.current || !el) return
      const rect = el.getBoundingClientRect()
      const ratio = node.direction === 'h'
        ? (ev.clientX - rect.left) / rect.width
        : (ev.clientY - rect.top) / rect.height
      rest.onSetRatio(node.id, ratio)
    }
    const onUp = () => {
      dragging.current = false
      document.removeEventListener('mousemove', onMove)
      document.removeEventListener('mouseup', onUp)
    }
    document.addEventListener('mousemove', onMove)
    document.addEventListener('mouseup', onUp)
  }, [node.id, node.direction, rest.onSetRatio])

  const isH = node.direction === 'h'
  const pct = `${node.ratio * 100}%`

  return (
    <div
      ref={containerRef}
      style={{
        display: 'flex',
        flexDirection: isH ? 'row' : 'column',
        flex: 1,
        overflow: 'hidden',
        width: '100%',
        height: '100%',
      }}
    >
      <div style={{ [isH ? 'width' : 'height']: pct, overflow: 'hidden', display: 'flex', flexDirection: 'column' }}>
        <PaneLayout {...rest} node={node.first} />
      </div>

      {/* Divider */}
      <div
        onMouseDown={onMouseDown}
        style={{
          [isH ? 'width' : 'height']: 4,
          [isH ? 'height' : 'width']: '100%',
          background: 'var(--border)',
          cursor: isH ? 'col-resize' : 'row-resize',
          flexShrink: 0,
          transition: 'background 0.15s',
          zIndex: 10,
        }}
        onMouseEnter={e => (e.currentTarget.style.background = 'var(--accent)')}
        onMouseLeave={e => (e.currentTarget.style.background = 'var(--border)')}
      />

      <div style={{ flex: 1, overflow: 'hidden', display: 'flex', flexDirection: 'column' }}>
        <PaneLayout {...rest} node={node.second} />
      </div>
    </div>
  )
}

function LeafView({ node, servers, activePaneId, onSetActivePane, onSplitPane, onClosePane, onCloseTab, onSetActiveTab, onMoveTab, onDropServer, onOpenCompanion, onOpenLocal }: Props & { node: LeafPane }) {
  const isActive = node.id === activePaneId
  const [dragHighlight, setDragHighlight] = React.useState(false)
  const surfaceHostRef = React.useRef<HTMLDivElement>(null)

  // Tab content is rendered through a portal, so its React events bubble to App
  // instead of this pane — clicking a terminal has to activate the pane through
  // a native DOM listener.
  React.useEffect(() => {
    const host = surfaceHostRef.current
    if (!host) return
    const activate = () => onSetActivePane(node.id)
    host.addEventListener('mousedown', activate, true)
    return () => host.removeEventListener('mousedown', activate, true)
  }, [node.id, onSetActivePane])

  // Adopt the surfaces of this pane's tabs and show the active one. Runs on
  // every render: the pane can be remounted by a tree reshape, and then the
  // surfaces have to be moved into the new host.
  React.useLayoutEffect(() => {
    const host = surfaceHostRef.current
    if (!host) return
    for (const tab of node.tabs) {
      const surface = getSurface(tab.id)
      if (surface.parentElement !== host) host.appendChild(surface)
      surface.style.display = tab.id === node.activeTabId ? 'flex' : 'none'
    }
  })

  const handleDragOver = (e: React.DragEvent) => {
    const hasTab = e.dataTransfer.types.includes('tab-id')
    const hasServer = e.dataTransfer.types.includes('server-id')
    if (hasTab || hasServer) {
      e.preventDefault()
      e.dataTransfer.dropEffect = hasServer ? 'copy' : 'move'
      setDragHighlight(hasServer)
    }
  }

  const handleDragLeave = () => setDragHighlight(false)

  const handleDrop = (e: React.DragEvent) => {
    setDragHighlight(false)
    const tabId = e.dataTransfer.getData('tab-id')
    const fromPane = e.dataTransfer.getData('pane-id')
    const serverId = e.dataTransfer.getData('server-id')

    if (serverId) {
      onDropServer(node.id, serverId, 'terminal')
      return
    }
    if (tabId && fromPane && fromPane !== node.id) {
      onMoveTab(tabId, fromPane, node.id)
    }
  }

  return (
    <div
      onClick={() => onSetActivePane(node.id)}
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
      style={{
        display: 'flex', flexDirection: 'column',
        flex: 1, overflow: 'hidden', height: '100%',
        outline: dragHighlight ? '2px solid var(--accent)' : isActive ? '1px solid var(--accent)' : '1px solid transparent',
        outlineOffset: -1,
        background: dragHighlight ? 'rgba(122,162,247,0.06)' : undefined,
        transition: 'outline 0.1s, background 0.1s',
      }}
    >
      <TabBar
        paneId={node.id}
        tabs={node.tabs}
        activeTabId={node.activeTabId}
        servers={servers}
        isActivePane={isActive}
        onSetActive={tabId => onSetActiveTab(node.id, tabId)}
        onDropTab={(tabId, fromPane, index) => onMoveTab(tabId, fromPane, node.id, index)}
        onClose={tabId => onCloseTab(node.id, tabId)}
        onSplitH={() => onSplitPane(node.id, 'h')}
        onSplitV={() => onSplitPane(node.id, 'v')}
        onClosePane={() => onClosePane(node.id)}
        onOpenCompanion={(serverId, type, split) => onOpenCompanion(node.id, serverId, type, split)}
        onOpenLocal={split => onOpenLocal(node.id, split)}
      />

      <div style={{ flex: 1, overflow: 'hidden', display: 'flex', flexDirection: 'column', position: 'relative' }}>
        {node.tabs.length === 0 && (
          <EmptyPane paneId={node.id} />
        )}
        {/* Tab content is adopted into this host imperatively — see tab-surfaces.ts.
            React must not own its children, hence the empty div. */}
        <div ref={surfaceHostRef} style={{ position: 'absolute', inset: 0 }} />
      </div>
    </div>
  )
}

function EmptyPane({ paneId: _ }: { paneId: string }) {
  return (
    <div style={{
      flex: 1, display: 'flex', flexDirection: 'column',
      alignItems: 'center', justifyContent: 'center',
      gap: 10, color: 'var(--text-dim)', fontSize: 13,
      pointerEvents: 'none',
    }}>
      <div style={{ fontSize: 36, opacity: 0.25 }}>⊞</div>
      <div style={{ opacity: 0.7 }}>Drop a server or tab here</div>
      <div style={{ fontSize: 11, opacity: 0.4 }}>or click a server in the sidebar</div>
    </div>
  )
}
