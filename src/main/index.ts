import { app, BrowserWindow, ipcMain, dialog, shell, nativeImage } from 'electron'
import path from 'path'
import fs from 'fs'
import { createHash } from 'crypto'
import { SFTPWrapper } from 'ssh2'
import { ServerConfig, TerminalSize, NEVER_UPLOADED_DIRS } from '../shared/types'
import { getServers, saveServer, deleteServer } from './store'
import { initVault, getIdentity, exportRootKey, adoptRootKey, getSyncState, updateSyncState } from './vault'
import { encodePairing, decodePairing } from './pairing'
import { syncNow, isSyncConfigured } from './sync'
import {
  connectSSH, connectSSHWithPassword, disconnectSSH, disconnectAllSessions, forgetSession, writeSSH, resizeSSH,
  sftpList, sftpStat, sftpStatAttrs, sftpDownload, sftpUpload, sftpMkdir, sftpDelete, sftpRename,
  sftpGetHomeDir,
} from './ssh-manager'
import { withSftp, closeAllConnections } from './ssh-pool'
import { setPromptWindow, resolveHostKeyRequest, listKnownHosts, forgetHost } from './known-hosts'
import { openRemoteFile, uploadFileAtomic, stopWatching, cleanupAllWatchers, getTempDir } from './file-watcher'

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
  try { fs.rmSync(path.join(getTempDir(), 'drag'), { recursive: true, force: true }) } catch { /* in use — leave it */ }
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

// --- IPC: SFTP ---
ipcMain.handle('sftp:homeDir', (_e, server: ServerConfig) => sftpGetHomeDir(server))
ipcMain.handle('sftp:stat', (_e, server: ServerConfig, remotePath: string) => sftpStat(server, remotePath))
ipcMain.handle('sftp:list', (_e, server: ServerConfig, remotePath: string) =>
  sftpList(server, remotePath)
)
ipcMain.handle('sftp:download', async (_e, server: ServerConfig, remotePaths: string[]) => {
  if (remotePaths.length === 0) return { saved: 0, skipped: 0 }

  // A single file gets Save as, so it can be renamed on the way out. Several
  // ask once for a folder — a dialog per file is what this used to do, and it
  // made downloading a selection a chore.
  if (remotePaths.length === 1) {
    const { filePath } = await dialog.showSaveDialog(requireWindow(), {
      defaultPath: path.basename(remotePaths[0]),
    })
    if (!filePath) return { saved: 0, skipped: 0 }
    await sftpDownload(server, remotePaths[0], filePath)
    return { saved: 1, skipped: 0 }
  }

  const { filePaths } = await dialog.showOpenDialog(requireWindow(), {
    title: `Save ${remotePaths.length} files to…`,
    buttonLabel: 'Save here',
    properties: ['openDirectory', 'createDirectory'],
  })
  const dir = filePaths[0]
  if (!dir) return { saved: 0, skipped: 0 }

  const targets = remotePaths.map(r => ({ remote: r, local: path.join(dir, path.basename(r)) }))

  // Save as warns about overwriting on its own; picking a folder does not, so
  // ask once here rather than quietly writing over what is already down there.
  const clashes = targets.filter(t => fs.existsSync(t.local))
  let replace = true
  if (clashes.length > 0) {
    const shown = clashes.slice(0, 6).map(t => path.basename(t.local))
    const { response } = await dialog.showMessageBox(requireWindow(), {
      type: 'question',
      buttons: ['Replace', 'Skip those', 'Cancel'],
      defaultId: 0,
      cancelId: 2,
      message: `${clashes.length} of ${targets.length} files are already in that folder`,
      detail: shown.join('\n') + (clashes.length > shown.length ? `\n…and ${clashes.length - shown.length} more` : ''),
    })
    if (response === 2) return { saved: 0, skipped: 0 }
    replace = response === 0
  }

  let saved = 0
  let skipped = 0
  for (const t of targets) {
    if (!replace && fs.existsSync(t.local)) { skipped += 1; continue }
    await sftpDownload(server, t.remote, t.local)
    saved += 1
  }
  return { saved, skipped }
})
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
ipcMain.handle('file:open', async (_e, server: ServerConfig, remotePath: string) => {
  const { localPath } = await openRemoteFile(server, remotePath, requireWindow())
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

// --- IPC: Drag from SFTP to OS ---
// Split in two on purpose. The OS can only pick up a drag while the mouse
// gesture that started it is still live, and it can only drag a file that is
// already on disk. Downloading inside the drag handler, the way this used to
// work, spends that whole window on the transfer: by the time startDrag() ran
// the button was long released and nothing was ever dragged. So the renderer
// fetches the copy first and starts the drag as its own immediate call.
ipcMain.handle('sftp:prepareDrag', async (_e, server: ServerConfig, remotePaths: string[]) => {
  // One at a time: the whole selection travels over the same connection, and
  // firing every download at once would only make them queue somewhere deeper.
  const localPaths: string[] = []
  for (const remotePath of remotePaths) localPaths.push(await prepareDragCopy(server, remotePath))
  return localPaths
})

async function prepareDragCopy(server: ServerConfig, remotePath: string): Promise<string> {
  const filename = path.basename(remotePath)
  // Keyed by the full remote path — one host can hold same-named files in
  // different directories, and the drop must not hand over the wrong one.
  const key = createHash('sha1').update(`${server.id}:${remotePath}`).digest('hex').slice(0, 12)
  const dir = path.join(getTempDir(), 'drag', key)
  fs.mkdirSync(dir, { recursive: true })
  const localPath = path.join(dir, filename)

  const remote = await sftpStatAttrs(server, remotePath)
  if (!remote) throw new Error(`Cannot read ${remotePath}`)

  // The copy left by an earlier drag is reused while it still matches the
  // remote file, which is what makes a second drag of the same file start
  // instantly. Downloads carry the remote mtime over so this can be compared;
  // servers that report no mtime just get re-downloaded.
  const local = fs.existsSync(localPath) ? fs.statSync(localPath) : null
  const fresh = local !== null && remote.mtime > 0
    && local.size === remote.size
    && Math.abs(local.mtimeMs / 1000 - remote.mtime) < 2

  if (!fresh) {
    await sftpDownload(server, remotePath, localPath)
    if (remote.mtime > 0) fs.utimesSync(localPath, remote.mtime, remote.mtime)
  }
  return localPath
}

ipcMain.handle('sftp:startDrag', (e, localPaths: string[]) => {
  if (localPaths.length === 0) return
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
    const pct = totalBytes > 0 ? Math.round((transferred / totalBytes) * 100) : 100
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
      if (NEVER_UPLOADED_DIRS.has(entry)) continue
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
function ensureRemoteDir(sftp: SFTPWrapper, remotePath: string): Promise<void> {
  return new Promise((resolve, reject) => {
    sftp.mkdir(remotePath, err => {
      if (!err) return resolve()
      sftp.stat(remotePath, (statErr, stats) => {
        if (!statErr && stats.isDirectory()) return resolve()
        reject(err)
      })
    })
  })
}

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
      if (NEVER_UPLOADED_DIRS.has(entry)) continue
      await uploadDirRecursive(sftp, localFull, remoteFull, onProgress)
    } else {
      await uploadFileStream(sftp, localFull, remoteFull, onProgress)
    }
  }
}
