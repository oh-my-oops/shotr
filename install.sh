#!/usr/bin/env bash
# Install shotr into ~/.local (user scope, no sudo needed).
#   ./install.sh                 install, and start with the session
#   ./install.sh --no-autostart  install without the login item
#   ./install.sh --uninstall     remove
set -euo pipefail

BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_ROOT="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
SIZES=(32 48 64 128 256 512)

uninstall() {
    rm -f "$BIN_DIR/shotr" "$APP_DIR/shotr.desktop" "$AUTOSTART_DIR/shotr.desktop"
    for s in "${SIZES[@]}"; do
        rm -f "$ICON_ROOT/${s}x${s}/apps/shotr.png"
    done
    command -v update-desktop-database >/dev/null && update-desktop-database "$APP_DIR" || true
    echo "shotr removed."
    echo "Settings and history remain in ~/.config/shotr — delete them by hand if you want."
}

# On by default, because a tray app that is not running is not reachable: on
# Linux the tray menu is the only door to capturing, opening a file or pasting.
AUTOSTART=1
for arg in "$@"; do
    case "$arg" in
        --uninstall) uninstall; exit 0 ;;
        --no-autostart) AUTOSTART=0 ;;
        *) echo "Unknown option: $arg" >&2; exit 1 ;;
    esac
done

cd "$(dirname "$0")"

echo "==> Build release"
cargo build --release

echo "==> Generating icons"
TMP_ICONS="$(mktemp -d)"
trap 'rm -rf "$TMP_ICONS"' EXIT
cargo run --release --quiet --example gen_icon -- "$TMP_ICONS" >/dev/null

echo "==> Installing the binary into $BIN_DIR"
mkdir -p "$BIN_DIR"
install -m 755 target/release/shotr "$BIN_DIR/shotr"

echo "==> Installing icons into $ICON_ROOT"
for s in "${SIZES[@]}"; do
    mkdir -p "$ICON_ROOT/${s}x${s}/apps"
    install -m 644 "$TMP_ICONS/shotr-${s}.png" "$ICON_ROOT/${s}x${s}/apps/shotr.png"
done

echo "==> Installing the desktop entry into $APP_DIR"
mkdir -p "$APP_DIR"
# One entry, rendered wherever it is needed: here against ~/.local, and against
# /usr/bin by the .deb and .rpm that build-linux.sh produces. Desktop entries
# localise in place — `Key[vi]=` is picked up automatically when the session
# language is Vietnamese — so all of that lives in the template, once.
sed "s|@EXEC@|$BIN_DIR/shotr|g" packaging/linux/shotr.desktop.in \
    > "$APP_DIR/shotr.desktop"

command -v update-desktop-database >/dev/null && update-desktop-database "$APP_DIR" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -f -t "$ICON_ROOT" 2>/dev/null || true

if [[ $AUTOSTART -eq 1 ]]; then
    echo "==> Starting with the session, from $AUTOSTART_DIR"
    mkdir -p "$AUTOSTART_DIR"
    # Derived from the same template rather than being a second copy of it, so
    # the name, the comment and their Vietnamese cannot drift apart. Three
    # differences, each earned:
    #
    #   StartupNotify — the daemon opens no window, so leaving it on makes the
    #     session wait for launch feedback that never arrives, and the cursor
    #     spins until the timeout.
    #   Actions       — a right-click "Capture now" means nothing in a list of
    #     login items, and the entry it points at is in the menu already.
    #   X-GNOME-Autostart-enabled — what puts shotr in the session's own list of
    #     startup applications, where it can be switched off without hunting for
    #     a file to delete. KDE, GNOME and COSMIC all read it.
    awk -v shotr="$BIN_DIR/shotr" '
        /^\[Desktop Action/ { exit }
        /^Actions=/          { next }
        /^$/                 { next }
        /^StartupNotify=/    { print "StartupNotify=false"; notify = 1; next }
                             { gsub(/@EXEC@/, shotr); print }
        END {
            # Refuse rather than write a login item that spins the cursor at
            # every login: the rule above is the only thing turning the key off,
            # and a template that has dropped it would be silently inherited.
            if (!notify) {
                print "install.sh: shotr.desktop.in has no StartupNotify to turn off" \
                    > "/dev/stderr"
                exit 1
            }
            print "X-GNOME-Autostart-enabled=true"
        }
    ' packaging/linux/shotr.desktop.in > "$AUTOSTART_DIR/shotr.desktop"
else
    # Removed, not merely skipped: on a re-install the flag has to mean "do not
    # start with the session", not "leave behind whatever was there before".
    rm -f "$AUTOSTART_DIR/shotr.desktop"
    echo "==> No login item (--no-autostart)"
fi

echo
echo "Done. Try: shotr"
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "NOTE: $BIN_DIR is not on your PATH — add it in your shell rc." ;;
esac

# The desktop session's PATH comes from systemd, not from your shell rc, so a
# bare `Exec=shotr` can resolve in a terminal and fail silently in the launcher.
# The entry above uses an absolute path; this only warns about the shell.
case ":${PATH}:" in
    *":$BIN_DIR:"*) ;;
    *) : ;;
esac
if pgrep -x shotr >/dev/null 2>&1; then
    echo
    echo "NOTE: a shotr is already running, and it keeps the binary it started"
    echo "      with. Restart it to pick this build up:  pkill -x shotr && shotr &"
fi

echo
echo "Bind a shortcut (Wayland gives no app a global key grab):"
echo "  COSMIC Settings → Keyboard → Shortcuts → Custom"
echo "  Command: shotr --capture"
