import { useState, useCallback } from 'react'
import { ServerConfig } from '../../shared/types'

export type TabType = 'terminal' | 'sftp' | 'local'

export interface Tab {
  id: string
  /** Empty on a local tab — that pane belongs to this machine, not a server. */
  serverId: string
  type: TabType
  sessionId?: string
  /** Where a local tab starts. */
  localPath?: string
}

/** What to open, before it has an id. */
export type TabSpec =
  | { type: 'terminal' | 'sftp'; server: ServerConfig }
  | { type: 'local'; localPath?: string }

export interface LeafPane {
  type: 'leaf'
  id: string
  tabs: Tab[]
  activeTabId: string | null
}

export interface SplitPane {
  type: 'split'
  id: string
  direction: 'h' | 'v'
  ratio: number
  first: PaneNode
  second: PaneNode
}

export type PaneNode = LeafPane | SplitPane

let _id = 0
const uid = () => `p${++_id}`

function makeLeaf(): LeafPane {
  return { type: 'leaf', id: uid(), tabs: [], activeTabId: null }
}

function makeTab(spec: TabSpec): Tab {
  if (spec.type === 'local') {
    return { id: uid(), serverId: '', type: 'local', localPath: spec.localPath }
  }
  return {
    id: uid(),
    serverId: spec.server.id,
    type: spec.type,
    sessionId: spec.type === 'terminal' ? `ssh-${Date.now()}` : undefined,
  }
}

// --- tree helpers ---

function findLeaf(root: PaneNode, id: string): LeafPane | null {
  if (root.type === 'leaf') return root.id === id ? root : null
  return findLeaf(root.first, id) ?? findLeaf(root.second, id)
}

// Bottom-up: recurse into children first, then apply fn to the node.
// This prevents fn from being called on children that fn itself just created.
function mapTree(root: PaneNode, fn: (n: PaneNode) => PaneNode): PaneNode {
  if (root.type === 'split') {
    const first = mapTree(root.first, fn)
    const second = mapTree(root.second, fn)
    return fn({ ...root, first, second })
  }
  return fn(root)
}

function removeLeaf(root: PaneNode, id: string): PaneNode | null {
  if (root.type === 'leaf') return root.id === id ? null : root
  const first = removeLeaf(root.first, id)
  const second = removeLeaf(root.second, id)
  if (first === null) return second
  if (second === null) return first
  return { ...root, first, second }
}

/** Every tab in the tree, in layout order. */
export function collectTabs(root: PaneNode): Tab[] {
  if (root.type === 'leaf') return root.tabs
  return [...collectTabs(root.first), ...collectTabs(root.second)]
}

function allLeaves(root: PaneNode): LeafPane[] {
  if (root.type === 'leaf') return [root]
  return [...allLeaves(root.first), ...allLeaves(root.second)]
}

function firstLeafId(root: PaneNode): string {
  if (root.type === 'leaf') return root.id
  return firstLeafId(root.first)
}

export function usePaneStore() {
  const [root, setRoot] = useState<PaneNode>(() => makeLeaf())
  const [activePaneId, setActivePaneId] = useState<string>(() => (root as LeafPane).id)

  const splitPane = useCallback((paneId: string, direction: 'h' | 'v') => {
    const newLeaf = makeLeaf()
    setRoot(prev => mapTree(prev, node => {
      if (node.type !== 'leaf' || node.id !== paneId) return node
      return { type: 'split', id: uid(), direction, ratio: 0.5, first: node, second: newLeaf }
    }))
    setActivePaneId(newLeaf.id)
  }, [])

  // Split and immediately open a tab in the new pane (atomic — no flash)
  const splitAndOpenTab = useCallback((paneId: string, direction: 'h' | 'v', spec: TabSpec) => {
    const tab = makeTab(spec)
    const newLeaf: LeafPane = { type: 'leaf', id: uid(), tabs: [tab], activeTabId: tab.id }
    setRoot(prev => mapTree(prev, node => {
      if (node.type !== 'leaf' || node.id !== paneId) return node
      return { type: 'split', id: uid(), direction, ratio: 0.5, first: node, second: newLeaf }
    }))
    setActivePaneId(newLeaf.id)
  }, [])

  const closePane = useCallback((paneId: string) => {
    setRoot(prev => {
      const next = removeLeaf(prev, paneId) ?? makeLeaf()
      setActivePaneId(activeId => {
        if (activeId !== paneId) return activeId
        const leaves = allLeaves(next)
        return leaves[0]?.id ?? firstLeafId(next)
      })
      return next
    })
  }, [])

  const setRatio = useCallback((splitId: string, ratio: number) => {
    setRoot(prev => mapTree(prev, n => {
      if (n.type !== 'split' || n.id !== splitId) return n
      return { ...n, ratio: Math.max(0.1, Math.min(0.9, ratio)) }
    }))
  }, [])

  const openTab = useCallback((paneId: string, spec: TabSpec) => {
    const tab = makeTab(spec)
    setRoot(prev => mapTree(prev, n => {
      if (n.type !== 'leaf' || n.id !== paneId) return n
      return { ...n, tabs: [...n.tabs, tab], activeTabId: tab.id }
    }))
    setActivePaneId(paneId)
    return tab
  }, [])

  const closeTab = useCallback((paneId: string, tabId: string) => {
    setRoot(prev => mapTree(prev, n => {
      if (n.type !== 'leaf' || n.id !== paneId) return n
      const tabs = n.tabs.filter(t => t.id !== tabId)
      const idx = n.tabs.findIndex(t => t.id === tabId)
      const activeTabId = n.activeTabId === tabId
        ? (tabs[idx] ?? tabs[idx - 1])?.id ?? null
        : n.activeTabId
      return { ...n, tabs, activeTabId }
    }))
  }, [])

  const setActiveTab = useCallback((paneId: string, tabId: string) => {
    setRoot(prev => mapTree(prev, n => {
      if (n.type !== 'leaf' || n.id !== paneId) return n
      return { ...n, activeTabId: tabId }
    }))
    setActivePaneId(paneId)
  }, [])

  /**
   * Moves a tab to `toIndex` in the target pane, or to its end. The index is
   * counted in the target's list as it stands during the drag — with the tab
   * still in its old place — because that is the list the pointer was over.
   * The same pane on both ends is a reorder.
   */
  const moveTab = useCallback((tabId: string, fromPaneId: string, toPaneId: string, toIndex?: number) => {
    setRoot(prev => {
      const from = findLeaf(prev, fromPaneId)
      const tab = from?.tabs.find(t => t.id === tabId)
      if (!from || !tab) return prev
      const fromIdx = from.tabs.indexOf(tab)

      if (fromPaneId === toPaneId) {
        let at = toIndex ?? from.tabs.length
        // Taking the tab out shifts everything after it one to the left
        if (fromIdx < at) at -= 1
        if (at === fromIdx) return prev
        return mapTree(prev, n => {
          if (n.type !== 'leaf' || n.id !== fromPaneId) return n
          const tabs = n.tabs.filter(t => t.id !== tabId)
          tabs.splice(at, 0, tab)
          return { ...n, tabs, activeTabId: tab.id }
        })
      }

      const without = mapTree(prev, n => {
        if (n.type !== 'leaf' || n.id !== fromPaneId) return n
        const tabs = n.tabs.filter(t => t.id !== tabId)
        return {
          ...n, tabs,
          activeTabId: n.activeTabId === tabId
            ? (tabs[fromIdx] ?? tabs[fromIdx - 1])?.id ?? null
            : n.activeTabId,
        }
      })
      return mapTree(without, n => {
        if (n.type !== 'leaf' || n.id !== toPaneId) return n
        const tabs = [...n.tabs]
        tabs.splice(toIndex ?? tabs.length, 0, tab)
        return { ...n, tabs, activeTabId: tab.id }
      })
    })
    setActivePaneId(toPaneId)
  }, [])

  const getLeaf = useCallback((id: string) => findLeaf(root, id), [root])
  const leaves = allLeaves(root)

  return {
    root, activePaneId, setActivePaneId,
    leaves,
    splitPane, splitAndOpenTab, closePane, setRatio,
    openTab, closeTab, setActiveTab, moveTab,
    getLeaf,
  }
}
