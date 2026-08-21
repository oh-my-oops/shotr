//! System tray via StatusNotifierItem.
//!
//! SNI is a plain D-Bus protocol, so this needs no GTK — `ksni` speaks it over
//! `zbus` directly. (The widely used `tray-icon` crate *does* hard-require GTK3
//! on Linux, which is a property of that crate, not of Linux tray icons.)
//!
//! COSMIC hosts the watcher through `cosmic-applet-status-area`, which owns
//! both `org.kde.StatusNotifierWatcher` and
//! `com.system76.CosmicStatusNotifierWatcher`.

use crate::i18n::t;

use ksni::blocking::TrayMethods;
use ksni::menu::{StandardItem, SubMenu};
use ksni::{Icon, MenuItem};
use std::sync::mpsc::{Receiver, Sender, channel};

use super::{Command, POLL};
use crate::render::icon::icon_image;

struct ShotrTray {
    tx: Sender<Command>,
}

impl ShotrTray {
    fn send(&self, command: Command) {
        // Menu handlers must not block; the daemon loop picks this up.
        let _ = self.tx.send(command);
    }
}

impl ksni::Tray for ShotrTray {
    /// A left click opens the menu, the same as clicking the status item does
    /// on macOS.
    ///
    /// Without this the panel calls `Activate` instead, and the most obvious
    /// gesture on the icon — one left click — froze the screen into a region
    /// picker. The menu *is* the decision about what to capture, so skipping
    /// straight past it answers a question the user has not been asked yet, and
    /// the way out is Escape rather than anything on screen.
    ///
    /// ksni turns this into the `ItemIsMenu` property plus a deliberate
    /// `UnknownMethod` reply to `Activate`, which is what GNOME's appindicator
    /// extension and KDE Plasma < 6.4 need before they will honour it.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "shotr".into()
    }

    fn title(&self) -> String {
        "shotr".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        // Several sizes so the panel can pick without rescaling.
        vec![icon(22), icon(32), icon(48)]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "shotr".into(),
            description: t("Click to choose what to capture").into(),
            ..Default::default()
        }
    }

    /// Middle click, which no panel spends on anything else. The menu owns the
    /// left button now, so this is the one gesture left for the shortcut that
    /// `Activate` used to be.
    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        self.send(Command::CaptureRegion);
    }

    /// The three ways to choose what gets captured, and nothing else. The
    /// editor deliberately offers no way to change its mind afterwards, so this
    /// menu is the whole decision.
    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: t("Capture a region…").into(),
                activate: Box::new(|t: &mut Self| t.send(Command::CaptureRegion)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t("Pin a region…").into(),
                activate: Box::new(|t: &mut Self| t.send(Command::CaptureRegionPin)),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: with_arrow_room(t("Capture a whole screen")),
                submenu: screen_items(),
                ..Default::default()
            }
            .into(),
            window_entry(),
            MenuItem::Separator,
            StandardItem {
                label: t("Open image…").into(),
                activate: Box::new(|t: &mut Self| t.send(Command::OpenFile)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t("Recent shots…").into(),
                activate: Box::new(|t: &mut Self| t.send(Command::History)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t("From clipboard").into(),
                activate: Box::new(|t: &mut Self| t.send(Command::FromClipboard)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: t("Preferences…").into(),
                activate: Box::new(|t: &mut Self| t.send(Command::Preferences)),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: with_arrow_room(t("Help")),
                submenu: vec![
                    StandardItem {
                        label: t("Bind a shortcut to: shotr --capture").into(),
                        enabled: false,
                        ..Default::default()
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: t("Quit").into(),
                activate: Box::new(|t: &mut Self| t.send(Command::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// A submenu label with room on its right for the arrow Plasma draws there.
///
/// The panel sizes the popup to its longest label and leaves a margin past the
/// arrow, but reserves nothing for the arrow itself — so on the *widest* row the
/// indicator is drawn onto the text. Measured on Plasma 6/X11: a 1px gap between
/// the last letter of "Capture a whole screen" and the chevron, while the short
/// "Help" submenu two rows down had the width of the popup to spare. It bites
/// only the widest item, which is why shortening the label cannot fix it: the
/// arrow simply follows whichever submenu ends up longest.
///
/// dbusmenu carries no width to set and no arrow metric to read, so padding the
/// label is the only lever there is. An em quad rather than spaces, because
/// trailing ASCII whitespace is invisible to whoever reads this next and is the
/// first thing an editor strips.
fn with_arrow_room(label: &str) -> String {
    format!("{label}\u{2003}")
}

/// Every screen at once, then one entry per monitor.
///
/// Built fresh each time the menu opens, so a screen plugged in later shows up
/// without restarting shotr. Listing monitors captures nothing, so this is
/// cheap enough to do on every open.
fn screen_items() -> Vec<MenuItem<ShotrTray>> {
    let mut items: Vec<MenuItem<ShotrTray>> = vec![
        StandardItem {
            label: t("All screens together").into(),
            activate: Box::new(|t: &mut ShotrTray| t.send(Command::CaptureFull)),
            ..Default::default()
        }
        .into(),
    ];
    let monitors = crate::capture::list_monitors();
    if monitors.is_empty() {
        return items;
    }
    items.push(MenuItem::Separator);
    items.extend(monitors.into_iter().map(|m| {
        let index = m.index;
        StandardItem {
            label: format!("{} — {}", index + 1, m.name),
            activate: Box::new(move |t: &mut ShotrTray| t.send(Command::CaptureMonitor(index))),
            ..Default::default()
        }
        .into()
    }));
    items
}

/// One entry or a submenu, decided by whether the picker can do the pointing.
///
/// Where the platform reports window geometry the picker highlights whatever
/// the pointer is over, so a menu of titles would ask the same question twice
/// and answer it worse — you would be reading names for windows you can see.
/// Wayland reports no geometry, and there the list is the only thing on offer.
fn window_entry() -> MenuItem<ShotrTray> {
    if crate::winlist::list().iter().any(|w| w.bounds.is_some()) {
        return StandardItem {
            label: t("Capture a window…").into(),
            activate: Box::new(|t: &mut ShotrTray| t.send(Command::PickWindow)),
            ..Default::default()
        }
        .into();
    }
    SubMenu {
        label: with_arrow_room(t("Capture a window")),
        submenu: window_items(),
        ..Default::default()
    }
    .into()
}

/// One entry per window, listed the moment the menu opens — any earlier and it
/// would offer windows that have since closed.
fn window_items() -> Vec<MenuItem<ShotrTray>> {
    let windows = crate::winlist::list();
    if windows.is_empty() {
        return vec![
            StandardItem {
                label: t("(no windows could be read)").into(),
                enabled: false,
                ..Default::default()
            }
            .into(),
        ];
    }
    windows
        .into_iter()
        .map(|w| {
            let id = w.identifier.clone();
            StandardItem {
                label: w.label(),
                activate: Box::new(move |t: &mut ShotrTray| {
                    t.send(Command::CaptureWindow(id.clone()))
                }),
                ..Default::default()
            }
            .into()
        })
        .collect()
}

/// Keeps the tray alive. Dropping this removes the icon from the panel.
pub struct TrayHandle {
    _handle: ksni::blocking::Handle<ShotrTray>,
}

/// Register a tray icon. Returns `None` when no SNI host is running, which is
/// normal on plain wlroots sessions and on GNOME without an extension.
fn spawn_headless() -> Option<(TrayHandle, Receiver<Command>)> {
    let (tx, rx) = channel();
    let tray = ShotrTray { tx };
    match tray.spawn() {
        Ok(handle) => Some((TrayHandle { _handle: handle }, rx)),
        Err(_) => None,
    }
}

/// Own the thread until the user quits, and return the process exit code.
///
/// `tick` sees each command the menu produced, and `None` on every idle pass —
/// which is where the daemon checks its socket. Returning `false` stops the
/// loop. ksni runs its own D-Bus thread, so nothing here needs an event loop.
pub fn run(mut tick: impl FnMut(Option<Command>) -> bool) -> i32 {
    let Some((_handle, commands)) = spawn_headless() else {
        eprintln!(
            "Không tìm thấy tray (StatusNotifierItem) trên desktop này.\n\
             Dùng trực tiếp: shotr --capture"
        );
        return 1;
    };

    eprintln!("shotr is running in the system tray. Click the icon to capture.");

    loop {
        while let Ok(command) = commands.try_recv() {
            if !tick(Some(command)) {
                return 0;
            }
        }
        if !tick(None) {
            return 0;
        }
        std::thread::sleep(POLL);
    }
}

/// The same icon as ARGB32 in network byte order, which is what SNI wants.
fn icon(size: u32) -> Icon {
    let img = icon_image(size);
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for px in img.pixels() {
        let [r, g, b, a] = px.0;
        let alpha = a as f32 / 255.0;
        // Premultiplied, so the panel background does not bleed through the
        // antialiased corners.
        data.push(a);
        data.push((r as f32 * alpha).round() as u8);
        data.push((g as f32 * alpha).round() as u8);
        data.push((b as f32 * alpha).round() as u8);
    }
    Icon {
        width: size as i32,
        height: size as i32,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A submenu whose label is the menu's widest gets Plasma's arrow drawn on
    /// its last letter. Nothing about adding a `SubMenu` says so, and the fault
    /// shows up only on screen, so the source is checked instead.
    #[test]
    fn every_submenu_pads_its_label_for_the_arrow() {
        let whole = std::fs::read_to_string("src/tray/sni.rs").expect("read own source");
        // Stop at the tests: this one names the pattern it is looking for.
        let text = &whole[..whole.find("#[cfg(test)]").expect("find the test module")];
        let mut bare = Vec::new();
        for block in text.split("SubMenu {").skip(1) {
            let label = block
                .lines()
                .find(|l| l.trim_start().starts_with("label:"))
                .unwrap_or("<no label>")
                .trim();
            if !label.contains("with_arrow_room(") {
                bare.push(label.to_string());
            }
        }
        assert!(
            bare.is_empty(),
            "these submenus would wear their own arrow on Plasma: {bare:?}"
        );
    }

    #[test]
    fn icon_has_the_right_buffer_length() {
        let i = icon(32);
        assert_eq!(i.width, 32);
        assert_eq!(i.height, 32);
        assert_eq!(i.data.len(), 32 * 32 * 4, "ARGB32 is four bytes per pixel");
    }

    #[test]
    fn icon_corners_are_transparent_and_the_centre_is_not() {
        let size = 48;
        let i = icon(size);
        let at = |x: u32, y: u32| i.data[((y * size + x) * 4) as usize]; // alpha

        assert_eq!(at(0, 0), 0, "rounded corner should be cut away");
        assert_eq!(at(size - 1, 0), 0);
        assert_eq!(at(size / 2, size / 2), 255, "centre should be opaque");
    }

    #[test]
    fn the_lens_ring_is_brighter_than_the_surrounding_gradient() {
        let size = 48;
        let i = icon(size);
        let rgb = |x: u32, y: u32| {
            let o = ((y * size + x) * 4) as usize;
            (i.data[o + 1] as u32) + (i.data[o + 2] as u32) + (i.data[o + 3] as u32)
        };
        // A point on the ring versus a point just inside it.
        let centre = size / 2;
        let on_ring = rgb(centre + (size as f32 * 0.24) as u32, centre);
        let inside = rgb(centre, centre);
        assert!(on_ring > inside, "ring {on_ring} should outshine {inside}");
    }
}
