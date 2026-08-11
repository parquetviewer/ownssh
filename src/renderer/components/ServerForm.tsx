import React, { useState } from 'react'
import { ServerConfig } from '../../shared/types'

interface Props {
  initial?: Partial<ServerConfig>
  onSave: (s: ServerConfig) => void
  onClose: () => void
}

function randomColor() {
  const colors = ['#7aa2f7', '#bb9af7', '#9ece6a', '#e0af68', '#7dcfff', '#f7768e', '#ff9e64']
  return colors[Math.floor(Math.random() * colors.length)]
}

export default function ServerForm({ initial, onSave, onClose }: Props) {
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
              <input
                type="password"
                value={form.password}
                onChange={e => set('password', e.target.value)}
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
                <input
                  type="password"
                  value={form.passphrase}
                  onChange={e => set('passphrase', e.target.value)}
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

          <div className="form-actions">
            <button type="button" className="btn" onClick={onClose}>Cancel</button>
            <button type="submit" className="btn btn-primary">Save</button>
          </div>
        </form>
      </div>
    </div>
  )
}
