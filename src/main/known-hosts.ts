import { app, BrowserWindow } from 'electron'
import crypto from 'crypto'
import fs from 'fs'
import path from 'path'
import { HostVerifier } from 'ssh2'
import { ServerConfig, HostKeyRequest } from '../shared/types'

// Trust-on-first-use host key store, modelled on OpenSSH known_hosts.
// The user is asked once per host; a changed key blocks the connection until
// they explicitly accept the new one.

interface KnownHost {
  fingerprint: string
  addedAt: number
}

const PROMPT_TIMEOUT_MS = 120_000

let promptWindow: BrowserWindow | null = null
let cache: Record<string, KnownHost> | null = null

const pending = new Map<string, (trust: boolean) => void>()
const inflight = new Map<string, Promise<boolean>>()

export function setPromptWindow(win: BrowserWindow | null): void {
  promptWindow = win
}

export function fingerprintOf(key: Buffer): string {
  // Same format OpenSSH prints: SHA256:<base64 without padding>
  return 'SHA256:' + crypto.createHash('sha256').update(key).digest('base64').replace(/=+$/, '')
}

function storePath(): string {
  return path.join(app.getPath('userData'), 'known_hosts.json')
}

function load(): Record<string, KnownHost> {
  if (cache) return cache
  try {
    cache = JSON.parse(fs.readFileSync(storePath(), 'utf8')) as Record<string, KnownHost>
  } catch {
    cache = {}
  }
  return cache
}

function persist(hosts: Record<string, KnownHost>): void {
  cache = hosts
  const file = storePath()
  const tmp = file + '.tmp'
  fs.writeFileSync(tmp, JSON.stringify(hosts, null, 2))
  fs.renameSync(tmp, file)
}

function hostId(host: string, port: number): string {
  return `${host}:${port}`
}

function trustHost(id: string, fingerprint: string): void {
  const hosts = { ...load() }
  hosts[id] = { fingerprint, addedAt: Date.now() }
  persist(hosts)
}

export function forgetHost(host: string, port: number): void {
  const hosts = { ...load() }
  delete hosts[hostId(host, port)]
  persist(hosts)
}

export function listKnownHosts(): Array<{ id: string } & KnownHost> {
  return Object.entries(load()).map(([id, h]) => ({ id, ...h }))
}

/** Called from the renderer once the user answers the modal. */
export function resolveHostKeyRequest(promptId: string, trust: boolean): void {
  const resolve = pending.get(promptId)
  if (!resolve) return
  pending.delete(promptId)
  resolve(trust)
}

function ask(request: Omit<HostKeyRequest, 'promptId'>): Promise<boolean> {
  const win = promptWindow
  // No window to ask through — fail closed rather than trusting silently.
  if (!win || win.isDestroyed()) return Promise.resolve(false)

  const promptId = crypto.randomUUID()
  return new Promise<boolean>(resolve => {
    let done = false
    const finish = (trust: boolean) => {
      if (done) return
      done = true
      clearTimeout(timer)
      pending.delete(promptId)
      resolve(trust)
    }
    const timer = setTimeout(() => finish(false), PROMPT_TIMEOUT_MS)
    pending.set(promptId, finish)
    win.webContents.send('ssh:hostKeyPrompt', { promptId, ...request } satisfies HostKeyRequest)
  })
}

export function makeHostVerifier(server: ServerConfig): HostVerifier {
  return (key, verify) => {
    let fingerprint: string
    try {
      fingerprint = fingerprintOf(key)
    } catch {
      verify(false)
      return
    }

    const id = hostId(server.host, server.port)
    const known = load()[id]
    if (known && known.fingerprint === fingerprint) {
      verify(true)
      return
    }

    // Several connections to the same host can race (terminal + SFTP); ask once.
    const dedupeKey = `${id}|${fingerprint}`
    let answer = inflight.get(dedupeKey)
    if (!answer) {
      answer = ask({
        host: server.host,
        port: server.port,
        fingerprint,
        changed: !!known,
        knownFingerprint: known?.fingerprint,
      })
        .then(trust => {
          if (trust) trustHost(id, fingerprint)
          return trust
        })
        .finally(() => inflight.delete(dedupeKey))
      inflight.set(dedupeKey, answer)
    }

    answer.then(verify, () => verify(false))
  }
}
