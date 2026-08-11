import { app, BrowserWindow, ipcMain, dialog, shell } from 'electron'
import path from 'path'
import fs from 'fs'
import { ServerConfig } from '../shared/types'
import { getServers, saveServer, deleteServer } from './store'
import {
  connectSSH, connectSSHWithPassword, disconnectSSH, writeSSH, resizeSSH,
  sftpList, sftpStat, sftpDownload, sftpUpload, sftpMkdir, sftpDelete, sftpRename,
  sftpGetHomeDir,
} from './ssh-manager'
import { openRemoteFile, uploadFileAtomic, stopWatching, cleanupAllWatchers, getTempDir } from './file-watcher'

let isDev = process.env.NODE_ENV === 'development'

let win: BrowserWindow

function createWindow() {
  win = new BrowserWindow({
    width: 1280,
    height: 800,
    minWidth: 900,
    minHeight: 600,
    titleBarStyle: process.platform === 'darwin' ? 'hiddenInset' : 'default',
    backgroundColor: '#1a1b26',
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
    },
  })

  if (isDev) {
    win.loadURL('http://localhost:5173')
  } else {
    win.loadFile(path.join(app.getAppPath(), 'dist/renderer/index.html'))
  }
}

app.whenReady().then(() => {
  isDev = process.env.NODE_ENV === 'development' || !app.isPackaged
  createWindow()
  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow()
  })
})

app.on('window-all-closed', () => {
  cleanupAllWatchers()
  if (process.platform !== 'darwin') app.quit()
})

// --- IPC: Servers ---
ipcMain.handle('servers:list', () => getServers())
ipcMain.handle('servers:save', (_e, server: ServerConfig) => saveServer(server))
ipcMain.handle('servers:delete', (_e, id: string) => deleteServer(id))

// --- IPC: SSH Terminal ---
ipcMain.handle('ssh:connect', (_e, server: ServerConfig, sessionId: string) =>
  connectSSH(server, sessionId, win)
)
ipcMain.handle('ssh:connectWithPassword', (_e, server: ServerConfig, password: string, sessionId: string) =>
  connectSSHWithPassword(server, password, sessionId, win)
)
ipcMain.handle('ssh:disconnect', (_e, sessionId: string) => disconnectSSH(sessionId))
ipcMain.on('ssh:input', (_e, sessionId: string, data: string) => writeSSH(sessionId, data))
ipcMain.on('ssh:resize', (_e, sessionId: string, cols: number, rows: number) =>
  resizeSSH(sessionId, cols, rows)
)

// --- IPC: SFTP ---
ipcMain.handle('sftp:homeDir', (_e, server: ServerConfig) => sftpGetHomeDir(server))
ipcMain.handle('sftp:stat', (_e, server: ServerConfig, remotePath: string) => sftpStat(server, remotePath))
ipcMain.handle('sftp:list', (_e, server: ServerConfig, remotePath: string) =>
  sftpList(server, remotePath)
)
ipcMain.handle('sftp:download', async (_e, server: ServerConfig, remotePath: string) => {
  const { filePath } = await dialog.showSaveDialog(win, {
    defaultPath: path.basename(remotePath),
  })
  if (filePath) await sftpDownload(server, remotePath, filePath)
})
ipcMain.handle('sftp:upload', async (_e, server: ServerConfig, remotePath: string) => {
  const { filePaths } = await dialog.showOpenDialog(win, { properties: ['openFile'] })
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
  const { localPath } = await openRemoteFile(server, remotePath, win)
  await shell.openPath(localPath)
  return { localPath }
})

ipcMain.handle('file:uploadAtomic', async (_e, server: ServerConfig, localPath: string, remotePath: string) => {
  await uploadFileAtomic(server, localPath, remotePath)
})

ipcMain.handle('file:stopWatch', (_e, localPath: string) => {
  stopWatching(localPath)
})

// --- IPC: Drag from SFTP to OS ---
ipcMain.handle('sftp:startDrag', async (_e, server: ServerConfig, remotePath: string) => {
  const filename = path.basename(remotePath)
  const dir = path.join(getTempDir(), server.host.replace(/[^a-z0-9]/gi, '_'))
  fs.mkdirSync(dir, { recursive: true })
  const localPath = path.join(dir, filename)
  await sftpDownload(server, remotePath, localPath)
  win.webContents.startDrag({ file: localPath, icon: path.join(__dirname, '../../assets/file-icon.png') })
})

// --- IPC: Upload dropped OS files/dirs to remote (with progress, recursive) ---
ipcMain.handle('sftp:uploadWithProgress', async (e, server: ServerConfig, localPath: string, remotePath: string, uploadId: string) => {
  const stat = fs.statSync(localPath)

  if (stat.isDirectory()) {
    // Recursive directory upload — collect all files first to show total progress
    const allFiles = collectFiles(localPath)
    const totalBytes = allFiles.reduce((s, f) => s + fs.statSync(f).size, 0)
    let transferred = 0

    const sendProgress = (bytes: number) => {
      transferred += bytes
      const pct = totalBytes > 0 ? Math.round((transferred / totalBytes) * 100) : 100
      e.sender.send('sftp:uploadProgress', uploadId, pct, transferred, totalBytes)
    }

    const client = await openSftpClient(server)
    try {
      await uploadDirRecursive(client.sftp, localPath, remotePath, sendProgress)
    } finally {
      client.end()
    }
    return
  }

  // Single file upload with progress
  return new Promise<void>((resolve, reject) => {
    const { Client } = require('ssh2') as typeof import('ssh2')
    const client = new Client()

    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }

        const totalBytes = stat.size
        let transferred = 0
        let lastPct = -1

        const readStream = fs.createReadStream(localPath)
        readStream.on('data', (chunk: Buffer) => {
          transferred += chunk.length
          const pct = totalBytes > 0 ? Math.round((transferred / totalBytes) * 100) : 100
          if (pct !== lastPct) {
            lastPct = pct
            e.sender.send('sftp:uploadProgress', uploadId, pct, transferred, totalBytes)
          }
        })

        const writeStream = sftp.createWriteStream(remotePath)
        writeStream.on('close', () => { client.end(); resolve() })
        writeStream.on('error', (err2: Error) => { client.end(); reject(err2) })
        readStream.pipe(writeStream)
      })
    })
    client.on('error', reject)
    client.connect(buildSftpConnectConfig(server))
  })
})

// --- Helpers for recursive directory upload ---

function collectFiles(dir: string): string[] {
  const result: string[] = []
  for (const entry of fs.readdirSync(dir)) {
    const full = path.join(dir, entry)
    if (fs.statSync(full).isDirectory()) {
      result.push(...collectFiles(full))
    } else {
      result.push(full)
    }
  }
  return result
}

type SftpWrapper = { sftp: import('ssh2').SFTPWrapper; end: () => void }

function openSftpClient(server: ServerConfig): Promise<SftpWrapper> {
  return new Promise((resolve, reject) => {
    const { Client } = require('ssh2') as typeof import('ssh2')
    const client = new Client()
    client.on('ready', () => {
      client.sftp((err, sftp) => {
        if (err) { client.end(); return reject(err) }
        resolve({ sftp, end: () => client.end() })
      })
    })
    client.on('error', reject)
    client.connect(buildSftpConnectConfig(server))
  })
}

function sftpMkdirSafe(sftp: import('ssh2').SFTPWrapper, remotePath: string): Promise<void> {
  return new Promise(resolve => {
    sftp.mkdir(remotePath, err => resolve()) // ignore "already exists" errors
  })
}

async function uploadDirRecursive(
  sftp: import('ssh2').SFTPWrapper,
  localDir: string,
  remoteDir: string,
  onProgress: (bytes: number) => void
): Promise<void> {
  await sftpMkdirSafe(sftp, remoteDir)

  for (const entry of fs.readdirSync(localDir)) {
    const localFull = path.join(localDir, entry)
    const remoteFull = remoteDir + '/' + entry
    const entryStat = fs.statSync(localFull)

    if (entryStat.isDirectory()) {
      await uploadDirRecursive(sftp, localFull, remoteFull, onProgress)
    } else {
      await new Promise<void>((resolve, reject) => {
        const readStream = fs.createReadStream(localFull)
        readStream.on('data', (chunk: Buffer) => onProgress(chunk.length))
        const writeStream = sftp.createWriteStream(remoteFull)
        writeStream.on('close', resolve)
        writeStream.on('error', reject)
        readStream.pipe(writeStream)
      })
    }
  }
}

function buildSftpConnectConfig(server: ServerConfig): Parameters<import('ssh2').Client['connect']>[0] {
  const cfg: Parameters<import('ssh2').Client['connect']>[0] = {
    host: server.host, port: server.port, username: server.username,
  }
  if (server.authType === 'password' && server.password) cfg.password = server.password
  else if (server.authType === 'key' && server.privateKeyPath) cfg.privateKey = fs.readFileSync(server.privateKeyPath)
  return cfg
}
