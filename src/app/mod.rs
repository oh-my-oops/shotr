//! Application state and the eframe entry point. The UI itself lives in
//! [`sidebar`] and [`canvas`], which are child modules so they can reach these
//! private fields directly.

use crate::i18n::{t, tf};

mod canvas;
mod controls;
pub(crate) mod icons;
mod ocr_job;
mod picker_hud;
pub(crate) mod shell;
mod sidebar;
pub(crate) mod theme;

use ab_glyph::FontArc;
use eframe::egui;
use image::{Rgba, RgbaImage};
use std::path::PathBuf;

use crate::annotate::{self, ArrowForm, Cover, Layer, Tool};
use crate::capture::make_preview;
use crate::export;
use crate::history;
use crate::ocr::Word;
use crate::ocr::detect::Finding;
use crate::render::background::BG_PRESETS;
use crate::render::{Geometry, Scene, render, render_detailed};
use crate::settings::{Background, Prefs, Preset, Rgba8, Style};
use ocr_job::OcrState;

/// What this process was launched to do.
/// Where a screenshot comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// Every monitor stitched into one virtual desktop.
    All,
    /// One monitor, captured at 1:1.
    Monitor(usize),
}

impl Source {
    /// The arguments that reproduce this source in a fresh capture process.
    pub fn args(self) -> Vec<String> {
        match self {
            Source::All => vec!["--capture".into()],
            Source::Monitor(i) => vec!["--capture".into(), "--monitor".into(), i.to_string()],
        }
    }
}

pub enum Start {
    /// Fullscreen region picker over a screenshot taken before the window.
    Picker(RgbaImage),
    /// Straight to the editor with a snapshot of the whole desktop. The editor
    /// keeps it, not just the part being edited — see [`ShotrApp::new`].
    Editor(RgbaImage),
    /// Straight to the editor with an image that is not the desktop: one
    /// window, copied out of its own buffer.
    Window(RgbaImage),
    OpenPath(PathBuf),
    OpenDialog,
    /// Whatever image is on the clipboard, straight to the editor.
    Clipboard,
    /// The hub: no capture, just the recent shots and the other ways in.
    ///
    /// This screen used to be reachable only by capturing first and then going
    /// "back to selection". macOS no longer passes through it at all — Apple's
    /// overlay returns a finished region — so the tray opens it directly.
    History,
}

pub(crate) const SIDEBAR_W: f32 = 336.0;
/// How long a status message holds the line before the tool hint returns.
pub(crate) const STATUS_SECONDS: f64 = 6.0;
pub(crate) const PREVIEW_MAX_W: u32 = 1000;
pub(crate) const SWATCH_PX: u32 = 56;
/// How far a duplicated shape lands from the one it was copied from, in
/// preview points — enough to read as two shapes without leaving the picture.
const DUPLICATE_OFFSET: f32 = 16.0;
/// How far the shadow reaches, as a multiple of the rim it follows.
const SHADOW_OF_RIM: f32 = 1.8;
/// The rim an arrow starts with, in shot pixels.
const ARROW_RIM: f32 = 5.0;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Select,
    Edit,
}

/// How the Select screen interprets the pointer.
#[derive(Clone, Copy, PartialEq)]
pub enum PickMode {
    Region,
    Window,
}

/// Background swatches, in sidebar order.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Swatch {
    Auto,
    Desktop,
    Preset(usize),
    None,
    Custom,
}

impl Swatch {
    pub(crate) fn label(self) -> String {
        match self {
            Self::Auto => "Auto".into(),
            Self::Desktop => "Desktop".into(),
            Self::Preset(i) => BG_PRESETS[i].name.into(),
            Self::None => "None".into(),
            Self::Custom => "Custom".into(),
        }
    }

    pub(crate) fn background(self) -> Background {
        match self {
            Self::Auto => Background::Auto,
            Self::Desktop => Background::Desktop,
            Self::Preset(i) => Background::Preset(i),
            Self::None => Background::None,
            Self::Custom => Background::Custom,
        }
    }
}

pub(crate) fn swatch_order() -> Vec<Swatch> {
    let mut v = vec![Swatch::Auto, Swatch::Desktop];
    v.extend((0..BG_PRESETS.len()).map(Swatch::Preset));
    v.push(Swatch::None);
    v.push(Swatch::Custom);
    v
}

/// One group of sidebar controls. Exactly one is open at a time: six groups is
/// more than any screen shows at once, and a column of open cards is a column
/// nobody can find anything in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Section {
    Background,
    Layout,
    Ratio,
    Ocr,
    Watermark,
    Export,
}

/// What clicking on the image does while OCR results are showing.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum OcrMode {
    Off,
    SelectText,
    ManualRedact,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Zoom {
    Fit,
    Percent(u32),
}

impl Zoom {
    /// Zoom steps, in percent. Geometric rather than linear so one notch of the
    /// wheel feels the same at 25% as it does at 400%.
    pub(crate) const STEPS: [u32; 10] = [25, 33, 50, 75, 100, 150, 200, 300, 400, 800];
    pub(crate) const MIN: u32 = 10;
    pub(crate) const MAX: u32 = 1600;

    /// Scale one notch. `by` above 1.0 zooms in.
    pub(crate) fn scaled(self, current_pct: u32, by: f32) -> Zoom {
        let base = match self {
            Zoom::Fit => current_pct,
            Zoom::Percent(p) => p,
        };
        let next = (base as f32 * by).round() as u32;
        Zoom::Percent(next.clamp(Zoom::MIN, Zoom::MAX))
    }

    /// The next step up or down the preset ladder.
    pub(crate) fn stepped(self, current_pct: u32, up: bool) -> Zoom {
        let base = match self {
            Zoom::Fit => current_pct,
            Zoom::Percent(p) => p,
        };
        let next = if up {
            Zoom::STEPS.iter().find(|s| **s > base).copied()
        } else {
            Zoom::STEPS.iter().rev().find(|s| **s < base).copied()
        };
        Zoom::Percent(next.unwrap_or(base).clamp(Zoom::MIN, Zoom::MAX))
    }
}

pub struct ShotrApp {
    // Raw, uncropped screen capture plus its downscaled preview (Select mode).
    pub(crate) capture_full: RgbaImage,
    pub(crate) capture_preview: RgbaImage,
    pub(crate) raw_texture: Option<egui::TextureHandle>,
    pub(crate) raw_dirty: bool,

    // Working image plus preview (Edit mode).
    pub(crate) shot_full: RgbaImage,
    pub(crate) shot_preview: RgbaImage,
    pub(crate) preview_scale: f32,
    /// Width `shot_preview` was built to, in device pixels. Follows the
    /// display — see [`ShotrApp::fit_preview_to_display`].
    pub(crate) preview_budget: u32,
    pub(crate) texture: Option<egui::TextureHandle>,
    pub(crate) dirty: bool,

    // Selection.
    pub(crate) mode: Mode,
    pub pick_mode: PickMode,
    pub(crate) sel_start: Option<egui::Pos2>,
    pub(crate) sel_rect: Option<egui::Rect>,
    pub(crate) crop_px: Option<[u32; 4]>,
    /// The loupe's magnified patch, reused frame to frame. Created once and
    /// written with `set`: a fresh `load_texture` per pointer move would mint a
    /// texture every frame and free none of them.
    pub(crate) loupe_tex: Option<egui::TextureHandle>,

    // Windows as they were at capture time, for the hover-to-pick overlay.
    pub(crate) windows: Vec<crate::winlist::WindowEntry>,
    pub(crate) hover_window: Option<usize>,

    pub(crate) source: Source,
    /// The snapshot exactly as taken, spanning every monitor. Never modified —
    /// switching between screens cuts a view out of this rather than shooting
    /// again, so every view is the same instant.
    pub(crate) desktop_full: RgbaImage,
    /// Where each monitor sits inside [`Self::desktop_full`].
    pub(crate) monitor_views: Vec<crate::capture::MonitorView>,
    /// How a rectangle the platform reports lands inside [`Self::desktop_full`].
    /// The window picker needs it to draw a box round what the pointer is over.
    pub(crate) desktop_map: crate::capture::DesktopMap,

    // Capture flow (X11 only): hide the window, then shoot at `pending_capture`.
    pub(crate) pending_capture: Option<f64>,

    pub(crate) style: Style,
    pub(crate) prev_style: Style,
    pub(crate) prefs: Prefs,
    pub(crate) prev_prefs: Prefs,
    pub(crate) save_settings_at: Option<f64>,

    pub(crate) presets: Vec<Preset>,
    pub(crate) preset_name: String,

    pub(crate) history: Vec<history::Entry>,
    pub(crate) history_thumbs: Vec<Option<egui::TextureHandle>>,

    // Loaded wallpaper / custom background image, keyed by the path it came from.
    pub(crate) bg_image: Option<RgbaImage>,
    /// Loaded watermark logo, cached alongside its path.
    pub(crate) wm_image: Option<RgbaImage>,
    pub(crate) wm_image_key: Option<PathBuf>,
    pub(crate) bg_image_key: Option<PathBuf>,

    pub(crate) swatches: Vec<(Swatch, egui::TextureHandle)>,
    pub(crate) swatches_dirty: bool,

    // Annotation. Layer coordinates are in original screenshot pixels.
    pub(crate) layers: Vec<Layer>,
    pub(crate) tool: Tool,
    pub(crate) undo: annotate::History,
    pub(crate) selected_layer: Option<usize>,
    /// The shape currently being dragged out. Kept out of `layers` so a drag
    /// can be previewed with cheap vector overlays instead of re-rendering the
    /// whole pipeline on every frame.
    pub(crate) draft: Option<Layer>,
    pub(crate) move_delta: Option<[f32; 2]>,
    pub(crate) drag_anchor: Option<[f32; 2]>,
    /// A drag on the arrow's tail handle, which sets its size and direction at
    /// once.
    pub(crate) tail_drag: bool,
    pub(crate) annot_color: Rgba8,
    pub(crate) annot_stroke: f32,
    pub(crate) annot_font_size: f32,
    pub(crate) annot_blur: f32,
    /// Opacity of the paint tool, 0–255. Kept apart from [`Self::annot_color`]
    /// so dialling paint down to a translucent marker does not also make every
    /// arrow and box drawn afterwards see-through.
    pub(crate) annot_paint_alpha: u8,
    /// Whether the next shape is a filled area rather than an outline.
    pub(crate) annot_filled: bool,
    pub(crate) annot_corner: f32,
    pub(crate) annot_head: crate::annotate::Head,
    pub(crate) annot_arrow: crate::annotate::ArrowForm,
    pub(crate) annot_paint: PaintForm,
    /// Where each tool button was left, so returning to it costs one press.
    pub(crate) group_stop: [usize; GROUPS.len()],
    pub(crate) annot_cover: crate::annotate::Cover,
    pub(crate) annot_underline: bool,
    pub(crate) annot_align: crate::annotate::TextAlign,
    /// The white rim, in shot pixels. Off for every tool but the arrow, which
    /// is the one most often dropped on top of whatever is underneath.
    pub(crate) annot_border: f32,
    /// The arrow keeps its own, because it is the one tool whose default is not
    /// zero — the shape is designed around a rim. Sharing the dial would mean
    /// the slider reading 0 while the arrow drew 5, which is a control lying
    /// about what it controls.
    pub(crate) annot_arrow_rim: f32,
    pub(crate) annot_border_color: Rgba8,
    /// Where the screenshot sits inside the last preview render.
    pub(crate) preview_geom: Geometry,

    // OCR. Word rects are in original screenshot pixels, like annotation layers.
    pub(crate) ocr_words: Vec<Word>,
    pub(crate) ocr_findings: Vec<Finding>,
    pub(crate) ocr_state: OcrState,
    pub(crate) ocr_rx: Option<std::sync::mpsc::Receiver<ocr_job::Outcome>>,
    /// Word indices the user redacted by hand.
    pub(crate) manual_redact: Vec<usize>,
    pub(crate) selected_words: Vec<usize>,
    pub(crate) ocr_mode: OcrMode,
    /// Rubber-band selection over words, in original screenshot pixels.
    pub(crate) ocr_drag: Option<([f32; 2], [f32; 2])>,
    /// Set when a new image lands; the next frame kicks off recognition.
    pub(crate) want_ocr: bool,

    pub(crate) font: Option<FontArc>,
    pub(crate) zoom: Zoom,
    /// How far the image is dragged from centre, in screen pixels. Zoom without
    /// pan can only ever show the middle of an enlarged image.
    pub(crate) pan: egui::Vec2,
    /// Zoom percentage the last frame actually drew at, so a wheel notch from
    /// `Fit` continues from what is on screen rather than jumping to 100%.
    pub(crate) shown_zoom: u32,
    pub(crate) status: String,
    pub(crate) clipboard: Option<arboard::Clipboard>,

    /// True while the window covers the screen for region picking.
    pub(crate) picking_fullscreen: bool,
    /// Whether the picker has stopped the world. False until the pointer goes
    /// down, so the screen stays live while the user is still looking.
    pub(crate) frozen: bool,
    /// Whether the picker is currently showing the desktop through a
    /// transparent window rather than painting the shot.
    ///
    /// A field rather than a computation because [`eframe::App::clear_color`]
    /// is asked before the frame is drawn and has no access to the layout that
    /// decides it. It therefore trails the truth by one frame, which is why it
    /// starts optimistic: a picker that began opaque would flash a panel-grey
    /// screen before turning transparent.
    pub(crate) picker_live: bool,
    /// Opened from the tray with no capture behind it, so the Select screen is
    /// a hub rather than a region picker.
    pub(crate) hub: bool,
    /// `--copy` where the picker is shotr's own window. macOS never sets this:
    /// Apple's overlay hands back a finished region, so that copy happens
    /// before any window exists.
    pub copy_on_finish: bool,
    /// `--pin` where the picker is shotr's own window, for the same reason
    /// [`Self::copy_on_finish`] exists — and with one extra: a pin cannot be
    /// opened from inside this process at all, so this hands the shot to a fresh
    /// one and closes.
    pub pin_on_finish: bool,
    /// Background colour detected in the current screenshot, for the Inset UI.
    pub(crate) detected_inset: Option<Rgba8>,
    /// Which sidebar group is unfolded.
    pub(crate) open_section: Option<Section>,
    /// The 1×N ramp the sidebar card is painted with. Built once, on the first
    /// frame that has a `Context` to build it in.
    pub(crate) sidebar_grad: Option<egui::TextureHandle>,
    /// Where the pointer sat, relative to the shape's own angle, when a
    /// rotation drag began. `None` means the drag is a move, not a turn.
    pub(crate) turn_from: Option<f32>,
    /// The annotation the overlay owns this frame, and which the preview bitmap
    /// therefore leaves out.
    ///
    /// Two reasons to take one out: a drag, so it can follow the pointer
    /// without a ghost sitting at the old spot; and selection of a stroked
    /// shape, so the halo can be drawn *under* the ink rather than over it.
    pub(crate) detached_layer: Option<usize>,
    /// The last message shown, and when it stops being worth the space.
    ///
    /// Messages like "Saved: …" are news, not a permanent caption — but the
    /// status line is also where the editor explains the current tool, and a
    /// message that never expires holds that line for the whole session. The
    /// text is compared rather than every assignment site being changed.
    pub(crate) status_shown: String,
    pub(crate) status_until: f64,
    /// Our own idea of whether the window is maximised. With the titlebar gone
    /// this is the only thing the maximise button can toggle against — see
    /// [`shell`].
    pub(crate) maximised: bool,

    /// Caret position, as a byte index into the text draft being typed. Bytes
    /// rather than chars because that is what slicing a `String` needs, and
    /// Vietnamese is multi-byte throughout.
    pub(crate) text_caret: usize,
    /// The text a label had before this edit started, so Esc can put it back.
    /// `None` means the label is new and Esc should throw it away.
    pub(crate) text_before: Option<String>,
    /// In-flight IME composition, shown after the caret but not yet part of the
    /// label. Vietnamese input methods build every accented character here.
    pub(crate) text_preedit: String,
}

impl ShotrApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        start: Start,
        source: Source,
        views: Vec<crate::capture::MonitorView>,
    ) -> Self {
        let placeholder = RgbaImage::from_pixel(640, 360, Rgba([28, 30, 38, 255]));
        let style = Style::load();
        let prefs = Prefs::load();
        // Before any string is drawn, so the first frame is already translated,
        // and before any colour is chosen, so it is already the right theme.
        crate::i18n::set(prefs.lang);
        let font = theme::apply(&cc.egui_ctx, prefs.theme);

        let mut app = Self {
            capture_full: placeholder.clone(),
            capture_preview: placeholder.clone(),
            raw_texture: None,
            raw_dirty: true,
            shot_full: placeholder.clone(),
            shot_preview: placeholder.clone(),
            preview_scale: 1.0,
            preview_budget: PREVIEW_MAX_W,
            texture: None,
            dirty: true,
            mode: Mode::Select,
            pick_mode: PickMode::Region,
            sel_start: None,
            sel_rect: None,
            crop_px: None,
            loupe_tex: None,
            windows: Vec::new(),
            hover_window: None,
            source,
            desktop_full: placeholder.clone(),
            monitor_views: views,
            desktop_map: crate::capture::DesktopMap::default(),
            pending_capture: None,
            prev_style: style.clone(),
            style,
            prev_prefs: prefs.clone(),
            prefs,
            save_settings_at: None,
            presets: crate::settings::load_presets(),
            preset_name: String::new(),
            history: history::list(),
            history_thumbs: Vec::new(),
            bg_image: None,
            wm_image: None,
            wm_image_key: None,
            bg_image_key: None,
            swatches: Vec::new(),
            swatches_dirty: true,
            layers: Vec::new(),
            tool: Tool::Select,
            undo: annotate::History::default(),
            selected_layer: None,
            draft: None,
            move_delta: None,
            drag_anchor: None,
            tail_drag: false,
            annot_color: [0xff, 0x5a, 0x5a, 0xff],
            annot_stroke: 6.0,
            annot_font_size: 34.0,
            annot_blur: 12.0,
            annot_paint_alpha: 255,
            annot_filled: false,
            annot_corner: 0.0,
            annot_head: crate::annotate::Head::None,
            annot_arrow: crate::annotate::ArrowForm::Straight,
            annot_paint: PaintForm::Block,
            group_stop: [0; GROUPS.len()],
            annot_cover: crate::annotate::Cover::Blur,
            annot_underline: false,
            annot_align: crate::annotate::TextAlign::Left,
            annot_border: 0.0,
            annot_arrow_rim: ARROW_RIM,
            annot_border_color: [255, 255, 255, 255],
            preview_geom: Geometry::default(),
            ocr_words: Vec::new(),
            ocr_findings: Vec::new(),
            ocr_state: OcrState::Absent,
            ocr_rx: None,
            manual_redact: Vec::new(),
            selected_words: Vec::new(),
            ocr_mode: OcrMode::Off,
            ocr_drag: None,
            want_ocr: false,
            font,
            zoom: Zoom::Fit,
            pan: egui::Vec2::ZERO,
            shown_zoom: 100,
            status: String::new(),
            clipboard: arboard::Clipboard::new().ok(),
            picking_fullscreen: matches!(start, Start::Picker(_)),
            frozen: false,
            picker_live: matches!(start, Start::Picker(_)),
            hub: matches!(start, Start::History),
            copy_on_finish: false,
            pin_on_finish: false,
            detected_inset: None,
            turn_from: None,
            detached_layer: None,
            status_shown: String::new(),
            status_until: 0.0,
            open_section: Some(Section::Background),
            sidebar_grad: None,
            maximised: false,
            text_caret: 0,
            text_before: None,
            text_preedit: String::new(),
        };

        // main() grabs the screen before the window exists, which is the only
        // way to stay out of our own shot on Wayland.
        match start {
            Start::Picker(shot) => app.adopt_initial(shot),
            Start::Editor(shot) => {
                // The editor keeps the desktop snapshot, not only the image it
                // is editing. Two things need it: `--monitor N` narrows a full
                // capture to one screen through `apply_source`, and "Back to
                // selection" hands the picker something to select from. Left as
                // the startup placeholder, both cropped outside the image.
                app.desktop_full = shot;
                app.apply_source();
                app.shot_full = app.capture_full.clone();
                app.enter_edit();
            }
            // No desktop snapshot to seed: a window is not a rectangle of the
            // screen, which is the whole reason it is captured separately.
            Start::Window(shot) => {
                app.shot_full = shot;
                app.enter_edit();
            }
            Start::OpenPath(path) => app.open_image(&path),
            Start::OpenDialog => match export::open_image_dialog() {
                Some(path) => app.open_image(&path),
                None => std::process::exit(0),
            },
            // Nothing on the clipboard leaves the hub up with the reason showing,
            // rather than closing on someone who just mis-clicked.
            Start::Clipboard => {
                app.open_from_clipboard();
                if app.mode != Mode::Edit {
                    app.mode = Mode::Select;
                }
            }
            Start::History => {
                app.mode = Mode::Select;
                app.status = t("Pick a recent shot, open a file, or paste from the clipboard.").into();
            }
        }
        app
    }

    // ---------------------------------------------------------------- capture

    /// Re-shoot from inside the editor. On Wayland the window cannot get out
    /// of frame, so hand the job to a fresh process — exactly what the tray and
    /// the desktop shortcut do — and leave this one alone.
    /// Start a fresh capture in a new process.
    ///
    /// It has to be a new process, not a re-capture in this one: on Wayland a
    /// window cannot hide itself, so shooting from here would put shotr's own
    /// window in the picture.
    pub(crate) fn start_capture(&mut self, source: Source) {
        match std::env::current_exe()
            .map(|exe| std::process::Command::new(exe).args(source.args()).spawn())
        {
            Ok(Ok(_)) => self.status = t("Opened a new capture window.").into(),
            Ok(Err(e)) => self.status = format!("Could not start the capture process: {e}"),
            Err(e) => self.status = format!("Could not find shotr: {e}"),
        }
    }

    /// Adopt a screenshot taken before the window existed.
    fn adopt_initial(&mut self, shot: RgbaImage) {
        self.windows = crate::winlist::list();
        // This is the snapshot for the rest of the session; switching screens
        // later cuts views out of it instead of taking another one.
        self.desktop_full = shot;
        self.apply_source();
        self.mode = Mode::Select;
        self.status = t("Drag to select a region. Hold Space to move it, tap Space to pick a window.").into();
    }

    fn do_capture(&mut self) {
        // Enumerate windows while we are still hidden, so shotr is not in the list.
        self.windows = crate::winlist::list();
        match crate::capture::capture_desktop() {
            Ok((image, views, map)) => {
                self.desktop_map = map;
                self.desktop_full = image;
                self.monitor_views = views;
                self.apply_source();
                self.mode = Mode::Select;
                self.status = match self.pick_mode {
                    PickMode::Region => {
                        t("Drag to select a region. Hold Space to move it, tap Space to pick a window.").into()
                    }
                    PickMode::Window => t("Click a window in the list.").into(),
                };
            }
            Err(e) => self.status = format!("Capture failed: {e}"),
        }
    }

    /// Point the picker at the whole desktop or at one monitor, by cutting the
    /// snapshot already in hand. No capture happens here — that is the entire
    /// point: the user asked for a shot once, and this is that shot.
    /// Re-take the shot at the instant the user commits, from underneath the
    /// picker's own window.
    ///
    /// Measured on Plasma X11: with the picker up and painting nothing, a
    /// capture taken by another process comes back as the plain desktop —
    /// panel, windows and all — with no trace of the picker. A transparent
    /// window contributes nothing to what the compositor hands over, so shotr
    /// does not have to be gone to stay out of its own shot; it only has to be
    /// invisible.
    ///
    /// That is worth a second capture because the first one races things that
    /// are still leaving the screen. The tray menu the capture was chosen from
    /// was landing in the corner of every shot, faded but there, and no delay
    /// answers that honestly — it is a guess against an animation whose length
    /// the user can change. Taking the shot when the pointer goes down removes
    /// the race instead of shortening it, and it makes the frozen image show
    /// exactly what was on screen at the moment it froze.
    ///
    /// Two guards, both load-bearing. `picker_live` false means the picker is
    /// *painting the still* — capturing then would capture our own painting.
    /// And this is X11 only: the same reasoning should hold wherever a
    /// transparent window is composited away, but it has only been measured
    /// here, and being wrong means handing the user a shot of shotr.
    fn shoot_under_the_picker(&mut self) {
        #[cfg(target_os = "linux")]
        if self.picker_live && !crate::winlist::on_wayland() {
            match crate::capture::capture_desktop() {
                Ok((image, views, map)) => {
                    self.desktop_map = map;
                    self.desktop_full = image;
                    self.monitor_views = views;
                    // Safe here only because nothing has been selected yet:
                    // this runs on the frame the button goes down, and
                    // `apply_source` clears the selection it would otherwise
                    // be dragging.
                    self.apply_source();
                }
                // The shot taken when the picker opened is still there, so
                // there is nothing for the user to do about this.
                Err(e) => eprintln!("Could not re-take the shot on press: {e}"),
            }
        }
    }

    pub(crate) fn apply_source(&mut self) {
        let rect = match self.source {
            Source::All => None,
            Source::Monitor(i) => self.monitor_views.get(i).map(|v| v.rect),
        };
        self.capture_full = cut_monitor(&self.desktop_full, rect);
        self.capture_preview = make_preview(&self.capture_full, 1100).0;
        self.raw_dirty = true;
        self.sel_start = None;
        self.sel_rect = None;
        self.crop_px = None;
        self.hover_window = None;
    }

    /// Capture one window straight from its own buffer and go to the editor.
    ///
    /// Not a crop of the desktop shot: the compositor hands over that window's
    /// pixels, so a window sitting behind another still comes out whole.
    pub(crate) fn capture_window(&mut self, index: usize) {
        let Some(window) = self.windows.get(index).cloned() else {
            return;
        };
        match crate::winlist::capture(&window.identifier) {
            Ok(Some(img)) => {
                self.shot_full = img;
                self.enter_edit();
                if let Some(entry) = history::record(&self.shot_full) {
                    self.history.insert(0, entry);
                    self.history.truncate(history::MAX_ENTRIES);
                    self.history_thumbs.clear();
                }
            }
            // Cancelled out of the picker: stay where we are and say nothing.
            Ok(None) => {}
            Err(e) => self.status = format!("Could not capture the window: {e}"),
        }
    }

    pub(crate) fn finish_selection(&mut self, use_crop: bool) {
        self.shot_full = match (use_crop, self.crop_px) {
            (true, Some([x, y, w, h])) => {
                image::imageops::crop_imm(&self.capture_full, x, y, w, h).to_image()
            }
            _ => self.capture_full.clone(),
        };
        self.enter_edit();
        if let Some(entry) = history::record(&self.shot_full) {
            self.history.insert(0, entry);
            self.history.truncate(history::MAX_ENTRIES);
            self.history_thumbs.clear();
        }
    }

    /// The picker fills the screen with no decorations; the editor is an
    /// ordinary window. This is the hand-off between the two.
    fn leave_fullscreen(&mut self, ctx: &egui::Context) {
        if !self.picking_fullscreen {
            return;
        }
        self.picking_fullscreen = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        // The editor draws its own titlebar, so the system's stays off — see
        // `shell`. Turning decorations back on here would put a second,
        // duplicate titlebar above the sidebar card's own.
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
        // Where the picker is an always-on-top overlay rather than a fullscreen
        // window, the editor it becomes must stop hovering over everything.
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::Normal,
        ));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(1320.0, 860.0)));
    }

    fn enter_edit(&mut self) {
        self.pan = egui::Vec2::ZERO;
        let (pv, sc) = make_preview(&self.shot_full, self.preview_budget);
        self.shot_preview = pv;
        self.preview_scale = sc;
        self.dirty = true;
        self.mode = Mode::Edit;
        self.status.clear();
        // The Auto swatch previews this image's palette, so it must be redrawn.
        self.swatches_dirty = true;
        self.detected_inset = crate::render::frame::border_color(&self.shot_full, 8).map(|c| c.0);
        // Annotations belong to the image they were drawn on.
        self.layers.clear();
        self.undo.clear();
        self.selected_layer = None;
        self.draft = None;
        self.move_delta = None;
        self.drag_anchor = None;
        self.ocr_mode = OcrMode::Off;
        self.reset_ocr();
        self.want_ocr = true;
    }

    // ------------------------------------------------------------ annotation

    pub(crate) fn undo_annotation(&mut self) {
        self.undo.undo(&mut self.layers);
        self.selected_layer = None;
        self.dirty = true;
    }

    pub(crate) fn redo_annotation(&mut self) {
        self.undo.redo(&mut self.layers);
        self.selected_layer = None;
        self.dirty = true;
    }

    pub(crate) fn delete_selected_layer(&mut self) {
        if let Some(i) = self.selected_layer
            && i < self.layers.len()
        {
            self.undo.push(&self.layers);
            self.layers.remove(i);
            self.selected_layer = None;
            self.dirty = true;
        }
    }

    /// Whether the paint tool is laying down a stroke rather than a block.
    pub(crate) fn freehand(&self) -> bool {
        self.tool == Tool::Highlight && self.annot_paint == PaintForm::Freehand
    }

    /// The number the next badge should carry.
    ///
    /// Worked out from the badges already on the picture rather than kept in a
    /// counter beside them, so undoing one does not make the next skip — and
    /// deleting the third of five leaves the gap where the reader can see it,
    /// which is the honest answer.
    pub(crate) fn next_badge(&self) -> u32 {
        self.layers
            .iter()
            .filter(|l| l.kind == Tool::Badge)
            .filter_map(|l| l.text.parse::<u32>().ok())
            .max()
            .unwrap_or(0)
            + 1
    }

    /// One of the four label presets, in shot pixels.
    pub(crate) fn text_size(&self, i: usize) -> f32 {
        let height = self.shot_full.height().max(1) as f32;
        (height * TEXT_SIZES[i.min(TEXT_SIZES.len() - 1)]).round().max(8.0)
    }

    /// Which tool's controls the options row should show.
    ///
    /// With a shape selected, it is that shape's — so picking a red rectangle
    /// puts the rectangle's own dials in the row, set to *its* values. The
    /// alternative is a row that reads "green" over a red shape and jumps it to
    /// green the moment anything is nudged.
    pub(crate) fn options_kind(&self) -> Tool {
        if self.tool == Tool::Select
            && let Some(l) = self.selected_layer.and_then(|i| self.layers.get(i))
        {
            return l.kind;
        }
        self.tool
    }

    /// Load a shape's own settings into the dials, so the row describes what is
    /// selected rather than what would be drawn next.
    pub(crate) fn load_dials_from(&mut self, i: usize) {
        let Some(l) = self.layers.get(i) else { return };
        self.annot_color = l.color;
        self.annot_stroke = l.stroke;
        self.annot_font_size = l.font_size;
        self.annot_blur = l.blur;
        self.annot_filled = l.filled;
        self.annot_corner = l.corner;
        self.annot_head = l.head;
        self.annot_arrow = l.arrow;
        self.annot_cover = l.cover;
        self.annot_underline = l.underline;
        self.annot_align = l.align;
        self.annot_border_color = l.border_color;
        if l.kind == Tool::Arrow {
            self.annot_arrow_rim = l.border;
        } else {
            self.annot_border = l.border;
        }
        if l.kind == Tool::Highlight {
            self.annot_paint_alpha = l.color[3];
            self.annot_paint = if !l.path.is_empty() {
                PaintForm::Freehand
            } else if l.oval {
                PaintForm::Oval
            } else {
                PaintForm::Block
            };
        }
    }

    /// A fresh layer carrying every dial the options row can set.
    ///
    /// One place, because a dial that the row can move but a *new* shape does
    /// not pick up looks like the control being broken, and nothing stops
    /// compiling when one is forgotten.
    pub(crate) fn new_layer(&self, tool: Tool, at: [f32; 2]) -> Layer {
        let mut layer = Layer::new(
            tool,
            at,
            self.ink(tool),
            self.annot_stroke,
            self.annot_font_size,
            self.annot_blur,
        );
        layer.filled = self.annot_filled;
        layer.corner = self.annot_corner;
        layer.head = self.annot_head;
        layer.arrow = self.annot_arrow;
        layer.cover = self.annot_cover;
        layer.underline = self.annot_underline;
        layer.align = self.annot_align;
        layer.oval = self.annot_paint == PaintForm::Oval;
        layer.border = if tool == Tool::Arrow {
            self.annot_arrow_rim
        } else {
            self.annot_border
        };
        layer.border_color = self.annot_border_color;
        // One dial, not two. The rim and the shadow are the same idea — keep
        // the shape legible on a background it was not drawn for — and a rim
        // with no shadow under it reads as a sticker that has not been cut out.
        layer.shadow = layer.border * SHADOW_OF_RIM;
        layer
    }

    /// Move the selected shape one place through the stack, `1` being towards
    /// the viewer.
    ///
    /// The selection follows the shape rather than staying on the index. The
    /// alternative is that "Bring forward" appears to select whatever was
    /// standing there, which reads as the button picking a different shape.
    pub(crate) fn reorder_selected_layer(&mut self, shift: isize) {
        let Some(i) = self.selected_layer.filter(|i| *i < self.layers.len()) else {
            return;
        };
        let Some(to) = i
            .checked_add_signed(shift)
            .filter(|to| *to < self.layers.len())
        else {
            return;
        };
        self.undo.push(&self.layers);
        self.layers.swap(i, to);
        self.selected_layer = Some(to);
        self.dirty = true;
    }

    /// Copy the selected shape, offset far enough to be seen as a second one.
    ///
    /// The copy lands on top and takes the selection, so a second Duplicate
    /// walks away from the original instead of piling copies on one spot. The
    /// offset is in shot pixels, so it is the same distance on screen whatever
    /// the preview is scaled to.
    pub(crate) fn duplicate_selected_layer(&mut self) {
        let Some(mut copy) = self
            .selected_layer
            .and_then(|i| self.layers.get(i))
            .cloned()
        else {
            return;
        };
        self.undo.push(&self.layers);
        let step = DUPLICATE_OFFSET / self.preview_scale.max(f32::EPSILON);
        copy.translate(step, step);
        self.layers.push(copy);
        self.selected_layer = Some(self.layers.len() - 1);
        self.dirty = true;
    }

    /// Commit a finished drag. Returns false if the shape was a stray click.
    pub(crate) fn commit_draft(&mut self) -> bool {
        let Some(layer) = self.draft.take() else {
            return false;
        };
        if layer.is_degenerate() {
            return false;
        }
        self.undo.push(&self.layers);
        self.layers.push(layer);
        // *Not* selected. Leaving the new shape selected meant the next turn of
        // any dial silently rewrote it — reported as settings changing a shape
        // that was never picked. Selection is something you do on purpose, with
        // the Select tool, and it is the only thing that draws an outline.
        self.selected_layer = None;
        self.dirty = true;
        true
    }

    /// The colour a new layer of this tool should be drawn in. Paint carries
    /// its own opacity; everything else uses the picker's colour as chosen.
    pub(crate) fn ink(&self, tool: Tool) -> Rgba8 {
        let mut c = self.annot_color;
        if tool == Tool::Highlight {
            c[3] = self.annot_paint_alpha;
        }
        c
    }

    /// Change zoom and recentre. Jumping to a preset with the image still
    /// dragged off to one side would leave it half out of view.
    pub(crate) fn set_zoom(&mut self, zoom: Zoom) {
        self.zoom = zoom;
        self.pan = egui::Vec2::ZERO;
    }

    /// True while a label is being typed on the canvas.
    pub(crate) fn typing_text(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| d.kind == Tool::Text)
    }

    /// Commit the label being typed. An empty one is dropped rather than baked
    /// as an invisible layer you can never find again to delete.
    pub(crate) fn finish_text_edit(&mut self) {
        if !self.typing_text() {
            return;
        }
        self.commit_draft();
        self.draft = None;
        self.text_before = None;
        self.text_caret = 0;
        self.text_preedit.clear();
        self.status.clear();
    }

    /// Esc: restore what the label said before, or discard it if it is new.
    pub(crate) fn cancel_text_edit(&mut self) {
        if !self.typing_text() {
            return;
        }
        match self.text_before.take() {
            Some(original) => {
                if let Some(d) = self.draft.as_mut() {
                    d.text = original;
                }
                self.commit_draft();
            }
            None => self.dirty = true,
        }
        self.draft = None;
        self.text_caret = 0;
        self.text_preedit.clear();
        self.status.clear();
    }

    pub(crate) fn open_image(&mut self, path: &std::path::Path) {
        match image::open(path) {
            Ok(img) => {
                self.shot_full = img.to_rgba8();
                self.enter_edit();
                self.status = tf("Opened {path}", &[("path", &path.display().to_string())]);
            }
            Err(e) => self.status = format!("Could not open the image: {e}"),
        }
    }

    pub(crate) fn open_from_clipboard(&mut self) {
        let Some(cb) = self.clipboard.as_mut() else {
            self.status = t("Cannot reach the clipboard").into();
            return;
        };
        match cb.get_image() {
            Ok(img) => {
                let (w, h) = (img.width as u32, img.height as u32);
                match RgbaImage::from_raw(w, h, img.bytes.into_owned()) {
                    Some(rgba) => {
                        self.shot_full = rgba;
                        self.enter_edit();
                        self.status = tf("Pasted a {w}×{h} image from the clipboard", &[("w", &w.to_string()), ("h", &h.to_string())]);
                    }
                    None => self.status = t("The clipboard image is not valid").into(),
                }
            }
            Err(e) => self.status = tf("No image on the clipboard: {err}", &[("err", &e.to_string())]),
        }
    }

    // ----------------------------------------------------------------- render

    /// Load the wallpaper or custom image if the current background needs one.
    fn sync_bg_image(&mut self) {
        let wanted = self.style.background_image_path();
        if wanted == self.bg_image_key {
            return;
        }
        self.bg_image = wanted
            .as_ref()
            .and_then(|p| image::open(p).ok())
            .map(|i| i.to_rgba8());
        self.bg_image_key = wanted;
        self.dirty = true;
        self.swatches_dirty = true;
    }

    /// Load the watermark logo when its path changes. Same shape as the
    /// background image cache: decode once, keep it until the path moves.
    fn sync_wm_image(&mut self) {
        let wanted = self.style.watermark_image.clone();
        if wanted == self.wm_image_key {
            return;
        }
        self.wm_image = wanted
            .as_ref()
            .and_then(|p| image::open(p).ok())
            .map(|i| i.to_rgba8());
        self.wm_image_key = wanted;
        self.dirty = true;
    }

    pub(crate) fn scene<'a>(
        &'a self,
        shot: &'a RgbaImage,
        scale: f32,
        layers: &'a [Layer],
    ) -> Scene<'a> {
        Scene {
            shot,
            style: &self.style,
            scale,
            bg_image: self.bg_image.as_ref(),
            font: self.font.as_ref(),
            layers,
            logo: self.wm_image.as_ref(),
        }
    }

    fn rebuild_raw_texture(&mut self, ctx: &egui::Context) {
        // 1:1 in the fullscreen picker so it reads as the live desktop; the
        // downscaled copy is plenty for the windowed case.
        let source = if self.picking_fullscreen {
            &self.capture_full
        } else {
            &self.capture_preview
        };
        // `capture_full` is the one texture with no bound on it: the others go
        // through `make_preview` first. A stitched desktop can outgrow what the
        // GPU accepts, so it is checked here and nowhere else.
        let shrunk = fit_texture(source, ctx.input(|i| i.max_texture_side) as u32);
        let color = to_color_image(shrunk.as_ref().unwrap_or(source));
        match &mut self.raw_texture {
            Some(t) => t.set(color, egui::TextureOptions::LINEAR),
            None => {
                self.raw_texture =
                    Some(ctx.load_texture("raw", color, egui::TextureOptions::LINEAR))
            }
        }
    }

    /// Keep the preview bitmap sized in the display's *own* pixels.
    ///
    /// [`PREVIEW_MAX_W`] is a texel budget, and egui lays out in points: at two
    /// device pixels per point the canvas asks for twice as many texels as the
    /// budget allows, and the GPU magnifies the shortfall back up. The exported
    /// file was pixel-perfect the whole time — only what the editor showed went
    /// soft, which is why this reads as a rendering bug and is not one.
    ///
    /// Recomputed every frame rather than once, because dragging the window to
    /// a display with a different scale changes the answer.
    fn fit_preview_to_display(&mut self, ctx: &egui::Context) {
        let want = ((PREVIEW_MAX_W as f32 * ctx.pixels_per_point()).round() as u32).max(1);
        if want == self.preview_budget {
            return;
        }
        self.preview_budget = want;
        let (pv, sc) = make_preview(&self.shot_full, want);
        self.shot_preview = pv;
        self.preview_scale = sc;
        self.dirty = true;
    }

    fn rebuild_texture(&mut self, ctx: &egui::Context) {
        let layers = self.layers_except(self.detached_layer);
        let rendered =
            render_detailed(&self.scene(&self.shot_preview, self.preview_scale, &layers));
        self.preview_geom = rendered.geom;
        let out = rendered.image;
        let color = to_color_image(&out);
        match &mut self.texture {
            Some(t) => t.set(color, egui::TextureOptions::LINEAR),
            None => {
                self.texture =
                    Some(ctx.load_texture("preview", color, egui::TextureOptions::LINEAR))
            }
        }
    }

    // ---------------------------------------------------------------- actions

    pub(crate) fn full_render(&self) -> RgbaImage {
        let layers = self.all_layers();
        render(&self.scene(&self.shot_full, 1.0, &layers))
    }

    pub(crate) fn do_copy(&mut self) {
        let out = self.full_render();
        match export::copy(&out, &mut self.clipboard) {
            Ok(()) => self.status = t("Copied to the clipboard").into(),
            Err(e) => self.status = tf("Clipboard error: {e}", &[("e", &e)]),
        }
    }

    /// The screenshot as it was taken: no background, no frame, no watermark,
    /// nothing drawn on it.
    ///
    /// Not `full_render` with the style turned off — that would still lay the
    /// shot out on a canvas. The pixels are the capture's own, which is the
    /// whole point: this is the image to paste somewhere that does its own
    /// framing.
    ///
    /// Redactions are the exception and stay. See [`Self::redaction_layers`].
    /// It does not close the window either, unlike Copy: this is something you
    /// reach for beside the finished image, not instead of it.
    pub(crate) fn copy_as_captured(&mut self) {
        let boxes = self.redaction_layers();
        let mut out = self.shot_full.clone();
        if !boxes.is_empty() {
            crate::annotate::apply(&mut out, &boxes, 1.0, [0.0, 0.0], self.font.as_ref());
        }
        match export::copy(&out, &mut self.clipboard) {
            Ok(()) if boxes.is_empty() => self.status = t("Copied the shot as captured").into(),
            Ok(()) => self.status = t("Copied the shot as captured, still redacted").into(),
            Err(e) => self.status = tf("Clipboard error: {e}", &[("e", &e)]),
        }
    }

    pub(crate) fn do_save(&mut self, path: Option<PathBuf>) {
        let path = path.unwrap_or_else(|| export::default_path(&self.prefs));
        let out = self.full_render();
        match export::save(&out, &path, &self.prefs) {
            Ok(()) => self.status = tf("Saved: {path}", &[("path", &path.display().to_string())]),
            Err(e) => self.status = format!("Save failed: {e}"),
        }
    }

    /// Copy recognised text — either the current selection or everything.
    pub(crate) fn copy_text(&mut self, selection_only: bool) {
        let text = if selection_only {
            self.selected_text()
        } else {
            self.all_text()
        };
        if text.is_empty() {
            self.status = t("No text to copy").into();
            return;
        }
        let chars = text.chars().count();
        match self.clipboard.as_mut() {
            Some(cb) => match cb.set_text(text) {
                Ok(()) => self.status = tf("{chars} characters copied", &[("chars", &chars.to_string())]),
                Err(e) => self.status = tf("Clipboard error: {e}", &[("e", &e.to_string())]),
            },
            None => self.status = t("Cannot reach the clipboard").into(),
        }
    }

    /// Open the folder exports land in, with whatever the desktop uses.
    pub(crate) fn open_output_dir(&mut self) {
        let dir = self.prefs.save_dir().join("shotr");
        let _ = std::fs::create_dir_all(&dir);
        match std::process::Command::new("xdg-open").arg(&dir).spawn() {
            Ok(_) => self.status = tf("Opened {path}", &[("path", &dir.display().to_string())]),
            Err(e) => self.status = format!("Could not open the folder: {e}"),
        }
    }

    pub(crate) fn copy_and_close(&mut self, ctx: &egui::Context) {
        self.do_copy();
        self.style.save();
        self.prefs.save();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Hand `shot_full` to a pin, through a file written fresh every time.
    ///
    /// Deliberately *not* the newest history entry. That shortcut looked free and
    /// pinned the wrong image: history holds this shot only where shotr's own
    /// picker ran and `finish_selection` recorded it, while on macOS a region
    /// arrives from Apple's overlay as `Start::Editor`, which records nothing — so
    /// the newest entry was a shot from an earlier session, and that is what
    /// appeared on screen.
    fn start_pin(&self) -> Result<(), String> {
        crate::pin::to_temp(&self.shot_full).and_then(|p| crate::pin::spawn(&p))
    }

    /// Pin the raw shot and stay open. Pinning is not leaving: the reason to pin
    /// from the editor is usually to keep working with the shot in view.
    pub(crate) fn pin_shot(&mut self, path: Option<&std::path::Path>) {
        let started = match path {
            Some(p) => crate::pin::spawn(p),
            None => self.start_pin(),
        };
        self.status = match started {
            Ok(()) => t("Pinned to the screen.").into(),
            Err(e) => e,
        };
    }

    /// Hand the shot to a pin of its own and close this window.
    ///
    /// Used by `--capture --pin` on the platforms where the picker is shotr's own
    /// window, so the region is not known until the selection is made here.
    pub(crate) fn pin_and_close(&mut self, ctx: &egui::Context) {
        match self.start_pin() {
            Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            // Staying open is the only way to say so: this window has a status
            // line and the pin that failed to start has nothing at all.
            Err(e) => self.status = e,
        }
    }

    // ---------------------------------------------------------------- presets

    pub(crate) fn save_preset(&mut self) {
        let name = self.preset_name.trim().to_string();
        if name.is_empty() {
            self.status = t("Name the preset first").into();
            return;
        }
        let preset = Preset {
            name: name.clone(),
            style: self.style.clone(),
        };
        match self.presets.iter_mut().find(|p| p.name == name) {
            Some(existing) => *existing = preset,
            None => self.presets.push(preset),
        }
        crate::settings::save_presets(&self.presets);
        self.status = tf("Preset “{name}” saved", &[("name", &name)]);
    }

    pub(crate) fn delete_preset(&mut self, index: usize) {
        if index < self.presets.len() {
            let removed = self.presets.remove(index);
            crate::settings::save_presets(&self.presets);
            self.status = tf("Preset “{name}” deleted", &[("name", &removed.name)]);
        }
    }
}

impl eframe::App for ShotrApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // The selection has just been made in shotr's own picker, and `--copy`
        // asked for the clipboard rather than the editor. Leaving before the
        // editor paints is the whole point: the window never becomes visible.
        if self.copy_on_finish && self.mode == Mode::Edit {
            self.copy_on_finish = false;
            self.copy_and_close(&ctx);
            return;
        }

        // The same hand-off, for `--capture --pin`.
        if self.pin_on_finish && self.mode == Mode::Edit {
            self.pin_on_finish = false;
            self.pin_and_close(&ctx);
            return;
        }

        if let Some(t) = self.pending_capture {
            ctx.request_repaint();
            if ctx.input(|i| i.time) >= t {
                self.pending_capture = None;
                self.do_capture();
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }

        // Under `ThemeMode::System` the answer changes when the desktop does,
        // with no warning — so it is asked every frame rather than at startup.
        theme::sync(&ctx);

        // A message is news for a few seconds, then the status line goes back
        // to explaining the tool in hand.
        let now = ctx.input(|i| i.time);
        if self.status != self.status_shown {
            self.status_shown = self.status.clone();
            self.status_until = now + STATUS_SECONDS;
        }

        self.poll_ocr(&ctx);
        if self.want_ocr && self.mode == Mode::Edit {
            self.want_ocr = false;
            self.start_ocr(&ctx);
        }

        // Switching tools mid-sentence must not leave a caret stranded on the
        // image, so the label is committed first.
        if self.tool != Tool::Text && self.typing_text() {
            self.finish_text_edit();
        }
        self.text_edit_input(&ctx);
        self.handle_shortcuts(&ctx);

        if self.style != self.prev_style {
            if self.style.custom_bg != self.prev_style.custom_bg {
                self.swatches_dirty = true;
            }
            self.prev_style = self.style.clone();
            self.dirty = true;
            self.save_settings_at = Some(ctx.input(|i| i.time) + 1.0);
        }
        // Preferences repaint too: the redaction policy lives here and decides
        // what gets covered.
        if self.prefs != self.prev_prefs {
            if self.prefs.theme != self.prev_prefs.theme {
                theme::set_mode(&ctx, self.prefs.theme);
                // The card is painted from a texture, and that texture is the
                // old palette's gradient.
                self.sidebar_grad = None;
            }
            self.prev_prefs = self.prefs.clone();
            self.dirty = true;
            self.save_settings_at = Some(ctx.input(|i| i.time) + 1.0);
        }
        if let Some(t) = self.save_settings_at {
            if ctx.input(|i| i.time) >= t {
                self.save_settings_at = None;
                self.style.save();
                self.prefs.save();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }

        self.sync_bg_image();
        self.sync_wm_image();

        if self.raw_dirty {
            self.rebuild_raw_texture(&ctx);
            self.raw_dirty = false;
        }
        if self.swatches_dirty {
            self.rebuild_swatches(&ctx);
            self.swatches_dirty = false;
        }
        if self.mode == Mode::Edit {
            self.fit_preview_to_display(&ctx);
            if self.dirty {
                self.rebuild_texture(&ctx);
                self.dirty = false;
            }
        }

        // The picker covers the screen and has no chrome at all; everything else
        // is the editor window, which draws its own.
        if self.picking_fullscreen {
            egui::CentralPanel::default()
                .frame(theme::canvas_frame(true))
                .show_inside(ui, |ui| self.select_central(ui));
        } else {
            self.shell_ui(ui, &ctx);
        }

        // Selecting a region is what turns the fullscreen picker into the editor.
        if self.picking_fullscreen && self.mode == Mode::Edit {
            self.leave_fullscreen(&ctx);
        }
    }

    /// The editor window is transparent, so the frame it draws for itself can
    /// have rounded corners and a shadow that composite against the desktop.
    ///
    /// The fullscreen picker is the exception, and only once it has frozen: it
    /// then covers the screen with the shot, and anywhere the shot does not
    /// reach would otherwise be a hole straight through to the desktop being
    /// selected on.
    ///
    /// Before the pointer goes down that hole is the whole point — it is what
    /// makes the picker show the live desktop instead of a photograph of it.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if self.picking_fullscreen && !self.picker_live {
            visuals.panel_fill.to_normalized_gamma_f32()
        } else {
            [0.0, 0.0, 0.0, 0.0]
        }
    }
}

/// The editor labels every shortcut `Ctrl+…`, on all three platforms — the
/// bottom bar and the About list both do. egui's `command` is ⌘ on macOS and
/// Ctrl elsewhere, so matching it alone leaves the physical Ctrl key, the one
/// those labels name, doing nothing on a Mac: Ctrl+C copied nothing at all.
/// Accepting either makes the labels true without taking ⌘C away.
fn editor_modifier(m: &egui::Modifiers) -> bool {
    m.command || m.ctrl
}

/// What to *call* that modifier in a label, on the platform reading it.
///
/// Both keys work everywhere — see [`editor_modifier`] — but only one of them
/// is the one a person on this platform reaches for, and printing "Ctrl+C" on a
/// Mac tells them to use the key that is not under their thumb. Spelled "Cmd"
/// rather than "⌘": the same word [`crate::hotkey`] already writes into
/// prefs.json, and no glyph to go missing from a system font.
pub(crate) const MOD_LABEL: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

/// Which of the two copies a frame asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CopyWhat {
    /// The finished image, and close — `{mod}+C`.
    Finished,
    /// The screenshot on its own — `{mod}+Shift+C`.
    AsCaptured,
}

/// What the frame's copy chord asked for, however the platform spelled it.
///
/// egui translates the system's copy chord into [`egui::Event::Copy`] and, on
/// macOS, that is *all* it delivers: ⌘C arrives with no key press at all, only a
/// release once the chord is over. Watching for the key alone therefore left ⌘C
/// — the combination every Mac user reaches for first — doing nothing.
///
/// The shift variant costs more than it looks. `egui_winit::is_copy_command`
/// tests `command && C` and **never looks at shift**, then returns before the
/// press is pushed — so `{mod}+Shift+C` is swallowed into the very same
/// `Event::Copy`, on every platform, and the two chords are one event carrying
/// no modifiers. `frame_shift` is what is left to tell them apart. It is the
/// end-of-frame state, normally the wrong thing to read (see [`shortcut`]), and
/// it is good enough only here: shift in a three-key chord is held down across
/// many frames, where the modifier in a quick `{mod}+C` tap is not.
///
/// A press that does reach us — physical Ctrl on a Mac, where `command` is ⌘ —
/// carries its own modifiers, and those are exact, so it is preferred.
fn copy_requested(events: &[egui::Event], frame_shift: bool) -> Option<CopyWhat> {
    let which = |shift: bool| {
        Some(if shift {
            CopyWhat::AsCaptured
        } else {
            CopyWhat::Finished
        })
    };
    for e in events {
        if let egui::Event::Key {
            key: egui::Key::C,
            pressed: true,
            modifiers,
            ..
        } = e
            && editor_modifier(modifiers)
        {
            return which(modifiers.shift);
        }
    }
    if events.iter().any(|e| matches!(e, egui::Event::Copy)) {
        return which(frame_shift);
    }
    None
}

/// True if `key` went down this frame with the editor's modifier held, and with
/// shift in the state asked for — `None` when shift does not matter.
///
/// The modifiers must be read off the *event*, never off `InputState::modifiers`.
/// That field is the state left at the end of the frame, and a quick tap delivers
/// the press and the release together: by the time the frame is read the modifier
/// has already been let go, the frame reports `Modifiers::NONE`, and the shortcut
/// silently never fires. Measured — a release build coalesced Ctrl+C into one
/// frame reporting NONE while a debug build, slow enough to split it over two
/// frames, worked. That difference is what made this look like a signing or
/// install problem for an afternoon.
pub(crate) fn shortcut(events: &[egui::Event], key: egui::Key, shift: Option<bool>) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            egui::Event::Key { key: k, pressed: true, modifiers, .. }
                if *k == key
                    && editor_modifier(modifiers)
                    && shift.is_none_or(|want| modifiers.shift == want)
        )
    })
}

/// True if `key` went down this frame with **no** modifier held.
///
/// Tool keys have to insist on that. `⌘1` is "back to 100%" and `⌘0` is "fit to
/// the window"; a digit handler that ignored modifiers would change the tool as
/// well, every time someone zoomed.
fn plain_key(events: &[egui::Event], key: egui::Key) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            egui::Event::Key { key: k, pressed: true, modifiers, .. }
                if *k == key && modifiers.is_none()
        )
    })
}

/// A tool key, with or without shift. Shift steps *back* through a tool's forms,
/// so overshooting a four-stop cycle costs one press rather than three.
fn shifted_key(events: &[egui::Event], key: egui::Key) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            egui::Event::Key { key: k, pressed: true, modifiers, .. }
                if *k == key && !modifiers.command && !modifiers.alt && !modifiers.ctrl
        )
    })
}

/// One button on the tool row: the key it answers to, and the forms it steps
/// through when pressed again.
///
/// A group may span more than one `Tool` — the shape button holds a rectangle,
/// a rounded rectangle, an ellipse and a line — which is what keeps the row to
/// seven buttons instead of ten. The button's icon follows whichever stop is in
/// hand, so it never claims to be a shape it is not.
pub(crate) const GROUPS: [(char, &[Stop]); 7] = [
    (
        '1',
        &[
            Stop::Arrow(ArrowForm::Straight),
            Stop::Arrow(ArrowForm::BendLeft),
            Stop::Arrow(ArrowForm::BendRight),
        ],
    ),
    (
        '2',
        &[Stop::Text(0), Stop::Text(1), Stop::Text(2)],
    ),
    (
        '3',
        &[
            Stop::Rect(0.0),
            Stop::Rect(ROUNDED_CORNER),
            Stop::Ellipse,
            Stop::Line,
        ],
    ),
    (
        '4',
        &[Stop::Badge(0), Stop::Badge(1), Stop::Badge(2)],
    ),
    (
        '5',
        &[
            Stop::Paint(PaintForm::Block),
            Stop::Paint(PaintForm::Oval),
            Stop::Paint(PaintForm::Freehand),
        ],
    ),
    (
        '6',
        &[Stop::Cover(Cover::Blur), Stop::Cover(Cover::Pixelate)],
    ),
    ('`', &[Stop::Select]),
];

/// The corner the rounded rectangle steps to, in shot pixels.
const ROUNDED_CORNER: f32 = 12.0;

/// One stop on a tool button's cycle.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Stop {
    Arrow(ArrowForm),
    /// An index into [`TEXT_SIZES`].
    Text(usize),
    /// A rectangle with this corner radius.
    Rect(f32),
    Ellipse,
    Line,
    /// A numbered disc at one of the four sizes.
    Badge(usize),
    Paint(PaintForm),
    Cover(Cover),
    Select,
}

/// What the paint tool lays down.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PaintForm {
    Block,
    Oval,
    Freehand,
}

impl Stop {
    pub(crate) fn tool(self) -> Tool {
        match self {
            Stop::Arrow(_) => Tool::Arrow,
            Stop::Text(_) => Tool::Text,
            Stop::Rect(_) => Tool::Rect,
            Stop::Ellipse => Tool::Ellipse,
            Stop::Line => Tool::Line,
            Stop::Badge(_) => Tool::Badge,
            Stop::Paint(_) => Tool::Highlight,
            Stop::Cover(_) => Tool::Blur,
            Stop::Select => Tool::Select,
        }
    }

    /// Whether the tool in hand is this stop's, ignoring which form.
    pub(crate) fn matches_tool_state(self, app: &ShotrApp) -> bool {
        app.tool == self.tool()
    }

    /// Whether this stop is the one currently in hand.
    fn matches(self, app: &ShotrApp) -> bool {
        if app.tool != self.tool() {
            return false;
        }
        match self {
            Stop::Arrow(form) => app.annot_arrow == form,
            // A size typed into the options row matches no preset, which is
            // right: the next press should start the cycle rather than jump
            // from wherever the custom value happens to fall.
            Stop::Text(i) | Stop::Badge(i) => {
                (app.annot_font_size - app.text_size(i)).abs() < 0.5
            }
            Stop::Rect(r) => (app.annot_corner - r).abs() < 0.5,
            Stop::Paint(form) => app.annot_paint == form,
            Stop::Cover(cover) => app.annot_cover == cover,
            Stop::Ellipse | Stop::Line | Stop::Select => true,
        }
    }

    fn apply(self, app: &mut ShotrApp) {
        app.tool = self.tool();
        match self {
            Stop::Arrow(form) => app.annot_arrow = form,
            Stop::Text(i) | Stop::Badge(i) => app.annot_font_size = app.text_size(i),
            Stop::Rect(r) => app.annot_corner = r,
            Stop::Paint(form) => app.annot_paint = form,
            Stop::Cover(cover) => app.annot_cover = cover,
            Stop::Ellipse | Stop::Line | Stop::Select => {}
        }
    }
}

/// The four label sizes the Text key steps through, as a fraction of the shot's
/// height.
///
/// Relative rather than absolute, because a fixed 34px is legible on a 1280px
/// shot and a speck on a 3440px one — the same preset has to mean the same
/// thing on both. The options row still shows and edits pixels.
const TEXT_SIZES: [f32; 3] = [0.034, 0.052, 0.078];

/// The key that types `label`. The pill prints these on its buttons, so the two
/// must agree; there is a test that walks the whole list.
fn tool_key(label: char) -> Option<egui::Key> {
    Some(match label {
        '1' => egui::Key::Num1,
        '2' => egui::Key::Num2,
        '3' => egui::Key::Num3,
        '4' => egui::Key::Num4,
        '5' => egui::Key::Num5,
        '6' => egui::Key::Num6,
        '7' => egui::Key::Num7,
        // Left of `1`, and the tool reached most often.
        '`' => egui::Key::Backtick,
        _ => return None,
    })
}

impl ShotrApp {
    /// The tool keys, and Esc to go back to Select.
    ///
    /// Only reached with the editor up and nothing being typed — the caller
    /// guards both — because a bare digit is a character before it is a
    /// shortcut, and a label being written must get it.
    fn tool_keys(&mut self, ctx: &egui::Context) {
        let (picked, escape, back) = ctx.input(|i| {
            let picked = GROUPS
                .iter()
                .position(|(key, _)| tool_key(*key).is_some_and(|k| shifted_key(&i.events, k)));
            (
                picked,
                plain_key(&i.events, egui::Key::Escape),
                i.modifiers.shift,
            )
        });
        if let Some(group) = picked {
            self.pick_group(group, back);
        }
        if escape {
            self.tool = Tool::Select;
        }
    }

    /// Choose a button's tool, or step through its forms if it already has one.
    ///
    /// Pressing a key from a *different* button goes to the form last used
    /// rather than the first — which is what makes a shared key cheap: reaching
    /// for the ellipse you were just using costs one press, not three.
    ///
    /// The ghost is what reports the step, so it is never silent.
    pub(crate) fn pick_group(&mut self, group: usize, back: bool) {
        self.finish_text_edit();
        let Some((_, stops)) = GROUPS.get(group) else {
            return;
        };
        // While the group is in hand the dials are the truth, because the
        // options row can move them too; the remembered index is only a place
        // to come back to.
        let at = stops.iter().position(|s| s.matches(self));
        let step = match at {
            Some(at) if back => (at + stops.len() - 1) % stops.len(),
            Some(at) => (at + 1) % stops.len(),
            None => self.group_stop[group].min(stops.len() - 1),
        };
        self.group_stop[group] = step;
        stops[step].apply(self);
    }

    /// The stop a button is showing: the one in hand if this group has it,
    /// otherwise the one it would return to.
    pub(crate) fn group_showing(&self, group: usize) -> Stop {
        let (_, stops) = GROUPS[group];
        stops
            .iter()
            .copied()
            .find(|s| s.matches(self))
            .unwrap_or(stops[self.group_stop[group].min(stops.len() - 1)])
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (copy, save, space, dragging, undo, redo, delete) = ctx.input(|i| {
            (
                copy_requested(&i.events, i.modifiers.shift),
                shortcut(&i.events, egui::Key::S, None),
                i.key_pressed(egui::Key::Space),
                i.pointer.primary_down(),
                shortcut(&i.events, egui::Key::Z, Some(false)),
                shortcut(&i.events, egui::Key::Z, Some(true)),
                i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace),
            )
        });

        // Zoom keys, only while the editor is up and nothing is being typed.
        if self.mode == Mode::Edit && !self.typing_text() {
            let (zoom_in, zoom_out, fit, actual) = ctx.input(|i| {
                (
                    shortcut(&i.events, egui::Key::Plus, None)
                        || shortcut(&i.events, egui::Key::Equals, None),
                    shortcut(&i.events, egui::Key::Minus, None),
                    shortcut(&i.events, egui::Key::Num0, None),
                    shortcut(&i.events, egui::Key::Num1, None),
                )
            });
            if zoom_in {
                self.zoom = self.zoom.stepped(self.shown_zoom, true);
            }
            if zoom_out {
                self.zoom = self.zoom.stepped(self.shown_zoom, false);
            }
            if fit {
                self.set_zoom(Zoom::Fit);
            }
            if actual {
                self.set_zoom(Zoom::Percent(100));
            }
            self.tool_keys(ctx);
        }
        match self.mode {
            Mode::Edit => {
                // The shot is on the clipboard, so the editor has nothing left
                // to say: closing here is what lets the paste happen in the
                // window the user was already working in. Typing a label is the
                // exception — there Ctrl+C belongs to the text field.
                //
                // Shift asks for the capture instead, and does *not* close: it
                // is a side-grab, taken beside the finished image rather than
                // instead of it.
                if !self.typing_text() {
                    match copy {
                        Some(CopyWhat::Finished) => self.copy_and_close(ctx),
                        Some(CopyWhat::AsCaptured) => self.copy_as_captured(),
                        None => {}
                    }
                }
                if save {
                    self.do_save(None);
                }
                // Undo while typing would rewind the layer stack out from under
                // the label being written, so it waits until the edit is done.
                if undo && !self.typing_text() {
                    self.undo_annotation();
                }
                if redo && !self.typing_text() {
                    self.redo_annotation();
                }
                // Only while a shape is selected, so typing into the text field
                // never deletes the layer being typed into.
                if delete && self.selected_layer.is_some() && self.tool == Tool::Select {
                    self.delete_selected_layer();
                }
            }
            Mode::Select => {
                if self.picking_fullscreen {
                    let (escape, enter) = ctx.input(|i| {
                        (
                            i.key_pressed(egui::Key::Escape),
                            i.key_pressed(egui::Key::Enter),
                        )
                    });
                    if escape {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if enter {
                        self.finish_selection(false);
                    }
                }
                // Space means two things, exactly as it does under
                // `screencapture -i`: tapped on its own it switches to picking
                // a window, held *during* a drag it moves the selection. They
                // never collide because one needs the button down and the other
                // needs it up — but only if this reads the button, which is
                // what `dragging` is for. Without it, correcting a badly placed
                // box threw the picker into window mode mid-gesture.
                //
                // Nothing to switch to when no window could be listed.
                if space && !dragging && !self.windows.is_empty() {
                    self.pick_mode = match self.pick_mode {
                        PickMode::Region => PickMode::Window,
                        PickMode::Window => PickMode::Region,
                    };
                    self.sel_rect = None;
                    self.crop_px = None;
                }
            }
        }
    }
}

// -------------------------------------------------------------------- helpers

/// Cut one monitor out of the desktop snapshot. `None` asks for all of it.
///
/// A rectangle that does not lie wholly inside the image is ignored rather than
/// clamped. `crop_imm` clamps, and clamping an origin that is already past the
/// right edge leaves a **0×0** image — which cannot be uploaded as a texture and
/// takes the process with it. That is not hypothetical: the editor used to start
/// without a desktop snapshot at all, so every monitor rectangle missed. Falling
/// back to the whole desktop is the rule an unknown monitor index already
/// followed, and it shows something rather than nothing.
fn cut_monitor(desktop: &RgbaImage, rect: Option<[u32; 4]>) -> RgbaImage {
    match rect {
        Some([x, y, w, h])
            if w > 0
                && h > 0
                && x.saturating_add(w) <= desktop.width()
                && y.saturating_add(h) <= desktop.height() =>
        {
            image::imageops::crop_imm(desktop, x, y, w, h).to_image()
        }
        _ => desktop.clone(),
    }
}

/// Shrink `img` until neither side exceeds `limit`. `None` when it already
/// fits, so the ordinary case copies nothing.
///
/// The ceiling is the GPU's, not egui's, and egui panics rather than refusing:
/// three monitors stitched side by side came to 8616px against a limit of 8192
/// and took the process down with `abort()`. Only the picture shrinks — the
/// selection is measured against `capture_full`, so a crop stays exact however
/// much this scales.
fn fit_texture(img: &RgbaImage, limit: u32) -> Option<RgbaImage> {
    let longest = img.width().max(img.height());
    if longest <= limit {
        return None;
    }
    let scale = limit as f32 / longest as f32;
    let fit = |side: u32| (((side as f32 * scale).round() as u32).max(1)).min(limit);
    Some(image::imageops::resize(
        img,
        fit(img.width()),
        fit(img.height()),
        image::imageops::FilterType::Triangle,
    ))
}

/// The icon every shotr window carries.
///
/// eframe sets the application icon at runtime from `ViewportBuilder`, and its
/// default is eframe's own logo — which silently overrides the `.icns` in the
/// bundle, so the Dock showed a black hexagon. Drawing it here keeps the Dock on
/// the same source as the tray, the launcher and the `.icns`: `render::icon`.
pub fn window_icon() -> egui::IconData {
    const PX: u32 = 256;
    let image = crate::render::icon::icon_image(PX);
    egui::IconData {
        rgba: image.into_raw(),
        width: PX,
        height: PX,
    }
}

/// The eframe options every shotr window is opened with.
///
/// The only thing in here is the macOS activation policy, and it is the whole
/// reason the function exists: shotr lives in the menu bar, but every window it
/// opens is a *fresh process*, and winit deliberately leaves a bundled app's
/// policy alone so that `LSUIElement` can decide. There is no `LSUIElement`, so
/// each of those processes came up `Regular` — a Dock tile and a menu bar for
/// the length of an edit, which was the intent, and one consequence that was
/// not: becoming a regular app registers the bundle with LaunchServices as one
/// that was *used*, so the Dock's "recent applications" section keeps the tile
/// long after the process is gone. Measured on 26.5 — `defaults read
/// com.apple.dock recent-apps` held `dev.shotr.app` while no shotr process was
/// running, and that tile only clears by hand or by turning recents off.
///
/// `Accessory` is what the tray daemon already asks for, so shotr is a menu-bar
/// app throughout now, the way Shottr and CleanShot are. Windows still come to
/// the front and take the keyboard: winit's `activate_ignoring_other_apps`
/// defaults to true and runs straight after the policy is set. The cost is
/// cmd+tab and the system menu bar, and the editor draws its own title bar and
/// reads its own shortcuts, so neither was carrying much.
pub fn native_options(viewport: egui::ViewportBuilder) -> eframe::NativeOptions {
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        options.event_loop_builder = Some(Box::new(|builder| {
            builder.with_activation_policy(ActivationPolicy::Accessory);
        }));
    }

    // On Windows the graphics backend is a *visual* decision, not a performance
    // one: it decides whether this window can be transparent at all. Both lines
    // are load-bearing and neither fails loudly without the other — the symptom
    // either way is a black ring where the editor's margin should show desktop.
    //
    // The backend has to be DX12 because DirectComposition is a DX12 notion.
    // Left to choose, wgpu takes Vulkan on this machine, and `VkWin32Surface`
    // offers opaque composite alpha only. Measured: pinned to Vulkan, the 16px
    // margin came back `#000000`; pinned here, all 13760 pixels of it match the
    // desktop behind exactly.
    //
    // And DX12 alone is not enough, because a DXGI swapchain built straight
    // from an HWND also reports `CompositeAlphaMode::Opaque` and nothing else
    // (`wgpu-hal` `dx12/adapter.rs`). The alpha only survives over a
    // DirectComposition visual, which is opt-in.
    //
    // The cost is that a machine with no DX12 adapter gets no window at all
    // rather than an opaque one. That is the honest trade for a window whose
    // entire frame is this shape.
    #[cfg(target_os = "windows")]
    {
        use eframe::egui_wgpu::WgpuSetup;
        use eframe::wgpu::{Backends, Dx12SwapchainKind};

        if let WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
            setup.instance_descriptor.backends = Backends::DX12;
            setup
                .instance_descriptor
                .backend_options
                .dx12
                .presentation_system = Dx12SwapchainKind::DxgiFromVisual;
        }
    }

    options
}

pub(crate) fn to_color_image(img: &RgbaImage) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    )
}

#[cfg(test)]
mod window_tests {
    /// Every window shotr opens has to go through [`super::native_options`], or
    /// on macOS that one takes a Dock tile and leaves the bundle sitting in the
    /// Dock's "recent applications" section after it has quit. Nothing stops
    /// compiling if a new window builds its own `NativeOptions` instead — the
    /// only symptom is a tile that outlives the process — so the test reads the
    /// source and insists the two counts agree.
    #[test]
    fn every_window_is_opened_through_native_options() {
        let mut files = Vec::new();
        collect_rs(std::path::Path::new("src"), &mut files);
        assert!(!files.is_empty(), "found no source to scan");

        let mut runs = 0;
        let mut through_helper = 0;
        for path in &files {
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            // Skip this file: it defines the helper and names it in prose.
            if path.ends_with("app/mod.rs") {
                continue;
            }
            runs += text.matches("run_native(").count();
            through_helper += text.matches("native_options(").count();
        }

        assert!(runs > 0, "found no run_native call to check");
        assert_eq!(
            through_helper, runs,
            "{runs} window(s) are opened but only {through_helper} ask for \
             native_options; the rest will claim a macOS Dock tile and stick in \
             the Dock's recents after quitting"
        );
    }

    fn collect_rs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
}

#[cfg(test)]
mod variant_tests {
    use super::*;

    /// Every stop on a cycle has to be reachable, and stepping has to come back
    /// round. A cycle that stalls looks like the key having stopped working.
    #[test]
    fn stepping_through_a_button_visits_every_form_and_wraps() {
        for (key, stops) in GROUPS {
            let n = stops.len();
            assert!(n > 0, "the {key} button has no forms");
            for start in 0..n {
                let mut seen: Vec<usize> = (0..n).map(|k| (start + 1 + k) % n).collect();
                seen.sort_unstable();
                seen.dedup();
                assert_eq!(seen.len(), n, "the {key} button misses a form from {start}");
            }
        }
    }

    /// Shift steps the other way, which is what makes overshooting a four-stop
    /// cycle cost one press rather than three.
    #[test]
    fn shift_steps_back_the_way_a_plain_press_came() {
        let n = GROUPS[1].1.len();
        assert_eq!(n, TEXT_SIZES.len(), "the text button lost a size");
        for at in 0..n {
            assert_eq!(((at + 1) % n + n - 1) % n, at, "forward then back drifted");
        }
    }

    /// A button may hold more than one tool — the shape button holds four — but
    /// no *other* button may reach a tool that is not its own, or the icon and
    /// the key would disagree about what a press does.
    #[test]
    fn no_two_buttons_offer_the_same_tool() {
        let mut owners: Vec<(String, char)> = Vec::new();
        for (key, stops) in GROUPS {
            let mut mine: Vec<String> = stops.iter().map(|s| format!("{:?}", s.tool())).collect();
            // Several stops of one button share a tool — three arrows, four
            // label sizes — which is fine. Two *buttons* sharing one is not.
            mine.sort();
            mine.dedup();
            owners.extend(mine.into_iter().map(|t| (t, key)));
        }
        owners.sort();
        for pair in owners.windows(2) {
            assert_ne!(
                pair[0].0, pair[1].0,
                "{} is reachable from both {} and {}",
                pair[0].0, pair[0].1, pair[1].1
            );
        }
    }

    /// The presets are a fraction of the shot's height, so "medium" means the
    /// same thing on a 1280px shot and a 3440px one. A fixed pixel size would
    /// be legible on one and a speck on the other.
    #[test]
    fn the_label_presets_grow_with_the_picture() {
        assert!(TEXT_SIZES.windows(2).all(|w| w[0] < w[1]), "not in order");
        const LAST: usize = TEXT_SIZES.len() - 1;
        const _: () = assert!(TEXT_SIZES[0] > 0.0 && TEXT_SIZES[LAST] < 0.2);
        // The steps have to be far enough apart to read as different sizes.
        assert!(
            TEXT_SIZES.windows(2).all(|w| w[1] / w[0] > 1.3),
            "two presets are close enough to look like the same size"
        );
    }

    /// Every drawable tool has to be reachable from some button, or it is a
    /// renderer with no way in.
    #[test]
    fn every_drawable_tool_has_a_button() {
        for tool in Tool::DRAWABLE {
            assert!(
                GROUPS
                    .iter()
                    .any(|(_, stops)| stops.iter().any(|s| s.tool() == tool)),
                "{tool:?} can be drawn but no button selects it"
            );
        }
    }
}

#[cfg(test)]
mod shortcut_modifier_tests {
    use super::editor_modifier;
    use eframe::egui::Modifiers;

    /// Measured on macOS: Ctrl+C in the editor did nothing, because egui sets
    /// `command` for ⌘ there and the check looked at `command` alone — while
    /// the button beside it reads "Copy  Ctrl+C".
    #[test]
    fn the_ctrl_key_works_where_command_means_cmd() {
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert!(
            editor_modifier(&ctrl),
            "Ctrl+C would copy nothing on macOS, though every label promises it"
        );
    }

    /// The Mac key people actually reach for has to keep working.
    #[test]
    fn the_command_key_still_works() {
        let cmd = Modifiers {
            command: true,
            mac_cmd: true,
            ..Default::default()
        };
        assert!(editor_modifier(&cmd), "Cmd+C stopped copying");
    }

    /// A label has to name the key the reader will actually press. Both work,
    /// but "Ctrl+C" on a Mac points at the key that is not under their thumb —
    /// reported as the Copy and Save buttons being wrong.
    #[test]
    fn the_label_names_this_platforms_modifier() {
        let want = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        assert_eq!(
            super::MOD_LABEL,
            want,
            "the buttons would tell a user to press the wrong key"
        );
    }

    /// Otherwise a bare C, typed into anything, would fire every shortcut.
    #[test]
    fn no_modifier_is_not_a_shortcut() {
        assert!(
            !editor_modifier(&Modifiers::default()),
            "an unmodified keypress triggered a shortcut"
        );
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::shortcut;
    use eframe::egui::{Event, Key, Modifiers};

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    const CTRL: Modifiers = Modifiers {
        alt: false,
        ctrl: true,
        shift: false,
        mac_cmd: false,
        command: false,
    };

    /// The bug this whole function exists for. A quick tap delivers the press
    /// and the release in one frame, so the frame's own modifier state is back
    /// to nothing — reading that instead of the event's made Ctrl+C do nothing
    /// at all in a release build, while a slower debug build worked.
    #[test]
    fn a_press_and_release_in_one_frame_still_fires() {
        let events = vec![
            press(Key::C, CTRL),
            Event::Key {
                key: Key::C,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: CTRL,
            },
        ];
        assert!(
            shortcut(&events, Key::C, None),
            "Ctrl+C copied nothing whenever the tap was quick enough"
        );
    }

    #[test]
    fn a_key_without_the_modifier_is_not_a_shortcut() {
        let events = vec![press(Key::C, Modifiers::default())];
        assert!(
            !shortcut(&events, Key::C, None),
            "typing a bare C would copy and close the editor"
        );
    }

    /// Undo asks for shift off and redo for shift on, off the same key.
    #[test]
    fn shift_tells_undo_and_redo_apart() {
        let shifted = Modifiers { shift: true, ..CTRL };
        let events = vec![press(Key::Z, shifted)];
        assert!(
            shortcut(&events, Key::Z, Some(true)),
            "Ctrl+Shift+Z stopped redoing"
        );
        assert!(
            !shortcut(&events, Key::Z, Some(false)),
            "Ctrl+Shift+Z undid instead of redoing"
        );
    }

    #[test]
    fn another_key_does_not_match() {
        let events = vec![press(Key::S, CTRL)];
        assert!(!shortcut(&events, Key::C, None), "Ctrl+S triggered the copy");
    }

    /// Measured on macOS: ⌘C reaches the app as `Event::Copy` and nothing else —
    /// no key press at all — so watching for the key alone missed it entirely.
    #[test]
    fn the_platform_copy_event_counts_as_the_shortcut() {
        assert_eq!(
            super::copy_requested(&[Event::Copy], false),
            Some(super::CopyWhat::Finished),
            "Cmd+C did nothing on macOS, where it arrives as no key press at all"
        );
    }

    #[test]
    fn an_ordinary_frame_asks_for_no_copy() {
        assert_eq!(
            super::copy_requested(&[press(Key::S, CTRL)], false),
            None,
            "Ctrl+S copied and closed the editor"
        );
    }

    /// The two copies are one event. `egui_winit::is_copy_command` matches
    /// `command && C` without looking at shift and swallows the press, so
    /// `{mod}+Shift+C` arrives as the same bare `Event::Copy` as `{mod}+C` —
    /// and the frame's shift state is the only thing left that separates them.
    /// Get this wrong and asking for the plain shot closes the editor with the
    /// beautified one on the clipboard instead.
    #[test]
    fn shift_asks_for_the_capture_rather_than_the_finished_image() {
        assert_eq!(
            super::copy_requested(&[Event::Copy], true),
            Some(super::CopyWhat::AsCaptured),
            "Cmd+Shift+C copied the finished image and closed the window"
        );
        assert_eq!(
            super::copy_requested(&[Event::Copy], false),
            Some(super::CopyWhat::Finished),
            "a plain Cmd+C stopped copying the finished image"
        );
    }

    /// A press that does reach us carries exact modifiers, and they win over
    /// the frame's end state — which is stale by the time it is read.
    #[test]
    fn a_real_key_press_is_believed_over_the_frame() {
        let shifted = Modifiers { shift: true, ..CTRL };
        assert_eq!(
            super::copy_requested(&[press(Key::C, shifted)], false),
            Some(super::CopyWhat::AsCaptured),
            "Ctrl+Shift+C was read as a plain copy because the frame had let shift go"
        );
        assert_eq!(
            super::copy_requested(&[press(Key::C, CTRL)], true),
            Some(super::CopyWhat::Finished),
            "a plain Ctrl+C was read as the shifted one from stale frame state"
        );
    }

    /// The label printed on a tool button is a promise that the key works. If
    /// the two drift, the button says "3" and pressing 3 does nothing — a
    /// failure that produces no error anywhere.
    #[test]
    fn every_label_printed_on_the_pill_maps_to_a_real_key() {
        for (label, stops) in super::GROUPS {
            assert!(
                super::tool_key(label).is_some(),
                "{:?} prints {label:?} on its button but no key produces it",
                stops[0].tool()
            );
        }
    }

    /// A tool key has to be unmodified. `⌘1` is "back to 100%" and `⌘0` is
    /// "fit to the window", so a handler that tolerated modifiers would change
    /// the tool every time someone zoomed.
    #[test]
    fn a_modified_key_does_not_pick_a_tool() {
        let key = super::tool_key('1').expect("1 is the Arrow tool's key");
        assert!(
            !super::plain_key(&[press(key, CTRL)], key),
            "Ctrl+1 would switch tool while zooming back to 100%"
        );
        assert!(
            super::plain_key(&[press(key, Modifiers::NONE)], key),
            "a bare 1 stopped picking the Arrow tool"
        );
    }
}

#[cfg(test)]
mod monitor_cut_tests {
    use super::cut_monitor;
    use image::RgbaImage;

    #[test]
    fn a_monitor_inside_the_snapshot_is_cut_out_of_it() {
        let desktop = RgbaImage::new(8616, 4320);
        let one = cut_monitor(&desktop, Some([5160, 0, 3456, 2234]));
        assert_eq!(
            (one.width(), one.height()),
            (3456, 2234),
            "the picker would show the wrong screen"
        );
    }

    #[test]
    fn a_rectangle_that_misses_the_snapshot_yields_the_whole_desktop() {
        // The editor opened with a 640x360 placeholder in place of the desktop,
        // so picking the second monitor cropped at x=5160 inside it. `crop_imm`
        // clamps rather than refusing, which made that a 0x0 image, and a
        // zero-sized texture ends the process.
        let placeholder = RgbaImage::new(640, 360);
        let out = cut_monitor(&placeholder, Some([5160, 0, 3456, 2234]));
        assert_eq!(
            (out.width(), out.height()),
            (640, 360),
            "a zero-sized crop reached the GPU and killed the editor"
        );
    }

    #[test]
    fn a_rectangle_hanging_over_the_edge_yields_the_whole_desktop() {
        // Half in bounds is still not a screen, and clamping it would show a
        // sliver of the wrong one.
        let desktop = RgbaImage::new(1920, 1080);
        let out = cut_monitor(&desktop, Some([1600, 0, 1920, 1080]));
        assert_eq!(
            (out.width(), out.height()),
            (1920, 1080),
            "a clamped crop passes a rectangle the caller never asked for"
        );
    }

    #[test]
    fn no_rectangle_means_every_monitor() {
        let desktop = RgbaImage::new(1920, 1080);
        let out = cut_monitor(&desktop, None);
        assert_eq!(
            (out.width(), out.height()),
            (1920, 1080),
            "'All monitors combined' must not crop"
        );
    }
}

#[cfg(test)]
mod texture_fit_tests {
    use super::fit_texture;
    use image::RgbaImage;

    #[test]
    fn an_image_within_the_limit_is_left_alone() {
        let img = RgbaImage::new(1920, 1080);
        assert!(
            fit_texture(&img, 8192).is_none(),
            "copying an image that already fits would waste a frame's worth of work"
        );
    }

    #[test]
    fn the_three_monitor_desktop_that_crashed_now_fits() {
        // 5160x2160 + 3456x2234 + 3840x2160 stitched, against a 8192 GPU limit.
        // egui does not clamp this, it panics and aborts the process.
        let img = RgbaImage::new(8616, 4320);
        let fitted = fit_texture(&img, 8192).expect("8616 is over the limit and must be shrunk");
        assert!(
            fitted.width() <= 8192 && fitted.height() <= 8192,
            "still {}x{}, which is what took the process down",
            fitted.width(),
            fitted.height()
        );
        // 8616:4320 is 1.9944; a shifted aspect would misplace the selection
        // rectangle drawn over the shot.
        let before = 8616.0 / 4320.0;
        let after = fitted.width() as f32 / fitted.height() as f32;
        assert!(
            (before - after).abs() < 0.01,
            "aspect drifted from {before} to {after}, so the picker would be stretched"
        );
    }

    #[test]
    fn a_tall_desktop_is_bounded_too() {
        // Monitors stacked vertically hit the same wall on the other axis.
        let fitted = fit_texture(&RgbaImage::new(2000, 9000), 8192)
            .expect("9000 is over the limit and must be shrunk");
        assert!(
            fitted.height() <= 8192,
            "height {} still exceeds the limit",
            fitted.height()
        );
    }
}

#[cfg(test)]
mod source_tests {
    use super::Source;

    /// The picker re-shoots by relaunching, so these arguments are the only
    /// thing carrying the choice across. Getting them wrong silently falls back
    /// to capturing everything.
    #[test]
    fn a_source_round_trips_through_command_line_arguments() {
        assert_eq!(Source::All.args(), vec!["--capture"]);
        assert_eq!(
            Source::Monitor(1).args(),
            vec!["--capture", "--monitor", "1"]
        );
        assert_eq!(
            Source::Monitor(0).args(),
            vec!["--capture", "--monitor", "0"],
            "monitor 0 must still be explicit, not left to the default"
        );
    }
}

#[cfg(test)]
mod zoom_tests {
    use super::Zoom;

    /// A wheel notch from "Fit" has to continue from whatever Fit currently
    /// works out to. Starting from a fixed 100% would make the first notch jump
    /// the image, which is the classic annoyance in image viewers.
    #[test]
    fn zooming_from_fit_continues_from_what_is_on_screen() {
        assert_eq!(Zoom::Fit.stepped(33, true), Zoom::Percent(50));
        assert_eq!(Zoom::Fit.stepped(33, false), Zoom::Percent(25));
        assert_eq!(Zoom::Fit.scaled(60, 2.0), Zoom::Percent(120));
    }

    #[test]
    fn stepping_walks_the_ladder_in_both_directions() {
        let mut z = Zoom::Percent(100);
        for expect in [150, 200, 300, 400, 800] {
            z = z.stepped(100, true);
            assert_eq!(z, Zoom::Percent(expect));
        }
        for expect in [400, 300, 200, 150, 100, 75, 50, 33, 25] {
            z = z.stepped(100, false);
            assert_eq!(z, Zoom::Percent(expect));
        }
    }

    /// Both ends have to stop rather than wrap or run away.
    #[test]
    fn stepping_past_either_end_stays_put() {
        let bottom = Zoom::Percent(25).stepped(100, false);
        assert_eq!(bottom, Zoom::Percent(25), "nothing below the first step");
        let top = Zoom::Percent(800).stepped(100, true);
        assert_eq!(top, Zoom::Percent(800), "nothing above the last step");
    }

    /// Free scaling must clamp, or a fast scroll can drive the zoom to zero
    /// (a zero-size image, invisible and impossible to recover from) or to
    /// something that allocates absurd amounts.
    #[test]
    fn free_scaling_is_clamped_at_both_ends() {
        let tiny = Zoom::Percent(20).scaled(100, 0.001);
        assert_eq!(tiny, Zoom::Percent(Zoom::MIN));
        let huge = Zoom::Percent(1000).scaled(100, 1000.0);
        assert_eq!(huge, Zoom::Percent(Zoom::MAX));
        // And never zero, whatever the multiplier.
        for by in [0.0_f32, 0.0001, 1e-9] {
            match Zoom::Percent(100).scaled(100, by) {
                Zoom::Percent(p) => assert!(p >= Zoom::MIN, "got {p}%"),
                Zoom::Fit => panic!("scaling should always produce a percentage"),
            }
        }
    }

    /// One notch should feel the same at any magnification — that is why the
    /// step is a multiplier and not an addition.
    #[test]
    fn a_wheel_notch_is_proportional_not_fixed() {
        let low = match Zoom::Percent(50).scaled(100, 1.2) {
            Zoom::Percent(p) => p - 50,
            _ => unreachable!(),
        };
        let high = match Zoom::Percent(400).scaled(100, 1.2) {
            Zoom::Percent(p) => p - 400,
            _ => unreachable!(),
        };
        assert!(
            high > low * 4,
            "the same notch moved {low}% at 50% and only {high}% at 400%"
        );
    }
}
