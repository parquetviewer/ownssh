import { app, BrowserWindow, ipcMain, dialog, shell, nativeImage, IpcMainInvokeEvent } from 'electron'
import path from 'path'
import fs from 'fs'
import { SFTPWrapper } from 'ssh2'
import {
  ServerConfig, TerminalSize, NEVER_TRANSFERRED_DIRS,
  TransferTarget, ConflictPolicy, DragTarget,
} from '../shared/types'
import { getServers, saveServer, deleteServer } from './store'
import { initVault, getIdentity, exportRootKey, adoptRootKey, getSyncState, updateSyncState } from './vault'
import { encodePairing, decodePairing } from './pairing'
import { syncNow, isSyncConfigured } from './sync'
import {
  connectSSH, connectSSHWithPassword, disconnectSSH, disconnectAllSessions, forgetSession, writeSSH, resizeSSH,
  sftpList, sftpStat, sftpUpload, sftpMkdir, sftpDelete, sftpRename, sftpGetHomeDir,
} from './ssh-manager'
import { withSftp, closeAllConnections } from './ssh-pool'
import { setPromptWindow, resolveHostKeyRequest, listKnownHosts, forgetHost } from './known-hosts'
import { openRemoteFile, uploadFileAtomic, stopWatching, cleanupAllWatchers } from './file-watcher'
import {
  planDownload, runDownload, planRemoteCopy, runRemoteCopy,
  ensureRemoteDir, posixJoin, posixBase,
} from './sftp-transfer'
import { nextFreeName } from './unique-name'
import { stagedPaths, stageForDrag, clearDragStaging } from './drag-stage'
import { resolveDropFolder } from './drop-target'
import {
  toDisplayPath, localHomeDir, localRoots, localList, localExists, localConflicts,
  localMkdir, localDelete, localRename, localOpen, localUniqueName, localCopy,
} from './local-fs'

const SYNC_POLL_MS = 5 * 60 * 1000

let isDev = process.env.NODE_ENV === 'development'

let win: BrowserWindow | null = null
let syncTimer: NodeJS.Timeout | undefined

function requireWindow(): BrowserWindow {
  if (!win || win.isDestroyed()) throw new Error('Application window is not available')
  return win
}

function createWindow() {
  win = new BrowserWindow({
    width: 1280,
    height: 800,
    minWidth: 900,
    minHeight: 600,
    titleBarStyle: process.platform === 'darwin' ? 'hiddenInset' : 'default',
    backgroundColor: '#16171f',
    icon: path.join(app.getAppPath(), 'assets', 'icon.png'),
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
    },
  })

  // Nothing in the app opens windows of its own; refuse any attempt, so that a
  // stray window.open cannot turn a URL into a browser window inside the app.
  win.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))

  setPromptWindow(win)
  win.on('focus', () => scheduleSync(500))
  win.on('closed', () => {
    win = null
    setPromptWindow(null)
  })

  if (isDev) {
    win.loadURL('http://localhost:5173')
  } else {
    win.loadFile(path.join(app.getAppPath(), 'dist/renderer/index.html'))
  }
}

// Launching the app again should surface the copy that is already running.
// Two instances would also be sharing one encrypted vault and one known-hosts
// store behind each other's back, with the last writer quietly winning.
const isPrimaryInstance = app.requestSingleInstanceLock()

if (!isPrimaryInstance) {
  app.quit()
} else {
  app.on('second-instance', () => {
    // The window can be gone on macOS, where closing it leaves the app running
    if (!win || win.isDestroyed()) {
      createWindow()
      return
    }
    if (win.isMinimized()) win.restore()
    win.show()
    win.focus()
  })
}

app.whenReady().then(() => {
  // The copy that lost the lock is on its way out — it must not get as far as
  // opening the vault or putting a second window on screen.
  if (!isPrimaryInstance) return

  isDev = process.env.NODE_ENV === 'development' || !app.isPackaged

  try {
    initVault()
  } catch (err) {
    // Without the vault every credential read fails — say so once, loudly.
    dialog.showErrorBox(
      'OwnSSH cannot open its storage',
      `${err instanceof Error ? err.message : String(err)}\n\n` +
      'Saved servers are unavailable. The encrypted vault lives in:\n' +
      app.getPath('userData')
    )
  }

  createWindow()
  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow()
  })

  // Catch up shortly after launch, then poll slowly for other devices' writes
  scheduleSync(1500)
  setInterval(() => scheduleSync(0), SYNC_POLL_MS)
})

function shutdown() {
  cleanupAllWatchers()
  // The copies kept for re-dragging are only useful while the app runs
  clearDragStaging()
  disconnectAllSessions()
  closeAllConnections()
}

app.on('window-all-closed', () => {
  shutdown()
  if (process.platform !== 'darwin') app.quit()
})

app.on('before-quit', shutdown)

// --- IPC: Servers ---
ipcMain.handle('servers:list', () => getServers())
ipcMain.handle('servers:save', (_e, server: ServerConfig) => {
  saveServer(server)
  scheduleSync(2000)
})
ipcMain.handle('servers:delete', (_e, id: string) => {
  deleteServer(id)
  scheduleSync(2000)
})

// --- IPC: SSH Terminal ---
ipcMain.handle('ssh:connect', (_e, server: ServerConfig, sessionId: string, size?: TerminalSize) =>
  connectSSH(server, sessionId, requireWindow(), size)
)
ipcMain.handle('ssh:connectWithPassword', (_e, server: ServerConfig, password: string, sessionId: string, size?: TerminalSize) =>
  connectSSHWithPassword(server, password, sessionId, requireWindow(), size)
)
ipcMain.handle('ssh:disconnect', (_e, sessionId: string) => {
  disconnectSSH(sessionId)
  forgetSession(sessionId)
})
ipcMain.on('ssh:input', (_e, sessionId: string, data: string) => writeSSH(sessionId, data))
ipcMain.on('ssh:resize', (_e, sessionId: string, cols: number, rows: number) =>
  resizeSSH(sessionId, cols, rows)
)

// --- IPC: Sync ---
ipcMain.handle('sync:state', () => {
  const state = getSyncState()
  return { ...state, deviceCount: Object.keys(state.peers).length + 1 }
})
ipcMain.handle('sync:setTarget', (_e, serverId: string | null, remotePath: string) => {
  updateSyncState({ target: serverId ? { serverId, remotePath } : undefined })
})
ipcMain.handle('sync:now', async () => {
  try {
    const result = await syncNow()
    win?.webContents.send('servers:changed')
    return result
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err)
    updateSyncState({ lastError: message })
    throw err
  }
})

/** Debounced push after local changes, plus a slow poll for remote ones. */
function scheduleSync(delayMs: number): void {
  if (!isSyncConfigured()) return
  clearTimeout(syncTimer)
  syncTimer = setTimeout(() => {
    syncNow()
      .then(() => win?.webContents.send('servers:changed'))
      .catch(err => console.error('[sync]', err))
  }, delayMs)
}

// --- IPC: Device pairing ---
ipcMain.handle('sync:device', () => getIdentity())
ipcMain.handle('sync:pairingCode', () => encodePairing({
  v: 1,
  srk: exportRootKey(),
  deviceName: getIdentity().name,
  createdAt: Date.now(),
}))
ipcMain.handle('sync:adopt', (_e, code: string) => adoptRootKey(decodePairing(code).srk))

// --- IPC: Host keys ---
ipcMain.handle('ssh:hostKeyResponse', (_e, promptId: string, trust: boolean) =>
  resolveHostKeyRequest(promptId, trust)
)
ipcMain.handle('ssh:knownHosts', () => listKnownHosts())
ipcMain.handle('ssh:forgetHost', (_e, host: string, port: number) => forgetHost(host, port))

// --- Transfers: shared pieces ---

/**
 * Throttled progress for one transfer. A tree can hold thousands of small files
 * that each want to announce themselves, so an update goes out only once the
 * whole percent moves or the previous name has had a moment on screen.
 */
function progressSender(e: IpcMainInvokeEvent, transferId: string) {
  let lastPct = -1
  let lastFile = ''
  let lastSentAt = 0
  return (transferred: number, total: number, file: string) => {
    if (e.sender.isDestroyed()) return
    const pct = total > 0 ? Math.min(100, Math.round((transferred / total) * 100)) : 100
    if (pct === lastPct && (file === lastFile || Date.now() - lastSentAt < 120)) return
    lastPct = pct
    lastFile = file
    lastSentAt = Date.now()
    e.sender.send('transfer:progress', transferId, pct, transferred, total, file)
  }
}

/** Applies the policy, returning the local path each target actually lands on. */
function resolveDestinations(dir: string, targets: TransferTarget[], policy: ConflictPolicy) {
  const resolved: Array<{ remote: string; local: string }> = []
  let skipped = 0

  for (const target of targets) {
    const name = path.basename(target.path)
    if (!localExists(path.join(dir, name))) {
      resolved.push({ remote: target.path, local: path.join(dir, name) })
      continue
    }
    if (policy === 'skip') { skipped += 1; continue }
    // Resolved one at a time on purpose: two conflicting names both wanting
    // "(2)" have to see each other's claim, and localUniqueName reads the disk.
    const finalName = policy === 'keep-both' ? localUniqueName(dir, name) : name
    resolved.push({ remote: target.path, local: path.join(dir, finalName) })
  }
  return { resolved, skipped }
}

async function runPlannedDownload(
  e: IpcMainInvokeEvent,
  server: ServerConfig,
  targets: TransferTarget[],
  destDir: string,
  policy: ConflictPolicy,
  transferId: string
) {
  const { resolved, skipped } = resolveDestinations(destDir, targets, policy)
  if (resolved.length === 0) return { saved: 0, skipped }
  const plan = await planDownload(server, resolved)
  await runDownload(server, plan, destDir, progressSender(e, transferId))
  // What the plan refused as build junk counts as skipped, not saved
  return { saved: resolved.length - plan.skipped, skipped: skipped + plan.skipped }
}

// --- IPC: Local filesystem ---
ipcMain.handle('local:homeDir', () => localHomeDir())
ipcMain.handle('local:roots', () => localRoots())
ipcMain.handle('local:list', (_e, dirPath: string) => localList(dirPath))
ipcMain.handle('local:exists', (_e, p: string) => localExists(p))
ipcMain.handle('local:mkdir', (_e, p: string) => localMkdir(p))
ipcMain.handle('local:delete', (_e, p: string) => localDelete(p))
ipcMain.handle('local:rename', (_e, from: string, to: string) => localRename(from, to))
ipcMain.handle('local:open', (_e, p: string) => localOpen(p))
ipcMain.handle('local:conflicts', (_e, dir: string, names: string[]) => localConflicts(dir, names))

ipcMain.handle('local:pickDir', async (_e, startPath?: string) => {
  const { filePaths } = await dialog.showOpenDialog(requireWindow(), {
    title: 'Open a local folder',
    buttonLabel: 'Open',
    defaultPath: startPath,
    properties: ['openDirectory'],
  })
  return filePaths[0] ? toDisplayPath(filePaths[0]) : null
})

/** OS files dropped onto a local pane — a plain copy, same conflict rules. */
ipcMain.handle('local:copyIn', async (
  e, destDir: string, sources: string[], policy: ConflictPolicy, transferId: string
) => {
  const keptSources: string[] = []
  const keptNames: string[] = []
  let skipped = 0

  for (const source of sources) {
    const name = path.basename(source)
    if (!localExists(path.join(destDir, name))) {
      keptSources.push(source)
      keptNames.push(name)
      continue
    }
    if (policy === 'skip') { skipped += 1; continue }
    keptSources.push(source)
    keptNames.push(policy === 'keep-both' ? localUniqueName(destDir, name) : name)
  }

  if (keptSources.length === 0) return { saved: 0, skipped }
  await localCopy(keptSources, destDir, keptNames, progressSender(e, transferId))
  return { saved: keptSources.length, skipped }
})

// --- IPC: SFTP ---
ipcMain.handle('sftp:homeDir', (_e, server: ServerConfig) => sftpGetHomeDir(server))
ipcMain.handle('sftp:stat', (_e, server: ServerConfig, remotePath: string) => sftpStat(server, remotePath))
ipcMain.handle('sftp:list', (_e, server: ServerConfig, remotePath: string) =>
  sftpList(server, remotePath)
)
ipcMain.handle('sftp:download', async (e, server: ServerConfig, targets: TransferTarget[], transferId: string) => {
  if (targets.length === 0) return { saved: 0, skipped: 0 }

  // A lone file gets Save as, so it can be renamed on the way out. Anything
  // else — a folder, or a selection — asks once for a destination. A dialog per
  // file is what this used to do, and it made downloading a selection a chore.
  if (targets.length === 1 && !targets[0].isDirectory) {
    const { filePath } = await dialog.showSaveDialog(requireWindow(), {
      defaultPath: path.basename(targets[0].path),
    })
    if (!filePath) return { saved: 0, skipped: 0 }
    const plan = await planDownload(server, [{ remote: targets[0].path, local: filePath }])
    await runDownload(server, plan, path.dirname(filePath), progressSender(e, transferId))
    return { saved: plan.skipped > 0 ? 0 : 1, skipped: plan.skipped }
  }

  const { filePaths } = await dialog.showOpenDialog(requireWindow(), {
    title: `Save ${targets.length} item${targets.length > 1 ? 's' : ''} to…`,
    buttonLabel: 'Save here',
    properties: ['openDirectory', 'createDirectory'],
  })
  const dir = filePaths[0]
  if (!dir) return { saved: 0, skipped: 0 }

  // Save as warns about overwriting on its own; picking a folder does not, so
  // ask once here rather than quietly writing over what is already down there.
  const clashes = targets.filter(t => localExists(path.join(dir, path.basename(t.path))))
  let policy: ConflictPolicy = 'replace'
  if (clashes.length > 0) {
    const shown = clashes.slice(0, 6).map(t => path.basename(t.path))
    const { response } = await dialog.showMessageBox(requireWindow(), {
      type: 'question',
      buttons: ['Replace', 'Keep both', 'Skip those', 'Cancel'],
      defaultId: 1,
      cancelId: 3,
      message: `${clashes.length} of ${targets.length} items are already in that folder`,
      detail: shown.join('\n') + (clashes.length > shown.length ? `\n…and ${clashes.length - shown.length} more` : ''),
    })
    if (response === 3) return { saved: 0, skipped: 0 }
    policy = response === 0 ? 'replace' : response === 1 ? 'keep-both' : 'skip'
  }

  return runPlannedDownload(e, server, targets, dir, policy, transferId)
})

/** Which of `names` are already in a directory on that server. */
ipcMain.handle('sftp:conflicts', async (_e, server: ServerConfig, dir: string, names: string[]) => {
  // One listing rather than a stat per name — a selection of thirty would
  // otherwise be thirty round trips before anything starts moving.
  const present = new Set((await sftpList(server, dir)).map(entry => entry.filename))
  return names.filter(name => present.has(name))
})

/**
 * Server to server. SFTP cannot tell one host to hand bytes to another, so the
 * copy is relayed through here; what this decides first is the name each target
 * lands under, which needs the destination listing the conflict prompt used.
 */
ipcMain.handle('sftp:copyRemote', async (
  e, sourceServer: ServerConfig, targets: TransferTarget[],
  targetServer: ServerConfig, destDir: string, policy: ConflictPolicy, transferId: string
) => {
  const taken = new Set((await sftpList(targetServer, destDir)).map(entry => entry.filename))
  const pairs: Array<{ from: string; to: string }> = []
  let skipped = 0

  for (const target of targets) {
    const name = posixBase(target.path)
    let finalName = name
    if (taken.has(name)) {
      if (policy === 'skip') { skipped += 1; continue }
      if (policy === 'keep-both') {
        finalName = nextFreeName(name, target.isDirectory, candidate => taken.has(candidate))
      }
    }
    // Claimed as we go, so two arrivals wanting the same "(2)" cannot collide
    taken.add(finalName)
    pairs.push({ from: target.path, to: posixJoin(destDir, finalName) })
  }

  if (pairs.length === 0) return { saved: 0, skipped }
  const plan = await planRemoteCopy(sourceServer, pairs)
  await runRemoteCopy(sourceServer, targetServer, plan, destDir, progressSender(e, transferId))
  return { saved: pairs.length - plan.skipped, skipped: skipped + plan.skipped }
})

/** The destination is already known — a drop onto a local pane. */
ipcMain.handle('sftp:downloadTo', (
  e, server: ServerConfig, targets: TransferTarget[], destDir: string,
  policy: ConflictPolicy, transferId: string
) => runPlannedDownload(e, server, targets, destDir, policy, transferId))
ipcMain.handle('sftp:upload', async (_e, server: ServerConfig, remotePath: string) => {
  const { filePaths } = await dialog.showOpenDialog(requireWindow(), { properties: ['openFile'] })
  if (filePaths[0]) await sftpUpload(server, filePaths[0], remotePath + '/' + path.basename(filePaths[0]))
})
ipcMain.handle('sftp:mkdir', (_e, server: ServerConfig, remotePath: string) =>
  sftpMkdir(server, remotePath)
)
ipcMain.handle('sftp:delete', (_e, server: ServerConfig, remotePath: string) =>
  sftpDelete(server, remotePath)
)
ipcMain.handle('sftp:rename', (_e, server: ServerConfig, oldPath: string, newPath: string) =>
  sftpRename(server, oldPath, newPath)
)

// --- IPC: File open/watch/upload ---
ipcMain.handle('file:open', async (e, server: ServerConfig, remotePath: string, transferId?: string) => {
  const send = transferId ? progressSender(e, transferId) : undefined
  const onProgress = send ? (transferred: number, total: number) => send(transferred, total, '') : undefined
  const { localPath } = await openRemoteFile(server, remotePath, requireWindow(), onProgress)
  const error = await shell.openPath(localPath)
  if (error) throw new Error(error)
  return { localPath }
})

ipcMain.handle('file:uploadAtomic', async (_e, server: ServerConfig, localPath: string, remotePath: string) => {
  await uploadFileAtomic(server, localPath, remotePath)
})

ipcMain.handle('file:stopWatch', (_e, localPath: string) => {
  stopWatching(localPath)
})

// --- IPC: Drag from SFTP to the OS ---
// The OS can only pick up a drag while the gesture that started it is still
// live, and it can only carry a file that is already on disk — nor does it ever
// say where the drop landed, so there is no fetching on demand the way a drop
// onto a local pane can. Split in three so the gesture is never spent waiting:
// the renderer asks whether a copy is ready, drags it if so, and otherwise
// stages in the background while the pointer stays free.
ipcMain.handle('sftp:dragReady', (_e, serverId: string, targets: DragTarget[]) =>
  stagedPaths(serverId, targets)
)

ipcMain.handle('sftp:stageDrag', (e, server: ServerConfig, targets: DragTarget[], stageId: string) =>
  stageForDrag(server, targets, progressSender(e, stageId))
)

/** Which folder was under the pointer when a drag was let go outside the window. */
ipcMain.handle('drop:folderAt', (_e, x: number, y: number) => resolveDropFolder(x, y))

ipcMain.handle('sftp:startDrag', (e, paths: string[]) => {
  if (paths.length === 0) return
  // A local pane hands over forward-slashed paths; the shell wants native ones
  const localPaths = paths.map(p => path.normalize(p))
  const icon = nativeImage.createFromPath(path.join(app.getAppPath(), 'assets', 'file-icon.png'))
  if (icon.isEmpty()) throw new Error('Drag icon is missing (assets/file-icon.png)')
  const missing = localPaths.find(p => !fs.existsSync(p))
  if (missing) throw new Error(`${path.basename(missing)} is no longer there to drag`)
  // `files` is what carries a multi-file drag; `file` is the required single
  // form and is ignored when both are given.
  e.sender.startDrag({ file: localPaths[0], files: localPaths, icon })
})

// --- IPC: Upload dropped OS files/dirs to remote (with progress, recursive) ---
ipcMain.handle('sftp:uploadWithProgress', async (e, server: ServerConfig, localPath: string, remotePath: string, uploadId: string) => {
  const stat = fs.statSync(localPath)
  const totalBytes = stat.isDirectory()
    ? collectFiles(localPath).reduce((sum, f) => sum + fs.statSync(f).size, 0)
    : stat.size

  let transferred = 0
  let lastPct = -1
  let lastFile = ''
  let lastSentAt = 0
  const onProgress = (bytes: number, localFile: string) => {
    transferred += bytes
    const pct = totalBytes > 0 ? Math.min(100, Math.round((transferred / totalBytes) * 100)) : 100
    // Named relative to what was dropped, so the renderer shows admin/models.py
    // rather than the whole path from the drive root. A single file is its own
    // row already and reports no name.
    const file = localFile === localPath ? '' : toPosix(path.relative(localPath, localFile))

    if (e.sender.isDestroyed()) return
    // The percentage only moves in whole steps, and a tree can hold thousands
    // of small files that each want to announce themselves — so a name change
    // pushes an update only once the previous one has had a moment on screen.
    if (pct === lastPct && (file === lastFile || Date.now() - lastSentAt < 120)) return
    lastPct = pct
    lastFile = file
    lastSentAt = Date.now()
    e.sender.send('sftp:uploadProgress', uploadId, pct, transferred, totalBytes, file)
  }

  await withSftp(server, async sftp => {
    if (stat.isDirectory()) {
      await uploadDirRecursive(sftp, localPath, remotePath, onProgress)
    } else {
      await uploadFileStream(sftp, localPath, remotePath, onProgress)
    }
  })
})

// --- Helpers for recursive directory upload ---

/** Windows separators in a name that is only ever shown, never opened. */
function toPosix(p: string): string {
  return p.split(path.sep).join('/')
}

// Walks the same way uploadDirRecursive does — including what it leaves out,
// so the byte total it feeds the progress bar is one the upload can reach.
function collectFiles(dir: string): string[] {
  const result: string[] = []
  for (const entry of fs.readdirSync(dir)) {
    const full = path.join(dir, entry)
    if (fs.statSync(full).isDirectory()) {
      if (NEVER_TRANSFERRED_DIRS.has(entry)) continue
      result.push(...collectFiles(full))
    } else {
      result.push(full)
    }
  }
  return result
}

function uploadFileStream(
  sftp: SFTPWrapper,
  localPath: string,
  remotePath: string,
  onProgress: (bytes: number, localFile: string) => void
): Promise<void> {
  return new Promise((resolve, reject) => {
    const readStream = fs.createReadStream(localPath)
    const writeStream = sftp.createWriteStream(remotePath)
    let settled = false

    const fail = (err: Error) => {
      if (settled) return
      settled = true
      readStream.destroy()
      writeStream.destroy()
      reject(err)
    }

    readStream.on('error', fail)
    writeStream.on('error', fail)
    readStream.on('data', (chunk: string | Buffer) => onProgress(chunk.length, localPath))
    writeStream.on('close', () => {
      if (settled) return
      settled = true
      resolve()
    })

    readStream.pipe(writeStream)
  })
}

/** mkdir that tolerates an existing directory but not other failures. */
async function uploadDirRecursive(
  sftp: SFTPWrapper,
  localDir: string,
  remoteDir: string,
  onProgress: (bytes: number, localFile: string) => void
): Promise<void> {
  await ensureRemoteDir(sftp, remoteDir)

  for (const entry of fs.readdirSync(localDir)) {
    const localFull = path.join(localDir, entry)
    const remoteFull = remoteDir + '/' + entry

    if (fs.statSync(localFull).isDirectory()) {
      // Checked at every level, so a __pycache__ nested deep inside the tree
      // is left behind exactly like one sitting at the top
      if (NEVER_TRANSFERRED_DIRS.has(entry)) continue
      await uploadDirRecursive(sftp, localFull, remoteFull, onProgress)
    } else {
      await uploadFileStream(sftp, localFull, remoteFull, onProgress)
    }
  }
}
