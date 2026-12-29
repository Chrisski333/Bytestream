# AUTEVICO Bytestream

FTP client, download manager and website copier in one desktop program for
Windows 11, macOS and Linux. Built with [Tauri](https://tauri.app) and Rust.

The user interface is available in German, English, French, Italian, Dutch and
Spanish and follows the light or dark mode of the system.

## Features

**Files** – two-pane client for FTP, FTPS (explicit and implicit) and SFTP

- Site manager with groups; passwords are stored in the credential store of the
  operating system, never in a file
- Transfer queue with several connections, pause, resume and automatic retries;
  unfinished transfers are kept when the program is closed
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
- Opens pages with JavaScript in an invisible browser window, so that content
  loaded later is copied, too
- Filters with wildcards, limits for size and number of files
- Updates existing copies and continues stopped ones
- Respects `robots.txt` unless disabled

A copy contains what a visitor sees after opening a page. Content that appears
only after a click without having an address of its own, or after a login, is not
part of it. While a page is open in the browser window, it loads its embedded
files itself; filters, pauses and `robots.txt` apply to the copied addresses only.

Nothing starts by itself after a restart. Continue the queue with "Resume all";
passwords that are not saved in the site manager have to be entered again.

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

## License

Copyright (C) 2026 The AUTEVICO Bytestream contributors

This program is free software: you can redistribute it and/or modify it under the
terms of the GNU General Public License, version 3, as published by the Free
Software Foundation. It is distributed in the hope that it will be useful, but
WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or
FITNESS FOR A PARTICULAR PURPOSE. See [LICENSE](LICENSE) for details.
