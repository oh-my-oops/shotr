# Packaging

One script per platform. Each writes into `dist/` and each is safe to run
repeatedly.

| Script | Runs on | Produces |
|---|---|---|
| `build-linux.sh` | Linux | `.tar.gz` (binary + `install.sh`), plus `.deb` and `.rpm` when `dpkg-deb` / `rpmbuild` are present |
| `build-windows.sh` | Windows, or Linux with mingw-w64 | `.zip`, plus `setup.exe` when `makensis` is present |
| `build-macos.sh` | macOS only | universal `.app` inside a drag-to-install `.dmg` |
| `install-macos.sh` | macOS only | copies that `.app` into `/Applications` |

Each platform has exactly one artefact that always builds — the tarball, the
zip, the dmg — and the packaged forms are conditional on a tool being there.
That is deliberate: a release must not fail because a runner image dropped
`rpmbuild`. It is also why a skipped package is easy to miss, and NSIS was
skipped in CI for months with the line scrolling past unread.

`shotr.desktop.in` is the launcher entry, in one place. `install.sh` renders it
against `~/.local/bin`, the `.deb` and `.rpm` against `/usr/bin`. Three copies
of that file would have disagreed within a release.

`install.sh` renders it a fourth way, into `~/.config/autostart`, so the tray is
there at the next login — on by default, because on Linux the tray menu is the
only door to capturing, opening a file or pasting, and an app that is not
running cannot be reached at all. `--no-autostart` skips it, and on a re-install
removes one that is already there; `--uninstall` takes it with everything else.

Three keys differ from the launcher entry, and the script says why at the point
it changes them. The one worth repeating here is `StartupNotify`: the daemon
opens no window, so leaving it on makes the session wait for launch feedback
that never comes. `install.sh` refuses to write the file at all if the template
has stopped carrying that key, rather than inherit it silently.

The packages deliberately ship no autostart entry. `install.sh` is one person
installing for themselves; a `.deb` that dropped a file into `/etc/xdg/autostart`
would start shotr for every account on the machine, which is not the same
decision and not one a package should make on its own.

## Build dependencies

Windows and macOS need a Rust toolchain and nothing else. Linux additionally
needs headers for the libraries xcap links — `libpipewire-0.3`, `libdrm` and
`gbm`:

```bash
sudo apt-get install -y libpipewire-0.3-dev libdrm-dev libgbm-dev   # Debian/Ubuntu
sudo pacman -S pipewire libdrm mesa                                 # Arch
```

Any desktop distribution has all three already, which is why this went unnoticed
until a CI runner — which has none of them — tried to compile `libspa-sys`.

## Cutting a release

`scripts/release.sh` cuts one from a developer's machine (the `/release` skill
in `.claude/skills/release` walks through it):

```bash
scripts/release.sh v0.1.0 --dry-run -y   # build and test everything, publish nothing
scripts/release.sh v0.1.0 -y             # tag, push, GitHub Release, pkg.ohmyoops.org
```

It runs clippy and the tests, writes the version into `Cargo.toml`, tags, then
calls the three scripts above: `build-linux.sh` inside an Ubuntu 24.04
container, `build-windows.sh` here, `build-macos.sh` on a Mac over SSH
(`MAC_HOST` in `~/.config/shotr/release.env`). The notes are the version's
section of `CHANGELOG.md`.

The Linux binary is built on Ubuntu 24.04 because it has the oldest glibc of the
distributions served: a binary linked on a rolling distribution asks for symbols
24.04 does not have and refuses to start there. The `.deb` and `.rpm` are then
installed in a clean container of every distribution the shared repository
serves, and only those that install and start are published there.

`.github/workflows/build.yml` no longer reacts to tags or releases — it would
build the same files again and upload them over the ones the script attached.
It runs on pull requests, and by hand when a Mac is not at hand.

Every script reads the version from `Cargo.toml` and none of them looks at the
tag, which is why the version bump and the tag happen in the same step.

## Why these formats

**Linux: a tarball, not an AppImage.** shotr links only libraries any desktop
already has, so bundling a runtime would add tens of megabytes and a FUSE
dependency to solve a problem it does not have. `install.sh` inside the tarball
places the binary, icons and desktop entry under `~/.local`, no root needed.

**Windows: zip first, installer second.** The zip is the artefact that always
builds; NSIS is optional so a missing `makensis` cannot fail a release. The
installer is per-user (`RequestExecutionLevel user`) — screen capture needs no
elevation, and asking for it would be a bad look for a screenshot tool.

**macOS: universal binary.** Two `cargo build`s joined with `lipo`, so one
download covers Intel and Apple Silicon. `Info.plist` carries
`NSScreenCaptureUsageDescription`; without it the permission prompt appears
with no explanation and people deny it.

## Cross-compiling

Windows can be built from Linux — that is how it is checked during development:

```bash
sudo pacman -S mingw-w64-gcc          # or your distro's equivalent
cargo check --target x86_64-pc-windows-gnu
```

macOS cannot. It needs Apple's SDK, which is not redistributable, so CI builds
it on a real macOS runner. Do not add an `osxcross` step.

## Signing

Neither the Windows nor the macOS artefact is signed. Both systems will warn on
first launch. Signing needs paid certificates:

- **macOS** — `codesign --deep --force --sign "Developer ID Application: NAME"`,
  then `xcrun notarytool submit` for notarisation.
- **Windows** — `signtool sign /fd sha256 /a shotr-setup.exe`.

Until then the honest thing is to say so in the release notes rather than let
users hit a scary dialog with no warning.

### Developing on macOS: sign anyway, or fight TCC forever

A paid certificate is needed to *ship*. Keeping macOS permissions while you work
needs only a free self-signed one, and without it the loop is maddening: macOS
records a Screen Recording or Files-and-Folders grant against the code
signature, the linker's ad-hoc signature is computed from the binary's own
bytes, so **every rebuild is a different app** and every permission has to be
granted again. Granting it harder does not help — it was never the same app
twice.

Make the certificate once, in Keychain Access → Certificate Assistant → Create a
Certificate: any name, *Self Signed Root*, certificate type **Code Signing**.
Then:

```bash
export SHOTR_SIGN_IDENTITY="shotr-dev"   # whatever you named it
bash packaging/build-macos.sh
```

`build-macos.sh` signs with it when that variable is set and stays ad-hoc when
it is not, so CI is unaffected. If permissions were already granted to the
ad-hoc builds, clear the stale entries once with
`tccutil reset ScreenCapture dev.shotr.app` before granting again.

**Then quit shotr from its own menu, and only then start it again.** macOS
decides Screen Recording once per process and caches the answer for that
process's lifetime, so a daemon that was already running when the switch was
flipped stays denied — and since every shot is a *child* of that daemon, every
shot re-asks. The permission panel lists shotr as allowed throughout, which
makes it look as though the grant is being ignored. It is not: the running
process predates it.

Quitting is the part that catches people, and it caught us:

- **Opening the app again does not restart it.** The second launch hands its
  request to the daemon over the socket and exits, so the old, denied process is
  still the one taking your screenshots. Nothing on screen says so.
- **The daemon is `Accessory`,** so it has no Dock icon to quit, does not appear
  in cmd+tab, and Force Quit does not list it.

Its tray menu's *Quit* is the only way out, or `pkill -f MacOS/shotr` from a
terminal. Grant the permission, quit it *properly*, start it again — in that
order, or the grant never reaches a process that can use it.
