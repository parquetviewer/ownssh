import { useEffect, useRef, useState } from 'react'
import { Terminal as XTerm } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { WebLinksAddon } from '@xterm/addon-web-links'
import '@xterm/xterm/css/xterm.css'
import { ServerConfig, TerminalSize } from '../../shared/types'

interface Props {
  server: ServerConfig
  sessionId: string
}

type Status = 'connecting' | 'connected' | 'disconnected' | 'error' | 'auth-error'

// Paste through xterm instead of writing the clipboard straight to the session.
// xterm turns the line breaks into CR and, when the remote shell asked for
// bracketed paste, wraps the text in \e[200~ … \e[201~ — that wrapper is what
// makes the shell drop a multi-line block onto the prompt as one block to run
// with Enter. Sent raw, every line runs the moment it arrives, so the first
// `sudo` of a copied install snippet reads the next line as its password and
// the rest of the block is lost. The text still reaches the session through
// the terminal's onData handler.
function pasteFromClipboard(term: XTerm | null) {
  if (!term) return
  navigator.clipboard.readText()
    .then(text => { if (text) term.paste(text) })
    .catch(() => { /* clipboard unreadable — nothing to paste */ })
}

export default function Terminal({ server, sessionId }: Props) {
  const containerRef = useRef<HTMLDivElement>(null)
  const termRef = useRef<XTerm | null>(null)
  const fitRef = useRef<FitAddon | null>(null)
  const [status, setStatus] = useState<Status>('connecting')
  const [errorMsg, setErrorMsg] = useState('')
  const [passwordInput, setPasswordInput] = useState('')
  const [retrying, setRetrying] = useState(false)
  const [size, setSize] = useState<TerminalSize | null>(null)
  // Proxy the connection went through; null = direct, undefined = not known yet.
  const [proxy, setProxy] = useState<string | null | undefined>(undefined)

  useEffect(() => {
    const term = new XTerm({
      theme: {
        background: '#0d0d12',
        foreground: '#c8d3f5',
        cursor: '#7aa2f7',
        cursorAccent: '#0d0d12',
        selectionBackground: 'rgba(122,162,247,0.28)',
        black: '#15161e', red: '#f7768e', green: '#9ece6a', yellow: '#e0af68',
        blue: '#7aa2f7', magenta: '#bb9af7', cyan: '#7dcfff', white: '#a9b1d6',
        brightBlack: '#414868', brightRed: '#f7768e', brightGreen: '#9ece6a',
        brightYellow: '#e0af68', brightBlue: '#7aa2f7', brightMagenta: '#bb9af7',
        brightCyan: '#7dcfff', brightWhite: '#c0caf5',
      },
      fontFamily: '"Cascadia Code", "JetBrains Mono", "Fira Code", "SF Mono", Menlo, Consolas, monospace',
      fontSize: 13,
      fontWeight: 400,
      fontWeightBold: 600,
      lineHeight: 1.35,
      letterSpacing: 0,
      cursorBlink: true,
      cursorStyle: 'bar',
      cursorWidth: 2,
      scrollback: 5000,
      allowTransparency: false,
    })

    const fit = new FitAddon()
    term.loadAddon(fit)
    term.loadAddon(new WebLinksAddon())
    termRef.current = term
    fitRef.current = fit

    if (containerRef.current) term.open(containerRef.current)

    let disposed = false
    let lastSent = ''

    // Measures the container and applies the size to xterm. Returns null while
    // there is nothing usable to measure yet — right after open() the font
    // metrics are not ready, and a pty left at the default 80x24 makes
    // full-screen programs (btop, htop, vim) draw into a corner.
    // `push` sends the size to the remote pty, and only when it really changed:
    // a redundant window-change raises SIGWINCH and the shell redraws its
    // prompt, which shows up as a duplicated prompt line after login.
    const syncSize = (push = true): TerminalSize | null => {
      if (disposed) return null
      const dims = fit.proposeDimensions()
      if (!dims || !Number.isFinite(dims.cols) || !Number.isFinite(dims.rows)) return null
      if (dims.cols < 2 || dims.rows < 2) return null
      fit.fit()
      const size = { cols: dims.cols, rows: dims.rows }
      setSize(size)
      const key = `${size.cols}x${size.rows}`
      if (push && key !== lastSent) {
        lastSent = key
        window.api.sshResize(sessionId, size.cols, size.rows)
      }
      return size
    }

    const raf = requestAnimationFrame(() => syncSize(false))

    term.onData(data => window.api.sshInput(sessionId, data))

    // Intercept clipboard shortcuts before xterm processes them
    term.attachCustomKeyEventHandler(ev => {
      // App shortcut (open the companion view) — handled in App.tsx on window,
      // here it only has to be kept away from the shell, which would otherwise
      // receive it as a plain Ctrl+E.
      const appModifier = window.api.platform === 'darwin' ? ev.metaKey : ev.ctrlKey
      if (ev.type === 'keydown' && appModifier && ev.shiftKey && ev.code === 'KeyE') {
        return false
      }
      // Clipboard shortcuts are also browser shortcuts: returning false only
      // stops xterm from processing the key, so without preventDefault the
      // engine pastes into xterm's textarea as well and the text arrives twice.
      // Ctrl+Shift+C — copy selection
      if (ev.type === 'keydown' && ev.ctrlKey && ev.shiftKey && ev.code === 'KeyC') {
        ev.preventDefault()
        const sel = term.getSelection()
        if (sel) navigator.clipboard.writeText(sel)
        return false
      }
      // Ctrl+Shift+V — paste
      if (ev.type === 'keydown' && ev.ctrlKey && ev.shiftKey && ev.code === 'KeyV') {
        ev.preventDefault()
        pasteFromClipboard(term)
        return false
      }
      // Ctrl+C: if text is selected → copy; otherwise send SIGINT as usual
      if (ev.type === 'keydown' && ev.ctrlKey && !ev.shiftKey && ev.code === 'KeyC') {
        const sel = term.getSelection()
        if (sel) {
          ev.preventDefault()
          navigator.clipboard.writeText(sel)
          term.clearSelection()
          return false
        }
      }
      return true
    })

    const handleData = (sid: string, data: string) => {
      if (sid === sessionId) term.write(data)
    }
    const handleClose = (sid: string) => {
      if (sid === sessionId) {
        setStatus('disconnected')
        term.write('\r\n\x1b[31m[Connection closed]\x1b[0m\r\n')
      }
    }

    const offSshData = window.api.onSshData(handleData)
    const offSshClose = window.api.onSshClose(handleClose)

    const ro = new ResizeObserver(() => syncSize())
    if (containerRef.current) ro.observe(containerRef.current)

    const start = async () => {
      // Cell size depends on the font, so measuring before the font is ready
      // gives the wrong column count — and correcting it after login would make
      // the shell redraw its prompt.
      try { await document.fonts.ready } catch { /* not supported — measure as is */ }
      if (disposed) return

      const size = syncSize(false)
      if (size) lastSent = `${size.cols}x${size.rows}`

      const result = await window.api.sshConnect(server, sessionId, size ?? undefined)
      if (disposed) return
      setProxy(result.proxy ?? null)

      if (result.success) {
        setStatus('connected')
      } else if (result.hostKeyError) {
        setStatus('error')
        setErrorMsg('Host key not trusted')
        term.write('\r\n\x1b[31m[Host key not trusted — connection refused]\x1b[0m\r\n')
      } else if (result.authError) {
        setStatus('auth-error')
        setErrorMsg(result.error ?? 'Authentication failed')
        term.write(`\r\n\x1b[33m[Authentication failed — enter password below]\x1b[0m\r\n`)
      } else {
        setStatus('error')
        setErrorMsg(result.error ?? 'Connection failed')
        term.write(`\r\n\x1b[31m[${result.error}]\x1b[0m\r\n`)
      }
    }

    start()

    return () => {
      disposed = true
      cancelAnimationFrame(raf)
      ro.disconnect()
      offSshData()
      offSshClose()
      window.api.sshDisconnect(sessionId)
      term.dispose()
    }
  }, [])  // eslint-disable-line react-hooks/exhaustive-deps

  const handleRetryWithPassword = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!passwordInput || retrying) return
    setRetrying(true)
    termRef.current?.write('\r\n\x1b[33m[Retrying with new password...]\x1b[0m\r\n')
    const dims = fitRef.current?.proposeDimensions()
    const size = dims ? { cols: dims.cols, rows: dims.rows } : undefined
    const result = await window.api.sshConnectWithPassword(server, passwordInput, sessionId, size)
    setProxy(result.proxy ?? null)
    if (result.success) {
      setStatus('connected')
      setPasswordInput('')
      if (size) window.api.sshResize(sessionId, size.cols, size.rows)
    } else if (result.authError) {
      setErrorMsg('Wrong password, try again')
      termRef.current?.write('\r\n\x1b[31m[Wrong password]\x1b[0m\r\n')
    } else {
      setStatus('error')
      setErrorMsg(result.error ?? 'Failed')
    }
    setRetrying(false)
  }

  const dotClass = status === 'connected' ? 'connected' : status === 'connecting' ? 'connecting' : 'disconnected'

  return (
    <div className="terminal-view">
      <div className="term-header">
        <div className={`status-dot ${dotClass}`} />
        <span className="term-target">{server.username}@{server.host}:{server.port}</span>
        {status === 'error' && <span style={{ color: 'var(--red)' }}>— {errorMsg}</span>}
        {status === 'disconnected' && <span>— disconnected</span>}
        {proxy !== undefined && (
          <span
            className={`term-route ${proxy ? 'proxied' : 'direct'}`}
            title={proxy ? `Connected through the local proxy ${proxy}` : 'No local proxy running — connected directly'}
          >
            {proxy ? `via proxy ${proxy}` : 'direct, no proxy'}
          </span>
        )}
        {size && (
          <span style={{ marginLeft: 'auto', fontFamily: 'var(--font-mono)', fontSize: 10.5, opacity: 0.75 }}>
            {size.cols}×{size.rows}
          </span>
        )}
      </div>

      {/* Auth error: inline password prompt */}
      {status === 'auth-error' && (
        <form
          onSubmit={handleRetryWithPassword}
          style={{
            display: 'flex', alignItems: 'center', gap: 8,
            padding: '8px 12px', background: 'rgba(224,175,104,0.08)',
            borderBottom: '1px solid rgba(224,175,104,0.25)', flexShrink: 0,
          }}
        >
          <span style={{ color: 'var(--yellow)', fontSize: 13 }}>🔑</span>
          <span style={{ fontSize: 12, color: 'var(--text)', flex: '0 0 auto' }}>
            Auth failed — enter password:
          </span>
          <input
            type="password"
            value={passwordInput}
            onChange={e => setPasswordInput(e.target.value)}
            placeholder="Password"
            autoFocus
            style={{ flex: 1, maxWidth: 240, height: 28, fontSize: 13 }}
          />
          <button
            type="submit"
            className="btn btn-primary"
            disabled={!passwordInput || retrying}
            style={{ padding: '4px 14px', fontSize: 12, height: 28 }}
          >
            {retrying ? 'Connecting…' : 'Connect'}
          </button>
          {errorMsg && errorMsg !== 'Authentication failed' && (
            <span style={{ color: 'var(--red)', fontSize: 12 }}>{errorMsg}</span>
          )}
        </form>
      )}

      <div
        ref={containerRef}
        className="xterm-container"
        onContextMenu={e => {
          e.preventDefault()
          const sel = termRef.current?.getSelection()
          if (sel) {
            // Right-click with selection → copy
            navigator.clipboard.writeText(sel)
            termRef.current?.clearSelection()
          } else {
            // Right-click without selection → paste
            pasteFromClipboard(termRef.current)
          }
        }}
      />
    </div>
  )
}
