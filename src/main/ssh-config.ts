import fs from 'fs'
import os from 'os'
import path from 'path'
import { Socket } from 'net'
import { Client, ConnectConfig } from 'ssh2'
import { ServerConfig } from '../shared/types'
import { makeHostVerifier } from './known-hosts'
import { openRoute } from './proxy'

// Single source of truth for how a ServerConfig turns into an ssh2 connection.
// Everything that opens a connection goes through here — do not hand-roll
// another ConnectConfig somewhere else.

export function expandHome(p: string): string {
  if (p === '~') return os.homedir()
  if (p.startsWith('~/') || p.startsWith('~\\')) return path.join(os.homedir(), p.slice(2))
  return p
}

export function buildConnectConfig(server: ServerConfig): ConnectConfig {
  const cfg: ConnectConfig = {
    host: server.host,
    port: server.port,
    username: server.username,
    readyTimeout: 15000,
    keepaliveInterval: 20000,
    keepaliveCountMax: 3,
    hostVerifier: makeHostVerifier(server),
  }

  if (server.authType === 'password' && server.password) {
    cfg.password = server.password
    // Some servers only offer keyboard-interactive for password logins.
    cfg.tryKeyboard = true
  } else if (server.authType === 'key' && server.privateKeyPath) {
    cfg.privateKey = fs.readFileSync(expandHome(server.privateKeyPath))
    if (server.passphrase) cfg.passphrase = server.passphrase
  }

  return cfg
}

export function isAuthError(message: string): boolean {
  const lower = message.toLowerCase()
  if (isHostKeyError(message)) return false
  return ['authentication', 'auth failed', 'permission denied', 'publickey', 'keyboard-interactive']
    .some(p => lower.includes(p))
}

export function isHostKeyError(message: string): boolean {
  return /host (key )?verification|hostkey|host key/i.test(message)
}

export interface Connection {
  client: Client
  /** Proxy the connection went through, or null when it went directly. */
  proxy: string | null
}

/**
 * Connects a fresh client, through the local proxy when one is running.
 * Rejects if the proxy, the handshake or auth fails.
 */
export async function connect(server: ServerConfig): Promise<Connection> {
  const route = await openRoute(server.host, server.port)
  console.log(`[ssh] ${server.username}@${server.host}:${server.port} — ${route.proxy ? `via proxy ${route.proxy}` : 'direct'}`)
  try {
    const client = await handshake(server, route.sock)
    return { client, proxy: route.proxy }
  } catch (err) {
    if (route.proxy && err instanceof Error) err.message += ` (via proxy ${route.proxy})`
    throw err
  }
}

function handshake(server: ServerConfig, sock?: Socket): Promise<Client> {
  return new Promise((resolve, reject) => {
    let client: Client
    try {
      client = new Client()
    } catch (err) {
      sock?.destroy()
      reject(err)
      return
    }

    let settled = false

    if (server.authType === 'password' && server.password) {
      client.on('keyboard-interactive', (_name, _instructions, _lang, prompts, finish) => {
        finish(prompts.map(() => server.password ?? ''))
      })
    }

    client.on('ready', () => {
      if (settled) return
      settled = true
      resolve(client)
    })

    // Stays attached for the lifetime of the client: an ssh2 Client with no
    // 'error' listener throws an uncaught exception in the main process.
    client.on('error', err => {
      if (settled) return
      settled = true
      client.end()
      reject(err)
    })

    try {
      client.connect({ ...buildConnectConfig(server), sock })
    } catch (err) {
      sock?.destroy()
      if (!settled) {
        settled = true
        reject(err)
      }
    }
  })
}
