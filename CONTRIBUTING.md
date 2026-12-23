# Contributing to Read Your Vid

## Development setup

Install the Rust toolchain pinned in `rust-toolchain.toml` (rustup installs it on first build) and put `yt-dlp` on your `PATH`. The project is tested with `yt-dlp` 2026.12.12, and the Android app pins that version.

## Build and test

Run the verification suite before opening a pull request:

```bash
scripts/verify.sh          # fmt, clippy -D warnings, build, test
scripts/verify.sh status   # resolved root, stack, checks
```

Tests are offline and deterministic. A fake `yt-dlp` on the child `PATH` and a loopback mock model server stand in for the network, so the suite needs no real YouTube access, API key, or internet connection.

## Git flow

- `main` is production. Do not push to it directly or open feature pull requests against it. It receives release merges from `develop`. Version tags `v*` on `main` trigger `.github/workflows/release.yml`.
- `develop` is the integration branch and the default pull request base for `feat/<slice>`, `fix/<topic>`, `chore/<topic>`, and `docs/<topic>` branches.
- Create feature branches from `develop` and open pull requests against `develop`.
- Promote a release or hotfix from `develop` to `main` only when a release is requested.
- Protect `main` and `develop` in GitHub repository settings to require pull requests and passing checks.

## Pull requests

- Keep diffs focused on one feature or fix. Do not reformat or rename unrelated code.
- Use Conventional Commits, for example `feat: add destination language selection` or `fix: clamp section concurrency`.
- Name branches `feat/<slice>` for features, `fix/<topic>` for fixes, `chore/<topic>` for maintenance, and `docs/<topic>` for documentation.
- Target `develop` with pull requests. Never merge a feature branch into `main`.
- Update tests when behavior changes, and make sure `scripts/verify.sh` exits 0 with no new warnings.

## Secrets and local files

Never commit `readyourvid.toml`, profile configs such as `readyourvid.opencode.toml`, `*.auth.json`, `*.auth.json.lock`, or any API key or token. Keep credentials outside the repository where possible, for example at `~/.readyourvid/readyourvid.opencode.toml`.

## Reporting security issues

Do not open a public issue for a security vulnerability. Follow [SECURITY.md](SECURITY.md) to report it privately.
