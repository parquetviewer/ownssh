import { useEffect, useRef, useState } from 'react'
import { Terminal as XTerm } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { WebLinksAddon } from '@xterm/addon-web-links'
import '@xterm/xterm/css/xterm.css'
import { ServerConfig } from '../../shared/types'

interface Props {
  server: ServerConfig
  sessionId: string
}

type Status = 'connecting' | 'connected' | 'disconnected' | 'error' | 'auth-error'

export default function Terminal({ server, sessionId }: Props) {
  const containerRef = useRef<HTMLDivElement>(null)
  const termRef = useRef<XTerm | null>(null)
  const fitRef = useRef<FitAddon | null>(null)
  const [status, setStatus] = useState<Status>('connecting')
  const [errorMsg, setErrorMsg] = useState('')
  const [passwordInput, setPasswordInput] = useState('')
  const [retrying, setRetrying] = useState(false)

  useEffect(() => {
    const term = new XTerm({
      theme: {
        background: '#0d0d0d',
        foreground: '#c0caf5',
        cursor: '#c0caf5',
        selectionBackground: '#364a82',
        black: '#15161e', red: '#f7768e', green: '#9ece6a', yellow: '#e0af68',
        blue: '#7aa2f7', magenta: '#bb9af7', cyan: '#7dcfff', white: '#a9b1d6',
        brightBlack: '#414868', brightRed: '#f7768e', brightGreen: '#9ece6a',
        brightYellow: '#e0af68', brightBlue: '#7aa2f7', brightMagenta: '#bb9af7',
        brightCyan: '#7dcfff', brightWhite: '#c0caf5',
      },
      fontFamily: '"Cascadia Code", "Fira Code", "JetBrains Mono", monospace',
      fontSize: 13,
      lineHeight: 1.4,
      cursorBlink: true,
      allowTransparency: true,
    })

    const fit = new FitAddon()
    term.loadAddon(fit)
    term.loadAddon(new WebLinksAddon())
    termRef.current = term
    fitRef.current = fit

    if (containerRef.current) {
      term.open(containerRef.current)
      fit.fit()
    }

    term.onData(data => window.api.sshInput(sessionId, data))

    // Intercept clipboard shortcuts before xterm processes them
    term.attachCustomKeyEventHandler(ev => {
      // Ctrl+Shift+C — copy selection
      if (ev.type === 'keydown' && ev.ctrlKey && ev.shiftKey && ev.code === 'KeyC') {
        const sel = term.getSelection()
        if (sel) navigator.clipboard.writeText(sel)
        return false
      }
      // Ctrl+Shift+V — paste
      if (ev.type === 'keydown' && ev.ctrlKey && ev.shiftKey && ev.code === 'KeyV') {
        navigator.clipboard.readText().then(text => {
          if (text) window.api.sshInput(sessionId, text)
        })
        return false
      }
      // Ctrl+C: if text is selected → copy; otherwise send SIGINT as usual
      if (ev.type === 'keydown' && ev.ctrlKey && !ev.shiftKey && ev.code === 'KeyC') {
        const sel = term.getSelection()
        if (sel) {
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

    window.api.onSshData(handleData)
    window.api.onSshClose(handleClose)

    const ro = new ResizeObserver(() => {
      fit.fit()
      const dims = fit.proposeDimensions()
      if (dims) window.api.sshResize(sessionId, dims.cols, dims.rows)
    })
    if (containerRef.current) ro.observe(containerRef.current)

    window.api.sshConnect(server, sessionId).then(result => {
      if (result.success) {
        setStatus('connected')
        const dims = fit.proposeDimensions()
        if (dims) window.api.sshResize(sessionId, dims.cols, dims.rows)
      } else if (result.authError) {
        setStatus('auth-error')
        setErrorMsg(result.error ?? 'Authentication failed')
        term.write(`\r\n\x1b[33m[Authentication failed — enter password below]\x1b[0m\r\n`)
      } else {
        setStatus('error')
        setErrorMsg(result.error ?? 'Connection failed')
        term.write(`\r\n\x1b[31m[${result.error}]\x1b[0m\r\n`)
      }
    })

    return () => {
      ro.disconnect()
      window.api.offSshListeners()
      window.api.sshDisconnect(sessionId)
      term.dispose()
    }
  }, [])  // eslint-disable-line react-hooks/exhaustive-deps

  const handleRetryWithPassword = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!passwordInput || retrying) return
    setRetrying(true)
    termRef.current?.write('\r\n\x1b[33m[Retrying with new password...]\x1b[0m\r\n')
    const result = await window.api.sshConnectWithPassword(server, passwordInput, sessionId)
    if (result.success) {
      setStatus('connected')
      setPasswordInput('')
      const dims = fitRef.current?.proposeDimensions()
      if (dims) window.api.sshResize(sessionId, dims.cols, dims.rows)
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
      <div style={{
        display: 'flex', alignItems: 'center', gap: 8,
        padding: '4px 12px', background: 'var(--bg2)',
        borderBottom: '1px solid var(--border)', fontSize: 12, color: 'var(--text-dim)',
        flexShrink: 0,
      }}>
        <div className={`status-dot ${dotClass}`} />
        <span>{server.username}@{server.host}:{server.port}</span>
        {status === 'error' && <span style={{ color: 'var(--red)' }}>— {errorMsg}</span>}
        {status === 'disconnected' && <span style={{ color: 'var(--text-dim)' }}>— disconnected</span>}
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
            navigator.clipboard.readText().then(text => {
              if (text) window.api.sshInput(sessionId, text)
            })
          }
        }}
      />
    </div>
  )
}
