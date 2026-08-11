// Regenerates assets/icon.png — the source electron-builder converts into
// .icns and .ico at packaging time. Artwork matches the sidebar mark: a prompt
// chevron with a cursor bar on the accent gradient.
//
//   node scripts/make-app-icon.js
const zlib = require('zlib')
const fs = require('fs')
const path = require('path')

const SIZE = 1024
const SS = 3 // supersampling factor

const GRAD_A = [163, 192, 255] // --accent-hi
const GRAD_B = [187, 154, 247] // --accent2
const GLYPH = [18, 19, 26]

function inRoundRect(x, y, x0, y0, x1, y1, r) {
  if (x < x0 || x > x1 || y < y0 || y > y1) return false
  const cx = x < x0 + r ? x0 + r : x > x1 - r ? x1 - r : x
  const cy = y < y0 + r ? y0 + r : y > y1 - r ? y1 - r : y
  const dx = x - cx, dy = y - cy
  return dx * dx + dy * dy <= r * r
}

function distToSegment(px, py, ax, ay, bx, by) {
  const vx = bx - ax, vy = by - ay
  const wx = px - ax, wy = py - ay
  const len2 = vx * vx + vy * vy
  const t = len2 === 0 ? 0 : Math.max(0, Math.min(1, (wx * vx + wy * vy) / len2))
  const dx = px - (ax + t * vx), dy = py - (ay + t * vy)
  return Math.sqrt(dx * dx + dy * dy)
}

function sample(x, y, S) {
  // Inset plate, the way native macOS icons keep a transparent margin
  const inset = S * 0.09
  if (!inRoundRect(x, y, inset, inset, S - inset, S - inset, S * 0.205)) return null

  const stroke = S * 0.075
  const chevron = Math.min(
    distToSegment(x, y, S * 0.35, S * 0.35, S * 0.53, S * 0.5),
    distToSegment(x, y, S * 0.53, S * 0.5, S * 0.35, S * 0.65)
  )
  const cursor = distToSegment(x, y, S * 0.60, S * 0.65, S * 0.72, S * 0.65)
  if (Math.min(chevron, cursor) <= stroke / 2) return GLYPH

  const t = Math.max(0, Math.min(1, (x * 0.64 + y * 0.77) / (S * 1.41)))
  return GRAD_A.map((c, i) => Math.round(c + (GRAD_B[i] - c) * t))
}

// --- PNG encoding ---

const CRC_TABLE = new Int32Array(256)
for (let n = 0; n < 256; n++) {
  let c = n
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
  CRC_TABLE[n] = c
}
function crc32(buf) {
  let c = 0xffffffff
  for (const b of buf) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8)
  return (c ^ 0xffffffff) >>> 0
}
function chunk(type, data) {
  const len = Buffer.alloc(4); len.writeUInt32BE(data.length)
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data])
  const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(body))
  return Buffer.concat([len, body, crc])
}

function render(S) {
  const px = Buffer.alloc(S * S * 4, 0)
  for (let y = 0; y < S; y++) {
    for (let x = 0; x < S; x++) {
      let r = 0, g = 0, b = 0, hits = 0
      for (let sy = 0; sy < SS; sy++) {
        for (let sx = 0; sx < SS; sx++) {
          const c = sample(x + (sx + 0.5) / SS, y + (sy + 0.5) / SS, S)
          if (!c) continue
          r += c[0]; g += c[1]; b += c[2]; hits++
        }
      }
      if (!hits) continue
      const i = (y * S + x) * 4
      px[i] = Math.round(r / hits)
      px[i + 1] = Math.round(g / hits)
      px[i + 2] = Math.round(b / hits)
      px[i + 3] = Math.round((hits / (SS * SS)) * 255)
    }
  }

  const raw = Buffer.alloc(S * (S * 4 + 1))
  for (let y = 0; y < S; y++) {
    raw[y * (S * 4 + 1)] = 0 // filter: none
    px.copy(raw, y * (S * 4 + 1) + 1, y * S * 4, (y + 1) * S * 4)
  }
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(S, 0); ihdr.writeUInt32BE(S, 4)
  ihdr[8] = 8; ihdr[9] = 6 // 8-bit RGBA
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', zlib.deflateSync(raw, { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ])
}

const out = path.join(__dirname, '..', 'assets', 'icon.png')
const png = render(SIZE)
fs.writeFileSync(out, png)
console.log(`wrote ${out} (${SIZE}x${SIZE}, ${png.length} bytes)`)
