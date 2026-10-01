import fs from 'fs'

/**
 * Replaces a file so that a crash at any moment leaves either the old contents
 * or the new ones — never a file of the right size full of zeros.
 *
 * A plain write-then-rename is not enough on Windows: the rename is journaled
 * and lands at once, while the data can still be sitting in the cache. Lose
 * power in that window and NTFS keeps the new name and size with nothing
 * behind them. That is how a crash wiped the whole server list once, so the
 * data is forced to disk before the name moves over to it.
 */
export function writeFileDurable(file: string, data: Buffer | string): void {
  const tmp = file + '.tmp'
  const fd = fs.openSync(tmp, 'w')
  try {
    fs.writeFileSync(fd, data)
    fs.fsyncSync(fd)
  } finally {
    fs.closeSync(fd)
  }
  fs.renameSync(tmp, file)
}
