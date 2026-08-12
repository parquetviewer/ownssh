import React, { useState, useRef, useMemo } from 'react'
import { ServerConfig } from '../../shared/types'
import ServerIcon, { SERVER_ICONS, iconForServer } from './ServerIcon'

interface Props {
  initial?: Partial<ServerConfig>
  /** Existing list, used to spot a card for the same server. */
  servers: ServerConfig[]
  onSave: (s: ServerConfig) => void
  onClose: () => void
}

function randomColor() {
  const colors = ['#7aa2f7', '#bb9af7', '#9ece6a', '#e0af68', '#7dcfff', '#f7768e', '#ff9e64']
  return colors[Math.floor(Math.random() * colors.length)]
}

/** Password field you can actually read back: reveal and copy without retyping. */
function SecretInput({ value, onChange, placeholder }: {
  value: string
  onChange: (value: string) => void
  placeholder?: string
}) {
  const [shown, setShown] = useState(false)
  const [copied, setCopied] = useState(false)
  const inputRef = useRef<HTMLInputElement>(null)

  const copy = async () => {
    if (!value) return
    try {
      await navigator.clipboard.writeText(value)
      setCopied(true)
      setTimeout(() => setCopied(false), 1200)
    } catch {
      // Clipboard refused (no focus, no permission) — reveal and select instead
      // of a click that appears to do nothing
      setShown(true)
      inputRef.current?.select()
    }
  }

  return (
    <div style={{ position: 'relative' }}>
      <input
        ref={inputRef}
        type={shown ? 'text' : 'password'}
        value={value}
        onChange={e => onChange(e.target.value)}
        placeholder={placeholder}
        style={{ paddingRight: 62, fontFamily: shown ? 'var(--font-mono)' : undefined }}
      />
      <div style={{
        position: 'absolute', right: 4, top: '50%', transform: 'translateY(-50%)',
        display: 'flex', gap: 1,
      }}>
        <button
          type="button"
          className="btn-icon"
          style={{ width: 26, height: 26, color: copied ? 'var(--green)' : undefined }}
          title={copied ? 'Copied' : 'Copy to clipboard'}
          onClick={copy}
          disabled={!value}
        >
          {copied ? '✓' : <CopyIcon />}
        </button>
        <button
          type="button"
          className="btn-icon"
          style={{ width: 26, height: 26 }}
          title={shown ? 'Hide' : 'Show'}
          onClick={() => setShown(s => !s)}
        >
          {shown ? <EyeOffIcon /> : <EyeIcon />}
        </button>
      </div>
    </div>
  )
}

function EyeIcon() {
  return (
    <svg width="15" height="15" viewBox="0 0 16 16" fill="none">
      <path d="M1.2 8s2.4-4.4 6.8-4.4S14.8 8 14.8 8s-2.4 4.4-6.8 4.4S1.2 8 1.2 8Z" stroke="currentColor" strokeWidth="1.3"/>
      <circle cx="8" cy="8" r="2" stroke="currentColor" strokeWidth="1.3"/>
    </svg>
  )
}

function EyeOffIcon() {
  return (
    <svg width="15" height="15" viewBox="0 0 16 16" fill="none">
      <path d="M1.2 8s2.4-4.4 6.8-4.4c1.2 0 2.2.3 3.1.8M14.8 8s-2.4 4.4-6.8 4.4c-1.2 0-2.2-.3-3.1-.8" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"/>
      <path d="M2.5 13.5 13.5 2.5" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"/>
    </svg>
  )
}

function CopyIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
      <rect x="5.6" y="5.6" width="8.4" height="8.4" rx="1.6" stroke="currentColor" strokeWidth="1.3"/>
      <path d="M10.4 5.6V3.6A1.6 1.6 0 0 0 8.8 2H3.6A1.6 1.6 0 0 0 2 3.6v5.2a1.6 1.6 0 0 0 1.6 1.6h2" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"/>
    </svg>
  )
}

export default function ServerForm({ initial, servers, onSave, onClose }: Props) {
  const [form, setForm] = useState<Partial<ServerConfig>>({
    name: '',
    host: '',
    port: 22,
    username: 'root',
    authType: 'password',
    password: '',
    privateKeyPath: '',
    passphrase: '',
    initialPath: '',
    color: randomColor(),
    ...initial,
  })

  const set = (k: keyof ServerConfig, v: unknown) =>
    setForm(prev => ({ ...prev, [k]: v }))

  // Same host, port and user means the same machine — most likely the card was
  // already added on the other device and arrived through sync. Two cards are
  // legitimate (different start directories, say), so this only warns.
  const duplicate = useMemo(() => {
    const host = (form.host ?? '').trim().toLowerCase()
    const username = (form.username ?? '').trim()
    const port = form.port ?? 22
    if (!host || !username) return null
    return servers.find(s =>
      s.id !== initial?.id &&
      s.host.trim().toLowerCase() === host &&
      s.username.trim() === username &&
      s.port === port
    ) ?? null
  }, [servers, form.host, form.username, form.port, initial?.id])

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault()
    if (!form.host || !form.username || !form.name) return
    onSave({
      id: initial?.id ?? crypto.randomUUID(),
      name: form.name!,
      host: form.host!,
      port: form.port ?? 22,
      username: form.username!,
      authType: form.authType ?? 'password',
      password: form.password,
      privateKeyPath: form.privateKeyPath,
      passphrase: form.passphrase,
      initialPath: form.initialPath?.trim(),
      color: form.color ?? randomColor(),
      icon: form.icon,
      createdAt: initial?.createdAt ?? Date.now(),
      updatedAt: Date.now(),
    })
  }

  return (
    <div className="modal-overlay" onClick={e => e.target === e.currentTarget && onClose()}>
      <div className="modal">
        <h2>{initial?.id ? 'Edit Server' : 'New Server'}</h2>
        <form onSubmit={handleSubmit}>
          <div className="form-group">
            <label>Name</label>
            <input
              value={form.name}
              onChange={e => set('name', e.target.value)}
              placeholder="My Server"
              required
              autoFocus
            />
          </div>

          <div className="form-row">
            <div className="form-group">
              <label>Host / IP</label>
              <input
                value={form.host}
                onChange={e => set('host', e.target.value)}
                placeholder="192.168.1.1"
                required
              />
            </div>
            <div className="form-group" style={{ maxWidth: 90 }}>
              <label>Port</label>
              <input
                type="number"
                value={form.port}
                onChange={e => set('port', Number(e.target.value))}
                min={1} max={65535}
              />
            </div>
          </div>

          <div className="form-group">
            <label>Username</label>
            <input
              value={form.username}
              onChange={e => set('username', e.target.value)}
              required
            />
          </div>

          <div className="form-group">
            <label>Start Directory <span style={{ textTransform: 'none' }}>(optional)</span></label>
            <input
              value={form.initialPath}
              onChange={e => set('initialPath', e.target.value)}
              placeholder="/root"
            />
          </div>

          <div className="form-group">
            <label>Auth Type</label>
            <select
              value={form.authType}
              onChange={e => set('authType', e.target.value as 'password' | 'key')}
            >
              <option value="password">Password</option>
              <option value="key">Private Key</option>
            </select>
          </div>

          {form.authType === 'password' ? (
            <div className="form-group">
              <label>Password</label>
              <SecretInput
                value={form.password ?? ''}
                onChange={v => set('password', v)}
                placeholder="••••••••"
              />
            </div>
          ) : (
            <>
              <div className="form-group">
                <label>Private Key Path</label>
                <input
                  value={form.privateKeyPath}
                  onChange={e => set('privateKeyPath', e.target.value)}
                  placeholder="~/.ssh/id_rsa"
                />
              </div>
              <div className="form-group">
                <label>Key Passphrase <span style={{ textTransform: 'none' }}>(if encrypted)</span></label>
                <SecretInput
                  value={form.passphrase ?? ''}
                  onChange={v => set('passphrase', v)}
                  placeholder="••••••••"
                />
              </div>
            </>
          )}

          <div className="form-group">
            <label>Color</label>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              {['#7aa2f7','#bb9af7','#9ece6a','#e0af68','#7dcfff','#f7768e','#ff9e64'].map(c => (
                <div
                  key={c}
                  onClick={() => set('color', c)}
                  style={{
                    width: 22, height: 22,
                    borderRadius: '50%',
                    background: c,
                    cursor: 'pointer',
                    border: form.color === c ? '2px solid white' : '2px solid transparent',
                    transition: 'border 0.1s',
                  }}
                />
              ))}
            </div>
          </div>

          <div className="form-group">
            <label>Icon</label>
            <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
              {SERVER_ICONS.map(name => {
                const selected = (form.icon ?? iconForServer(form.id ?? '')) === name
                return (
                  <button
                    key={name}
                    type="button"
                    title={name}
                    onClick={() => set('icon', name)}
                    style={{
                      padding: 2,
                      borderRadius: 9,
                      border: `1px solid ${selected ? 'var(--accent)' : 'transparent'}`,
                      background: selected ? 'rgba(122,162,247,0.12)' : 'transparent',
                      lineHeight: 0,
                    }}
                  >
                    <ServerIcon icon={name} seed={name} color={form.color} size={28} />
                  </button>
                )
              })}
            </div>
          </div>

          {duplicate && (
            <div style={{
              display: 'flex', gap: 9, alignItems: 'flex-start',
              padding: '9px 11px', marginTop: 4,
              fontSize: 12, lineHeight: 1.5,
              color: 'var(--yellow)', background: 'rgba(224,175,104,0.09)',
              border: '1px solid rgba(224,175,104,0.25)', borderRadius: 'var(--r-md)',
            }}>
              <span style={{ flexShrink: 0 }}>⚠</span>
              <span>
                <b>{duplicate.name}</b> already points at{' '}
                <span style={{ fontFamily: 'var(--font-mono)', fontSize: 11.5 }}>
                  {duplicate.username}@{duplicate.host}:{duplicate.port}
                </span>
                . Saving this adds a second card for the same machine.
              </span>
            </div>
          )}

          <div className="form-actions">
            <button type="button" className="btn" onClick={onClose}>Cancel</button>
            <button type="submit" className="btn btn-primary">
              {duplicate ? 'Save anyway' : 'Save'}
            </button>
          </div>
        </form>
      </div>
    </div>
  )
}
