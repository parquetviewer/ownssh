import { useState, useEffect, useCallback } from 'react'
import { ServerConfig, HostKeyRequest } from '../shared/types'
import { usePaneStore, TabType } from './store/usePaneStore'
import Sidebar from './components/Sidebar'
import PaneLayout from './components/PaneLayout'
import HostKeyPrompt from './components/HostKeyPrompt'

export default function App() {
  const [servers, setServers] = useState<ServerConfig[]>([])
  const [hostKeyRequests, setHostKeyRequests] = useState<HostKeyRequest[]>([])

  useEffect(() => {
    window.api.listServers().then(setServers)
  }, [])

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
    openTab, closeTab, setActiveTab, moveTab,
  } = usePaneStore()

  const handleOpenTab = useCallback((server: ServerConfig, type: TabType) => {
    openTab(activePaneId, server, type)
  }, [activePaneId, openTab])

  const handleDropServer = useCallback((paneId: string, serverId: string, type: 'terminal' | 'sftp') => {
    const server = servers.find(s => s.id === serverId)
    if (server) openTab(paneId, server, type)
  }, [servers, openTab])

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
      openTab(paneId, server, type)
    } else {
      splitAndOpenTab(paneId, split, server, type)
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
        />
      </div>

      {hostKeyRequests[0] && (
        <HostKeyPrompt request={hostKeyRequests[0]} onAnswer={answerHostKey} />
      )}
    </div>
  )
}
