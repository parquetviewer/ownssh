import { useState, useEffect } from 'react'
import { DeviceInfo, ServerConfig, SyncStatus } from '../../shared/types'

interface Props {
  servers: ServerConfig[]
  onClose: () => void
  onServersChanged: () => void
}

type Status = { kind: 'ok' | 'error'; text: string } | null

const DEFAULT_REMOTE_PATH = '~/.ownssh-sync'

function formatWhen(ts?: number): string {
  if (!ts) return 'never'
  const seconds = Math.round((Date.now() - ts) / 1000)
  if (seconds < 60) return 'just now'
  if (seconds < 3600) return `${Math.round(seconds / 60)} min ago`
  return new Date(ts).toLocaleString()
}

export default function SyncSettings({ servers, onClose, onServersChanged }: Props) {
  const [device, setDevice] = useState<DeviceInfo | null>(null)
  const [sync, setSync] = useState<SyncStatus | null>(null)
  const [targetId, setTargetId] = useState('')
  const [remotePath, setRemotePath] = useState(DEFAULT_REMOTE_PATH)
  const [syncing, setSyncing] = useState(false)

  const refreshSync = () => window.api.syncState().then(state => {
    setSync(state)
    setTargetId(state.target?.serverId ?? '')
    setRemotePath(state.target?.remotePath ?? DEFAULT_REMOTE_PATH)
  })

  useEffect(() => { refreshSync() }, [])

  const saveTarget = async (serverId: string, path: string) => {
    setTargetId(serverId)
    setRemotePath(path)
    await window.api.syncSetTarget(serverId || null, path.trim() || DEFAULT_REMOTE_PATH)
    refreshSync()
  }

  const runSync = async () => {
    setSyncing(true)
    setStatus(null)
    try {
      const result = await window.api.syncRun()
      const bits = [
        `${result.servers} server${result.servers !== 1 ? 's' : ''} in the shared list`,
        result.pulled > 0 ? `${result.pulled} updated here` : 'nothing new here',
        `${result.peers} other device${result.peers !== 1 ? 's' : ''} read`,
      ]
      if (result.rejected.length > 0) bits.push(`rejected: ${result.rejected.join('; ')}`)
      setStatus({ kind: result.rejected.length > 0 ? 'error' : 'ok', text: bits.join(' · ') })
      onServersChanged()
    } catch (e: unknown) {
      setStatus({ kind: 'error', text: e instanceof Error ? e.message : String(e) })
    } finally {
      setSyncing(false)
      refreshSync()
    }
  }
  const [code, setCode] = useState('')
  const [copied, setCopied] = useState(false)
  const [input, setInput] = useState('')
  const [confirming, setConfirming] = useState(false)
  const [busy, setBusy] = useState(false)
  const [status, setStatus] = useState<Status>(null)

  useEffect(() => { window.api.syncDevice().then(setDevice).catch(() => setDevice(null)) }, [])

  const reveal = async () => {
    try {
      setCode(await window.api.syncPairingCode())
    } catch (e: unknown) {
      setStatus({ kind: 'error', text: e instanceof Error ? e.message : String(e) })
    }
  }

  const copy = async () => {
    await navigator.clipboard.writeText(code)
    setCopied(true)
    setTimeout(() => setCopied(false), 1500)
  }

  const adopt = async () => {
    setBusy(true)
    try {
      const result = await window.api.syncAdopt(input.trim())
      setStatus({
        kind: 'ok',
        text: result.replacedKey
          ? `Key adopted. ${result.servers} server${result.servers !== 1 ? 's' : ''} on this device re-encrypted under it.`
          : 'This device already uses that key.',
      })
      setInput('')
      onServersChanged()
    } catch (e: unknown) {
      setStatus({ kind: 'error', text: e instanceof Error ? e.message : String(e) })
    } finally {
      setConfirming(false)
      setBusy(false)
    }
  }

  return (
    <div className="modal-overlay" onClick={e => e.target === e.currentTarget && onClose()}>
      <div className="modal" style={{ width: 520 }}>
        <h2>Sync between devices</h2>

        <div className="form-group">
          <label>This device</label>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 12, color: 'var(--text-mid)' }}>
            {device ? `${device.name} · ${device.deviceId.slice(0, 8)}… · ${device.seq} vault write${device.seq !== 1 ? 's' : ''}` : '…'}
          </div>
        </div>

        <div style={{ borderTop: '1px solid var(--border)', margin: '16px 0' }} />

        {/* Where the encrypted files live */}
        <div className="form-group">
          <label>Exchange files through</label>
          <div style={{ display: 'flex', gap: 8 }}>
            <select
              value={targetId}
              onChange={e => saveTarget(e.target.value, remotePath)}
              style={{ flex: '0 0 45%' }}
            >
              <option value="">— off —</option>
              {servers.map(s => (
                <option key={s.id} value={s.id}>{s.name} ({s.username}@{s.host})</option>
              ))}
            </select>
            <input
              value={remotePath}
              onChange={e => setRemotePath(e.target.value)}
              onBlur={() => targetId && saveTarget(targetId, remotePath)}
              placeholder={DEFAULT_REMOTE_PATH}
              style={{ flex: 1, fontFamily: 'var(--font-mono)', fontSize: 12 }}
            />
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--text-dim)', marginTop: 6, lineHeight: 1.5 }}>
            One small encrypted file per device lands in that directory. The host stores ciphertext
            it cannot read — but the credentials for this server itself have to be typed on every
            device, since they are needed before syncing can start.
          </div>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
          <button className="btn btn-primary" onClick={runSync} disabled={!targetId || syncing}>
            {syncing ? 'Syncing…' : 'Sync now'}
          </button>
          <span style={{ fontSize: 11.5, color: 'var(--text-dim)' }}>
            {sync?.target
              ? `last sync ${formatWhen(sync.lastSyncAt)} · ${sync.deviceCount} device${sync.deviceCount !== 1 ? 's' : ''}`
              : 'off — pick a server above'}
          </span>
        </div>

        {sync?.lastError && (
          <div style={{ fontSize: 11.5, color: 'var(--red)', marginTop: 8 }}>{sync.lastError}</div>
        )}

        <div style={{ borderTop: '1px solid var(--border)', margin: '16px 0' }} />

        {/* Give the key away */}
        <div className="form-group">
          <label>Pairing code for another device</label>
          {!code ? (
            <button className="btn" onClick={reveal}>Show pairing code</button>
          ) : (
            <>
              <textarea
                readOnly
                value={code}
                onFocus={e => e.currentTarget.select()}
                style={{
                  width: '100%', height: 74, resize: 'none',
                  fontFamily: 'var(--font-mono)', fontSize: 11, lineHeight: 1.45,
                  color: 'var(--text)', background: 'var(--bg2)',
                  border: '1px solid var(--border)', borderRadius: 'var(--r-md)', padding: '8px 10px',
                }}
              />
              <div style={{ display: 'flex', gap: 8, marginTop: 8 }}>
                <button className="btn" onClick={copy}>{copied ? '✓ Copied' : 'Copy'}</button>
                <button className="btn" onClick={() => setCode('')}>Hide</button>
              </div>
            </>
          )}
          <div style={{
            marginTop: 10, padding: '8px 10px', fontSize: 11.5, lineHeight: 1.5,
            color: 'var(--yellow)', background: 'rgba(224,175,104,0.09)',
            border: '1px solid rgba(224,175,104,0.25)', borderRadius: 'var(--r-md)',
          }}>
            This code <b>is</b> the key to every stored password. Carry it over by hand — clipboard,
            AirDrop, a photo of the screen — and never through a messenger or email. If it leaks,
            change the key here and change the passwords on your servers.
          </div>
        </div>

        <div style={{ borderTop: '1px solid var(--border)', margin: '16px 0' }} />

        {/* Take a key over */}
        <div className="form-group">
          <label>Adopt a key from another device</label>
          <textarea
            value={input}
            onChange={e => { setInput(e.target.value); setStatus(null); setConfirming(false) }}
            placeholder="ownssh-pair-v1:…"
            style={{
              width: '100%', height: 62, resize: 'none',
              fontFamily: 'var(--font-mono)', fontSize: 11, lineHeight: 1.45,
              color: 'var(--text)', background: 'var(--bg2)',
              border: '1px solid var(--border)', borderRadius: 'var(--r-md)', padding: '8px 10px',
            }}
          />
          {!confirming ? (
            <button
              className="btn"
              style={{ marginTop: 8 }}
              disabled={!input.trim() || busy}
              onClick={() => setConfirming(true)}
            >
              Adopt key
            </button>
          ) : (
            <div style={{ marginTop: 8, display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              <span style={{ fontSize: 12, color: 'var(--text-mid)' }}>
                Replace this device's key? Servers stored here are kept and re-encrypted.
              </span>
              <button className="btn btn-primary" onClick={adopt} disabled={busy}>
                {busy ? 'Working…' : 'Replace'}
              </button>
              <button className="btn" onClick={() => setConfirming(false)} disabled={busy}>Cancel</button>
            </div>
          )}
        </div>

        {status && (
          <div style={{
            fontSize: 12, padding: '8px 10px', borderRadius: 'var(--r-md)',
            color: status.kind === 'ok' ? 'var(--green)' : 'var(--red)',
            background: status.kind === 'ok' ? 'rgba(158,206,106,0.1)' : 'rgba(247,118,142,0.1)',
            border: `1px solid ${status.kind === 'ok' ? 'rgba(158,206,106,0.3)' : 'rgba(247,118,142,0.3)'}`,
          }}>
            {status.text}
          </div>
        )}

        <div className="form-actions">
          <button className="btn" onClick={onClose}>Close</button>
        </div>
      </div>
    </div>
  )
}
