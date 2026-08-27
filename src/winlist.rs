//! Listing and capturing individual windows, whichever platform we are on.
//!
//! One API, three implementations. macOS is chosen at compile time; Linux is
//! chosen when the program runs, because one Linux machine can be either thing:
//!
//! * **Linux on Wayland** — [`crate::wl_windows`], talking the toplevel
//!   protocols directly. xcap's window path returns an empty list on Wayland
//!   compositors, which is easy to mistake for "Wayland forbids this"; it does
//!   not.
//! * **Linux on X11** — xcap, whose Linux window path is XCB underneath and so
//!   works here and nowhere else on Linux. Measured on Plasma X11: without this
//!   the menu offered "(no windows could be read)" and window capture was simply
//!   gone, with nothing on stderr to say why — `wl_windows` cannot reach a
//!   compositor that is not there and returns an empty list in silence.
//! * **Windows** — xcap, whose window support does work there.
//! * **macOS** — Apple's own overlay, through
//!   [`crate::capture::macos`]. There is nothing to enumerate: `screencapture
//!   -i -W` shows the list, highlights what will be captured, and hands back the
//!   window the user clicked. That also retires the Stage Manager problem, where
//!   the window server answered for a parked window's *tile* — 128×169 for a
//!   1440×900 Slack — and handed over the tilted preview rather than the window.
//!
//! [`capture`] returns `Ok(None)` for a cancel. Only macOS can produce one, but
//! the shape is uniform so callers need no platform knowledge.

use crate::i18n::t;

use image::RgbaImage;

/// A window the system is willing to name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowEntry {
    pub title: String,
    pub app_id: String,
    /// Opaque handle used to capture this window later. Stable for as long as
    /// the window lives, and never shown to the user.
    pub identifier: String,
    /// Where the platform says the window is, `(x, y, w, h)`, in the same units
    /// monitors are reported in — so [`crate::capture::DesktopMap`] places it.
    ///
    /// `None` on Wayland, and that is a protocol fact rather than an omission:
    /// `ext_foreign_toplevel_list_v1` lets a client *name* a window and *copy*
    /// it, never locate it. The picker falls back to a list of titles there,
    /// because there is no rectangle to point at.
    pub bounds: Option<(i32, i32, u32, u32)>,
}

impl WindowEntry {
    /// What the picker shows. Title and application rarely both carry weight —
    /// "Untitled" tells you nothing without the app, and an app name alone
    /// cannot separate three browser windows.
    pub fn label(&self) -> String {
        match (self.title.trim(), self.app_id.trim()) {
            ("", "") => t("(untitled window)").to_string(),
            ("", app) => app.to_string(),
            (title, "") => title.to_string(),
            (title, app) if title == app => title.to_string(),
            (title, app) => format!("{title} — {app}"),
        }
    }
}

/// Which display server this session actually turned out to be.
///
/// The same binary serves both, so the question cannot be answered by `cfg`.
/// `WAYLAND_DISPLAY` is the honest test because it is the very thing
/// `wayland-client` looks at to connect: if it is unset, `wl_windows` has
/// nothing to talk to.
#[cfg(target_os = "linux")]
pub(crate) fn on_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

#[cfg(target_os = "linux")]
pub fn list() -> Vec<WindowEntry> {
    if on_wayland() {
        crate::wl_windows::list()
    } else {
        xcap_list()
    }
}

#[cfg(target_os = "linux")]
pub fn capture(identifier: &str) -> Result<Option<RgbaImage>, String> {
    if on_wayland() {
        crate::wl_windows::capture(identifier).map(Some)
    } else {
        xcap_capture(identifier)
    }
}

/// macOS enumerates nothing: the choice happens inside Apple's overlay, so a
/// list here would be a second answer to a question the overlay already asks.
#[cfg(target_os = "macos")]
pub fn list() -> Vec<WindowEntry> {
    Vec::new()
}

#[cfg(target_os = "macos")]
pub fn capture(_identifier: &str) -> Result<Option<RgbaImage>, String> {
    crate::capture::macos::run(crate::capture::macos::Shot::Window)
}

#[cfg(target_os = "windows")]
pub fn list() -> Vec<WindowEntry> {
    xcap_list()
}

#[cfg(target_os = "windows")]
pub fn capture(identifier: &str) -> Result<Option<RgbaImage>, String> {
    xcap_capture(identifier)
}

/// xcap enumerates and captures toplevels natively on Windows, and on Linux
/// under X11.
#[cfg(not(target_os = "macos"))]
fn xcap_list() -> Vec<WindowEntry> {
    let Ok(windows) = xcap::Window::all() else {
        return Vec::new();
    };
    // Sorted bottom-to-top, so "the last one under the pointer" is the one
    // actually on top. Nothing documents the order `all()` returns, and the
    // picker was highlighting whatever happened to come last — which on Plasma
    // was the desktop containment, covering the screen and every window on it.
    let mut windows = windows;
    windows.sort_by_key(|w| w.z().unwrap_or(0));
    windows
        .into_iter()
        .filter(|w| !w.is_minimized().unwrap_or(false))
        .filter_map(|w| {
            let id = w.id().ok()?;
            let app = w.app_name().unwrap_or_default();
            if !worth_offering(
                &app,
                w.y().unwrap_or(0),
                w.width().unwrap_or(0),
                w.height().unwrap_or(0),
            ) {
                return None;
            }
            Some(WindowEntry {
                title: w.title().unwrap_or_default(),
                app_id: app,
                identifier: id.to_string(),
                bounds: Some((
                    w.x().unwrap_or(0),
                    w.y().unwrap_or(0),
                    w.width().unwrap_or(0),
                    w.height().unwrap_or(0),
                )),
            })
        })
        .collect()
}

/// Desktop shells, whose own windows are furniture rather than something to
/// capture. Offering the Plasma desktop meant offering a rectangle the size of
/// the screen that sat over every real window in the picker.
#[cfg(not(target_os = "macos"))]
const SHELLS: [&str; 4] = ["plasmashell", "gnome-shell", "xfdesktop", "cosmic-comp"];

/// Is this something a person would want a screenshot of?
///
/// The rules are geometric where they can be, because a name is a name in
/// whatever language the system is set to.
#[cfg(not(target_os = "macos"))]
fn worth_offering(app: &str, y: i32, width: u32, height: u32) -> bool {
    // Our own window would only ever be in the way.
    if app.eq_ignore_ascii_case("shotr") {
        return false;
    }
    // The desktop itself, and the panels on it. This one cannot be geometric:
    // the shell's desktop window covers a whole screen and so does any
    // maximised window, and they are indistinguishable by size and position.
    // These are process names rather than anything the user sees, so they do
    // not change with the interface language.
    if SHELLS.iter().any(|s| app.eq_ignore_ascii_case(s)) {
        return false;
    }
    // Nothing that thin, that high up, is a window someone means to capture.
    if y <= 0 && height <= 40 {
        return false;
    }
    // Placeholders and badges. A real window is bigger than an icon.
    width >= 64 && height >= 64
}

#[cfg(not(target_os = "macos"))]
fn xcap_capture(identifier: &str) -> Result<Option<RgbaImage>, String> {
    let windows = xcap::Window::all().map_err(|e| e.to_string())?;
    let target = windows
        .into_iter()
        .find(|w| w.id().is_ok_and(|id| id.to_string() == identifier))
        .ok_or_else(|| "That window is gone".to_string())?;
    let img = target.capture_image().map_err(|e| e.to_string())?;
    let (w, h) = (img.width(), img.height());
    RgbaImage::from_raw(w, h, img.into_raw())
        .map(trim_unpainted_edges)
        .map(Some)
        .ok_or_else(|| "Capture data is not a valid image".to_string())
}

/// How many unpainted lines to believe in, per edge.
///
/// The invisible resize border DWM adds is 8px, and measured on a Windows
/// Photos capture the band was exactly that: 8 lines on the right and bottom,
/// 1 on the left, 0 on top. Sitting on the boundary is no good on a scaled
/// display, where xcap hands back the bitmap in physical pixels and 8 logical
/// becomes 16, so the cap is doubled.
///
/// The headroom is safe because of what has to be true for a line to be
/// dropped — flat black across its whole length. The only real content that
/// qualifies is a letterbox bar, which loses nothing by being trimmed.
#[cfg(not(target_os = "macos"))]
const MAX_TRIM: u32 = 16;

/// Drop the lines a window capture contains but the window never painted.
///
/// Windows composites a window's rounded corners and its invisible resize
/// border itself, so the bitmap `PrintWindow` fills has lines the window never
/// drew into — and they come back **opaque black** rather than transparent,
/// which is why the transparency rule in [`crate::render::frame::border_color`]
/// does not catch them. xcap crops that border off by the offset DWM reports,
/// and on some windows it lands a pixel short.
///
/// One black line is nearly invisible on its own. What it wrecks is the inset
/// frame's colour, which is sampled from the outermost ring: measured on a
/// Windows Terminal Host capture, 2846 of 3472 ring pixels were `#000000`, so
/// `border_color` answered black and the inset frame was painted black around a
/// dark grey window — reading as a heavy border shotr had drawn round the shot.
/// Four other windows measured on the same machine had no such line at all, so
/// this changes nothing for them; that is why the fix is here, at the one place
/// the artefact is produced, rather than in the colour heuristic.
///
/// A line has to be flat and black *all the way across* to be dropped. The
/// tolerance is what survives xcap's own resample: it scales the bitmap with
/// CatmullRom, so above 1× scaling the black is blended rather than exact.
/// Measured at 1×, where it is exactly `#000000`.
#[cfg(not(target_os = "macos"))]
fn trim_unpainted_edges(img: RgbaImage) -> RgbaImage {
    const TOL: u8 = 2;
    let (w, h) = (img.width(), img.height());
    if w <= MAX_TRIM * 2 || h <= MAX_TRIM * 2 {
        return img;
    }
    let unpainted = |p: &image::Rgba<u8>| {
        p.0[3] == u8::MAX && p.0[0] <= TOL && p.0[1] <= TOL && p.0[2] <= TOL
    };
    let row = |y: u32| (0..w).all(|x| unpainted(img.get_pixel(x, y)));
    let col = |x: u32| (0..h).all(|y| unpainted(img.get_pixel(x, y)));

    fn depth(mut line_is_unpainted: impl FnMut(u32) -> bool) -> u32 {
        (0..MAX_TRIM)
            .take_while(|i| line_is_unpainted(*i))
            .count() as u32
    }
    let top = depth(row);
    let bottom = depth(|i| row(h - 1 - i));
    let left = depth(col);
    let right = depth(|i| col(w - 1 - i));
    if top + bottom + left + right == 0 {
        return img;
    }

    // `crop_imm` clamps rather than failing, and a clamped miss is a 0×0 image
    // that ends the process the moment it becomes a texture. The cap above
    // makes this unreachable; the check is here so it stays unreachable.
    let (nw, nh) = (w - left - right, h - top - bottom);
    if nw == 0 || nh == 0 {
        return img;
    }
    image::imageops::crop_imm(&img, left, top, nw, nh).to_image()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str, app: &str) -> WindowEntry {
        WindowEntry {
            title: title.into(),
            app_id: app.into(),
            identifier: "x".into(),
            bounds: None,
        }
    }

    /// Build a `body`-coloured image with `edges` unpainted lines on the left,
    /// top and bottom — the shape a Windows Terminal Host capture came back in.
    #[cfg(not(target_os = "macos"))]
    fn capture_with_unpainted_edges(w: u32, h: u32, edges: u32, body: [u8; 3]) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            if x < edges || y < edges || y >= h - edges {
                image::Rgba([0, 0, 0, 255])
            } else {
                image::Rgba([body[0], body[1], body[2], 255])
            }
        })
    }

    /// The lines `PrintWindow` leaves behind have to go, because they are what
    /// the inset frame's colour is sampled from: one black ring around a dark
    /// grey window painted the whole frame black, reading as a heavy border
    /// shotr had drawn round the shot.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn an_unpainted_edge_is_trimmed_and_stops_fooling_the_frame_colour() {
        let shot = capture_with_unpainted_edges(200, 120, 1, [12, 12, 12]);
        assert_eq!(
            crate::render::frame::border_color(&shot, 10),
            Some(image::Rgba([0, 0, 0, 255])),
            "the untrimmed capture is the bug being fixed, so it must still reproduce"
        );

        let trimmed = trim_unpainted_edges(shot);
        assert_eq!(
            (trimmed.width(), trimmed.height()),
            (199, 118),
            "only the unpainted lines should go: one column on the left, one row top and bottom"
        );
        assert_eq!(
            crate::render::frame::border_color(&trimmed, 10),
            Some(image::Rgba([12, 12, 12, 255])),
            "the inset frame must now take the window's own colour, not the artefact's black"
        );
    }

    /// A window with nothing to trim must come back byte-identical, or this
    /// quietly re-crops every screenshot on the platform.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_clean_capture_is_left_alone() {
        let shot = capture_with_unpainted_edges(200, 120, 0, [232, 232, 232]);
        let trimmed = trim_unpainted_edges(shot.clone());
        assert_eq!(
            shot.into_raw(),
            trimmed.into_raw(),
            "a capture with no unpainted edge was altered anyway"
        );
    }

    /// Dark is not unpainted. Terminals sit at `#0C0C0C` and `#1E1E1E`, and
    /// trimming those would eat real content a line at a time.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_genuinely_dark_window_keeps_every_line() {
        for shade in [3u8, 12, 30] {
            let shot = capture_with_unpainted_edges(200, 120, 0, [shade, shade, shade]);
            let trimmed = trim_unpainted_edges(shot);
            assert_eq!(
                (trimmed.width(), trimmed.height()),
                (200, 120),
                "a window whose own colour is #{shade:02X}{shade:02X}{shade:02X} was trimmed as though it were unpainted"
            );
        }
    }

    /// An all-black capture must survive. `crop_imm` clamps rather than
    /// failing, and a clamped miss is a 0×0 image that ends the process the
    /// moment it becomes a texture.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn an_entirely_black_capture_is_not_trimmed_away() {
        let shot = RgbaImage::from_pixel(40, 40, image::Rgba([0, 0, 0, 255]));
        let trimmed = trim_unpainted_edges(shot);
        assert!(
            trimmed.width() > 0 && trimmed.height() > 0,
            "an all-black capture was trimmed to nothing, which kills the process"
        );
    }

    #[test]
    fn a_window_label_survives_missing_pieces() {
        assert_eq!(
            entry("Firefox", "org.mozilla").label(),
            "Firefox — org.mozilla"
        );
        assert_eq!(entry("", "org.mozilla").label(), "org.mozilla");
        assert_eq!(entry("Firefox", "").label(), "Firefox");
        assert_eq!(entry("  ", " ").label(), t("(untitled window)"));
    }

    /// Windows often reports the same string for both fields, and "Slack — Slack"
    /// reads as a bug.
    #[test]
    fn an_identical_title_and_app_is_not_repeated() {
        assert_eq!(entry("Slack", "Slack").label(), "Slack");
    }

    /// macOS answers "which window" inside Apple's overlay, so offering a list
    /// as well would ask twice.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_offers_no_window_list() {
        assert!(
            list().is_empty(),
            "a list here would duplicate the choice the native overlay already makes"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_window_server_furniture_is_not_offered() {
        for (app, y, w, h, what) in [
            ("shotr", 200, 900, 600, "our own window"),
            ("Something", 0, 40, 37, "a strip pinned to the top edge"),
            ("Placeholder", 1116, 1, 1, "a 1x1 placeholder"),
            ("plasmashell", 0, 2752, 1152, "the desktop itself, which covers every real window"),
            ("gnome-shell", 0, 1920, 1080, "another shell's desktop"),
        ] {
            assert!(
                !worth_offering(app, y, w, h),
                "the menu would list {what} as something to screenshot"
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn ordinary_windows_survive_the_filter() {
        assert!(
            worth_offering("Code", 109, 1440, 900),
            "an editor window is the ordinary case and must be offered"
        );
    }
}
