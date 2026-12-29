# Contributing

## Rules

1. **Comments are written in English and are extensive.** Every module, type and
   non-trivial function explains its purpose; comments inside of functions explain
   why something is done. This also applies to every later change.
2. **No personal data.** This repository is public. Names, e-mail addresses, real
   host names, local paths, passwords and keys must not appear in code, tests,
   screenshots, logs or commit messages. Use `example.org` and `127.0.0.1`.
3. **Six languages.** A new text is added to all files in `src/lib/i18n/locales`.
   A test compares their keys and placeholders.
4. **Untrusted input.** Names and paths sent by servers go through `names.rs`
   before they are used on the local disk.
5. Errors that reach the user have an `ErrorCode` and a translation
   `error.<code>`; log lines have a translation `log.<key>`.
6. **License.** The program is licensed under the GNU General Public License,
   version 3 (`GPL-3.0-only`). Contributions are accepted under the same license;
   new dependencies must be compatible with it.

## Checks

```bash
npm run format:check
npm run check
npm test
npm run build
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The test `renderer` opens a real browser window and is skipped on Linux systems
without a display. There, run it with `xvfb-run cargo test -p bytestream`.

Tests against real servers need Linux. The script creates a user with a publicly
known password, so run it only in a container or virtual machine:

```bash
sudo scripts/start-test-servers.sh
cargo test -p bytestream-core --test servers -- --ignored
```

## Releases

Set the same version in `Cargo.toml` and `package.json`, then push a tag such as
`v0.2.0`. The workflow creates a draft release with all installers.
