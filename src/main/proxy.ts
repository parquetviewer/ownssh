import net from 'net'

// Every SSH connection goes out through a local SOCKS5 proxy when one is
// listening, and directly otherwise. "Listening" is decided per connection by
// simply trying the port, so starting or stopping the proxy takes effect on
// the next connect without a restart.
//
// Only a closed port means "no proxy". Once something accepted the connection,
// a failure there is reported as is rather than quietly retried directly — a
// user who runs a proxy usually does so because the direct route is not one
// they want taken.

export const PROXY_HOST = '127.0.0.1'
export const PROXY_PORT = 2080
export const PROXY_LABEL = `${PROXY_HOST}:${PROXY_PORT}`

const PROBE_TIMEOUT_MS = 1000
const HANDSHAKE_TIMEOUT_MS = 15000

export interface Route {
  /** Tunnelled socket to hand to ssh2, or undefined to connect directly. */
  sock?: net.Socket
  /** The proxy in use, or null for a direct connection. */
  proxy: string | null
}

const SOCKS_ERRORS: Record<number, string> = {
  1: 'general failure',
  2: 'connection not allowed by ruleset',
  3: 'network unreachable',
  4: 'host unreachable',
  5: 'connection refused',
  6: 'TTL expired',
  7: 'command not supported',
  8: 'address type not supported',
}

function isLoopback(host: string): boolean {
  const h = host.trim().toLowerCase()
  return h === 'localhost' || h === '::1' || h === '[::1]' || /^127\./.test(h)
}

/** Opens a TCP connection to the proxy, or resolves null when nothing listens there. */
function reachProxy(): Promise<net.Socket | null> {
  return new Promise(resolve => {
    const sock = net.connect({ host: PROXY_HOST, port: PROXY_PORT })
    const timer = setTimeout(() => done(null), PROBE_TIMEOUT_MS)
    function done(result: net.Socket | null) {
      clearTimeout(timer)
      sock.removeListener('connect', onConnect)
      sock.removeListener('error', onError)
      if (!result) sock.destroy()
      resolve(result)
    }
    function onConnect() { done(sock) }
    function onError() { done(null) }
    sock.once('connect', onConnect)
    sock.once('error', onError)
  })
}

function encodeAddress(host: string): Buffer {
  const bare = host.replace(/^\[|\]$/g, '')
  const kind = net.isIP(bare)
  if (kind === 4) return Buffer.from([0x01, ...bare.split('.').map(Number)])
  // IPv4-mapped forms (::ffff:1.2.3.4) fall through and go as a name.
  if (kind === 6 && !bare.includes('.')) return Buffer.concat([Buffer.from([0x04]), expandIPv6(bare)])
  // A name is sent as is so the proxy resolves it — no DNS lookup leaks out
  // of this machine.
  const name = Buffer.from(bare, 'utf8')
  if (name.length > 255) throw new Error(`Host name too long for SOCKS5: ${host}`)
  return Buffer.concat([Buffer.from([0x03, name.length]), name])
}

function expandIPv6(address: string): Buffer {
  const [head, tail = ''] = address.split('::')
  const left = head ? head.split(':') : []
  const right = tail ? tail.split(':') : []
  const fill = address.includes('::') ? 8 - left.length - right.length : 0
  const groups = [...left, ...Array(fill).fill('0'), ...right]
  const out = Buffer.alloc(16)
  groups.forEach((g, i) => out.writeUInt16BE(parseInt(g, 16) || 0, i * 2))
  return out
}

/** Length of a SOCKS5 CONNECT reply, or 0 while it is still incomplete. */
function replyLength(buf: Buffer): number {
  if (buf.length < 5) return 0
  const atyp = buf[3]
  const addr = atyp === 0x01 ? 4 : atyp === 0x04 ? 16 : atyp === 0x03 ? 1 + buf[4] : -1
  if (addr < 0) return -1
  const total = 4 + addr + 2
  return buf.length >= total ? total : 0
}

function socksConnect(sock: net.Socket, host: string, port: number): Promise<void> {
  return new Promise((resolve, reject) => {
    let stage: 'greeting' | 'connect' = 'greeting'
    let buf = Buffer.alloc(0)

    const timer = setTimeout(() => fail(new Error('timed out')), HANDSHAKE_TIMEOUT_MS)

    function cleanup() {
      clearTimeout(timer)
      sock.removeListener('data', onData)
      sock.removeListener('error', fail)
      sock.removeListener('close', onClose)
    }
    function fail(err: Error) {
      cleanup()
      sock.destroy()
      reject(err)
    }
    function onClose() { fail(new Error('proxy closed the connection')) }

    function onData(chunk: Buffer) {
      buf = Buffer.concat([buf, chunk])

      if (stage === 'greeting') {
        if (buf.length < 2) return
        if (buf[0] !== 0x05 || buf[1] !== 0x00) {
          return fail(new Error('not a SOCKS5 proxy, or it requires a password'))
        }
        buf = buf.subarray(2)
        stage = 'connect'
        let address: Buffer
        try {
          address = encodeAddress(host)
        } catch (err) {
          return fail(err as Error)
        }
        const portBytes = Buffer.alloc(2)
        portBytes.writeUInt16BE(port)
        sock.write(Buffer.concat([Buffer.from([0x05, 0x01, 0x00]), address, portBytes]))
      }

      if (stage === 'connect') {
        if (buf.length < 2) return
        if (buf[0] !== 0x05) return fail(new Error('malformed SOCKS5 reply'))
        if (buf[1] !== 0x00) {
          return fail(new Error(SOCKS_ERRORS[buf[1]] ?? `error code ${buf[1]}`))
        }
        const len = replyLength(buf)
        if (len < 0) return fail(new Error('malformed SOCKS5 reply'))
        if (len === 0) return
        cleanup()
        // The SSH server speaks first, so its banner may already be here.
        const rest = buf.subarray(len)
        sock.pause()
        if (rest.length) sock.unshift(rest)
        resolve()
      }
    }

    sock.on('data', onData)
    sock.once('error', fail)
    sock.once('close', onClose)
    // No authentication offered: a local proxy does not ask for any.
    sock.write(Buffer.from([0x05, 0x01, 0x00]))
  })
}

/** Decides how to reach host:port and, for the proxy, opens the tunnel. */
export async function openRoute(host: string, port: number): Promise<Route> {
  if (isLoopback(host)) return { proxy: null }

  const sock = await reachProxy()
  if (!sock) return { proxy: null }

  try {
    await socksConnect(sock, host, port)
  } catch (err) {
    const reason = err instanceof Error ? err.message : String(err)
    throw new Error(`Proxy ${PROXY_LABEL}: ${reason} (${host}:${port})`)
  }
  return { sock, proxy: PROXY_LABEL }
}
