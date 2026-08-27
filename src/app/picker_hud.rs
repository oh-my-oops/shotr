//! The loupe the picker shows under the pointer, and the colour it reads there.
//!
//! Everything else on the picker's HUD — the crosshair, the size badge, where a
//! badge sits so it never leaves the screen — already lives in [`super::canvas`]
//! and is reused rather than restated. What is here is the magnifier and the
//! pixel colour, which no overlay this project has copied from provides:
//! `screencapture -i` has neither.
//!
//! Nothing in this module may set `dirty`. It runs on every pointer move, and
//! one preview bake costs 275ms at the default look. Sampling 225 pixels and
//! painting a mesh is the whole budget.

use eframe::egui;
use image::RgbaImage;

/// Source pixels across the loupe. Odd, so there is a true centre pixel for the
/// target cell to sit on and for the colour readout to name.
pub(super) const LOUPE_PATCH: u32 = 15;
/// How wide the disc is drawn. With [`LOUPE_PATCH`] this is an 8x magnification.
pub(super) const LOUPE_DIAMETER: f32 = 120.0;
/// Enough that the rim reads as a circle rather than as a polygon.
const LOUPE_SEGMENTS: usize = 48;

/// Where a canvas point lands in the captured image, in that image's pixels.
///
/// The point-shaped sibling of `rect_to_full_px`, which takes a rectangle and is
/// what decides the crop. Returns floats and clamps to the image's *extent*,
/// matching that function exactly, so the loupe and the crop can never disagree
/// about where the pointer is.
pub(super) fn capture_px(
    p: egui::Pos2,
    img_rect: egui::Rect,
    cap_w: u32,
    cap_h: u32,
) -> (f32, f32) {
    // A zero-sized image would divide by zero and poison the clamp with NaN.
    if img_rect.width() <= 0.0 || img_rect.height() <= 0.0 {
        return (0.0, 0.0);
    }
    let sx = cap_w as f32 / img_rect.width();
    let sy = cap_h as f32 / img_rect.height();
    (
        ((p.x - img_rect.min.x) * sx).clamp(0.0, cap_w as f32),
        ((p.y - img_rect.min.y) * sy).clamp(0.0, cap_h as f32),
    )
}

/// The pixel a mapped coordinate actually names.
///
/// [`capture_px`] clamps to the image's extent, which is one past the last
/// pixel — at the right edge it returns `cap_w`, and `cap_w` is not a column.
/// A crop wants the extent, because it subtracts two of them to get a width.
/// Anything reading a single pixel does not: `patch` finds `cap_w` out of bounds
/// and comes back transparent, and the colour reads `#000000`. Both look like
/// the capture failing at the edge of the desktop rather than like an index
/// being one too large.
pub(super) fn px_index(v: f32, cap: u32) -> u32 {
    (v as u32).min(cap.saturating_sub(1))
}

/// The square of source pixels the loupe magnifies.
///
/// Anything outside the image comes back transparent rather than clamped to the
/// edge pixel: at the corner of the desktop a clamped patch would repeat the
/// last row and read as real content that is not there.
pub(super) fn patch(img: &RgbaImage, centre: (u32, u32), n: u32) -> RgbaImage {
    let n = n | 1;
    let half = i64::from(n / 2);
    // `RgbaImage::new` zero-fills, and zero alpha is the transparency above.
    let mut out = RgbaImage::new(n, n);
    for row in 0..n {
        for col in 0..n {
            let sx = i64::from(centre.0) + i64::from(col) - half;
            let sy = i64::from(centre.1) + i64::from(row) - half;
            if sx >= 0 && sy >= 0 && sx < i64::from(img.width()) && sy < i64::from(img.height()) {
                out.put_pixel(col, row, *img.get_pixel(sx as u32, sy as u32));
            }
        }
    }
    out
}

/// The colour of one pixel, as `#RRGGBB`.
///
/// Alpha is dropped on purpose: `#RRGGBB` is what a colour picker is expected to
/// hand over. The cost is that a fully transparent pixel reports `#000000`,
/// indistinguishable from black — which only arises over a shape-masked window
/// capture, and is a fair trade for a value that pastes anywhere.
pub(super) fn hex_at(img: &RgbaImage, at: (u32, u32)) -> String {
    if at.0 >= img.width() || at.1 >= img.height() {
        return "#000000".to_owned();
    }
    let [r, g, b, _] = img.get_pixel(at.0, at.1).0;
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// A textured disc, as a triangle fan.
///
/// egui cannot clip a painter to a circle, and masking inside the 15x15 source
/// would leave the rim blocky at source resolution — one patch pixel is eight
/// points across. The fan puts the smooth edge in geometry and leaves the pixels
/// alone, which is the whole point of a loupe.
fn loupe_mesh(disc: egui::Rect, tex: egui::TextureId, segments: usize) -> egui::Mesh {
    let mut mesh = egui::Mesh::with_texture(tex);
    let c = disc.center();
    let r = disc.width().min(disc.height()) / 2.0;
    let vertex = |pos, uv| egui::epaint::Vertex {
        pos,
        uv,
        color: egui::Color32::WHITE,
    };
    mesh.vertices.push(vertex(c, egui::pos2(0.5, 0.5)));
    for i in 0..segments {
        let a = i as f32 / segments as f32 * std::f32::consts::TAU;
        let (sin, cos) = a.sin_cos();
        mesh.vertices.push(vertex(
            egui::pos2(c.x + cos * r, c.y + sin * r),
            egui::pos2(0.5 + cos * 0.5, 0.5 + sin * 0.5),
        ));
    }
    for i in 0..segments {
        let a = 1 + i as u32;
        let b = 1 + ((i + 1) % segments) as u32;
        mesh.add_triangle(0, a, b);
    }
    mesh
}

/// Draw the disc, its rim, and the one-pixel target cell at its centre.
///
/// The pixels come from `capture_full`, the CPU image, and never from
/// `raw_texture`: that texture carries `TextureOptions::LINEAR`, so magnifying
/// it interpolates exactly the pixel boundaries a loupe exists to show, and
/// `fit_texture` shrinks it whenever the stitched desktop outgrows
/// `max_texture_side`. Both faults appear only on the large multi-monitor
/// desktop a loupe is most wanted on, and neither produces an error.
///
/// The texture handle is reused through `set`: a `load_texture` per frame would
/// mint a texture on every pointer move and free none of them.
pub(super) fn paint_loupe(
    ui: &egui::Ui,
    tex: &mut Option<egui::TextureHandle>,
    img: &RgbaImage,
    centre: (u32, u32),
    disc: egui::Rect,
) {
    let colour = super::to_color_image(&patch(img, centre, LOUPE_PATCH));
    let id = match tex {
        Some(t) => {
            t.set(colour, egui::TextureOptions::NEAREST);
            t.id()
        }
        None => tex
            .insert(
                ui.ctx()
                    .load_texture("shotr-loupe", colour, egui::TextureOptions::NEAREST),
            )
            .id(),
    };

    let painter = ui.painter();
    painter.add(egui::Shape::mesh(loupe_mesh(disc, id, LOUPE_SEGMENTS)));
    painter.circle_stroke(
        disc.center(),
        disc.width() / 2.0,
        egui::Stroke::new(2.0_f32, egui::Color32::from_white_alpha(220)),
    );
    // One source pixel, drawn where it actually lands, so the colour named below
    // and the pixel under the cell are provably the same one.
    let cell = disc.width() / LOUPE_PATCH as f32;
    painter.rect_stroke(
        egui::Rect::from_center_size(disc.center(), egui::Vec2::splat(cell)),
        0.0,
        egui::Stroke::new(1.0_f32, egui::Color32::from_black_alpha(200)),
        egui::StrokeKind::Outside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> egui::Rect {
        egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1))
    }

    fn ramp() -> RgbaImage {
        RgbaImage::from_fn(20, 20, |x, y| Rgba([x as u8, y as u8, 7, 255]))
    }

    /// The image is centred in the canvas, so the mapping is relative to the
    /// image's own corner. Measuring from the canvas origin instead would put
    /// every coordinate out by the centring margin.
    #[test]
    fn the_image_corners_map_to_the_capture_corners() {
        let img = rect(100.0, 50.0, 1060.0, 590.0);
        assert_eq!(capture_px(img.min, img, 1920, 1080), (0.0, 0.0));
        assert_eq!(capture_px(img.max, img, 1920, 1080), (1920.0, 1080.0));
    }

    /// A pointer dragged past the edge must not report a pixel the image does
    /// not have.
    #[test]
    fn a_point_outside_the_image_is_clamped_not_extrapolated() {
        let img = rect(0.0, 0.0, 960.0, 540.0);
        assert_eq!(
            capture_px(egui::pos2(-500.0, -500.0), img, 1920, 1080),
            (0.0, 0.0)
        );
        assert_eq!(
            capture_px(egui::pos2(5000.0, 5000.0), img, 1920, 1080),
            (1920.0, 1080.0)
        );
    }

    /// A canvas too small to show anything must not divide by zero: NaN would
    /// reach `as u32` and read as a plausible coordinate of 0.
    #[test]
    fn a_degenerate_image_rectangle_reports_the_origin() {
        let img = rect(10.0, 10.0, 10.0, 10.0);
        assert_eq!(
            capture_px(egui::pos2(50.0, 50.0), img, 1920, 1080),
            (0.0, 0.0)
        );
    }

    /// The pointer at the far edge maps to the image's extent, and the extent is
    /// one past the last pixel. Handing that straight to `patch` blanks the
    /// loupe in the bottom-right corner of the desktop, which reads as the
    /// capture having failed there.
    #[test]
    fn the_far_edge_names_the_last_pixel_not_one_past_it() {
        let img = rect(0.0, 0.0, 960.0, 540.0);
        let (x, y) = capture_px(img.max, img, 1920, 1080);
        assert_eq!((x, y), (1920.0, 1080.0), "the extent is what a crop needs");
        assert_eq!(
            (px_index(x, 1920), px_index(y, 1080)),
            (1919, 1079),
            "a pixel index of 1920 is off the image"
        );
        assert_eq!(px_index(0.0, 0), 0, "an empty image must not underflow");
    }

    #[test]
    fn the_patch_centre_is_the_pixel_asked_for() {
        let img = ramp();
        let p = patch(&img, (10, 12), 5);
        assert_eq!(p.dimensions(), (5, 5));
        assert_eq!(*p.get_pixel(2, 2), Rgba([10, 12, 7, 255]));
        assert_eq!(*p.get_pixel(0, 0), Rgba([8, 10, 7, 255]));
    }

    /// At the corner of the desktop half the patch has no pixels behind it.
    /// Clamping to the edge pixel would repeat the last row and read as real
    /// content; transparency reads as the edge, which is what it is.
    #[test]
    fn a_patch_at_the_corner_is_transparent_outside_the_image() {
        let img = ramp();
        let p = patch(&img, (0, 0), 5);
        assert_eq!(*p.get_pixel(2, 2), Rgba([0, 0, 7, 255]), "centre is the corner");
        assert_eq!(*p.get_pixel(0, 0), Rgba([0, 0, 0, 0]), "outside is transparent");
        assert_eq!(*p.get_pixel(1, 2), Rgba([0, 0, 0, 0]));

        let far = patch(&img, (19, 19), 5);
        assert_eq!(*far.get_pixel(4, 4), Rgba([0, 0, 0, 0]));
        assert_eq!(*far.get_pixel(2, 2), Rgba([19, 19, 7, 255]));
    }

    /// An even size has no middle cell, so the target box and the colour would
    /// name a pixel the user is not pointing at.
    #[test]
    fn the_patch_is_always_odd_sized() {
        let img = ramp();
        for asked in [0, 4, 14, 15] {
            let n = patch(&img, (10, 10), asked).width();
            assert_eq!(n % 2, 1, "asking for {asked} gave an even {n}");
        }
    }

    #[test]
    fn the_colour_is_the_pixel_under_the_centre() {
        let img = ramp();
        assert_eq!(hex_at(&img, (10, 12)), "#0A0C07");
        assert_eq!(
            hex_at(&img, (99, 99)),
            "#000000",
            "off the image must not panic"
        );
    }

    #[test]
    fn the_loupe_disc_is_a_closed_fan_with_sane_uvs() {
        let mesh = loupe_mesh(rect(0.0, 0.0, 100.0, 100.0), egui::TextureId::default(), 32);
        assert_eq!(mesh.vertices.len(), 33, "a fan is the centre plus the rim");
        assert_eq!(mesh.indices.len(), 32 * 3, "every segment is one triangle");
        for v in &mesh.vertices {
            assert!(
                (0.0..=1.0).contains(&v.uv.x) && (0.0..=1.0).contains(&v.uv.y),
                "uv {:?} is off the texture, which samples the wrong pixels",
                v.uv
            );
        }
        assert!(mesh.is_valid(), "epaint would reject this mesh at paint time");
    }
}
