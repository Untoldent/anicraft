//! The Lasso tool's modes (ADR 0142, P-018), as the reference app groups them: the freehand
//! loop (issue #515), Polygon (straight sides between clicked corners, #531) and the Magic Wand
//! (a click on an area of colour in a bitmap that has been broken apart, #538).
//!
//! Polygon sends its corners to the Lasso's own command (`raw.select_area`); the wand runs
//! `raw.select_wand`. Shift adds to the selection in every mode.

use crate::a11y::Named;
use crate::app::{App, Drag, Tool};
use crate::icons::Icon;
use crate::pathtools::Xf;
use crate::theme::T;
use anicraft_engine::cmds_wand::{DEFAULT_THRESHOLD, MAX_THRESHOLD, Smoothing};
use anicraft_engine::geom::Vec2;
use egui::{Key, Modifiers, Pos2, Stroke};
use serde_json::{Value, json};

/// The most corners a polygon takes (the Lasso's limit for a loop).
const MAX_CORNERS: usize = 10_000;
/// How near the first corner, in screen points, a click closes the polygon.
const CLOSE: f32 = 7.0;

/// How the Lasso makes its selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Freehand,
    Polygon,
    Wand,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Freehand, Mode::Polygon, Mode::Wand];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Freehand => tr_noop!("Lasso"),
            Mode::Polygon => tr_noop!("Polygon"),
            Mode::Wand => tr_noop!("Magic Wand"),
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Mode::Freehand => tr_noop!("Drag a freehand loop round what to select."),
            Mode::Polygon => tr_noop!("Click to place each corner of a straight-sided area. Double-click, press Enter or click the first corner to close it; Backspace takes the last corner back, Esc cancels."),
            Mode::Wand => tr_noop!("Click an area of colour in a bitmap that has been broken apart (Modify › Break Apart) to select it."),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Mode::Freehand => Icon::Lasso,
            Mode::Polygon => Icon::PolygonLasso,
            Mode::Wand => Icon::MagicWand,
        }
    }
}

/// The Magic Wand's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wand {
    pub threshold: u32,
    pub smoothing: Smoothing,
}

impl Default for Wand {
    fn default() -> Self {
        Wand { threshold: DEFAULT_THRESHOLD, smoothing: Smoothing::default() }
    }
}

pub fn smoothing_label(s: Smoothing) -> &'static str {
    match s {
        Smoothing::Pixels => tr_noop!("Pixels"),
        Smoothing::Rough => tr_noop!("Rough"),
        Smoothing::Normal => tr_noop!("Normal"),
        Smoothing::Smooth => tr_noop!("Smooth"),
    }
}

/// The Lasso's options in Properties: its mode and, for the wand, threshold and smoothing.
pub fn props(app: &mut App, ui: &mut egui::Ui) {
    crate::panels::row_prose(ui, tr!("Mode"), |ui| {
        let side = ui.spacing().interact_size.y;
        for m in Mode::ALL {
            let (r, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
            let name = crate::i18n::t(m.label());
            let resp = crate::dock_ui::icon_button(ui, r, egui::Id::unique(("lasso_mode", m.label())), m.icon(), name, Some(app.lasso_mode == m)).on_hover_text(crate::i18n::t(m.hint()));
            if resp.clicked() {
                app.lasso_mode = m;
            }
        }
    });
    if app.lasso_mode == Mode::Wand {
        crate::panels::row(ui, tr!("Threshold"), |ui| {
            ui.add(egui::DragValue::new(&mut app.wand.threshold).range(0..=MAX_THRESHOLD).speed(0.25))
                .named(tr!("Threshold"))
                .on_hover_text(tr!("How far a pixel's colour may be from the clicked pixel's and still be selected with it: 0 takes only the same colour, 200 nearly any."));
        });
        crate::panels::row_prose(ui, tr!("Smoothing"), |ui| {
            egui::ComboBox::from_id_salt("wand_smoothing")
                .width(crate::theme::fit(ui, 120.0))
                .selected_text(crate::i18n::t(smoothing_label(app.wand.smoothing)))
                .show_ui(ui, |ui| {
                    for s in Smoothing::ALL {
                        ui.selectable_value(&mut app.wand.smoothing, s, crate::i18n::t(smoothing_label(s)));
                    }
                })
                .response
                .named(tr!("Smoothing"))
                .on_hover_text(tr!("How closely the selection's edge follows the pixels: Pixels follows every one, Smooth evens out stair steps."));
        });
    }
    ui.label(crate::theme::text(crate::theme::Type::Caption, crate::i18n::t(app.lasso_mode.hint())));
}

/// Says what a lasso or wand selection could not do as asked (rule 15: never a quiet fallback).
pub fn report(app: &mut App, v: &Value) {
    let whole = v["whole"].as_u64().unwrap_or(0);
    if whole > 0 {
        app.status_err(trn!(
            "{n} shape was too complex to cut along the selection, so all of it is selected.",
            "{n} shapes were too complex to cut along the selection, so all of each is selected.",
            whole
        ));
    }
}

/// A click with the Lasso: nothing selected (freehand), a corner (Polygon) or the wand.
pub fn click(app: &mut App, at: Vec2, xf: Xf, shift: bool, multi: bool) {
    match app.lasso_mode {
        Mode::Freehand => {
            if multi && !shift {
                app.onion_ui.sel.clear();
            }
            app.run("raw.select_area", json!({"points": [], "add": shift}));
        }
        Mode::Polygon => {
            let near = |a: Vec2, b: Vec2| xf.to_screen(a).distance(xf.to_screen(b));
            // On the first corner again: closed.
            if app.lasso.len() >= 3 && app.lasso.first().is_some_and(|f| near(*f, at) <= CLOSE) {
                close_polygon(app, shift, multi);
                return;
            }
            // A double-click's second click lands on the corner the first one made.
            if app.lasso.last().is_none_or(|l| near(*l, at) > 2.0) && app.lasso.len() < MAX_CORNERS {
                app.lasso.push(at);
            }
        }
        Mode::Wand => {
            if multi && !shift {
                app.onion_ui.sel.clear();
            }
            let asked = app.wand.smoothing.tolerance();
            let p = json!({"x": at.x, "y": at.y, "threshold": app.wand.threshold, "smoothing": app.wand.smoothing.key(), "add": shift});
            if let Some(v) = app.run("raw.select_wand", p) {
                let pixels = v["pixels"].as_u64().unwrap_or(0);
                let used = v["edge_tolerance"].as_f64().unwrap_or(0.0) as f32;
                if v["whole"].as_u64().unwrap_or(0) > 0 {
                    report(app, &v);
                } else if pixels > 0 && used > asked + 1e-3 {
                    app.status_ok(tr!("Magic Wand: the area's edge is very detailed, so it was evened out to within {px} bitmap pixels to select it.", px = used));
                } else if pixels > 0 {
                    app.status_ok(trn!("Magic Wand: an area of {n} pixel selected.", "Magic Wand: an area of {n} pixels selected.", pixels));
                }
            }
        }
    }
}

/// Closes the polygon in progress and selects what is inside it.
pub fn close_polygon(app: &mut App, shift: bool, multi: bool) {
    if app.lasso_mode != Mode::Polygon || app.drag != Drag::None {
        return;
    }
    let pts = std::mem::take(&mut app.lasso);
    if pts.len() < 3 {
        return;
    }
    let points: Vec<[f32; 2]> = pts.iter().map(|p| [p.x, p.y]).collect();
    if multi {
        app.onion_ui.sel.clear();
    }
    if let Some(v) = app.run("raw.select_area", json!({"points": points, "add": shift})) {
        report(app, &v);
    }
}

/// Whether a polygon is being placed.
pub fn placing(app: &App) -> bool {
    app.tool == Tool::Lasso && app.lasso_mode == Mode::Polygon && app.drag == Drag::None && !app.lasso.is_empty()
}

/// The keys of a polygon in progress: Enter closes it, Backspace takes the last corner back,
/// Esc cancels.
pub fn keys(app: &mut App, ui: &egui::Ui, shift: bool, multi: bool) {
    if !placing(app) {
        return;
    }
    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        app.lasso.clear();
    } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace)) {
        app.lasso.pop();
    } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::SHIFT, Key::Enter)) {
        close_polygon(app, shift, multi);
    }
}

/// Corners left over from another mode are dropped (the freehand loop keeps its own while it
/// is being dragged).
pub fn upkeep(app: &mut App) {
    if app.tool == Tool::Lasso && app.lasso_mode != Mode::Polygon && app.drag != Drag::Lasso && !app.lasso.is_empty() {
        app.lasso.clear();
    }
}

/// The polygon so far: its sides, a line to the pointer, the closing side, and its corners (the
/// first one larger: clicking it closes).
pub fn draw_overlay(app: &App, painter: &egui::Painter, xf: Xf, pointer: Option<Pos2>) {
    if !placing(app) {
        return;
    }
    let line = Stroke::new(1.5, T.selection);
    let mut pts: Vec<Pos2> = app.lasso.iter().map(|p| xf.to_screen(*p)).collect();
    let corners = pts.len();
    if let Some(p) = pointer {
        pts.push(p);
    }
    if let (Some(&first), Some(&last)) = (pts.first(), pts.last())
        && pts.len() >= 3
    {
        painter.add(egui::Shape::dashed_line(&[last, first], Stroke::new(1.0, T.selection.gamma_multiply(0.65)), 4.0, 3.0));
    }
    let closing = corners >= 3 && pointer.zip(pts.first()).is_some_and(|(p, f)| p.distance(*f) <= CLOSE);
    for (i, p) in pts.iter().take(corners).enumerate() {
        let r = if i == 0 { if closing { 5.0 } else { 3.5 } } else { 2.5 };
        painter.circle(*p, r, if i == 0 && closing { T.selection } else { egui::Color32::WHITE }, Stroke::new(1.0, T.selection));
    }
    painter.add(egui::Shape::line(pts, line));
}

#[cfg(test)]
mod tests {
    use super::*;
    use anicraft_engine::Session;
    use anicraft_engine::doc::Document;

    fn app() -> App {
        let ctx = egui::Context::default();
        let mut app = App::with_context(&ctx, Session::new(Document::default()), Some(std::path::PathBuf::from("unused.png")));
        app.run("draw.rect", json!({"x": 100, "y": 100, "w": 200, "h": 100, "fill": "#3366cc", "stroke": null, "object": false}));
        app.run("edit.deselect", json!({}));
        app.tool = Tool::Lasso;
        app
    }

    const XF: Xf = Xf { origin: Pos2::ZERO, zoom: 1.0 };

    /// Clicks place corners; a click on the first corner closes the polygon and cuts the raw
    /// shape along its straight sides; a double-click's second click adds no corner.
    #[test]
    fn polygon_clicks_select_a_straight_sided_area() {
        let mut app = app();
        app.lasso_mode = Mode::Polygon;
        for (x, y) in [(90.0, 90.0), (200.0, 90.0), (200.0, 90.5), (200.0, 210.0), (90.0, 210.0)] {
            click(&mut app, Vec2::new(x, y), XF, false, false);
        }
        assert_eq!(app.lasso.len(), 4, "the click half a pixel from the last corner is the same corner");
        assert!(placing(&app) && app.s.selection.is_empty());
        click(&mut app, Vec2::new(92.0, 91.0), XF, false, false);
        assert!(app.lasso.is_empty() && !placing(&app), "closed on the first corner");
        let b = app.s.selection_bounds();
        assert!((b.min.x - 100.0).abs() < 0.01 && (b.max.x - 200.0).abs() < 0.01, "the left half is selected: {b:?}");
        // Two corners are no area: closing them selects nothing and keeps no corners.
        click(&mut app, Vec2::new(0.0, 0.0), XF, false, false);
        click(&mut app, Vec2::new(50.0, 0.0), XF, false, false);
        close_polygon(&mut app, false, false);
        assert!(app.lasso.is_empty());
        // Another mode drops corners in progress.
        click(&mut app, Vec2::new(0.0, 0.0), XF, false, false);
        app.lasso_mode = Mode::Wand;
        upkeep(&mut app);
        assert!(app.lasso.is_empty());
    }

    /// The wand's click reaches the engine with the options set, and a click on a plain shape
    /// says what the wand is for instead of selecting.
    #[test]
    fn the_wand_says_what_it_needs() {
        let mut app = app();
        app.lasso_mode = Mode::Wand;
        click(&mut app, Vec2::new(150.0, 150.0), XF, false, false);
        assert!(app.s.selection.is_empty());
        assert!(app.status.as_ref().is_some_and(|s| s.text.contains("bitmap")), "{:?}", app.status.as_ref().map(|s| &s.text));
    }
}
