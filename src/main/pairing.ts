import crypto from 'crypto'

// Pairing code: how the root key reaches the second device.
//
// The transfer channel is the user — clipboard, AirDrop, a photo of the screen.
// That is deliberate: both machines belong to one person, and moving 60 bytes by
// hand is more trustworthy than any protocol we could run over a network we do
// not control. The flip side is that the code IS the key: anyone who reads it
// owns every credential in the vault, which the UI has to say out loud.
//
// Format: ownssh-pair-v1:<base64url(json)>:<first 8 hex of sha256(json)>
// The checksum is not security — it turns a truncated paste into a clear error
// instead of an adopted garbage key.

export const PAIRING_PREFIX = 'ownssh-pair-v1'

export interface PairingPayload {
  v: 1
  /** Root key, 32 bytes, base64. */
  srk: string
  deviceName: string
  createdAt: number
}

function checksum(json: string): string {
  return crypto.createHash('sha256').update(json, 'utf8').digest('hex').slice(0, 8)
}

export function encodePairing(payload: PairingPayload): string {
  const json = JSON.stringify(payload)
  const body = Buffer.from(json, 'utf8').toString('base64url')
  return `${PAIRING_PREFIX}:${body}:${checksum(json)}`
}

export function decodePairing(code: string): PairingPayload {
  const trimmed = code.trim()
  const parts = trimmed.split(':')
  if (parts.length !== 3 || parts[0] !== PAIRING_PREFIX) {
    throw new Error('This is not an OwnSSH pairing code')
  }

  const [, body, sum] = parts
  let json: string
  try {
    json = Buffer.from(body, 'base64url').toString('utf8')
  } catch {
    throw new Error('Pairing code is damaged')
  }

  if (checksum(json) !== sum) {
    throw new Error('Pairing code is incomplete or was altered — copy the whole line')
  }

  let payload: PairingPayload
  try {
    payload = JSON.parse(json) as PairingPayload
  } catch {
    throw new Error('Pairing code is damaged')
  }

  if (payload.v !== 1) throw new Error(`Unsupported pairing code version ${payload.v}`)
  if (Buffer.from(payload.srk, 'base64').length !== 32) throw new Error('Pairing code carries a malformed key')

  return payload
}
