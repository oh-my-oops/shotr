---
name: release
description: Cut a shotr release — write the CHANGELOG section, then run scripts/release.sh (clippy + tests, version bump, tag, Linux .tar.gz/.deb/.rpm built in Ubuntu 24.04 and install-tested per distro, Windows .zip + setup.exe, macOS .dmg built on the Mac over SSH, GitHub Release, pkg.ohmyoops.org) and verify the result, including the Homebrew cask. Use when the user asks to "release", "cắt release", "phát hành shotr", or invokes /release.
---

# Release shotr

`scripts/release.sh` does the mechanical work. This skill adds what a script cannot: the
release notes, the go/no-go check with the user, and the verification afterwards.

Releases are built on this machine, not by GitHub Actions: `.github/workflows/build.yml`
runs only on pull requests and by hand, so a tag push builds nothing there.

## Inputs

`patch` (default), `minor`, `major`, or an explicit `vX.Y.Z`. The base version is the higher
of the latest `v*` tag and `version` in `Cargo.toml`.

## 1. Pre-flight (stop on any failure, show the fix)

Run in parallel:

- `git rev-parse --abbrev-ref HEAD` → `main`; `git status --short --untracked-files=no` → empty.
  Work in progress is the user's: never commit or stash it on their behalf — ask.
- `gh auth status`.
- `. ~/.config/shotr/release.env && ssh -o BatchMode=yes "$MAC_HOST" true` → the Mac must
  answer, else offer `--no-mac`. `MAC_HOST` lives only in that file, never in git.
- On the CachyOS PC, crash logging must be on before any cargo build (PPM memory
  "cachyos-hard-crash-2026-11-27-crash-logging").

## 2. Plan + confirm

Compute the target version, list `git log <last tag>..HEAD --oneline`, show a one-line plan
(`v0.1.0 → v0.1.1 (patch): GitHub Release + pkg repo + cask`) and wait for the user's yes.
Publishing is outward-facing.

## 3. CHANGELOG

Prepend a section to `CHANGELOG.md`, in English like everything else in this repository:

```markdown
## vX.Y.Z [YYYY-MM-DD]

<1–2 sentences: what users get>

### Added / Fixed / Changed
```

Read the diffs (`git show <sha>`), not just commit subjects. Write for users, not developers.
Commit it alone: `git commit -m "CHANGELOG vX.Y.Z" CHANGELOG.md`.

## 4. Dry run, then the real run

```sh
systemd-run --user --scope -p MemoryMax=16G scripts/release.sh vX.Y.Z --dry-run -y
systemd-run --user --scope -p MemoryMax=16G scripts/release.sh vX.Y.Z -y
```

Run both in the background (~20 min the first time). Output: `dist/vX.Y.Z/build.log`.
Cargo is held to 4 jobs; the Linux build container to 16 GB. If the real run fails before
pushing, the script deletes the tag and undoes the release commit by itself; fix and rerun.

A distro whose install test fails is left out of pkg.ohmyoops.org and named in a warning —
read it, and say so in the report.

## 5. Verify (every time)

- `gh release view vX.Y.Z --repo oh-my-oops/shotr --json assets,body` → `.tar.gz`, `.deb`,
  `.rpm`, `-windows-x64.zip`, `-setup.exe`, `-macos.dmg`, `SHA256SUMS`; body is the CHANGELOG
  section. The script already re-downloaded every file and checked it against SHA256SUMS.
- `curl -s https://pkg.ohmyoops.org/apt/dists/noble/main/binary-amd64/Packages | grep -A1 '^Package: shotr'`
  and `curl -s https://pkg.ohmyoops.org/rpm/fedora45/x86_64/repodata/repomd.xml` (the script
  checks apt itself). Never print or commit the R2 keys in `~/.config/oh-my-oops/r2.env`.
- Homebrew: `Casks/shotr.rb` in oh-my-oops/homebrew-tap (`~/Projects/homebrew-tap`) is bumped by
  that repo's scheduled workflow within 3 hours. To do it now: `scripts/bump.sh shotr` there,
  commit, push. To test on the Mac, install into a scratch directory and **always** set
  `HOMEBREW_NO_AUTOREMOVE=1` when uninstalling — without it brew once removed the user's own
  packages:

  ```sh
  brew install --cask oh-my-oops/tap/shotr --appdir=/tmp/shotr-cask
  HOMEBREW_NO_AUTOREMOVE=1 brew uninstall --cask shotr
  ```

## Final report

Short: tag, release URL, asset list with sizes, which distros got packages, cask state.

## Never

- Never commit `dist/`.
- Never run without the user's yes, never with `--no-verify` or a forced push.
- Never edit vgo's `packaging/publish-repo.sh` or `sync-r2.sh` from here; if they fail, stop
  the repo step and report.
