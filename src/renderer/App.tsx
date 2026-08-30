import { useState, useEffect, useCallback, useMemo, useRef } from 'react'
import { createPortal } from 'react-dom'
import { ServerConfig, HostKeyRequest } from '../shared/types'
import { usePaneStore, collectTabs } from './store/usePaneStore'
import { getSurface, releaseSurface } from './tab-surfaces'
import Sidebar from './components/Sidebar'
import PaneLayout from './components/PaneLayout'
import Terminal from './components/Terminal'
import FilePane from './components/FilePane'
import HostKeyPrompt from './components/HostKeyPrompt'

export default function App() {
  const [servers, setServers] = useState<ServerConfig[]>([])
  const [hostKeyRequests, setHostKeyRequests] = useState<HostKeyRequest[]>([])

  useEffect(() => {
    window.api.listServers().then(setServers)
  }, [])

  // Main tells us when a sync changed the list underneath the UI
  useEffect(() => window.api.onServersChanged(() => {
    window.api.listServers().then(setServers)
  }), [])

  // Host key decisions arrive from main and block their connection until answered.
  useEffect(() => window.api.onHostKeyPrompt(request => {
    setHostKeyRequests(prev =>
      prev.some(r => r.promptId === request.promptId) ? prev : [...prev, request]
    )
  }), [])

  const answerHostKey = useCallback((promptId: string, trust: boolean) => {
    window.api.hostKeyRespond(promptId, trust)
    setHostKeyRequests(prev => prev.filter(r => r.promptId !== promptId))
  }, [])

  const reloadServers = useCallback(() => {
    window.api.listServers().then(setServers)
  }, [])

  const saveServer = async (server: ServerConfig) => {
    await window.api.saveServer(server)
    setServers(await window.api.listServers())
  }

  const removeServer = async (id: string) => {
    await window.api.deleteServer(id)
    setServers(prev => prev.filter(s => s.id !== id))
  }

  const {
    root, activePaneId, setActivePaneId,
    splitPane, splitAndOpenTab, closePane, setRatio,
    openTab, closeTab, setActiveTab, moveTab, getLeaf,
  } = usePaneStore()

  // Tab content lives here, outside the pane tree, so that splitting, closing a
  // pane or moving a tab never unmounts a terminal and kills its SSH session.
  const openTabs = useMemo(() => collectTabs(root), [root])
  const knownTabIds = useRef<Set<string>>(new Set())

  useEffect(() => {
    const ids = new Set(openTabs.map(t => t.id))
    for (const id of knownTabIds.current) {
      if (!ids.has(id)) releaseSurface(id)
    }
    knownTabIds.current = ids
  }, [openTabs])

  // Ctrl/Cmd+Shift+E — open the companion view of the active tab to the right.
  // Terminal.tsx swallows the same combo so the shell never receives Ctrl+E.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const modifier = window.api.platform === 'darwin' ? e.metaKey : e.ctrlKey
      if (!modifier || !e.shiftKey || e.code !== 'KeyE') return

      const leaf = getLeaf(activePaneId)
      const tab = leaf?.tabs.find(t => t.id === leaf.activeTabId)
      // A local pane has no other half to open — it belongs to no server
      if (!tab || tab.type === 'local') return
      const server = servers.find(s => s.id === tab.serverId)
      if (!server) return

      e.preventDefault()
      splitAndOpenTab(activePaneId, 'h', {
        type: tab.type === 'terminal' ? 'sftp' : 'terminal',
        server,
      })
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [activePaneId, servers, getLeaf, splitAndOpenTab])

  const handleOpenTab = useCallback((server: ServerConfig, type: 'terminal' | 'sftp') => {
    openTab(activePaneId, { type, server })
  }, [activePaneId, openTab])

  const handleDropServer = useCallback((paneId: string, serverId: string, type: 'terminal' | 'sftp') => {
    const server = servers.find(s => s.id === serverId)
    if (server) openTab(paneId, { type, server })
  }, [servers, openTab])

  // A folder on this machine, opened in a pane of its own. Its point is the one
  // next to an SFTP pane: dropping a remote selection there downloads it, and
  // nothing is fetched until that drop happens.
  const handleOpenLocal = useCallback(async (paneId: string, split?: 'h' | 'v') => {
    const dir = await window.api.localPickDir()
    if (!dir) return
    if (split) splitAndOpenTab(paneId, split, { type: 'local', localPath: dir })
    else openTab(paneId, { type: 'local', localPath: dir })
  }, [openTab, splitAndOpenTab])

  // Called from TabBar context menu: open companion tab (SFTP from SSH, or SSH from SFTP)
  const handleOpenCompanion = useCallback((
    paneId: string,
    serverId: string,
    type: 'terminal' | 'sftp',
    split: 'here' | 'h' | 'v'
  ) => {
    const server = servers.find(s => s.id === serverId)
    if (!server) return
    if (split === 'here') {
      openTab(paneId, { type, server })
    } else {
      splitAndOpenTab(paneId, split, { type, server })
    }
  }, [servers, openTab, splitAndOpenTab])

  return (
    <div className="app">
      <Sidebar
        servers={servers}
        activeServerId={undefined}
        onOpenTab={handleOpenTab}
        onSaveServer={saveServer}
        onDeleteServer={removeServer}
        onReloadServers={reloadServers}
        onOpenLocal={() => handleOpenLocal(activePaneId)}
      />

      <div className="main-content">
        <PaneLayout
          node={root}
          servers={servers}
          activePaneId={activePaneId}
          onSetActivePane={setActivePaneId}
          onSplitPane={splitPane}
          onClosePane={closePane}
          onSetRatio={setRatio}
          onCloseTab={closeTab}
          onSetActiveTab={setActiveTab}
          onMoveTab={moveTab}
          onDropServer={handleDropServer}
          onOpenCompanion={handleOpenCompanion}
          onOpenLocal={handleOpenLocal}
        />
      </div>

      {openTabs.map(tab => {
        if (tab.type === 'local') {
          return createPortal(<FilePane localPath={tab.localPath} />, getSurface(tab.id), tab.id)
        }
        const server = servers.find(s => s.id === tab.serverId)
        if (!server) return null
        return createPortal(
          tab.type === 'terminal' && tab.sessionId
            ? <Terminal server={server} sessionId={tab.sessionId} />
            : <FilePane server={server} />,
          getSurface(tab.id),
          tab.id
        )
      })}

      {hostKeyRequests[0] && (
        <HostKeyPrompt request={hostKeyRequests[0]} onAnswer={answerHostKey} />
      )}
    </div>
  )
}
