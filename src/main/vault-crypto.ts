import crypto from 'crypto'

// Encrypted container used both for the local vault and (from phase 3) for the
// files exchanged between devices. Deliberately free of electron imports so it
// can be exercised with plain node.
//
// Layout:
//   magic      8   "OWNSSH1\0"
//   version    1
//   alg        1   1 = AES-256-GCM
//   deviceId  16   raw bytes of the writing device's id
//   seq        8   u64 LE, monotonic per device — replay protection in phase 3
//   writtenAt  8   u64 LE, epoch ms
//   nonce     12
//   body           ciphertext || tag(16), AAD = the 54 byte header
//
// deviceId and seq stay in the clear so a peer can reject a rolled-back file
// without holding the key; binding them through the AAD keeps them honest.

export const MAGIC = Buffer.from('OWNSSH1\0', 'ascii')
export const VERSION = 1
export const ALG_AES_256_GCM = 1

const HEADER_SIZE = 54
const TAG_SIZE = 16
const NONCE_SIZE = 12
const KEY_SIZE = 32
const DEVICE_ID_SIZE = 16
const HKDF_SALT = Buffer.from('ownssh/v1', 'ascii')

export interface ContainerMeta {
  /** 32 hex characters — 16 raw bytes. */
  deviceId: string
  seq: number
  writtenAt: number
}

export function generateRootKey(): Buffer {
  return crypto.randomBytes(KEY_SIZE)
}

export function generateDeviceId(): string {
  return crypto.randomBytes(DEVICE_ID_SIZE).toString('hex')
}

/** Subkeys never leave this module's contract: one purpose, one key. */
export function deriveKey(rootKey: Buffer, info: string): Buffer {
  if (rootKey.length !== KEY_SIZE) throw new Error('Root key must be 32 bytes')
  return Buffer.from(crypto.hkdfSync('sha256', rootKey, HKDF_SALT, Buffer.from(info, 'ascii'), KEY_SIZE))
}

function encodeHeader(meta: ContainerMeta, nonce: Buffer): Buffer {
  const deviceId = Buffer.from(meta.deviceId, 'hex')
  if (deviceId.length !== DEVICE_ID_SIZE) throw new Error('deviceId must be 16 bytes in hex')
  if (!Number.isInteger(meta.seq) || meta.seq < 0) throw new Error('seq must be a non-negative integer')

  const header = Buffer.alloc(HEADER_SIZE)
  MAGIC.copy(header, 0)
  header.writeUInt8(VERSION, 8)
  header.writeUInt8(ALG_AES_256_GCM, 9)
  deviceId.copy(header, 10)
  header.writeBigUInt64LE(BigInt(meta.seq), 26)
  header.writeBigUInt64LE(BigInt(Math.floor(meta.writtenAt)), 34)
  nonce.copy(header, 42)
  return header
}

export function seal(key: Buffer, plaintext: Buffer, meta: ContainerMeta): Buffer {
  if (key.length !== KEY_SIZE) throw new Error('Key must be 32 bytes')
  const nonce = crypto.randomBytes(NONCE_SIZE)
  const header = encodeHeader(meta, nonce)

  const cipher = crypto.createCipheriv('aes-256-gcm', key, nonce)
  cipher.setAAD(header)
  const body = Buffer.concat([cipher.update(plaintext), cipher.final(), cipher.getAuthTag()])
  return Buffer.concat([header, body])
}

export function readMeta(container: Buffer): ContainerMeta {
  if (container.length < HEADER_SIZE + TAG_SIZE) throw new Error('Container is truncated')
  if (!container.subarray(0, 8).equals(MAGIC)) throw new Error('Not an OwnSSH container')

  const version = container.readUInt8(8)
  if (version !== VERSION) throw new Error(`Unsupported container version ${version}`)
  const alg = container.readUInt8(9)
  if (alg !== ALG_AES_256_GCM) throw new Error(`Unsupported container algorithm ${alg}`)

  return {
    deviceId: container.subarray(10, 26).toString('hex'),
    seq: Number(container.readBigUInt64LE(26)),
    writtenAt: Number(container.readBigUInt64LE(34)),
  }
}

/** Throws if the container was tampered with, truncated or sealed with another key. */
export function open(key: Buffer, container: Buffer): { meta: ContainerMeta; plaintext: Buffer } {
  if (key.length !== KEY_SIZE) throw new Error('Key must be 32 bytes')
  const meta = readMeta(container)

  const header = container.subarray(0, HEADER_SIZE)
  const nonce = container.subarray(42, HEADER_SIZE)
  const tag = container.subarray(container.length - TAG_SIZE)
  const ciphertext = container.subarray(HEADER_SIZE, container.length - TAG_SIZE)

  const decipher = crypto.createDecipheriv('aes-256-gcm', key, nonce)
  decipher.setAAD(header)
  decipher.setAuthTag(tag)
  const plaintext = Buffer.concat([decipher.update(ciphertext), decipher.final()])
  return { meta, plaintext }
}
