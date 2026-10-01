/**
 * "Keep both" naming, in the one place both sides can use it.
 *
 * `isTaken` is whatever the destination knows: a disk check locally, a listing
 * on a server. Files gain the number before the extension, directories keep
 * their whole name — `my.backup` must not turn into `my (2).backup`.
 */
export function nextFreeName(
  name: string,
  isDirectory: boolean,
  isTaken: (candidate: string) => boolean
): string {
  if (!isTaken(name)) return name

  const dot = isDirectory ? -1 : name.lastIndexOf('.')
  // A leading dot is the whole name of a hidden file, not an extension
  const ext = dot > 0 ? name.slice(dot) : ''
  const stem = dot > 0 ? name.slice(0, dot) : name

  for (let i = 2; i < 1000; i++) {
    const candidate = `${stem} (${i})${ext}`
    if (!isTaken(candidate)) return candidate
  }
  return `${stem} (${Date.now()})${ext}`
}
