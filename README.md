# AUTEVICO Bytestream

FTP client, download manager and website copier in one desktop program for
Windows 11, macOS and Linux. Built with [Tauri](https://tauri.app) and Rust.

The user interface is available in German, English, French, Italian, Dutch and
Spanish and follows the light or dark mode of the system.

## Features

**Files** – two-pane client for FTP, FTPS (explicit and implicit) and SFTP

- Site manager with groups; passwords are stored in the credential store of the
  operating system, never in a file
- Transfer queue with several connections, pause, resume and automatic retries
- Drag and drop between the panes and from the desktop
- Rename, delete, create folders and change permissions
- Unknown certificates and host keys are shown for confirmation and remembered;
  a changed identity causes a warning

**Downloads** – HTTP and HTTPS

- Several connections per file, resuming after interruptions and restarts
- Detects files that changed on the server between two attempts
- Optional SHA-256 or SHA-512 verification and speed limits

**Websites** – offline copies

- Follows links within a folder, server, domain or everywhere, up to a chosen depth
- Rewrites links in HTML and CSS, so that the copy works without a connection
- Filters with wildcards, limits for size and number of files
- Updates existing copies and continues stopped ones
- Respects `robots.txt` unless disabled

Pages that build their content with JavaScript in the browser cannot be copied
completely. The FTP queue is not kept after closing the program; downloads and
website projects are.

## Building

Required: [Rust](https://rustup.rs) 1.95 or newer, Node.js 24 or newer and the
[prerequisites of Tauri](https://tauri.app/start/prerequisites/).

```bash
npm ci
npx tauri dev     # run with automatic reload
npx tauri build   # create installers in target/release/bundle
```

Installers built from this repository are not signed. Windows and macOS therefore
display a warning when they are opened for the first time.

## Structure

| Path                     | Content                                                     |
| ------------------------ | ----------------------------------------------------------- |
| `crates/bytestream-core` | Engine: protocols, queues, downloads, mirroring. No UI code |
| `src-tauri`              | Desktop shell: commands, local files, credential store      |
| `src`                    | User interface in Svelte and TypeScript                     |
| `src/lib/i18n/locales`   | Translations                                                |

See [CONTRIBUTING.md](CONTRIBUTING.md) for tests and rules.
