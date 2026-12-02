# Changelog

## v0.1.0 [2026-12-02]

The first release. Take a screenshot, put it on a nice background, mark it up,
hide anything private, and copy or save it — on Linux, Windows and macOS, with
the interface in English or Vietnamese. Nothing leaves your machine.

### Capture

- From the tray (menu bar on macOS): a region, one screen or all of them, or a
  single window.
- Region picking over the live desktop, with a magnifier and the colour of the
  pixel under the pointer. Space switches between region and window.
- On macOS the system's own capture overlay is used, the same one `⌘⇧4` opens.
- A hidden window still comes out whole, and several monitors are captured at
  the same instant.
- `shotr --capture --copy` captures, applies your saved style and copies the
  result without opening a window.

### Make it look good

- 19 gradients, a background made from the shot's own colours, your desktop
  wallpaper, or a colour or picture of your own.
- Padding, rounded corners, a drop shadow, an inset frame that matches the
  window's edge, 13 aspect ratios including social-media sizes.
- Text or logo watermark, placed or tiled.

### Annotate and redact

- Arrows, lines, boxes, ellipses, freehand, numbered badges, text (Vietnamese
  input works), highlighter and blur. Every mark can be selected, moved,
  turned and deleted, with undo and redo.
- On-device text recognition finds email addresses, card numbers, IP
  addresses, API keys and phone numbers, and hides them in one click.
  Vietnamese text needs Tesseract with the `vie` pack installed.

### Export

- PNG, JPEG or WebP; copy to the clipboard, save, or save with a filename
  template. Pin a shot to float above other windows.

### Install

- **macOS**: `brew install --cask oh-my-oops/tap/shotr`, or open the `.dmg` and
  drag shotr to Applications. Grant Screen Recording on the first capture, then
  quit shotr from its menu and start it again.
- **Windows**: run `shotr-0.1.0-setup.exe`, or unzip the `.zip`.
- **Linux**: the `.deb` (Ubuntu 24.04+, Debian 13) or `.rpm` (Fedora), or the
  repository at https://pkg.ohmyoops.org. The `.tar.gz` works anywhere: unpack
  it and run `./install.sh`.

The Windows and macOS builds are not signed, so both systems warn on first
launch. On macOS without Homebrew, right-click the app and choose Open.
