<div align="center">

<img src="assets/icon.png" width="112" alt="OwnSSH">

# OwnSSH

**A desktop SSH & SFTP client that keeps your servers in a vault only your own devices can open.**

Tabbed terminals and file panes in a splittable layout — with an end-to-end encrypted server list
that syncs between your machines through a server you already own. No subscription, no cloud, no middleman.

[![License](https://img.shields.io/badge/License-MIT-9ece6a?style=flat-square)](LICENSE)
![Platform](https://img.shields.io/badge/Windows%20%C2%B7%20macOS-16171f?style=flat-square)
![Electron](https://img.shields.io/badge/Electron-28-7aa2f7?style=flat-square&logo=electron&logoColor=white)
![React](https://img.shields.io/badge/React-19-7dcfff?style=flat-square&logo=react&logoColor=white)
![TypeScript](https://img.shields.io/badge/TypeScript-6-bb9af7?style=flat-square&logo=typescript&logoColor=white)

**English** · [Deutsch](README.de.md) · [Русский](README.ru.md)

</div>

<img src="assets/banner.svg" alt="OwnSSH window: server sidebar, terminal pane and SFTP pane side by side" width="100%">

---

## Why

This project started as frustration with [Termius](https://termius.com). It is a capable client, but
the one feature that starts to matter the moment you use a second machine — having your server list
follow you — sits behind a subscription. And the way it follows you is through somebody else's cloud.

Paying for software is fine. Paying for the privilege of handing a company your host list, your
usernames and your passwords is a worse deal than it looks.

OwnSSH does the same job with neither. The list is encrypted on your device and travels between your
devices as an opaque blob through **a server you already own** — one from your own list, over the SFTP
connection you already have. The host holding that blob cannot read it, and could not forge one if it
tried. There is no account to create, nothing to renew, and no third party in the path.

Everything else is the part you actually use every day: a terminal that survives being dragged around
the layout, an SFTP pane one keystroke away from it, and a pane showing a folder on this machine to
drop things into.

---

## Features

### Terminal

- A real SSH shell per tab — [xterm.js](https://xtermjs.org) on top of [ssh2](https://github.com/mscdex/ssh2), running in the main process.
- **The pty gets the right size from the first byte.** The size is measured before connecting and after
  the fonts finish loading, so full-screen programs — `htop`, `btop`, `vim`, `tmux` — open correctly
  instead of squeezing themselves into a default 80×24.
- `Ctrl`+`Shift`+`C` / `Ctrl`+`Shift`+`V` copy and paste; plain `Ctrl`+`C` still sends `SIGINT` to the
  remote process. Pasted blocks are fed through xterm, so a multi-line paste lands on the prompt
  instead of scattering.
- Per-server start directory, applied to both the shell and the SFTP pane.

### SFTP

- A file-manager tab paired with every terminal.
- **Multi-select** that behaves the way you expect: click, `Ctrl`/`Cmd`+click, and `Shift`+click for a range.
- **Folders download too**, recursively. The whole tree is measured first, so the progress bar means
  something, and the row names the file that is moving and the bytes still to go.
- **Drag and drop uploads**, folders included. Recursive uploads report the same way.
- **Dependencies and build caches never travel, in either direction** — `node_modules`, `venv` /
  `.venv`, `__pycache__`, `.next`, `.pytest_cache` and the like are left behind at any depth of a
  transfer: not up to a server, not down from one, not between servers. They are rebuilt by a command
  where they are needed (`npm install`, `pip install -r requirements.txt`), cost minutes on the wire,
  and wherever they land they hold binaries built for another machine. Pick one on its own and you are
  told why instead of being sent to a save dialog. Names that could be real data — `build`, `dist`,
  `env` — still move.
- **Open a remote file locally**, edit it in whatever editor you like, and OwnSSH notices the save and
  offers to push it back — atomically, never a half-written file on the server.
- Rename, create folders, and recursive delete behind a confirmation. Symlinks are not followed.
- Downloading a selection asks where to save **once**, not once per file.

### Nothing is fetched until you drop it

Dragging out of an SFTP pane transfers nothing. The drag carries only a description of what you picked
up, and where it lands decides what happens:

| Dropped on | What happens |
|---|---|
| A **local folder pane** | Downloads into that folder |
| **Another server's** SFTP pane | Copies there, relayed through this machine — the source's bytes are piped straight into the destination without touching your disk |
| Another folder on the **same server** | The same relay. SFTP has no way to ask a host to copy for you, so it still comes through here |

Either way it starts at the drop, with progress and a conflict prompt. Let go somewhere else and not a
byte has moved. Dropping entries back into the folder they came from, or a folder inside its own tree,
is refused rather than left to overwrite itself.

Dropping onto the desktop or a file manager cannot be lazy in quite the same way: the OS only accepts
files that already exist on disk, and it never tells an application where a drop landed. So OwnSSH
asks the question from the other side — *which folder is the window you let go over showing?* — and
downloads into that folder directly. One gesture, and the transfer row names the destination.

Only when the target cannot be identified — a browser, an editor, anything that is not a folder
window — does it fall back to preparing the copies in the background, so a second drag can carry them
out. A drag you let go of *inside* OwnSSH fetches nothing at all.

> Resolving the folder is Windows-only for now, and it resolves the window's **current** folder:
> dropping onto a subfolder's icon inside it puts the files in the folder you were looking at, not
> inside that subfolder. The destination is always named in the transfer row.

### Local folders

- **Open any folder on this machine in a pane of its own** — the folder icon in the sidebar, or a
  tab's context menu for one split off to the right, next to the server you are working on.
- The same list, sorting, multi-select, rename, delete, and new-folder as the remote side; on Windows
  there is a drive picker beside the path box.
- Drag files **out** of it to the desktop or Explorer — they are already on disk, so it is instant.
- Drop files **in** from the OS to copy them there.
- And it is the drop target that makes the lazy drag above work.

### When something is already there

Every transfer that could overwrite asks once, for the whole set, before anything moves:

| | |
|---|---|
| **Keep both** | The arriving copy becomes `report (2).txt`; a folder keeps its whole name — `my.backup` becomes `my.backup (2)`, not `my (2).backup` |
| **Replace** | Overwrite what is there |
| **Skip those** | Transfer only the ones that do not clash |
| **Cancel** | Nothing moves |

### Panes and tabs

- A recursive split tree: split horizontally or vertically, as deep as you want, with tabs in each pane.
- **Sessions survive the layout.** Splitting a pane, closing one, or dragging a tab elsewhere rebuilds
  the tree — but the terminal is not remounted and the SSH session is not dropped.
- `Ctrl`+`Shift`+`E` (`Cmd`+`Shift`+`E` on macOS) opens the **companion tab** for the same server in a
  split to the right: SFTP from a terminal, a terminal from SFTP.
- Resizable sidebar, per-server colours and icons, and a duplicate warning when a new card repeats a
  server you already have.

### Security

- **Host keys are verified.** Trust on first use, SHA-256 fingerprints, stored in `known_hosts.json`.
  An unknown key opens a dialog showing the fingerprint and the command to check it against on the
  server; a *changed* key opens a red one showing both. No window or no answer within two minutes
  means refuse — never trust silently. Parallel connections to the same host coalesce into one prompt.
- **Secrets live in an encrypted vault.** AES-256-GCM with per-purpose HKDF subkeys, under a root key
  wrapped by the OS keystore (DPAPI on Windows, Keychain on macOS).
- **Nothing unreadable is destroyed.** If the vault or the root key fails to open, it is renamed to
  `*.unreadable-<timestamp>` and the app starts empty — recoverable by re-pairing from your other
  device, rather than quietly overwritten.

### Sync between your own devices

- The server list syncs through **a directory on any server already in your list** — over the SFTP you
  already have. No sync service, no account, nothing to sign up for.
- **The host cannot read it.** Records are sealed in the same AEAD container as the local vault, under
  a key that never leaves your devices. It can delete the file — that is an availability problem, not a
  confidentiality one — but it cannot read or forge one.
- **No locks, no conflicts.** Each device writes only its own `<deviceId>.ovault` and reads the others.
  Merging is last-write-wins on `(updatedAt, updatedBy)`, which makes it commutative and idempotent:
  the order files arrive in does not matter, and syncing twice changes nothing. Deletes are tombstones
  that live 90 days.
- **Rollback is rejected before decryption** — a monotonic `seq` in the cleartext header is bound to the
  ciphertext through the AEAD's associated data, so an old copy replayed by the host is refused.
- Moving the root key to a second device is one `ownssh-pair-v1:…` string. Adopting a key **re-encrypts**
  what is already on the device instead of wiping it.
- **Private keys stay home.** `privateKeyPath` and `passphrase` are never written to a sync file.

---

## Install

### Download a build

Grab the latest Windows build from the [**Releases**](https://github.com/numberqq/ownssh/releases) page:

| File | What it is |
|---|---|
| `OwnSSH <version>.exe` | Portable — run it, no installer |
| `OwnSSH-<version>-win.zip` | The same app as a zip |

> Windows SmartScreen will warn about an unsigned app. There is no code-signing certificate behind
> this project — build it from source if you would rather not take that on trust.

### Build from source

Requires **Node.js 20+** and npm.

```bash
git clone https://github.com/numberqq/ownssh.git
```

```bash
cd ownssh && npm install
```

```bash
npm run dist
```

The packaged app lands in `release/`. On Windows you can also just run **`build.bat`** — it installs
dependencies if needed, builds, packages, and works without administrator rights. On macOS,
**`./build.sh`** does the same; `./build.sh --install` also swaps the fresh build into
`/Applications`, so a Dock icon pointing there launches the new version.

<details>
<summary>If packaging fails on Windows while unpacking <code>winCodeSign</code></summary>

electron-builder downloads a signing-tools archive that contains macOS symlinks, and Windows refuses
to create those without elevation. `build.bat` detects this, extracts the package by hand into the
cache electron-builder expects, and retries — everything Windows actually needs extracts fine.

</details>

---

## Development

```bash
npm run dev        # Vite (port 5173) + tsc for the main process + Electron, in parallel
```

```bash
npm run typecheck  # both programs: renderer (tsconfig.json) and main (tsconfig.main.json)
```

```bash
npm run build      # typecheck → renderer bundle → main process
```

Vite does not type-check on its own, so **keep both tsconfigs green** — `npm run typecheck` is the only
automated gate this project has. There are no tests, no linter, and no CI; that is a deliberate choice
for a project this size, not an oversight waiting to be reported.

---

## Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl`/`Cmd` + `Shift` + `E` | Open the companion tab (terminal ↔ SFTP) in a split to the right |
| `Ctrl` + `Shift` + `C` | Copy the terminal selection |
| `Ctrl` + `Shift` + `V` | Paste into the terminal |
| `Ctrl` + `C` | Passed through to the remote process as `SIGINT` |
| Click · `Ctrl`/`Cmd` + click · `Shift` + click | Select one · add to selection · select a range (file panes) |

`Ctrl`+`Shift`+`*` was chosen on purpose: a terminal cannot express it separately from `Ctrl`+`*`, so
intercepting it takes nothing away from the remote shell.

---

## How it is put together

Three processes, as in any Electron app: the renderer draws, `window.api` (a `contextBridge` preload)
is the only bridge, and the main process does all networking and file system work.
`contextIsolation` is on and `nodeIntegration` is off.

Two kinds of connection: a **terminal** gets its own dedicated SSH connection for as long as its tab is
open, while **SFTP** shares a pool keyed by `(host, port, user, credential hash)` that closes after 30
seconds idle and retries an operation once on a fresh connection if the old one drops.

<details>
<summary><b>Project layout</b></summary>

```
src/
  main/                    Node process — full OS and network access
    index.ts               window, every ipcMain handler, recursive folder upload
    ssh-config.ts          the ONLY place an ssh2 ConnectConfig is built
    known-hosts.ts         TOFU host key checks, known_hosts.json, renderer prompt
    ssh-pool.ts            pooled SFTP connections (withSftp)
    ssh-manager.ts         terminal shell sessions + SFTP operations over the pool
    file-watcher.ts        open a remote file → watch it → push it back
    sftp-transfer.ts       recursive transfers: walk the tree, then move it
    unique-name.ts         the "keep both" naming rule, shared by both sides
    drag-stage.ts          copies staged for a drag that leaves the window
    drop-target.ts         which folder a drop outside the window landed on
    local-fs.ts            the local half of a file pane
    vault-crypto.ts        the encrypted container format (pure node, no electron)
    vault.ts               root key, device identity, migration, adopting a foreign key
    pairing.ts             the pairing-code format (pure node)
    sync-model.ts          records, LWW merge, tombstones (pure node)
    sync.ts                the file exchange loop over SFTP
    store.ts               server CRUD on top of the vault
    preload.ts             contextBridge → window.api
  renderer/                React — no Node access
    App.tsx                server list, pane store, host key prompt queue
    store/usePaneStore.ts  the pane and tab tree (a plain hook, no state library)
    tab-surfaces.ts        persistent DOM containers that outlive tree rebuilds
    fs-backend.ts          one file pane over two filesystems — remote and local
    drag-session.ts        the drag in flight, which dataTransfer cannot carry
    components/            PaneLayout, TabBar, Terminal, FilePane, Sidebar,
                           ServerForm, ServerIcon, HostKeyPrompt, SyncSettings
    styles.css             design tokens + component classes
  shared/types.ts          ServerConfig, SftpEntry, HostKeyRequest, SyncStatus, …
assets/
  icon.png                 1024×1024 — electron-builder derives .ico and .icns
  file-icon.png            the drag image when dragging a file out to the OS
scripts/
  make-app-icon.js         redraws assets/icon.png
```

</details>

<details>
<summary><b>Conventions, if you are sending a patch</b></summary>

- No semicolons, single quotes, two-space indent. Comments in English, sections as `// ---- Section ----`.
- Components are `export default function Name()`, with arrow helpers beside them in the same file.
- **Anything repeated becomes a class in `styles.css`.** Inline `style={{}}` is for dynamic values only.
  New colours, radii and shadows go through the existing tokens — never a raw hex in a component.
- Monospace (`--font-mono`) for anything technical: hosts, paths, fingerprints, sizes, timestamps.
- State is React hooks. No Redux, no zustand, no immer.
- **A new SFTP operation uses `withSftp()`** from `ssh-pool.ts`, never its own `new Client()`.
- **A connection is only ever built in `ssh-config.ts`.** Never write a second `ConnectConfig`.
- Every `window.api.on*` returns an unsubscribe function, and the effect cleanup must call it.
  Never use `removeAllListeners` — every pane shares those channels.
- Adding a method to `window.api` means editing **three** files: `preload.ts`, `global.d.ts`, and the
  `ipcMain` handler in `index.ts`. The types do not flow automatically.
- Secrets only ever go through `store.ts` → `vault.ts`. Anything written around the vault will not sync.

</details>

---

## What this protects you from — and what it does not

| Threat | Outcome |
|---|---|
| Someone watching the network between you and the sync host | **Protected** — SSH with a verified host key, over an end-to-end encrypted container |
| A hostile or compromised sync host | **Cannot read** it (AEAD), **cannot forge** it (no key), **can delete** it — availability, so keep a backup. Replaying an old copy is refused by the `seq` counter |
| A leaked pairing string | **Full compromise** of both the vault and the host it names. Rotate the root key and change every SSH password |
| A stolen, powered-off laptop | **Protected** — the root key is sealed by DPAPI / Keychain and bound to your OS account |
| Malware running as you on an unlocked machine | **Not protected, and cannot be.** Anything with your privileges can call the same APIs. Stated plainly rather than papered over |
| Metadata on the sync host — device count, file sizes, write frequency | **Visible.** Accepted as a trade-off |

**Deliberately not built:** a sync service with accounts, any home-grown cryptography (only AES-256-GCM,
HKDF and scrypt from `node:crypto`), syncing of terminal history or logs, and multi-user sharing — the
scheme is symmetric and meant for the devices of one owner.

---

## Status and roadmap

Working today: terminals, SFTP, the pane layout, host key verification, the encrypted vault, device
pairing, and the sync engine. Built and used daily on **Windows**; the macOS target is configured in
`electron-builder` but has **not been verified** on real hardware.

- [ ] **Upgrade Electron.** 28 no longer receives security updates. The upgrade also removes `File.path`
      from drop handlers, which needs `webUtils.getPathForFile` instead.
- [ ] A verified macOS build, with a stable self-signed identity so `safeStorage` keeps its Keychain entry.
- [ ] Sync UX: a status indicator, a device list with last-seen times, and a log of recent sync operations.
- [ ] Encrypted vault export and import as a single file — insurance against losing both machines.
- [ ] A management screen for trusted host keys. The IPC channels exist; the screen does not.
- [ ] Persist the pane layout between launches. Right now it is memory-only and starts fresh.

---

## Contributing

Issues and pull requests are welcome. This is a personal project built for one person's daily use, so
the smallest useful patch is the one most likely to be merged — please open an issue before starting on
anything large. Read the conventions above first; they are the whole style guide.

---

## Acknowledgements

Built on [ssh2](https://github.com/mscdex/ssh2), [xterm.js](https://xtermjs.org),
[Electron](https://www.electronjs.org), [React](https://react.dev) and [Vite](https://vite.dev).
The palette is [Tokyo Night](https://github.com/enkia/tokyo-night-vscode-theme).

## License

[MIT](LICENSE) © numberqq
