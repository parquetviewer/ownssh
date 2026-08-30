import { execFile } from 'child_process'
import fs from 'fs'
import os from 'os'
import path from 'path'
import { screen } from 'electron'
import { toDisplayPath } from './local-fs'

/**
 * Where a drag that left the window was let go.
 *
 * Dropping onto a file manager cannot be lazy the way dropping onto a local
 * pane is: the OS only accepts files that already exist, and it never tells an
 * application where the drop landed. So this asks the question from the other
 * side — which folder is the window under those screen coordinates showing?
 * Explorer keeps that answer in the shell's own window list, and the desktop is
 * a folder too. Anything else — a browser, an editor, the taskbar — is not a
 * place to write files and comes back null, so the caller falls back to staging
 * copies for a second drag rather than guessing.
 *
 * Windows only. Everywhere else the answer is "no idea", which is honest.
 */

const SCRIPT = `param([int]$X, [int]$Y)
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class OwnSshDrop {
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X; public int Y; }
  [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(POINT p);
  [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr hwnd, uint flags);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr hWnd, StringBuilder name, int max);
  public static IntPtr RootAt(int x, int y) {
    POINT p; p.X = x; p.Y = y;
    IntPtr h = WindowFromPoint(p);
    if (h == IntPtr.Zero) return IntPtr.Zero;
    return GetAncestor(h, 2); // GA_ROOT
  }
  public static string ClassOf(IntPtr h) {
    StringBuilder sb = new StringBuilder(256);
    GetClassName(h, sb, 256);
    return sb.ToString();
  }
}
'@

$root = [OwnSshDrop]::RootAt($X, $Y)
if ($root -eq [IntPtr]::Zero) { exit 1 }

# An open Explorer window knows which folder it is showing
$shell = New-Object -ComObject Shell.Application
foreach ($w in @($shell.Windows())) {
  try {
    if ([int64]$w.HWND -eq [int64]$root) {
      $p = $w.Document.Folder.Self.Path
      # Special folders (This PC, Recycle Bin) report a CLSID, not a directory
      if ($p -and (Test-Path -LiteralPath $p -PathType Container)) {
        Write-Output $p
        exit 0
      }
    }
  } catch { }
}

# The desktop is a folder as well; its icon view lives in Progman or WorkerW
$cls = [OwnSshDrop]::ClassOf($root)
if ($cls -eq 'Progman' -or $cls -eq 'WorkerW') {
  Write-Output ([Environment]::GetFolderPath('Desktop'))
  exit 0
}
exit 1
`

let scriptPath: string | null = null

function ensureScript(): string {
  if (scriptPath !== null && fs.existsSync(scriptPath)) return scriptPath
  const dir = path.join(os.tmpdir(), 'ownssh')
  fs.mkdirSync(dir, { recursive: true })
  const file = path.join(dir, 'drop-target.ps1')
  fs.writeFileSync(file, SCRIPT, 'utf8')
  scriptPath = file
  return file
}

/**
 * `x` and `y` are the DIP coordinates a DOM event reports; the shell works in
 * physical pixels, which is a different number on any scaled display.
 */
export function resolveDropFolder(x: number, y: number): Promise<string | null> {
  if (process.platform !== 'win32') return Promise.resolve(null)
  if (!Number.isFinite(x) || !Number.isFinite(y)) return Promise.resolve(null)

  const point = screen.dipToScreenPoint({ x: Math.round(x), y: Math.round(y) })

  return new Promise(resolve => {
    execFile(
      'powershell.exe',
      [
        '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
        '-File', ensureScript(),
        '-X', String(point.x), '-Y', String(point.y),
      ],
      { timeout: 5000, windowsHide: true },
      (err, stdout) => {
        // A non-zero exit is the script saying "not a folder window"
        if (err) return resolve(null)
        const answer = stdout.trim().split(/\r?\n/).pop()?.trim()
        if (!answer) return resolve(null)
        try {
          if (!fs.statSync(answer).isDirectory()) return resolve(null)
        } catch {
          return resolve(null)
        }
        resolve(toDisplayPath(answer))
      }
    )
  })
}
