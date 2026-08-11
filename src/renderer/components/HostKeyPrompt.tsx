import { HostKeyRequest } from '../../shared/types'

interface Props {
  request: HostKeyRequest
  onAnswer: (promptId: string, trust: boolean) => void
}

const mono = { fontFamily: '"Cascadia Code", "Fira Code", monospace', fontSize: 12, wordBreak: 'break-all' as const }

export default function HostKeyPrompt({ request, onAnswer }: Props) {
  const { promptId, host, port, fingerprint, changed, knownFingerprint } = request

  return (
    <div className="modal-overlay" style={{ zIndex: 2000 }}>
      <div className="modal" style={{ width: 480, borderColor: changed ? 'var(--red)' : 'var(--border)' }}>
        <h2 style={{ color: changed ? 'var(--red)' : 'var(--yellow)', marginBottom: 14 }}>
          {changed ? '⚠ Host key changed' : 'Unknown host key'}
        </h2>

        <div style={{ fontSize: 13, marginBottom: 14 }}>
          {changed
            ? <>The key presented by <b>{host}:{port}</b> is not the one previously trusted.
                This happens after a server reinstall or key rotation — but it is also what a
                man-in-the-middle attack looks like.</>
            : <>Connecting to <b>{host}:{port}</b> for the first time. Check the fingerprint against
                the server before trusting it.</>}
        </div>

        <div style={{ background: 'var(--bg2)', border: '1px solid var(--border)', borderRadius: 6, padding: '10px 12px', marginBottom: 14 }}>
          <div style={{ fontSize: 11, color: 'var(--text-dim)', textTransform: 'uppercase', letterSpacing: '0.5px', marginBottom: 4 }}>
            {changed ? 'New fingerprint' : 'Fingerprint'}
          </div>
          <div style={{ ...mono, color: changed ? 'var(--red)' : 'var(--text)' }}>{fingerprint}</div>

          {changed && knownFingerprint && (
            <>
              <div style={{ fontSize: 11, color: 'var(--text-dim)', textTransform: 'uppercase', letterSpacing: '0.5px', margin: '10px 0 4px' }}>
                Previously trusted
              </div>
              <div style={{ ...mono, color: 'var(--text-dim)' }}>{knownFingerprint}</div>
            </>
          )}
        </div>

        <div style={{ fontSize: 11, color: 'var(--text-dim)', marginBottom: 4 }}>
          On the server, compare with:
        </div>
        <div style={{ ...mono, color: 'var(--text-dim)', marginBottom: 18 }}>
          ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
        </div>

        <div className="form-actions" style={{ marginTop: 0 }}>
          <button className="btn" autoFocus onClick={() => onAnswer(promptId, false)}>Cancel</button>
          <button
            className={changed ? 'btn btn-danger' : 'btn btn-primary'}
            onClick={() => onAnswer(promptId, true)}
          >
            {changed ? 'Replace key and connect' : 'Trust and connect'}
          </button>
        </div>
      </div>
    </div>
  )
}
