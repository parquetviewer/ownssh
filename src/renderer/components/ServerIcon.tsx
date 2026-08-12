import React from 'react'

// A small set of glyphs so servers are told apart by shape, not only colour —
// a wall of identical dots in different shades is hard to scan.
//
// The id is stored on the server (and syncs); servers saved before icons
// existed fall back to a stable pick derived from their id, so an old list
// still comes out varied instead of uniform.

const GLYPHS: Record<string, React.ReactElement> = {
  server: (
    <>
      <rect x="3" y="3.5" width="14" height="5" rx="1.6" />
      <rect x="3" y="11.5" width="14" height="5" rx="1.6" />
      <circle cx="6" cy="6" r="0.9" fill="var(--icon-dot)" stroke="none" />
      <circle cx="6" cy="14" r="0.9" fill="var(--icon-dot)" stroke="none" />
    </>
  ),
  terminal: (
    <>
      <rect x="2.5" y="3.5" width="15" height="13" rx="2" />
      <path d="M6 8.5 8.5 11 6 13.5" />
      <path d="M10.5 13.5H14" />
    </>
  ),
  cloud: <path d="M6 15h8a3.2 3.2 0 0 0 .3-6.4A4.6 4.6 0 0 0 5.6 8 3.6 3.6 0 0 0 6 15Z" />,
  database: (
    <>
      <ellipse cx="10" cy="5.5" rx="6" ry="2.4" />
      <path d="M4 5.5v9c0 1.3 2.7 2.4 6 2.4s6-1.1 6-2.4v-9" />
      <path d="M4 10c0 1.3 2.7 2.4 6 2.4s6-1.1 6-2.4" />
    </>
  ),
  globe: (
    <>
      <circle cx="10" cy="10" r="6.8" />
      <ellipse cx="10" cy="10" rx="2.8" ry="6.8" />
      <path d="M3.4 8h13.2M3.4 12h13.2" />
    </>
  ),
  shield: <path d="M10 3 16 5.2v4.4c0 3.4-2.4 6.3-6 7.4-3.6-1.1-6-4-6-7.4V5.2L10 3Z" />,
  bolt: <path d="M11 2.5 4.8 11h4l-.8 6.5L15.2 9h-4l-.2-6.5Z" />,
  rocket: (
    <>
      <path d="M10 2.6c2.6 2 4 4.9 4 8.2l-1.8 2.4H7.8L6 10.8c0-3.3 1.4-6.2 4-8.2Z" />
      <circle cx="10" cy="8.4" r="1.5" />
      <path d="M7.6 14.4 6 17.4l3-1.2M12.4 14.4 14 17.4l-3-1.2" />
    </>
  ),
  cube: (
    <>
      <path d="M10 2.8 16.4 6v8L10 17.2 3.6 14V6L10 2.8Z" />
      <path d="M3.6 6 10 9.4 16.4 6M10 9.4v7.8" />
    </>
  ),
  flame: <path d="M10 2.6s4.4 3.4 4.4 7.6A4.4 4.4 0 0 1 10 17.4a4.4 4.4 0 0 1-4.4-7.2c0 1.6 1 2.4 1.8 2.4-1-3.6 2.6-5.2 2.6-10Z" />,
  leaf: (
    <>
      <path d="M16.4 3.6C8.8 3 3.6 6.4 3.6 11.6c0 2.4 1.6 4.4 4 4.8 4.4.8 8.8-4.4 8.8-12.8Z" />
      <path d="M6 17c1.6-4.4 4.4-7.6 8-9.6" />
    </>
  ),
  waves: <path d="M2.6 7.2c1.6-1.6 3.2-1.6 4.8 0s3.2 1.6 4.8 0 3.2-1.6 4.8 0M2.6 12.8c1.6-1.6 3.2-1.6 4.8 0s3.2 1.6 4.8 0 3.2-1.6 4.8 0" />,
  star: <path d="m10 2.8 2.3 4.7 5.1.7-3.7 3.6.9 5.1-4.6-2.4-4.6 2.4.9-5.1L2.6 8.2l5.1-.7L10 2.8Z" />,
  hex: <path d="M10 2.6 16.6 6.3v7.4L10 17.4l-6.6-3.7V6.3L10 2.6Z" />,
  key: (
    <>
      <circle cx="6.6" cy="10" r="3.4" />
      <path d="M10 10h7M14.4 10v3M16.4 10v2.2" />
    </>
  ),
  box: (
    <>
      <rect x="3" y="6" width="14" height="10.4" rx="1.6" />
      <path d="M3 9.4h14M7.6 6V3.6h4.8V6" />
    </>
  ),
}

export const SERVER_ICONS = Object.keys(GLYPHS)

/** Stable pick for servers that have no icon of their own. */
export function iconForServer(seed: string): string {
  let hash = 0
  for (let i = 0; i < seed.length; i++) hash = (hash * 31 + seed.charCodeAt(i)) >>> 0
  return SERVER_ICONS[hash % SERVER_ICONS.length]
}

interface Props {
  icon?: string
  seed: string
  color?: string
  size?: number
  /** Flat glyph without the tinted tile, for tight rows. */
  bare?: boolean
}

export default function ServerIcon({ icon, seed, color, size = 34, bare }: Props) {
  const name = icon && GLYPHS[icon] ? icon : iconForServer(seed)
  const tint = color ?? 'var(--accent)'
  const glyphSize = Math.round(size * (bare ? 1 : 0.58))

  return (
    <div
      style={{
        width: size,
        height: size,
        borderRadius: bare ? 0 : Math.round(size * 0.3),
        background: bare ? 'transparent' : `color-mix(in srgb, ${tint} 22%, transparent)`,
        border: bare ? 'none' : `1px solid color-mix(in srgb, ${tint} 35%, transparent)`,
        display: 'grid',
        placeItems: 'center',
        flexShrink: 0,
        // used by glyphs that punch holes in themselves
        ['--icon-dot' as string]: 'var(--bg2)',
      }}
    >
      <svg
        width={glyphSize}
        height={glyphSize}
        viewBox="0 0 20 20"
        fill="none"
        stroke={tint}
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        {GLYPHS[name]}
      </svg>
    </div>
  )
}
