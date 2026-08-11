import { useState, useEffect, useCallback } from 'react'
import { ServerConfig } from '../../shared/types'

export type TabType = 'terminal' | 'sftp'

export interface Tab {
  id: string
  serverId: string
  type: TabType
  title: string
  sessionId?: string
}

let tabCounter = 0

export function useAppStore() {
  const [servers, setServers] = useState<ServerConfig[]>([])
  const [tabs, setTabs] = useState<Tab[]>([])
  const [activeTabId, setActiveTabId] = useState<string | null>(null)

  useEffect(() => {
    window.api.listServers().then(setServers)
  }, [])

  const saveServer = useCallback(async (server: ServerConfig) => {
    await window.api.saveServer(server)
    const updated = await window.api.listServers()
    setServers(updated)
  }, [])

  const removeServer = useCallback(async (id: string) => {
    await window.api.deleteServer(id)
    setServers(prev => prev.filter(s => s.id !== id))
    setTabs(prev => prev.filter(t => t.serverId !== id))
  }, [])

  const openTab = useCallback((serverId: string, type: TabType, server: ServerConfig) => {
    const id = `tab-${++tabCounter}`
    const sessionId = type === 'terminal' ? `ssh-${Date.now()}` : undefined
    const newTab: Tab = {
      id,
      serverId,
      type,
      title: `${server.name} ${type === 'terminal' ? '>' : '≡'}`,
      sessionId,
    }
    setTabs(prev => [...prev, newTab])
    setActiveTabId(id)
    return newTab
  }, [])

  const closeTab = useCallback((tabId: string) => {
    setTabs(prev => {
      const idx = prev.findIndex(t => t.id === tabId)
      const next = prev.filter(t => t.id !== tabId)
      setActiveTabId(id => {
        if (id !== tabId) return id
        if (next.length === 0) return null
        return next[Math.max(0, idx - 1)]?.id ?? next[0].id
      })
      return next
    })
  }, [])

  const activeTab = tabs.find(t => t.id === activeTabId) ?? null

  return {
    servers, saveServer, removeServer,
    tabs, activeTab, activeTabId,
    openTab, closeTab, setActiveTabId,
  }
}
