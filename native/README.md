# OwnSSH — native Rust rewrite

A from-scratch Rust port of the Electron app in the repository root: no browser engine,
no Node. The vault, sync and pairing formats are **byte-compatible** with the Electron
build (checked by tests against vectors produced by the original Node code), so both
builds can share one sync folder on a server.

```
cargo run --release          # run
cargo test                   # 72 unit tests + 5 end-to-end tests
```

## Layout

| Module | What it does | Was |
|---|---|---|
| `crypto`, `vault`, `pairing`, `sync_model`, `sync`, `durable` | AES-256-GCM container, encrypted vault with backup/set-aside, pairing codes, last-writer-wins merge, sync through a server | `vault*.ts`, `sync*.ts`, `pairing.ts` |
| `known_hosts` | trust-on-first-use host keys, one prompt per host | `known-hosts.ts` |
| `proxy`, `ssh`, `sftp` | SOCKS5 on 127.0.0.1:2081 when listening; russh connection; pooled SFTP | `proxy.ts`, `ssh-*.ts` |
| `transfer`, `local_fs`, `file_watcher` | recursive transfers, conflicts, build-junk exclusion, open-and-watch | `sftp-transfer.ts`, `local-fs.ts`, `file-watcher.ts` |
| `terminal` | SSH pty + `alacritty_terminal` emulator | xterm.js |
| `ui/*` | egui: sidebar, split panes with tabs, terminal view, file panes, dialogs | React components |

`tests/e2e.rs` runs the real client against an in-process SSH + SFTP server (auth, host key
prompt, listing, upload/download, server-to-server copy, two-device sync).

## Differences from the Electron build

* The root key lives in the OS credential store (Windows Credential Manager / macOS Keychain)
  through `keyring`, not Electron's `safeStorage`. Data directory: `%APPDATA%\OwnSSH`.
  **Migration:** in the Electron app reveal the pairing code, paste it here under *Sync → Use the
  key of another device*, then *Sync now* — the server list arrives through the shared folder.
* Dragging files **out** of the window to Explorer is not implemented (egui cannot start an OS
  drag). Use the download button; dragging between panes and dropping OS files in both work.
* Server icons are drawn from a smaller glyph set.

Developer aids: `OWNSSH_DATA_DIR` picks another data directory; `OWNSSH_DEMO=1` fills the
window with sample content; `OWNSSH_SCREENSHOT=file.png` saves a frame and exits.
