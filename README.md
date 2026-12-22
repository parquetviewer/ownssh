<div align="center">

<img src="assets/icon.png" width="112" alt="OwnSSH">

# OwnSSH

**A desktop SSH & SFTP client that keeps your servers in a vault only your own devices can open.**

Tabbed terminals and file panes in a splittable layout — with an end-to-end encrypted server list
that syncs between your machines through a server you already own. No subscription, no cloud, no middleman.

[![License](https://img.shields.io/badge/License-MIT-1b1b1d?style=flat-square)](LICENSE)
![Platform](https://img.shields.io/badge/Windows%20%C2%B7%20macOS-1b1b1d?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-2024-5cc8be?style=flat-square&logo=rust&logoColor=white)
![egui](https://img.shields.io/badge/egui-0.37-5cc8be?style=flat-square)
![Tokio](https://img.shields.io/badge/Tokio-1-5cc8be?style=flat-square)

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

- A real SSH shell per tab — [russh](https://github.com/Eugeny/russh) for the connection and [alacritty_terminal](https://github.com/alacritty/alacritty) as the terminal emulator.
- **The pty gets the right size from the first byte.** The size is measured before connecting and after
  the fonts finish loading, so full-screen programs — `htop`, `btop`, `vim`, `tmux` — open correctly
  instead of squeezing themselves into a default 80×24.
- `Ctrl`+`Shift`+`C` / `Ctrl`+`Shift`+`V` copy and paste; plain `Ctrl`+`C` still sends `SIGINT` to the
  remote process. Pasted blocks are wrapped in bracketed paste when the remote shell asked for it, so a
  multi-line paste lands on the prompt instead of scattering.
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

Dragging **out of the window** onto the desktop or Explorer is not supported (the GUI toolkit cannot start
an OS drag): use the download button. Dragging between panes, and dropping files from the OS **into**
a pane, both work.

### Local folders

- **Open any folder on this machine in a pane of its own** — the folder icon in the sidebar, or a
  tab's context menu for one split off to the right, next to the server you are working on.
- The same list, sorting, multi-select, rename, delete, and new-folder as the remote side; on Windows
  there is a drive picker beside the path box.
- Drag files between a local pane and any other pane — dropping on a folder row puts them inside it.
- Drop files **in** from the OS to copy them there.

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
  kept in the OS credential store (Windows Credential Manager, macOS Keychain).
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

Grab the latest build from the [**Releases**](https://github.com/numberqq/ownssh/releases) page. It is a
single executable — run it, no installer, no runtime to install.

> Windows SmartScreen will warn about an unsigned app. There is no code-signing certificate behind
> this project — build it from source if you would rather not take that on trust.

### Build from source

Requires a stable **Rust** toolchain ([rustup.rs](https://rustup.rs)) — on Windows that means the MSVC
target with the Visual Studio Build Tools.

```bash
git clone https://github.com/numberqq/ownssh.git
```

```bash
cd ownssh && cargo build --release
```

The binary is `target/release/ownssh` (`ownssh.exe` on Windows). There is nothing else to bundle.

### Coming from the Electron version

The vault format, the pairing code and the sync files are unchanged, so both versions can share one
sync folder. To move over: in the old app open **Sync → Reveal pairing code**; in the new one open
**Sync (the ⇅ button) → Use the key of another device**, paste it and press **Adopt**, pick the same
sync server and folder, and press **Sync now**. The server list arrives through the shared folder.
The new app keeps its data in `%APPDATA%\OwnSSH` and its root key in the Windows Credential Manager
(Keychain on macOS) — it never touches the old app's files.

---

## Settings

The gear button, top left of the sidebar:

- **Connection proxy (SOCKS5).** Every SSH connection goes out through a local SOCKS5 proxy when one
  is listening — `127.0.0.1:2081` by default — and directly otherwise. Whether it is listening is
  decided per connection by simply trying the port, so starting or stopping the proxy takes effect on
  the next connect. Only a closed port means "no proxy": once something accepted the connection, a
  failure is reported as is rather than quietly retried directly. Connections to this machine never use
  it. The address and port can be changed, or the proxy switched off.

---

## Development

```bash
cargo run                      # debug build, opens the window
```

```bash
cargo test                     # unit tests, end-to-end tests, headless window tests
```

```bash
cargo test -- --ignored        # also the test that needs a real proxy on 127.0.0.1:2081
```

The tests do not need a network. `tests/e2e.rs` runs the real client against an **in-process SSH + SFTP
server** serving a temporary directory — authentication, the host key prompt, listing, transfers,
server-to-server copy and two-device sync. `tests/ui_drag.rs` drives the real window through egui frames
with synthetic pointer input. The crypto, pairing and sync code is checked against vectors produced by
the original Node implementation, so the two stay byte-compatible.

Developer aids: `OWNSSH_DATA_DIR` points the app at another data directory, `OWNSSH_DEMO=1` fills the
window with sample content, `OWNSSH_SCREENSHOT=file.png` saves one frame and exits.

---

## Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl`/`Cmd` + `Shift` + `E` | Open the companion tab (terminal ↔ SFTP) in a split to the right |
| `Ctrl` + `Shift` + `C` | Copy the terminal selection |
| `Ctrl` + `Shift` + `V` · `Ctrl` + `V` | Paste into the terminal |
| `Ctrl` + `C` | Passed through to the remote process as `SIGINT` |
| Click · `Ctrl`/`Cmd` + click · `Shift` + click | Select one · add to selection · select a range (file panes) |
| `Delete` · `F2` · `Ctrl` + `A` · `Backspace` | Delete · rename · select all · parent folder (file panes) |

`Ctrl`+`Shift`+`*` was chosen on purpose: a terminal cannot express it separately from `Ctrl`+`*`, so
intercepting it takes nothing away from the remote shell.

---

## How it is put together

One native process. The UI is [egui](https://github.com/emilk/egui) drawing on the main thread; all
networking and file work runs on a [tokio](https://tokio.rs) runtime, and the two talk through channels
and a wake-up callback — the UI never blocks on a connection.

Two kinds of connection: a **terminal** gets its own dedicated SSH connection for as long as its tab is
open, while **SFTP** shares a pool keyed by `(host, port, user, credential hash)` that closes after 30
seconds idle and retries an operation once on a fresh connection if the old one drops.

<details>
<summary><b>Project layout</b></summary>

```
src/
  main.rs                  window, runtime, single-instance lock
  lib.rs                   everything that is not pixels
  core.rs                  one handle: vault, host keys, SFTP pool, file watcher, sync schedule
  applog.rs                ownssh.log in the data folder
  net/
    ssh.rs                 the ONLY place an SSH connection is built (proxy, host key, auth)
    proxy.rs               SOCKS5 route + proxy settings
    known_hosts.rs         TOFU host key checks, known_hosts.json, the prompt round trip
    sftp.rs                pooled SFTP connections + single operations
    transfer.rs            recursive transfers: walk the tree, then move it; conflict naming
  files/
    local_fs.rs            the local half of a file pane
    file_watcher.rs        open a remote file → watch it → push it back
    unique_name.rs         the "keep both" naming rule, shared by both sides
  terminal/
    terminal.rs            SSH pty session feeding an alacritty_terminal emulator
    stream_filter.rs       keeps the emulator from wiping the screen on DECCOLM / DECSTR
  storage/
    vault.rs               root key, device identity, backup, adopting a foreign key
    crypto.rs              the encrypted container format (AES-256-GCM, HKDF)
    durable.rs             writes that survive a crash or a power cut
    key_backup.rs          the second copy of the root key
  devices/
    lan_pair.rs            "Connect a device": pairing over the local network with a six-digit code
    pairing.rs             the pairing-code format
    sync.rs                the file exchange loop over SFTP
    sync_model.rs          records, LWW merge, tombstones (pure)
  ui/
    app.rs                 window: sidebar, split tree, tab bar, modals
    layout.rs              the pane and tab tree (pure, unit-tested)
    term_view.rs           terminal drawing, keyboard and mouse → bytes
    box_draw.rs            box-drawing and block characters, drawn natively
    file_pane.rs           one file pane over two filesystems — remote and local
    sidebar.rs             server list / tiles, search
    dialogs.rs             server form, sync, settings, host key prompt
    theme.rs               palette, fonts, drawn icons
    widgets.rs             dialogs, buttons, progress bars, the server tag (see DESIGN.md)
    transfers.rs           every transfer of the window, wherever it was started
    server_order.rs        server list order: pinned, then last opened
    window_sizes.rs        remembered window sizes
tests/
  e2e.rs                   real client against an in-process SSH + SFTP server
  ui_drag.rs               the real window driven by synthetic pointer input
assets/
  icon.png                 window icon
  banner.svg               README banner
```

</details>

<details>
<summary><b>Conventions, if you are sending a patch</b></summary>

- `cargo fmt`-style Rust, comments in English, and a comment says *why*, not what.
- **A connection is only ever built in `ssh.rs`.** Never open a second kind of session somewhere else.
- **A new SFTP operation goes through `SftpPool::with_sftp`**, never its own connection.
- Anything that is not pixels lives in the library and gets a unit test; the UI stays thin.
- **Do not call `Response::dnd_release_payload` directly** — use `ui::take_drop`. egui removes the
  payload before checking its type, so a lookup for the wrong type destroys somebody else's drag.
- Button icons are drawn (`theme::paint_icon`), not typed: no font is guaranteed to have the glyph.
- Secrets only ever go through `vault.rs`. Anything written around the vault will not sync.

</details>

---

## What this protects you from — and what it does not

| Threat | Outcome |
|---|---|
| Someone watching the network between you and the sync host | **Protected** — SSH with a verified host key, over an end-to-end encrypted container |
| A hostile or compromised sync host | **Cannot read** it (AEAD), **cannot forge** it (no key), **can delete** it — availability, so keep a backup. Replaying an old copy is refused by the `seq` counter |
| A leaked pairing string | **Full compromise** of both the vault and the host it names. Rotate the root key and change every SSH password |
| A stolen, powered-off laptop | **Protected** — the root key sits in the OS credential store, bound to your OS account |
| Malware running as you on an unlocked machine | **Not protected, and cannot be.** Anything with your privileges can call the same APIs. Stated plainly rather than papered over |
| Metadata on the sync host — device count, file sizes, write frequency | **Visible.** Accepted as a trade-off |

**Deliberately not built:** a sync service with accounts, any home-grown cryptography (only AES-256-GCM and
HKDF-SHA256 from the RustCrypto crates), syncing of terminal history or logs, and multi-user sharing — the
scheme is symmetric and meant for the devices of one owner.

---

## Status and roadmap

Working today: terminals, SFTP, the pane layout, host key verification, the encrypted vault, device
pairing, the sync engine and the SOCKS5 proxy setting. Built and used on **Windows**; macOS compiles
the same code but has **not been verified** on real hardware.

- [ ] A verified macOS build.
- [ ] Dragging files out of the window to Explorer (needs a native drag-source integration).
- [ ] Sync UX: a status indicator, a device list with last-seen times, and a log of recent operations.
- [ ] Encrypted vault export and import as a single file — insurance against losing both machines.
- [ ] A management screen for trusted host keys.
- [ ] Persist the pane layout between launches. Right now it is memory-only and starts fresh.

---

## Contributing

Issues and pull requests are welcome. This is a personal project built for one person's daily use, so
the smallest useful patch is the one most likely to be merged — please open an issue before starting on
anything large. Read the conventions above first; they are the whole style guide.

---

## Acknowledgements

Built on [russh](https://github.com/Eugeny/russh), [egui](https://github.com/emilk/egui),
[alacritty_terminal](https://github.com/alacritty/alacritty) and [tokio](https://tokio.rs).
The palette is [Tokyo Night](https://github.com/enkia/tokyo-night-vscode-theme).

## License

[MIT](LICENSE) © numberqq
