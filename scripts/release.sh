#!/usr/bin/env bash
# Cut a shotr release on this machine, or on the self-hosted runner here (--from-tag):
#   clippy + test → version bump → commit + tag → Linux .tar.gz/.deb/.rpm (built in an
#   Ubuntu 24.04 container) → install-test them on every distro the shared repo serves →
#   Windows .zip + setup.exe → macOS .dmg (built on the Mac over SSH) → push → GitHub
#   Release → shared package repo https://pkg.ohmyoops.org (apt + dnf).
#
#   scripts/release.sh [patch|minor|major|vX.Y.Z] [--dry-run] [--tag-only] [--no-mac] [--no-win] [--no-repo] [-y]
#   scripts/release.sh --from-tag vX.Y.Z [--dry-run] [--no-mac] [--no-win] [--no-repo]
#
#   patch (default) 0.1.0 → 0.1.1 · minor → 0.2.0 · major → 1.0.0 · or an explicit vX.Y.Z.
#   With no tag yet, patch releases the version Cargo.toml already has.
#   --dry-run  build and check the working tree as it is; no commit, tag, push or upload
#   --tag-only only bump the version, commit, tag and push (seconds); CI builds and publishes
#   --from-tag build and publish the existing tag vX.Y.Z; HEAD must be at that tag. The
#              self-hosted runner runs this from .github/workflows/release.yml on a new v* tag.
#   --no-mac   skip the macOS .dmg (Mac off, or unreachable)
#   --no-win   skip the Windows .zip and setup.exe
#   --no-repo  do not publish the .deb/.rpm to pkg.ohmyoops.org
#   -y         do not ask for confirmation
#
# Everyday release: `scripts/release.sh patch --tag-only` here; the self-hosted runner
# (label home, on this PC) sees the tag, builds everything and publishes it.
#
# Release notes are the "## vX.Y.Z" section of CHANGELOG.md; without one GitHub writes
# them from the commit list.
#
# Local settings, never in git: ~/.config/shotr/release.env holds MAC_HOST=user@host.
# The package repo is signed and uploaded with vgo's scripts (VGO_DIR, default
# ~/Projects/vgo), which read the R2 keys from ~/.config/oh-my-oops/r2.env.
set -euo pipefail

REPO=oh-my-oops/shotr
[[ -f ~/.config/shotr/release.env ]] && . ~/.config/shotr/release.env
MAC_HOST=${MAC_HOST:-}
VGO_DIR=${VGO_DIR:-$HOME/Projects/vgo}
CACHE=${XDG_CACHE_HOME:-$HOME/.cache}/shotr-release
# The PC this runs on has died under unbounded parallel builds; four jobs is the limit
# it has been stable at.
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}

# The binary is built on the oldest glibc any target distro has: a binary linked on a
# rolling distro needs symbols Ubuntu 24.04 does not have yet, and fails to start there.
BUILD_IMAGE=docker.io/library/ubuntu:24.04
# Every distro the shared repo serves a .deb or .rpm to, and the image each is tested in.
# One .deb and one .rpm cover them all; a distro is published only once the package has
# installed and started there.
TEST_DISTROS="ubuntu24.04 ubuntu26.04 debian13 fedora45"
test_image() {
  case $1 in
    ubuntu24.04) echo docker.io/library/ubuntu:24.04 ;;
    ubuntu26.04) echo docker.io/library/ubuntu:26.04 ;;
    debian13)    echo docker.io/library/debian:13 ;;
    fedora45)    echo docker.io/library/fedora:45 ;;
  esac
}

RED='\033[0;31m' GREEN='\033[0;32m' YELLOW='\033[1;33m' CYAN='\033[0;36m' NC='\033[0m'
info() { echo -e "${CYAN}▸${NC} $*"; }
ok()   { echo -e "${GREEN}✓${NC} $*"; }
warn() { echo -e "${YELLOW}!${NC} $*"; }
fail() {
  echo -e "${RED}✗${NC} $*" >&2
  # In CI the job log is all anyone sees: show the end of the build log too.
  if (( ${FROM_TAG:-0} )) && [[ -f ${LOG:-} ]]; then tail -n 80 "$LOG" >&2; fi
  exit 1
}

BUMP=patch DRY=0 NO_MAC=0 NO_WIN=0 NO_REPO=0 YES=0 TAG_ONLY=0 FROM_TAG=0
for a in "$@"; do
  case "$a" in
    patch|minor|major|v[0-9]*.[0-9]*.[0-9]*) BUMP=$a ;;
    --dry-run)  DRY=1 ;;
    --tag-only) TAG_ONLY=1 ;;
    --from-tag) FROM_TAG=1 YES=1 ;;
    --no-mac)   NO_MAC=1 ;;
    --no-win)   NO_WIN=1 ;;
    --no-repo)  NO_REPO=1 ;;
    -y)         YES=1 ;;
    *) fail "Unknown argument: $a (see the top of scripts/release.sh)" ;;
  esac
done

(( TAG_ONLY && FROM_TAG )) && fail "--tag-only and --from-tag do not go together"
(( TAG_ONLY && DRY )) && fail "--tag-only and --dry-run do not go together"
if (( FROM_TAG )) && [[ $BUMP != v* ]]; then fail "--from-tag needs a tag of the form vX.Y.Z"; fi

cd "$(git rev-parse --show-toplevel)"

# ── Pre-flight ───────────────────────────────────────────────────────
for c in git cargo podman sha256sum curl; do
  command -v "$c" >/dev/null || fail "Missing command: $c"
done
# --tag-only builds nothing here: CI checks what the build needs.
if (( ! NO_WIN && ! TAG_ONLY )); then
  command -v x86_64-w64-mingw32-gcc >/dev/null || fail "Missing mingw-w64-gcc for the Windows build, or use --no-win"
  command -v zip >/dev/null || fail "Missing zip for the Windows build, or use --no-win"
fi
if (( ! NO_MAC && ! TAG_ONLY )); then
  [[ -n $MAC_HOST ]] || fail "Set MAC_HOST=user@host in ~/.config/shotr/release.env, or use --no-mac"
  if ! ssh -o BatchMode=yes -o ConnectTimeout=10 "$MAC_HOST" true 2>/dev/null; then
    (( FROM_TAG )) &&
      fail "Cannot SSH into the Mac ($MAC_HOST): turn the Mac on, then re-run this job (nothing was built or published)"
    fail "Cannot SSH into the Mac ($MAC_HOST), or use --no-mac"
  fi
fi
if (( ! NO_REPO && ! TAG_ONLY )); then
  [[ -x $VGO_DIR/packaging/publish-repo.sh && -x $VGO_DIR/packaging/sync-r2.sh ]] ||
    fail "vgo's repo scripts are not at $VGO_DIR/packaging (set VGO_DIR), or use --no-repo"
  gpg --list-secret-keys "$(cat "$VGO_DIR/packaging/repo/signing-key.fpr")" >/dev/null 2>&1 ||
    fail "This machine lacks the GPG key that signs pkg.ohmyoops.org, or use --no-repo"
  (( DRY )) || [[ -r ${R2_ENV_FILE:-$HOME/.config/oh-my-oops/r2.env} || -n ${R2_ACCESS_KEY_ID:-} ]] ||
    fail "No R2 keys (~/.config/oh-my-oops/r2.env), or use --no-repo"
fi
if (( FROM_TAG )); then
  # CI checks out the tag itself (detached HEAD): build exactly that commit.
  [[ $(git rev-parse HEAD) == $(git rev-parse -q --verify "$BUMP^{commit}") ]] ||
    fail "HEAD is not at tag $BUMP"
  if (( ! DRY )); then
    command -v gh >/dev/null || fail "Missing gh (GitHub CLI)"
    gh auth status >/dev/null 2>&1 || fail "gh is not logged in (CI: set GH_TOKEN)"
  fi
elif (( ! DRY )); then
  if (( ! TAG_ONLY )); then
    command -v gh >/dev/null || fail "Missing gh (GitHub CLI)"
    gh auth status >/dev/null 2>&1 || fail "gh is not logged in: gh auth login"
  fi
  [[ $(git rev-parse --abbrev-ref HEAD) == main ]] || fail "Must be on main"
  if [[ -n $(git status --porcelain --untracked-files=no) ]]; then
    git status --short --untracked-files=no
    fail "Uncommitted changes (above). Commit or stash them first."
  fi
  git fetch -q origin main
  git merge-base --is-ancestor origin/main HEAD || fail "main lacks commits from origin/main: pull first"
fi

# ── Version ──────────────────────────────────────────────────────────
APP_VER=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
LATEST_TAG=$(git tag -l 'v*' --sort=-v:refname | head -1)
if (( FROM_TAG )); then
  NUM=${BUMP#v}
  [[ $APP_VER == "$NUM" ]] || fail "Tag $BUMP but Cargo.toml says version $APP_VER (the tag must come from --tag-only)"
  LATEST_TAG=$BUMP
elif [[ -z $LATEST_TAG && $BUMP == patch ]]; then
  NUM=$APP_VER
else
  BASE=$(printf '%s\n%s\n' "${LATEST_TAG#v}" "$APP_VER" | grep . | sort -V | tail -1)
  IFS=. read -r MA MI PA <<<"$BASE"
  case "$BUMP" in
    patch) NUM="$MA.$MI.$((PA + 1))" ;;
    minor) NUM="$MA.$((MI + 1)).0" ;;
    major) NUM="$((MA + 1)).0.0" ;;
    v*)    NUM=${BUMP#v} ;;
  esac
fi
NEW=v$NUM
if (( ! DRY && ! FROM_TAG )); then
  git rev-parse -q --verify "refs/tags/$NEW" >/dev/null && fail "Tag $NEW already exists"
  [[ -z $(git ls-remote --tags origin "refs/tags/$NEW") ]] || fail "Tag $NEW already exists on origin"
fi
# A dry run builds the tree as it is, so its files carry the version Cargo.toml has now.
VER=$( ((DRY)) && echo "$APP_VER" || echo "$NUM")

echo
echo -e "  ${CYAN}Release plan${NC}$( ((DRY)) && echo ' (dry run, nothing is published)')"
echo    "  ─────────────────────────────────────"
echo -e "  Version:  ${LATEST_TAG:-no tag yet} (Cargo.toml $APP_VER) → ${GREEN}$NEW${NC}"
echo    "  GitHub:   https://github.com/$REPO/releases/tag/$NEW"
if (( TAG_ONLY )); then
  echo  "  Builds:   CI (.github/workflows/release.yml) after the tag is pushed"
else
  echo  "  Linux:    .tar.gz .deb .rpm, install-tested on $TEST_DISTROS"
  echo  "  Windows:  $( ((NO_WIN)) && echo skipped || echo '.zip + setup.exe')"
  echo  "  macOS:    $( ((NO_MAC)) && echo skipped || echo ".dmg, built on $MAC_HOST")"
  echo  "  pkg repo: $( ((NO_REPO || DRY)) && echo 'not published' || echo 'https://pkg.ohmyoops.org (apt + dnf)')"
fi
echo    "  ─────────────────────────────────────"
if (( ! YES )); then
  read -rp "Go ahead? (y/N) " r
  [[ $r =~ ^[Yy]$ ]] || exit 0
fi

OUT=dist/$NEW
rm -rf "$OUT" && mkdir -p "$OUT"
LOG=$PWD/$OUT/build.log
: >"$LOG"

# ── Checks (--tag-only leaves them to CI) ────────────────────────────
if (( ! TAG_ONLY )); then
  info "cargo clippy + cargo test…"
  { cargo clippy --all-targets -- -D warnings && cargo test --release; } >>"$LOG" 2>&1 ||
    fail "clippy or tests failed, see $LOG"
  ok "Zero warnings, tests pass"
fi

# ── Bump, commit, tag (undone if anything fails before the push) ─────
PUSHED=0 TAGGED=0 COMMITTED=0
rollback() {
  (( TAGGED && ! PUSHED )) || return 0
  warn "Failed before the push: deleting tag $NEW$( ((COMMITTED)) && echo ' and undoing the release commit') (the version change stays in the working tree)."
  git tag -d "$NEW" >/dev/null 2>&1 || true
  if (( COMMITTED )); then git reset -q --soft HEAD~1 || true; fi
}
trap rollback EXIT

if (( FROM_TAG )); then
  REF=$NEW   # the tag CI checked out, already pushed
elif (( ! DRY )); then
  if [[ $NUM != "$APP_VER" ]]; then
    sed -i "0,/^version = \".*\"/s//version = \"$NUM\"/" Cargo.toml
    # Only the shotr entry: the lock file holds hundreds of other `version =` lines.
    sed -i "/^name = \"shotr\"$/{n;s/^version = \".*\"/version = \"$NUM\"/}" Cargo.lock
    grep -q "^version = \"$NUM\"" Cargo.toml || fail "Could not write the version into Cargo.toml"
    git add Cargo.toml Cargo.lock
    git commit -q -m "Release $NEW"
    COMMITTED=1
  fi
  git tag -a "$NEW" -m "shotr $NEW"
  TAGGED=1
  ok "Tag $NEW$( ((COMMITTED)) && echo ' + version commit') (not pushed)"
  REF=$NEW
else
  # Snapshot the working tree as it is, new files included (ignored ones excluded).
  IDX=$(mktemp)
  cp "$(git rev-parse --git-path index)" "$IDX"
  GIT_INDEX_FILE=$IDX git add -A
  REF=$(GIT_INDEX_FILE=$IDX git write-tree)
  rm -f "$IDX"
fi

if (( TAG_ONLY )); then
  info "Pushing main + tag $NEW…"
  git push -q origin main
  git push -q origin "$NEW"
  PUSHED=1
  trap - EXIT
  echo
  ok "Pushed tag $NEW. CI builds and publishes it:"
  echo "  https://github.com/$REPO/actions/workflows/release.yml"
  exit 0
fi

WORK=$(mktemp -d "${TMPDIR:-/tmp}/shotr-release.XXXXXX")
SRC=$WORK/src.tar.gz
git archive --format=tar.gz --prefix=shotr/ -o "$SRC" "$REF"
ASSETS=()

# ── Linux: build in Ubuntu 24.04 ─────────────────────────────────────
info "Linux build in $BUILD_IMAGE (first run downloads a toolchain)…"
mkdir -p "$CACHE"/linux/{cargo,rustup,target} "$WORK/linux"
podman run --rm -q --memory=16g \
  -e CARGO_BUILD_JOBS -e DEBIAN_FRONTEND=noninteractive \
  -v "$SRC:/src.tar.gz:ro" -v "$WORK/linux:/out" \
  -v "$CACHE/linux/cargo:/root/.cargo" -v "$CACHE/linux/rustup:/root/.rustup" \
  -v "$CACHE/linux/target:/b/target" \
  "$BUILD_IMAGE" bash -c '
    set -e
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends ca-certificates curl build-essential pkg-config \
      clang libclang-dev libgtk-3-dev libpipewire-0.3-dev libdrm-dev libgbm-dev dpkg-dev rpm file >/dev/null
    command -v /root/.cargo/bin/rustup >/dev/null ||
      curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none >/dev/null
    export PATH=/root/.cargo/bin:$PATH
    tar -xzf /src.tar.gz -C /b --strip-components=1 && cd /b
    rustup toolchain install >/dev/null 2>&1   # the version rust-toolchain.toml names
    bash packaging/build-linux.sh
    cp dist/*.tar.gz dist/*.deb dist/*.rpm /out/' >>"$LOG" 2>&1 || fail "Linux build failed, see $LOG"
for f in "shotr-$VER-linux-x86_64.tar.gz" "shotr_${VER}_amd64.deb" "shotr-$VER.x86_64.rpm"; do
  [[ -f $WORK/linux/$f ]] || fail "The Linux build did not produce $f, see $LOG"
  cp "$WORK/linux/$f" "$OUT/" && ASSETS+=("$OUT/$f")
done
ok "Linux: .tar.gz .deb .rpm"

# ── Linux: install the packages on every distro ──────────────────────
# A clean container per distro: the package has to bring in every library the binary
# needs (ldd finds them all), put the launcher and icons in place, and start.
CHECK='set -e
test -x /usr/bin/shotr
if ldd /usr/bin/shotr | grep "not found"; then echo "missing libraries"; exit 1; fi
/usr/bin/shotr --help >/dev/null
test -f /usr/share/applications/shotr.desktop
test -f /usr/share/icons/hicolor/256x256/apps/shotr.png
echo OK'
PKGS=$OUT/pkgs
PASSED=() FAILED=()
for d in $TEST_DISTROS; do
  case $d in
    fedora*) pkg=shotr-$VER.x86_64.rpm; install="dnf -y -q install /p/$pkg >/dev/null" ;;
    *)       pkg=shotr_${VER}_amd64.deb
             install="export DEBIAN_FRONTEND=noninteractive; apt-get update -qq && apt-get install -y -qq /p/$pkg >/dev/null" ;;
  esac
  if podman run --rm -q -v "$PWD/$OUT:/p:ro" "$(test_image "$d")" bash -c "$install && $CHECK" >>"$LOG" 2>&1; then
    mkdir -p "$PKGS/$d" && cp "$OUT/$pkg" "$PKGS/$d/"
    PASSED+=("$d")
  else
    FAILED+=("$d")
  fi
done
(( ${#PASSED[@]} )) || fail "The packages installed on no distro, see $LOG"
ok "Packages install and start on: ${PASSED[*]}"
(( ${#FAILED[@]} == 0 )) || warn "Failed on, and left out of the repo: ${FAILED[*]} (see $LOG)"

# ── Windows ──────────────────────────────────────────────────────────
if (( ! NO_WIN )); then
  info "Windows build (mingw-w64)…"
  # NSIS comes from a container rather than the host, which does not carry it. The
  # repository is mounted at its own path because shotr.nsi resolves paths against itself.
  SHIM=$WORK/bin
  mkdir -p "$SHIM"
  cat >"$SHIM/makensis" <<'SH'
#!/usr/bin/env bash
exec podman run --rm -q -v "$PWD:$PWD" -w "$PWD" docker.io/library/debian:13 bash -c \
  'apt-get update -qq && apt-get install -y -qq nsis >/dev/null && makensis "$@"' makensis "$@"
SH
  chmod +x "$SHIM/makensis"
  PATH=$SHIM:$PATH bash packaging/build-windows.sh >>"$LOG" 2>&1 || fail "Windows build failed, see $LOG"
  for f in "shotr-$VER-windows-x64.zip" "shotr-$VER-setup.exe"; do
    [[ -f dist/$f ]] || fail "The Windows build did not produce $f, see $LOG"
    cp "dist/$f" "$OUT/" && ASSETS+=("$OUT/$f")
  done
  ok "Windows: .zip + setup.exe"
fi

# ── macOS, on the Mac ────────────────────────────────────────────────
if (( ! NO_MAC )); then
  info "macOS build on $MAC_HOST (a few minutes)…"
  mkdir -p "$WORK/mac"
  tar -xzf "$SRC" -C "$WORK/mac"
  rsync -az --delete --exclude target --exclude dist "$WORK/mac/shotr/" "$MAC_HOST:shotr-build/" >>"$LOG" 2>&1 ||
    fail "Could not copy the source to the Mac, see $LOG"
  ssh "$MAC_HOST" 'export PATH=$HOME/.cargo/bin:/opt/homebrew/bin:$PATH; cd shotr-build && bash packaging/build-macos.sh' \
    >>"$LOG" 2>&1 || fail "macOS build failed, see $LOG"
  DMG=shotr-$VER-macos.dmg
  scp -q "$MAC_HOST:shotr-build/dist/$DMG" "$OUT/" || fail "Could not fetch $DMG from the Mac"
  ASSETS+=("$OUT/$DMG")
  ok "macOS: $DMG"
fi

(cd "$OUT" && sha256sum -- shotr* >SHA256SUMS)
ASSETS+=("$OUT/SHA256SUMS")

if (( DRY )); then
  trap - EXIT
  rm -rf "$WORK"
  echo
  ok "Dry run done, nothing published. Files in $OUT:"
  ls -lh "$OUT" | tail -n +2
  exit 0
fi

# ── Push + GitHub Release ────────────────────────────────────────────
if (( ! FROM_TAG )); then
  info "Pushing main + tag $NEW…"
  git push -q origin main
  git push -q origin "$NEW"
  PUSHED=1
fi
trap - EXIT

NOTES=$WORK/notes.md
if [[ -f CHANGELOG.md ]]; then
  awk -v h="## $NEW" 'index($0, h) == 1 {on = 1; next} on && /^## v/ {exit} on' CHANGELOG.md >"$NOTES"
fi
NOTE_ARGS=(--generate-notes)
[[ -s $NOTES ]] && NOTE_ARGS=(--notes-file "$NOTES")
gh release create "$NEW" "${ASSETS[@]}" --repo "$REPO" --title "shotr $NEW" "${NOTE_ARGS[@]}"

# What people download has to be what was built here.
DL=$WORK/download
mkdir -p "$DL"
gh release download "$NEW" --repo "$REPO" --dir "$DL" >/dev/null
(cd "$DL" && sha256sum -c --quiet SHA256SUMS) || fail "Release files do not match SHA256SUMS: check https://github.com/$REPO/releases/tag/$NEW"
ok "GitHub Release $NEW, every file matches SHA256SUMS"

# ── Shared package repo (apt + dnf) on Cloudflare R2 ─────────────────
if (( ! NO_REPO )); then
  MIRROR=${XDG_CACHE_HOME:-$HOME/.cache}/oh-my-oops-pkg
  info "Publishing to pkg.ohmyoops.org: ${PASSED[*]}…"
  "$VGO_DIR/packaging/sync-r2.sh" pull "$MIRROR" >>"$LOG" 2>&1 ||
    fail "Pulling the repo from R2 failed, see $LOG (the GitHub release is done)"
  "$VGO_DIR/packaging/publish-repo.sh" "$PKGS" "$MIRROR" >>"$LOG" 2>&1 ||
    fail "Updating the repo failed, see $LOG (the GitHub release is done)"
  "$VGO_DIR/packaging/sync-r2.sh" push "$MIRROR" >>"$LOG" 2>&1 ||
    fail "Pushing the repo to R2 failed, see $LOG (the GitHub release is done)"
  if [[ " ${PASSED[*]} " == *" ubuntu24.04 "* ]]; then
    curl -fsS https://pkg.ohmyoops.org/apt/dists/noble/main/binary-amd64/Packages |
      awk '/^Package: shotr$/ {p = 1} p && /^Version:/ {print $2; exit}' | grep -qx "$NUM" ||
      fail "pkg.ohmyoops.org does not list shotr $NUM after the push: check R2 and the domain"
  fi
  ok "https://pkg.ohmyoops.org serves shotr $NUM"
fi

echo
echo -e "  ${GREEN}Released $NEW${NC}"
echo    "  Release:  https://github.com/$REPO/releases/tag/$NEW"
echo    "  macOS:    the oh-my-oops/homebrew-tap cask follows within 3 hours (or run its scripts/bump.sh shotr)"
rm -rf "$WORK"
