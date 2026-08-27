//! Clipping the editor's window to the shape it actually paints.
//!
//! Windows does not composite this window's alpha, whatever it is asked for.
//! winit does its part — `DwmEnableBlurBehindWindow` with an empty region, so
//! the window is set up for per-pixel alpha — but the framebuffer reaches the
//! screen through WGL, and glutin maps "transparent" onto `WGL_TRANSPARENT_ARB`,
//! which is overlay colour-keying rather than an alpha channel. So the surface
//! is presented opaque and `clear_color`'s alpha 0 arrives as its RGB.
//!
//! Measured, because none of that is visible from the outside and eframe's own
//! warning about it only fires for secondary viewports: with the clear colour
//! set to blue at alpha 0, all four sides of the 16px margin around the frame
//! came back `#0000FF` on a captured 1320×860 window. With the real clear
//! colour that blue is black, and the black reads as a border the app drew.
//!
//! Changing renderer would not have been enough on its own. wgpu's DX12 backend
//! offers only `CompositeAlphaMode::Opaque` for a swapchain built from an HWND;
//! transparency there needs a DirectComposition visual, which is opt-in.
//!
//! So the margin is taken *out of the window* instead of being made
//! see-through. `SetWindowRgn` clips the window to the frame's rounded
//! rectangle united with the sidebar card's, and the pixels that were black
//! stop belonging to the window at all — no alpha required. The cost is that a
//! window region is a 1-bit mask, so those corners are aliased here where every
//! other platform gets them antialiased.

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{
    CombineRgn, CreateRoundRectRgn, DeleteObject, HRGN, RGN_OR, SetWindowRgn,
};

use super::shell::Shell;
use super::theme;

/// A rounded rectangle in physical pixels, measured from the window's top-left.
///
/// The window has no decorations, so its window rectangle and its client
/// rectangle are the same thing — which is what lets egui's own coordinates be
/// used here with nothing but a scale applied. Measured: a viewport asked for
/// at 1320×860 reported exactly that from `GetWindowRect`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct RoundRect {
    left: i32,
    top: i32,
    /// Exclusive, as GDI wants it.
    right: i32,
    /// Exclusive, as GDI wants it.
    bottom: i32,
    radius: i32,
}

impl RoundRect {
    /// Scale one of the shell's rectangles, shrinking it by a pixel on the way.
    ///
    /// The shrink is the whole reason this is not a plain cast. The region is a
    /// 1-bit mask laid over a frame that is drawn antialiased, so a region that
    /// reached the painted edge exactly would keep pixels the paint only
    /// half-covered — and the other half of such a pixel is the clear colour,
    /// which here is opaque black. One pixel in guarantees every pixel the
    /// region keeps is one the paint filled solidly.
    fn shrunk_from(rect: egui::Rect, radius: u8, points_to_px: f32) -> Self {
        Self {
            left: (rect.min.x * points_to_px).round() as i32 + 1,
            top: (rect.min.y * points_to_px).round() as i32 + 1,
            right: (rect.max.x * points_to_px).round() as i32 - 1,
            bottom: (rect.max.y * points_to_px).round() as i32 - 1,
            radius: (f32::from(radius) * points_to_px).round() as i32,
        }
    }

    fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    /// Build the region. The caller owns it.
    fn create(self) -> HRGN {
        // SAFETY: a GDI call with six integers and no pointers. It returns null
        // rather than trapping when it cannot allocate, which the caller checks.
        unsafe {
            CreateRoundRectRgn(
                self.left,
                self.top,
                self.right,
                self.bottom,
                self.radius * 2,
                self.radius * 2,
            )
        }
    }
}

/// The shape last handed to the window.
///
/// Kept because `SetWindowRgn` repaints the whole window: called every frame it
/// is a visible flicker rather than a redundant call. `None` means the window
/// has no region — which is the state a freshly created one is in, and the one
/// the fullscreen picker wants, since it paints every pixel it is given.
#[derive(Default)]
pub(super) struct Clip {
    applied: Option<[RoundRect; 2]>,
}

impl Clip {
    /// Clip the window to `shell`, or take the clip off entirely for `None`.
    ///
    /// Silent on failure by design. A window that could not be clipped still
    /// works, with the black margin this module exists to remove; refusing to
    /// paint would be worse than looking wrong.
    pub(super) fn follow(&mut self, frame: &eframe::Frame, shell: Option<(Shell, f32)>) {
        let want = shell.and_then(|(s, points_to_px)| {
            let outline = [
                RoundRect::shrunk_from(s.window, theme::WINDOW_RADIUS, points_to_px),
                RoundRect::shrunk_from(s.sidebar, theme::SIDEBAR_RADIUS, points_to_px),
            ];
            outline.iter().all(|r| !r.is_empty()).then_some(outline)
        });
        if want == self.applied {
            return;
        }
        let Some(hwnd) = window_handle(frame) else {
            return;
        };

        let region = match want {
            Some([frame_rect, card]) => {
                let (a, b) = (frame_rect.create(), card.create());
                if a.is_null() || b.is_null() {
                    delete(a);
                    delete(b);
                    return;
                }
                // SAFETY: both regions are live and owned here, and `a` is
                // allowed to be the destination as well as a source.
                unsafe { CombineRgn(a, a, b, RGN_OR) };
                delete(b);
                a
            }
            None => std::ptr::null_mut(),
        };

        // SAFETY: `hwnd` belongs to this thread's window, and the region is
        // either one this function owns or null. On success the window manager
        // takes ownership of a non-null region, so it must not be deleted here.
        if unsafe { SetWindowRgn(hwnd, region, 1) } == 0 {
            delete(region);
            return;
        }
        self.applied = want;
    }
}

fn delete(region: HRGN) {
    if !region.is_null() {
        // SAFETY: a region this function owns, and nothing else refers to it.
        unsafe { DeleteObject(region) };
    }
}

fn window_handle(frame: &eframe::Frame) -> Option<HWND> {
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{RoundRect, Shell, theme};
    use crate::app::shell;
    use eframe::egui;

    fn shell_at(w: f32, h: f32) -> Shell {
        shell::layout(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(w, h),
        ))
    }

    fn outline(s: Shell, points_to_px: f32) -> [(RoundRect, egui::Rect); 2] {
        [
            (
                RoundRect::shrunk_from(s.window, theme::WINDOW_RADIUS, points_to_px),
                s.window,
            ),
            (
                RoundRect::shrunk_from(s.sidebar, theme::SIDEBAR_RADIUS, points_to_px),
                s.sidebar,
            ),
        ]
    }

    /// The clip must never reach past what the shell paints. A region is a
    /// 1-bit mask over an antialiased frame, so a pixel the region keeps and
    /// the paint only half-covered lets the clear colour through — which on
    /// Windows is opaque black, the one thing this module exists to remove.
    #[test]
    fn clip_stays_inside_the_paint() {
        for points_to_px in [1.0, 1.25, 1.5, 2.0] {
            for (clip, painted) in outline(shell_at(1320.0, 860.0), points_to_px) {
                assert!(
                    clip.left as f32 > painted.min.x * points_to_px
                        && clip.top as f32 > painted.min.y * points_to_px,
                    "the clip starts before the paint does at {points_to_px}x, so its top-left edge shows black"
                );
                assert!(
                    (clip.right as f32) < painted.max.x * points_to_px
                        && (clip.bottom as f32) < painted.max.y * points_to_px,
                    "the clip runs past the paint at {points_to_px}x, so its bottom-right edge shows black"
                );
            }
        }
    }

    /// Frame and card are clipped as two rounded rectangles and unioned, so
    /// they have to still overlap after each has been shrunk. If they do not,
    /// the union has a seam along the card's inner edge and the desktop shows
    /// through a slot in the middle of the window.
    #[test]
    fn frame_and_card_overlap_by_more_than_the_shrink() {
        let s = shell_at(1320.0, 860.0);
        let [(f, _), (c, _)] = outline(s, 1.0);
        let across = f.right.min(c.right) - f.left.max(c.left);
        let down = f.bottom.min(c.bottom) - f.top.max(c.top);
        assert!(
            across > 2 && down > 2,
            "frame and card overlap by only {across}x{down}px, which the two 1px shrinks can open into a seam"
        );
    }

    /// The narrowest window the editor allows must still produce a usable clip,
    /// because an empty region hands `SetWindowRgn` a window with no pixels at
    /// all — which looks exactly like the process having died.
    #[test]
    fn the_smallest_allowed_window_still_clips() {
        for (clip, _) in outline(shell_at(900.0, 560.0), 1.0) {
            assert!(
                !clip.is_empty(),
                "the minimum window size produces an empty clip, which hides the window entirely"
            );
        }
    }
}
