import { ServerConfig, DragTarget } from '../shared/types'

/**
 * The one drag in flight, shared by every pane.
 *
 * The payload cannot travel in `dataTransfer`: the HTML5 API exposes only the
 * list of types during dragover and hands the data over at drop, while a pane
 * has to know what is coming while the pointer is still moving over it. So the
 * type below rides along as a marker for `types.includes()`, and the payload
 * itself lives here — the drag is same-window by definition, so a module
 * singleton is exactly as wide as the thing it describes.
 */

/** Marker type on the drag, so a pane can recognise it during dragover. */
export const REMOTE_DRAG_TYPE = 'application/x-ownssh-remote'

export interface RemoteDrag {
  /** Carried whole: the pane that accepts the drop is the one that downloads. */
  server: ServerConfig
  /** The pane the drag started from — dropping onto itself is a no-op. */
  originId: string
  targets: DragTarget[]
}

let current: RemoteDrag | null = null
let handledInApp = false

export function beginRemoteDrag(drag: RemoteDrag): void {
  current = drag
  handledInApp = false
}

/** A pane has taken the drag over — it is not headed out of the window. */
export function markHandledInApp(): void {
  handledInApp = true
}

export function currentRemoteDrag(): RemoteDrag | null {
  return current
}

/** Ends the drag and reports whether any pane took it. */
export function endRemoteDrag(): { drag: RemoteDrag | null; handledInApp: boolean } {
  const result = { drag: current, handledInApp }
  current = null
  handledInApp = false
  return result
}
