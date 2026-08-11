// Persistent DOM host per tab.
//
// The pane tree changes shape whenever a pane is split, closed, or a tab is
// dragged elsewhere: a leaf turns into a split and React unmounts everything
// below it. If terminals lived inside that subtree they would be unmounted too,
// which tears down the SSH session and loses the shell state.
//
// So tab content is rendered by App into a container that belongs to no pane and
// never changes identity, and panes only adopt those containers into place.

const surfaces = new Map<string, HTMLDivElement>()

export function getSurface(tabId: string): HTMLDivElement {
  let el = surfaces.get(tabId)
  if (!el) {
    el = document.createElement('div')
    el.dataset.tabSurface = tabId
    el.style.position = 'absolute'
    el.style.inset = '0'
    el.style.display = 'none'
    el.style.flexDirection = 'column'
    surfaces.set(tabId, el)
  }
  return el
}

/** Call after the tab is gone from the tree — React has already unmounted it. */
export function releaseSurface(tabId: string): void {
  surfaces.get(tabId)?.remove()
  surfaces.delete(tabId)
}
