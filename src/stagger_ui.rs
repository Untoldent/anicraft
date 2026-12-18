//! The Timeline's Stagger Frames draft. Only Commit sends a document command.

use crate::a11y::Named;
use crate::app::App;
use crate::dock::Panel;
use crate::theme::{T, Type, text, with_type};
use crate::timeline::FrameSel;
use anicraft_engine::MAX_FRAME;
use anicraft_engine::doc::{Layer, LayerId};
use egui::{Context, Key, Modifiers, Painter, PointerButton, Pos2, Rect, Response, Stroke, StrokeKind, ViewportId, pos2};
use serde_json::json;
use std::time::Duration;

pub(crate) const COMMAND: &str = "timeline.stagger_frames";
use anicraft_engine::cmds_stagger::MAX_INTERVAL;
const EDGE_DELAY: f64 = 0.5;
const EDGE_REPEAT: f64 = 0.1;
const WHEEL_POINTS_PER_FRAME: f32 = 40.0;
const MAX_POINT_STEPS_PER_PASS: f32 = 8.0;

struct SliderDrag {
    last: Pos2,
    moved: bool,
    edge: Option<(i32, f64)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Padding {
    Empty,
    Held,
    #[default]
    #[serde(other)]
    None,
}

impl Padding {
    fn label(self) -> &'static str {
        match self {
            Self::None => tr!("None"),
            Self::Empty => tr!("Empty frames"),
            Self::Held => tr!("Held frames"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Empty => "empty",
            Self::Held => "held",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Settings {
    interval: i32,
    hold_first: bool,
    overwrite: bool,
    padding: Padding,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub start: u32,
    pub end: u32,
}

pub(crate) struct Draft {
    source: FrameSel,
    rows: Vec<LayerId>,
    tab: u64,
    revision: u64,
    scene: usize,
    symbol: Option<anicraft_engine::doc::SymbolId>,
    settings: Settings,
    capacity: i32,
    slider_drag: Option<SliderDrag>,
    wheel_fraction: f32,
    owns_wheel: bool,
    viewport: Option<ViewportId>,
    focus: bool,
    interval_field: Option<egui::Id>,
    error: Option<String>,
}

pub(crate) fn enabled(app: &App) -> bool {
    app.stagger.is_none()
        && !app.modal_open()
        && app.start.is_none()
        && app.drag == crate::app::Drag::None
        && app.tl_drag == crate::timeline::TlDrag::None
        && app.dock_view.drag.is_none()
        && !app.s.in_gesture()
        && crate::timeline::button_states(app).is_none()
        && !app.s.editing_group()
        && app.frame_sel.is_some_and(|sel| valid_range(sel) && crate::timeline::stagger_rows(app, sel).len() >= 2)
}

fn valid_range(sel: FrameSel) -> bool {
    let (start, last) = sel.frames();
    last <= MAX_FRAME && last - start < 10_000
}

fn initial_capacity(selection: FrameSel) -> i32 {
    let (first, last) = selection.frames();
    (last - first + 1).min(MAX_INTERVAL) as i32
}

pub(crate) fn open(app: &mut App) {
    let Some(source) = app.frame_sel.filter(|_| enabled(app)) else { return };
    app.show_panel(Panel::Timeline);
    app.playing = false;
    let rows = crate::timeline::stagger_rows(app, source);
    app.stagger = Some(Draft {
        source,
        rows,
        tab: app.tabs.active_id(),
        revision: app.s.revision,
        scene: app.s.scene,
        symbol: app.s.editing_symbol(),
        settings: Settings {
            hold_first: app.prefs.stagger_hold_first,
            overwrite: app.prefs.stagger_overwrite,
            padding: app.prefs.stagger_padding,
            ..Settings::default()
        },
        capacity: initial_capacity(source),
        slider_drag: None,
        wheel_fraction: 0.0,
        owns_wheel: false,
        viewport: None,
        focus: true,
        interval_field: None,
        error: None,
    });
}

impl Draft {
    pub(crate) fn set_review_interval(&mut self) {
        self.settings.interval = 4;
    }

    fn current(&self, app: &App) -> bool {
        app.panel_visible(Panel::Timeline)
            && app.tabs.active_id() == self.tab
            && app.s.revision == self.revision
            && app.s.scene == self.scene
            && app.s.editing_symbol() == self.symbol
            && !app.s.editing_group()
            && app.drag == crate::app::Drag::None
            && app.tl_drag == crate::timeline::TlDrag::None
            && app.dock_view.drag.is_none()
            && !app.s.in_gesture()
            && !app.s.array_preview_active()
            && !app.document_modal_open()
            && !app.file_dialog_open()
            && app.start.is_none()
            && !app.playing
            && app.frame_sel == Some(self.source)
            && self.rows == crate::timeline::stagger_rows(app, self.source)
    }

    fn delay(&self, row: usize) -> u64 {
        let rank = if self.settings.interval < 0 { self.rows.len() - 1 - row } else { row };
        rank as u64 * u64::from(self.settings.interval.unsigned_abs())
    }

    /// The symmetric rail must be safe for either direction. A row without an
    /// edit at the selection start retains its rank but adds no displacement bound.
    fn limits(&self, app: &App) -> [i32; 2] {
        let (start, last) = self.source.frames();
        let mut limits = [MAX_INTERVAL; 2];
        for (i, id) in self.rows.iter().enumerate() {
            let Some(layer) = app.s.timeline().layer(*id) else { return [0; 2] };
            if layer.end_frame() <= start {
                continue;
            }
            let rank = i.max(self.rows.len() - 1 - i) as u32;
            for (mode, limit) in limits.iter_mut().enumerate() {
                let bound = anicraft_engine::cmds_stagger::row_bound(layer, last + 1, mode != 0);
                *limit = (*limit).min((MAX_FRAME + 1).saturating_sub(bound) / rank);
            }
        }
        limits.map(|limit| limit as i32)
    }

    fn set_interval(&mut self, value: i32, limit: i32) {
        self.settings.interval = value.clamp(-limit, limit);
        self.capacity = self.capacity.max(self.settings.interval.abs());
    }

    fn reset(&mut self) {
        self.settings = Settings::default();
        self.capacity = initial_capacity(self.source);
        self.wheel_fraction = 0.0;
        self.slider_drag = None;
    }

    fn wheel_interval(&mut self, ctx: &Context, dialog: egui::Id, limit: i32) -> bool {
        let popup = egui::Popup::is_any_open(ctx);
        let hovered = !popup
            && egui::AreaState::load(ctx, dialog)
                .is_some_and(|area| ctx.rect_contains_pointer(egui::LayerId::new(egui::Order::Foreground, dialog), area.rect()));
        if !hovered {
            self.wheel_fraction = 0.0;
        }
        let mut steps = 0_i32;
        ctx.input_mut(|input| {
            let mut points = 0.0;
            let mut lines = 0.0;
            let mut has_wheel = false;
            input.events.retain(|event| {
                let egui::Event::MouseWheel { unit, delta, phase, source, .. } = event else { return true };
                has_wheel = true;
                if !hovered {
                    return true;
                }
                if *phase == egui::TouchPhase::Move && *source != egui::MouseWheelSource::Momentum && delta.y.is_finite() && delta.y != 0.0 {
                    match unit {
                        egui::MouseWheelUnit::Point => points += delta.y,
                        egui::MouseWheelUnit::Line => lines += delta.y,
                        egui::MouseWheelUnit::Page => steps = steps.saturating_add(delta.y.signum() as i32),
                    }
                }
                false
            });
            if has_wheel {
                self.owns_wheel = hovered;
            }
            if self.owns_wheel && !popup {
                // The wheel integrator can still emit a smooth tail on a pass
                // with no new event after the pointer has left the dialog.
                input.smooth_scroll_delta = egui::Vec2::ZERO;
            }
            let fractional_steps =
                self.wheel_fraction + lines + (points / WHEEL_POINTS_PER_FRAME).clamp(-MAX_POINT_STEPS_PER_PASS, MAX_POINT_STEPS_PER_PASS);
            self.wheel_fraction = fractional_steps.fract();
            steps = steps.saturating_add(fractional_steps as i32);
            if self.slider_drag.is_some() || input.pointer.primary_down() {
                self.wheel_fraction = 0.0;
                steps = 0;
            }
        });
        let before = self.settings.interval;
        self.set_interval(before.saturating_add(steps), limit);
        self.settings.interval != before
    }

    fn extend_at_edge(&mut self, ui: &egui::Ui, slider: &Response, endpoint: i32, limit: i32) {
        let (focused, origin, at, now) = ui.input(|input| {
            (input.focused && input.viewport().focused.unwrap_or(true), input.pointer.press_origin(), input.pointer.interact_pos(), input.time)
        });
        if !focused || slider.lost_focus() || !slider.dragged_by(PointerButton::Primary) {
            self.slider_drag = None;
            return;
        }
        if slider.drag_started_by(PointerButton::Primary) {
            self.slider_drag = origin.map(|last| SliderDrag { last, moved: false, edge: None });
        }
        let Some(drag) = &mut self.slider_drag else { return };
        // Slider capture starts on press. Require a pointer move to distinguish a drag from a press.
        let at = at.unwrap_or(drag.last);
        drag.moved |= at != drag.last;
        drag.last = at;

        // The standard slider insets the thumb's centre by half its visual width.
        let half_width = slider.rect.height() / 2.5
            * match ui.visuals().handle_shape {
                egui::style::HandleShape::Circle => 1.0,
                egui::style::HandleShape::Rect { aspect_ratio } => aspect_ratio,
            };
        let end = if at.x <= slider.rect.left() + half_width {
            -1
        } else if at.x >= slider.rect.right() - half_width {
            1
        } else {
            0
        };
        if !drag.moved || end == 0 || endpoint >= limit {
            drag.edge = None;
            return;
        }
        let (_, due) = drag.edge.filter(|(edge, _)| *edge == end).unwrap_or((end, now + EDGE_DELAY));
        if now < due {
            drag.edge = Some((end, due));
            ui.ctx().request_repaint_after(Duration::from_secs_f64(due - now));
            return;
        }

        let next = endpoint + 1;
        drag.edge = Some((end, now + EDGE_REPEAT));
        self.set_interval(end * next, limit);
        if next < limit {
            ui.ctx().request_repaint_after(Duration::from_secs_f64(EDGE_REPEAT));
        }
        // Refresh the slider's accessible range after its capacity changes.
        ui.ctx().request_repaint();
    }

    #[cfg(test)]
    fn placement(&self, layer: LayerId) -> Option<Placement> {
        self.placement_at(self.rows.iter().position(|id| *id == layer)?)
    }

    fn placement_at(&self, row: usize) -> Option<Placement> {
        let (start, last) = self.source.frames();
        let delay = self.delay(row);
        if delay == 0 || u64::from(start) + delay > u64::from(MAX_FRAME) {
            return None;
        }
        let delay = u32::try_from(delay).ok()?;
        Some(Placement { start: start + delay, end: (last + 1 + delay).min(MAX_FRAME + 1) })
    }

    fn displaced_end(&self, layer: &Layer, row: usize) -> Option<u32> {
        let (start, last) = self.source.frames();
        (!layer.keyframes.is_empty())
            .then(|| anicraft_engine::cmds_stagger::displaced_end(layer, start, last + 1, self.delay(row) as u32, self.settings.overwrite))
    }

    pub(crate) fn padding_target(&self, timeline: &anicraft_engine::doc::Timeline) -> u32 {
        if self.settings.padding == Padding::None || self.settings.interval == 0 {
            return 0;
        }
        self.rows.iter().enumerate().filter_map(|(row, id)| self.displaced_end(timeline.layer(*id)?, row)).max().unwrap_or(0)
    }

    fn padding_span(&self, layer: &Layer, row: usize, target: u32) -> Option<(u32, u32)> {
        let begin = self.displaced_end(layer, row)?;
        (begin < target).then_some((begin, target))
    }

    pub(crate) fn preview_end(&self, timeline: &anicraft_engine::doc::Timeline) -> u32 {
        if self.settings.interval == 0 {
            return 0;
        }
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(row, id)| {
                let layer = timeline.layer(*id)?;
                let end = self.displaced_end(layer, row)?;
                let destructive = self.settings.overwrite && layer.end_frame() > self.source.frames().0;
                Some(end.max(self.placement_at(row).filter(|_| destructive).map_or(0, |p| p.end)))
            })
            .max()
            .unwrap_or(0)
    }

    fn summary(&self) -> String {
        let n = self.rows.len();
        let delay = u64::from(self.settings.interval.unsigned_abs()) * n.saturating_sub(1) as u64;
        let delay = trn!("{n} frame", "{n} frames", delay);
        trn!("{n} layer selected · Maximum delay {delay}", "{n} layers selected · Maximum delay {delay}", n, delay = delay)
    }
}

pub(crate) fn upkeep(app: &mut App) {
    if app.stagger.as_ref().is_some_and(|draft| !draft.current(app)) {
        app.stagger = None;
    }
}

fn restore_focus(ctx: &Context) {
    crate::a11y::focus_region(ctx, crate::a11y::Region::Timeline);
}

pub(crate) fn escape(app: &mut App, ctx: &Context) {
    let Some(draft) = &app.stagger else { return };
    let here = ctx.viewport_id();
    let owner = draft.viewport;
    let in_dialog_window = owner.is_none_or(|id| id == here);
    if (!in_dialog_window && here != ViewportId::ROOT)
        || app.document_modal_open()
        || app.array_quit_pending
        || app.file_dialog_open()
        || app.palette.is_some()
        || app.s.array_preview_active()
        || app.dock_view.drag.is_some()
        || app.drag != crate::app::Drag::None
        || app.tl_drag != crate::timeline::TlDrag::None
        || app.text_edit.is_some()
        || app.path_pick.is_some()
        || egui::Popup::is_any_open(ctx)
        || app.tool_flyout.dismissed_here(ctx)
        || crate::array_panel::current_or_previous_text(ctx).is_some_and(|id| !in_dialog_window || draft.interval_field != Some(id))
    {
        return;
    }
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        app.stagger = None;
        if in_dialog_window {
            restore_focus(ctx);
        } else if let Some(owner) = owner {
            ctx.request_repaint_of(owner);
        }
    }
}

/// Matched against both document state IDs so a different edit or an abandoned redo
/// branch cannot pick up this selection, even if its history position is the same.
pub(crate) struct UndoSelection {
    before: anicraft_engine::StateId,
    tab: u64,
    scene: usize,
    symbol: Option<anicraft_engine::doc::SymbolId>,
    source: FrameSel,
}

impl UndoSelection {
    fn matches_context(&self, app: &App) -> bool {
        app.tabs.active_id() == self.tab && app.s.scene == self.scene && app.s.editing_symbol() == self.symbol && !app.s.editing_group()
    }
}

/// Capture the context and predecessor state before a history action. After Undo
/// the next redo snapshot identifies the last edge actually traversed.
pub(crate) struct HistoryNavigation {
    tab: u64,
    scene: usize,
    symbol: Option<anicraft_engine::doc::SymbolId>,
    group: bool,
    state: anicraft_engine::StateId,
}

impl HistoryNavigation {
    pub(crate) fn capture(app: &App) -> Self {
        Self { tab: app.tabs.active_id(), scene: app.s.scene, symbol: app.s.editing_symbol(), group: app.s.editing_group(), state: app.s.state }
    }

    pub(crate) fn finish(self, app: &mut App, undoing: bool) {
        // A restored rectangle belongs to the predecessor of this Stagger step.
        // Retire it whenever History leaves that state, in either direction.
        if let Some(after) = app.restored_stagger.take()
            && let Some(step) = app.stagger_undo.get(&after)
            && step.before == self.state
            && !self.group
            && step.tab == self.tab
            && step.scene == self.scene
            && step.symbol == self.symbol
            && app.frame_sel == Some(step.source)
        {
            app.frame_sel = None;
        }
        // Only arriving at the predecessor by undoing its Stagger step restores
        // a rectangle. Redoing an earlier edit merely returns to that state.
        if undoing
            && let Some(after) = app.s.history().redo_successor()
            && let Some(step) = app.stagger_undo.get(&after)
            && step.before == app.s.state
            && !self.group
            && step.tab == self.tab
            && step.scene == self.scene
            && step.symbol == self.symbol
            && step.matches_context(app)
        {
            app.frame_sel = Some(step.source);
            app.restored_stagger = Some(after);
        }
    }
}

fn commit(app: &mut App, ctx: &Context) {
    let Some(mut draft) = app.stagger.take() else { return };
    if draft.settings.interval == 0 {
        restore_focus(ctx);
        return;
    }
    crate::ink::flush(app);
    if !draft.current(app) {
        return;
    }
    if draft.settings.interval.abs() > draft.limits(app)[usize::from(draft.settings.overwrite)] {
        app.stagger = Some(draft);
        return;
    }

    let before = app.s.state;
    let layers: Vec<_> = draft.rows.iter().map(|id| id.0).collect();
    let (start, last) = draft.source.frames();
    if let Some(result) = app.run(
        COMMAND,
        json!({"layers": layers, "frame": start, "count": last + 1 - start, "interval": draft.settings.interval,
        "hold_first": draft.settings.hold_first, "overwrite": draft.settings.overwrite, "padding": draft.settings.padding.key()}),
    ) {
        app.frame_sel = None;
        app.restored_stagger = None;
        if result["changed"].as_u64() == Some(0) {
            app.status_ok(tr!("No frames changed"));
        } else {
            if app.s.state != before
                && let Some(predecessor) = app.s.history().undo_predecessor()
            {
                app.stagger_undo.insert(
                    app.s.state,
                    UndoSelection { before: predecessor, tab: draft.tab, scene: draft.scene, symbol: draft.symbol, source: draft.source },
                );
                if app.stagger_undo.len() > anicraft_engine::history::MAX_STEPS {
                    app.stagger_undo.pop_first();
                }
            }
            app.status_ok(tr!("Staggered frames · {undo} to undo", undo = app.undo_key()));
        }
        restore_focus(ctx);
    } else {
        draft.error = app.status.as_ref().filter(|status| status.error).map(|status| status.text.clone());
        if draft.current(app) {
            app.stagger = Some(draft);
        }
    }
}

pub(crate) fn controls(app: &mut App, ctx: &Context) {
    escape(app, ctx);
    upkeep(app);
    let Some(mut draft) = app.stagger.take() else { return };
    let first_draw = draft.viewport != Some(ctx.viewport_id());
    draft.viewport = Some(ctx.viewport_id());
    if first_draw {
        draft.focus = true;
        draft.slider_drag = None;
        draft.owns_wheel = false;
        draft.wheel_fraction = 0.0;
    }
    let limits = draft.limits(app);
    let limit = limits[usize::from(draft.settings.overwrite)];
    draft.set_interval(draft.settings.interval, limit);
    let before = draft.settings;
    let mut apply = false;
    let mut cancel = false;
    let dialog = egui::Id::unique("stagger_frames_dialog");
    let mut announce = draft.wheel_interval(ctx, dialog, limit);
    let work = crate::windows::work_area(ctx);
    let title = tr!("Stagger Frames");
    let shown = crate::windows::new(ctx, title)
        .id(dialog)
        .order(egui::Order::Foreground)
        .default_pos(pos2(work.center().x - 185.0, work.top() + 36.0))
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(360.0_f32.min((work.width() - 24.0).max(150.0)));
            ui.horizontal_wrapped(|ui| {
                ui.label(text(Type::Caption, tr!("Bottom first")));
                let endpoint = draft.capacity.min(limit);
                let slider = ui
                    .add_enabled(limit > 0, egui::Slider::new(&mut draft.settings.interval, -endpoint..=endpoint).show_value(false))
                    .named(tr!("Stagger interval slider"));
                crate::a11y::focus_ring(ui, &slider);
                draft.extend_at_edge(ui, &slider, endpoint, limit);
                ui.label(text(Type::Caption, tr!("Top first")));
                let mut interval = draft.settings.interval;
                let field = with_type(ui, Type::Data, |ui| {
                    ui.add_enabled(limit > 0, egui::DragValue::new(&mut interval).range(-limit..=limit).max_decimals(0).speed(1.0))
                })
                .named(tr!("Stagger interval in frames"));
                if field.changed() {
                    draft.set_interval(interval, limit);
                    ui.ctx().request_repaint();
                }
                draft.interval_field = Some(field.id);
                crate::a11y::focus_ring(ui, &field);
                if draft.focus && !ui.is_sizing_pass() {
                    field.request_focus();
                    draft.focus = false;
                }
                announce |=
                    (slider.changed() && !slider.dragged()) || slider.drag_stopped() || (field.changed() && !field.dragged()) || field.drag_stopped();
            });
            ui.horizontal_wrapped(|ui| {
                let hold = crate::theme::checkbox(ui, &mut draft.settings.hold_first, tr!("Hold first frame"))
                    .on_hover_text(tr!("Fill the delay with the contents of the first selected frame."));
                let overwrite = crate::theme::checkbox(ui, &mut draft.settings.overwrite, tr!("Overwrite frames"))
                    .on_hover_text(tr!("Replace the lead-in and destination frames. With this off, later frames move right."));
                crate::a11y::focus_ring(ui, &hold);
                crate::a11y::focus_ring(ui, &overwrite);
            });
            ui.horizontal(|ui| {
                ui.label(tr!("Padding"));
                egui::ComboBox::from_id_salt("stagger_padding")
                    .selected_text(draft.settings.padding.label())
                    .show_ui(ui, |ui| {
                        for padding in [Padding::None, Padding::Empty, Padding::Held] {
                            ui.selectable_value(&mut draft.settings.padding, padding, padding.label());
                        }
                    })
                    .response
                    .set_name(tr!("Padding"));
            });
            ui.separator();
            let current_limit = ui
                .horizontal_wrapped(|ui| {
                    if ui.button(tr!("Reset")).clicked() {
                        draft.reset();
                        ui.ctx().request_repaint();
                        announce = true;
                    }
                    cancel = ui.button(tr!("Cancel")).clicked();
                    let current_limit = limits[usize::from(draft.settings.overwrite)];
                    if current_limit != limit {
                        draft.set_interval(draft.settings.interval, current_limit);
                        draft.slider_drag = None;
                        ui.ctx().request_repaint();
                    }
                    apply = ui.add_enabled(draft.settings.interval != 0, egui::Button::new(tr!("Commit"))).clicked();
                    current_limit
                })
                .inner;
            ui.horizontal_wrapped(|ui| {
                if draft.settings != before {
                    draft.error = None;
                }
                let bounds = (current_limit == 0).then(|| tr!("There is no room to stagger these frames. Select fewer frames or layers."));
                if let Some(error) = bounds.or(draft.error.as_deref()) {
                    ui.label(text(Type::Caption, error).color(T.error));
                } else {
                    let summary = draft.summary();
                    let mode = if draft.settings.overwrite { tr!("Replace lead-in and destination frames") } else { tr!("Shift later frames right") };
                    ui.label(text(Type::Caption, &summary));
                    ui.label(text(Type::Caption, mode));
                    if announce || draft.settings != before && draft.settings.interval == before.interval {
                        app.status_ok(summary);
                    }
                }
            });
        });

    crate::a11y::name_title_bar(&shown, title);

    if draft.settings.padding != app.prefs.stagger_padding
        || draft.settings.hold_first != app.prefs.stagger_hold_first
        || draft.settings.overwrite != app.prefs.stagger_overwrite
    {
        app.prefs.stagger_hold_first = draft.settings.hold_first;
        app.prefs.stagger_overwrite = draft.settings.overwrite;
        app.prefs.stagger_padding = draft.settings.padding;
        app.save_prefs();
    }
    if cancel {
        restore_focus(ctx);
    } else {
        app.stagger = Some(draft);
        if apply {
            commit(app, ctx);
        }
    }
}

/// Paint on the existing clipped row painter and use the same frame coordinates as its cells.
pub(crate) fn paint(
    draft: &Draft,
    layer: &Layer,
    painter: &Painter,
    cells: Rect,
    x_of: impl Fn(u32) -> f32,
    visible: std::ops::Range<u32>,
    padding_target: u32,
) {
    let Some(row) = draft.rows.iter().position(|id| *id == layer.id) else { return };
    let (source, _) = draft.source.frames();
    let bounds = |a, b| Rect::from_min_max(pos2(x_of(a), cells.top() + 2.0), pos2(x_of(b) - 1.0, cells.bottom() - 2.0));
    if let Some((start, stop)) = draft.padding_span(layer, row, padding_target) {
        let padding = bounds(start, stop);
        let color = if draft.settings.padding == Padding::Held { T.accent } else { T.text_dim };
        painter.rect_filled(padding, 1.0, color.gamma_multiply(0.14));
        painter.line_segment([padding.left_top(), padding.right_top()], Stroke::new(1.0, color));
    }
    let Some(place) = draft.placement_at(row).filter(|_| layer.end_frame() > source) else { return };
    if draft.settings.hold_first || draft.settings.overwrite {
        let lead = bounds(source, place.start);
        let color = if draft.settings.hold_first { T.accent } else { T.text_dim };
        painter.rect_filled(lead, 1.0, color.gamma_multiply(0.2));
        painter.line_segment([lead.left_bottom(), lead.right_bottom()], Stroke::new(1.0, color));
    }
    let delay = place.start - source;
    if draft.settings.overwrite {
        let footprint = bounds(place.start, place.end);
        painter.line_segment([footprint.left_bottom(), footprint.right_bottom()], Stroke::new(1.0, T.text_dim));
    }
    let Some((from, to)) = anicraft_engine::cmds_stagger::selected_material(layer, source, draft.source.frames().1 + 1) else { return };
    let (from, to) = (from + delay, to + delay);
    let moved = bounds(from, to);
    if !moved.intersects(cells) {
        return;
    }
    painter.rect_filled(moved, 1.0, T.selection.gamma_multiply(0.25));
    painter.rect_stroke(moved, 1.0, Stroke::new(1.5, T.selection), StrokeKind::Inside);
    for f in (from + 1).max(visible.start)..to.min(visible.end) {
        let x = x_of(f);
        painter.line_segment([pos2(x, moved.bottom() - 4.0), pos2(x, moved.bottom())], Stroke::new(1.0, T.selection));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anicraft_engine::{
        Session,
        doc::{ElementId, LayerKind, SymbolKind},
    };
    use egui::accesskit::{Action, ActionData, ActionRequest, Node, NodeId, TreeId};
    use egui::{Event, FullOutput, RawInput, vec2};

    fn frame(ctx: &Context, app: &mut App, events: Vec<Event>) -> FullOutput {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1400.0, 920.0))), events, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| app.frame(ui));
        output.textures_delta.clear();
        output
    }

    fn selected() -> (App, Context, Vec<LayerId>) {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = App::with_context(&ctx, Session::default(), Some("unused.png".into()));
        app.dock.bottom.size = Some(340.0);
        for _ in 0..3 {
            app.run("layer.new", json!({})).expect("layer");
        }
        let ids: Vec<_> = app.s.timeline().layers.iter().map(|layer| layer.id).collect();
        app.run("timeline.insert_frame", json!({"layers": ids.iter().map(|id| id.0).collect::<Vec<_>>(), "frame": 0, "count": 90})).expect("frames");
        app.run("timeline.goto", json!({"frame": 8})).expect("playhead");
        app.frame_sel = ids.first().zip(ids.last()).map(|(a, b)| FrameSel { anchor: (*a, 5), head: (*b, 14) });
        frame(&ctx, &mut app, vec![]);
        (app, ctx, ids)
    }

    fn node(ctx: &Context, app: &mut App, label: &str) -> (NodeId, Node) {
        // A newly opened floating window gets an invisible sizing pass.
        (0..3)
            .find_map(|_| frame(ctx, app, vec![]).platform_output.accesskit_update?.nodes.into_iter().find(|(_, node)| node.label() == Some(label)))
            .unwrap_or_else(|| panic!("missing accessible control {label}"))
    }

    fn action(ctx: &Context, app: &mut App, label: &str, action: Action, data: Option<ActionData>) {
        let (target_node, _) = node(ctx, app, label);
        frame(ctx, app, vec![Event::AccessKitActionRequest(ActionRequest { action, target_tree: TreeId::ROOT, target_node, data })]);
        frame(ctx, app, vec![]);
    }

    fn set(ctx: &Context, app: &mut App, label: &str, value: f64) {
        action(ctx, app, label, Action::SetValue, Some(ActionData::NumericValue(value)));
    }

    fn key(key: Key) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
    }

    #[test]
    fn stagger_entry_uses_visible_timeline_rows_and_disables_buttons() {
        let (mut app, ctx, rows) = selected();
        assert_eq!(anicraft_engine::find_command(COMMAND).expect("command").menu, "Modify/Timeline");
        assert!(crate::menus::enabled(&app, COMMAND));
        let saved = app.frame_sel;
        app.frame_sel = rows.first().map(|id| FrameSel::cell(*id, 8));
        assert!(!crate::menus::enabled(&app, COMMAND));
        app.frame_sel = saved;
        let mut rows = rows.into_iter();
        let hidden = rows.next().expect("hidden row");
        let folder = rows.next().expect("folder row");
        let guide = rows.next().expect("guide row");
        let hidden_layer = app.s.doc.timeline_mut(0).layer_mut(hidden).expect("hidden");
        hidden_layer.visible = false;
        hidden_layer.locked = true;
        hidden_layer.kind = LayerKind::Mask;
        app.s.doc.timeline_mut(0).layer_mut(guide).expect("guide").kind = LayerKind::Guide;
        app.s.doc.timeline_mut(0).layer_mut(folder).expect("folder").kind = LayerKind::Folder;
        app.invoke(COMMAND);
        let draft = app.stagger.as_ref().expect("draft");
        assert!(draft.rows.contains(&hidden) && draft.rows.contains(&guide) && !draft.rows.contains(&folder));

        let mut app = App::with_context(&ctx, Session::new(anicraft_engine::doc::sample::interactive()), Some("unused.png".into()));
        let button = app.s.doc.library.iter().find(|sym| sym.kind == SymbolKind::Button).expect("sample button").id;
        app.run("symbol.edit", json!({"symbol": button.0})).expect("open button");
        app.run("layer.new", json!({})).expect("second button layer");
        let layers = &app.s.timeline().layers;
        if let (Some(a), Some(b)) = (layers.first(), layers.last()) {
            app.frame_sel = Some(FrameSel { anchor: (a.id, 0), head: (b.id, 1) });
        }
        assert!(app.frame_sel.is_some_and(|sel| crate::timeline::stagger_rows(&app, sel).len() >= 2));
        assert!(!crate::menus::enabled(&app, COMMAND));
        app.invoke(COMMAND);
        assert!(app.stagger.is_none());
    }

    #[test]
    fn stagger_widgets_sync_and_reset_without_editing_then_escape() {
        let (mut app, ctx, rows) = selected();
        let original = app.s.doc.clone();
        let selection = app.frame_sel;
        let history = app.s.history().undo_len();
        app.invoke(COMMAND);
        assert!(node(&ctx, &mut app, "Commit").1.is_disabled());
        set(&ctx, &mut app, "Stagger interval in frames", 18.0);
        let (_, rail) = node(&ctx, &mut app, "Stagger interval slider");
        assert_eq!((rail.min_numeric_value(), rail.max_numeric_value(), rail.numeric_value()), (Some(-18.0), Some(18.0), Some(18.0)));
        set(&ctx, &mut app, "Stagger interval in frames", -27.0);
        let (_, rail) = node(&ctx, &mut app, "Stagger interval slider");
        assert_eq!((rail.min_numeric_value(), rail.max_numeric_value(), rail.numeric_value()), (Some(-27.0), Some(27.0), Some(-27.0)));
        let d = app.stagger.as_ref().expect("draft");
        assert_eq!(d.settings.interval, -27);
        let last = *rows.last().expect("last");
        assert_eq!(d.placement(*rows.first().expect("first")).expect("destination").start, 5 + 27 * (rows.len() as u32 - 1));
        set(&ctx, &mut app, "Stagger interval slider", -3.0);
        assert_eq!(node(&ctx, &mut app, "Stagger interval in frames").1.numeric_value(), Some(-3.0));
        assert_eq!(node(&ctx, &mut app, "Stagger interval slider").1.max_numeric_value(), Some(27.0));
        assert_eq!(app.stagger.as_ref().and_then(|d| d.placement(last)), None);
        action(&ctx, &mut app, "Hold first frame", Action::Click, None);
        action(&ctx, &mut app, "Overwrite frames", Action::Click, None);
        let d = app.stagger.as_ref().expect("draft");
        assert!(d.settings.hold_first && d.settings.overwrite);
        action(&ctx, &mut app, "Reset", Action::Click, None);
        assert_eq!(app.stagger.as_ref().expect("draft").settings, Settings::default());
        assert_eq!(node(&ctx, &mut app, "Stagger interval slider").1.max_numeric_value(), Some(10.0));
        frame(&ctx, &mut app, vec![key(Key::Escape)]);
        assert!(app.stagger.is_none());
        assert_eq!(app.s.doc, original);
        assert_eq!(app.frame_sel, selection);
        assert_eq!(app.s.history().undo_len(), history);
        assert_eq!(crate::a11y::focused_region(&ctx), Some(crate::a11y::Region::Timeline));
    }

    #[test]
    fn stagger_initial_range_uses_the_inclusive_selection_width_and_resets_to_it() {
        let (mut app, ctx, rows) = selected();
        let first = *rows.first().expect("first row");
        let last = *rows.last().expect("last row");
        app.frame_sel = Some(FrameSel { anchor: (first, 17), head: (last, 5) });
        app.invoke(COMMAND);
        let range = |app: &mut App| {
            let (_, rail) = node(&ctx, app, "Stagger interval slider");
            (rail.min_numeric_value(), rail.max_numeric_value(), rail.numeric_value())
        };
        assert_eq!(range(&mut app), (Some(-13.0), Some(13.0), Some(0.0)));
        set(&ctx, &mut app, "Stagger interval in frames", -27.0);
        set(&ctx, &mut app, "Stagger interval slider", 3.0);
        assert_eq!(range(&mut app), (Some(-27.0), Some(27.0), Some(3.0)));
        action(&ctx, &mut app, "Reset", Action::Click, None);
        assert_eq!(range(&mut app), (Some(-13.0), Some(13.0), Some(0.0)));

        action(&ctx, &mut app, "Cancel", Action::Click, None);
        app.frame_sel = Some(FrameSel { anchor: (first, 0), head: (last, 112) });
        app.invoke(COMMAND);
        assert_eq!(range(&mut app), (Some(-100.0), Some(100.0), Some(0.0)));
    }

    #[test]
    fn stagger_remembers_checkbox_and_padding_preferences_without_editing_the_document() {
        let (mut app, ctx, _) = selected();
        let state = app.s.state;
        let history = app.s.history_len();
        app.invoke(COMMAND);
        action(&ctx, &mut app, "Hold first frame", Action::Click, None);
        action(&ctx, &mut app, "Overwrite frames", Action::Click, None);
        action(&ctx, &mut app, "Padding", Action::Click, None);
        action(&ctx, &mut app, "Held frames", Action::Click, None);
        action(&ctx, &mut app, "Cancel", Action::Click, None);
        let saved = serde_json::to_string(&app.prefs).expect("saved preferences");
        app.prefs = serde_json::from_str(&saved).expect("restored preferences");
        app.invoke(COMMAND);
        assert_eq!(
            app.stagger.as_ref().expect("draft").settings,
            Settings { hold_first: true, overwrite: true, padding: Padding::Held, ..Settings::default() }
        );
        action(&ctx, &mut app, "Reset", Action::Click, None);
        assert_eq!(app.prefs.stagger_padding, Padding::None);
        assert!(!app.prefs.stagger_hold_first && !app.prefs.stagger_overwrite);
        assert_eq!(app.s.state, state);
        assert_eq!(app.s.history_len(), history);
    }

    #[test]
    fn stagger_undo_restores_the_rectangle_only_for_its_own_history_step() {
        let (mut app, ctx, rows) = selected();
        let symbol = app.run("library.new_symbol", json!({"edit": false})).expect("symbol")["symbol"].clone();
        let original = app.frame_sel;
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval slider", 3.0);
        action(&ctx, &mut app, "Commit", Action::Click, None);
        assert!(app.frame_sel.is_none());
        let tab = app.tabs.active_id();
        app.perform("file.new", crate::start::new_params(1280, 720, 24.0));
        assert_ne!(app.tabs.active_id(), tab);
        assert!(app.frame_sel.is_none(), "do not carry the rectangle between documents");
        assert!(crate::tabs::activate_id(&mut app, tab));

        let layer = rows[0];
        app.run("layer.rename", json!({"layer": layer.0, "name": "Later edit"})).expect("rename");
        app.invoke("edit.undo");
        assert!(app.frame_sel.is_none());
        app.invoke("edit.undo");
        frame(&ctx, &mut app, vec![]);
        assert_eq!(app.frame_sel, original);
        assert!(crate::menus::enabled(&app, COMMAND));
        frame(&ctx, &mut app, vec![shortcut(Key::Y)]);
        assert!(app.frame_sel.is_none(), "redo clears the restored rectangle");
        app.run("symbol.edit", json!({"symbol": symbol})).expect("edit symbol");
        app.run("edit.undo", json!({})).expect("undo from another context");
        assert!(app.frame_sel.is_none());
    }

    fn shortcut(key: Key) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL | Modifiers::COMMAND }
    }

    #[test]
    fn stagger_preview_blocks_f5_undo_history_and_frame_grid_edits() {
        for floating in [false, true] {
            let (mut app, ctx, _) = selected();
            if floating {
                app.dock_view.inside = true;
                app.dock.move_to(Panel::Timeline, crate::dock::Target::Float(Some([120.0, 140.0])));
                for _ in 0..8 {
                    frame(&ctx, &mut app, vec![]);
                }
            }
            let source = app.frame_sel;
            let original = app.s.doc.clone();
            let history = app.s.history_len();
            app.invoke(COMMAND);
            set(&ctx, &mut app, "Stagger interval slider", 4.0);
            action(&ctx, &mut app, "Hold first frame", Action::Click, None);
            frame(&ctx, &mut app, vec![key(Key::F5), shortcut(Key::Z)]);
            assert!(!crate::menus::enabled(&app, "timeline.insert_frame"));
            app.invoke("timeline.insert_frame");
            app.travel_history(history - 1).expect("blocked History navigation");
            let geo = app.drop.timeline.as_ref().expect("frame grid");
            let (rect, _) = geo.rows.last().expect("frame row");
            let cell = pos2(geo.x0 + geo.cell_w * 20.5, rect.center().y);
            frame(&ctx, &mut app, vec![Event::PointerMoved(cell), pointer(cell, true)]);
            frame(&ctx, &mut app, vec![pointer(cell, false)]);
            assert_eq!(app.s.doc, original);
            assert_eq!(app.s.history_len(), history);
            assert_eq!(app.frame_sel, source);
            assert!(app.stagger.is_some());
            frame(
                &ctx,
                &mut app,
                vec![
                    Event::PointerMoved(cell),
                    Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(-50.0, 0.0),
                        modifiers: Modifiers::NONE,
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                    },
                ],
            );
            assert!(app.tl_scroll > 0.0);
            action(&ctx, &mut app, "Commit", Action::Click, None);
            assert_eq!(app.s.history_len(), history + 1);
        }
    }

    #[test]
    fn stagger_history_redo_clears_the_restored_rectangle_after_scrollbar_navigation() {
        let (mut app, ctx, _) = selected();
        let source = app.frame_sel;
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval slider", 3.0);
        action(&ctx, &mut app, "Commit", Action::Click, None);
        let committed = app.s.state;
        frame(&ctx, &mut app, vec![shortcut(Key::Z)]);
        assert_eq!(app.frame_sel, source);
        assert_eq!(app.restored_stagger, Some(committed));

        app.run("timeline.goto", json!({"frame": 10})).expect("navigate inside the selection");
        let (_, scrollbar) = node(&ctx, &mut app, "Scroll the timeline");
        let bounds = scrollbar.bounds().expect("scrollbar bounds");
        let point = pos2(bounds.x1 as f32 - 14.0, ((bounds.y0 + bounds.y1) * 0.5) as f32);
        frame(&ctx, &mut app, vec![Event::PointerMoved(point), pointer(point, true)]);
        frame(&ctx, &mut app, vec![pointer(point, false)]);
        assert!(app.tl_scroll > 0.0);
        assert_eq!(app.frame_sel, source);
        assert_eq!(app.restored_stagger, Some(committed));
        frame(&ctx, &mut app, vec![shortcut(Key::Y)]);
        assert_eq!(app.s.state, committed);
        assert!(app.frame_sel.is_none());
    }

    #[test]
    fn stagger_history_retires_its_rectangle_when_undoing_an_earlier_edit() {
        for through_history in [false, true] {
            let (mut app, ctx, rows) = selected();
            let source = app.frame_sel;
            let initial_state = app.s.state;
            let initial_position = app.s.history_len();
            app.run("layer.rename", json!({"layer": rows[0].0, "name": "Renamed before Stagger"})).expect("rename");
            let renamed = app.s.state;
            app.invoke(COMMAND);
            set(&ctx, &mut app, "Stagger interval slider", 3.0);
            action(&ctx, &mut app, "Commit", Action::Click, None);
            let staggered = app.s.state;
            assert!(app.frame_sel.is_none());

            let navigate = |app: &mut App, key, position| {
                if through_history {
                    app.travel_history(position).expect("History navigation");
                    frame(&ctx, app, vec![]);
                } else {
                    frame(&ctx, app, vec![shortcut(key)]);
                }
            };
            navigate(&mut app, Key::Z, initial_position + 1);
            assert_eq!(app.s.state, renamed);
            assert_eq!(app.frame_sel, source);
            assert_eq!(app.restored_stagger, Some(staggered));

            navigate(&mut app, Key::Z, initial_position);
            assert_eq!(app.s.state, initial_state);
            assert!(app.frame_sel.is_none(), "undoing the rename leaves Stagger's predecessor");
            assert!(app.restored_stagger.is_none());

            navigate(&mut app, Key::Y, initial_position + 1);
            assert_eq!(app.s.state, renamed);
            assert!(app.frame_sel.is_none(), "redoing the rename does not restore Stagger's rectangle");

            navigate(&mut app, Key::Y, initial_position + 2);
            assert_eq!(app.s.state, staggered);
            assert!(app.frame_sel.is_none());

            // Selecting the same endpoints again replaces Stagger's ownership.
            navigate(&mut app, Key::Z, initial_position + 1);
            assert_eq!(app.frame_sel, source);
            app.set_frame_selection(source);
            navigate(&mut app, Key::Z, initial_position);
            assert_eq!(app.frame_sel, source, "an explicitly selected rectangle remains ordinary");
            navigate(&mut app, Key::Y, initial_position + 1);
            navigate(&mut app, Key::Y, initial_position + 2);
            assert_eq!(app.frame_sel, source);
        }
    }

    #[test]
    fn stagger_history_travel_restores_only_at_its_predecessor() {
        let (mut app, ctx, rows) = selected();
        let source = app.frame_sel;
        let before = app.s.history_len();
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval slider", 3.0);
        action(&ctx, &mut app, "Commit", Action::Click, None);
        app.travel_history(before).expect("History click to predecessor");
        assert_eq!(app.frame_sel, source);
        app.travel_history(before + 1).expect("History redo");
        assert!(app.frame_sel.is_none());
        app.run("layer.rename", json!({"layer": rows[0].0, "name": "Later"})).expect("later edit");
        app.travel_history(before).expect("multi-step History undo");
        assert_eq!(app.frame_sel, source);
        app.travel_history(before + 2).expect("multi-step History redo");
        assert!(app.frame_sel.is_none());
        app.travel_history(before - 1).expect("jump past Stagger");
        assert!(app.frame_sel.is_none());
        app.travel_history(before).expect("return to predecessor without undoing Stagger");
        assert!(app.frame_sel.is_none());
        app.run("layer.rename", json!({"layer": rows[0].0, "name": "New branch"})).expect("branch edit");
        app.run("edit.undo", json!({})).expect("undo branch edit");
        assert!(app.frame_sel.is_none());
        assert!(!app.s.can_redo() || app.s.history().redo_label() == Some("Rename Layer"));
    }

    #[test]
    fn stagger_undo_restores_the_rectangle_before_a_live_artwork_cut() {
        for interval in [0, 3] {
            let (mut app, ctx, _) = selected();
            app.run("draw.object_drawing", json!({"on": false})).expect("raw drawing");
            app.run("draw.rect", json!({"x": 0, "y": 0, "w": 100, "h": 80, "fill": "#ff0000", "stroke": "#000000"})).expect("rectangle");
            app.run("edit.deselect", json!({})).expect("settle rectangle");
            let original = app.s.doc.clone();
            let history = app.s.history_len();
            let selection = app.frame_sel;
            app.run("raw.select_rect", json!({"x0": 50, "y0": -20, "x1": 200, "y1": 200})).expect("partial marquee");
            let cut = app.s.doc.clone();
            assert_ne!(cut, original);
            app.invoke(COMMAND);
            if interval == 0 {
                commit(&mut app, &ctx);
                assert_eq!(app.s.doc, cut);
                assert_eq!(app.s.history_len(), history);
            } else {
                set(&ctx, &mut app, "Stagger interval slider", f64::from(interval));
                action(&ctx, &mut app, "Commit", Action::Click, None);
                assert_eq!(app.s.history_len(), history + 1);
                app.run("edit.undo", json!({})).expect("undo Stagger and provisional cut");
                assert_eq!(app.s.doc, original);
            }
            assert_eq!(app.frame_sel, selection);
        }
    }

    #[test]
    fn stagger_dialog_title_bar_is_named_in_english_and_pseudo() {
        for locale in ["en", "pseudo"] {
            let (mut app, ctx, _) = selected();
            crate::i18n::set_language(locale);
            app.invoke(COMMAND);
            let expected = tr!("Stagger Frames");
            let found = (0..3).any(|_| {
                frame(&ctx, &mut app, vec![]).platform_output.accesskit_update.is_some_and(|tree| {
                    tree.nodes.iter().any(|(_, node)| node.role() == egui::accesskit::Role::TitleBar && node.label() == Some(expected))
                })
            });
            crate::i18n::set_language("en");
            assert!(found, "{locale}");
        }
    }

    #[test]
    fn stagger_undo_does_not_restore_a_rectangle_from_another_scene() {
        let (mut app, ctx, _) = selected();
        let original = app.frame_sel;
        app.run("scene.new", json!({"name": "Other scene"})).expect("second scene");
        app.run("scene.select", json!({"scene": 0})).expect("first scene");
        app.run("timeline.goto", json!({"frame": 8})).expect("selection playhead");
        app.frame_sel = original;
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval slider", 3.0);
        action(&ctx, &mut app, "Commit", Action::Click, None);
        app.run("scene.select", json!({"scene": 1})).expect("other scene");
        app.run("edit.undo", json!({})).expect("undo Stagger");
        assert!(app.frame_sel.is_none());
    }

    #[test]
    fn stagger_checkbox_edges_and_keyboard_focus_are_visible() {
        use crate::theme::Palette;
        for theme in [Palette::Graphite, Palette::Light, Palette::HighContrast] {
            let (mut app, ctx, _) = selected();
            let mut prefs = app.prefs.clone();
            prefs.theme = theme;
            prefs.theme_follows_system = Some(false);
            app.set_prefs(&ctx, prefs);
            app.invoke(COMMAND);
            node(&ctx, &mut app, "Hold first frame");
            // The AccessKit node is available while the window is still fading in.
            // Sample its resting paint after egui has reached full opacity.
            let settled = ctx.input(|i| i.time) + f64::from(ctx.style_of(ctx.theme()).animation_time) + 0.1;
            timed_frame(&ctx, &mut app, settled, true, vec![]);
            let (id, checkbox) = node(&ctx, &mut app, "Hold first frame");
            let bounds = checkbox.bounds().expect("checkbox bounds");
            let label_rect = Rect::from_min_max(pos2(bounds.x0 as f32, bounds.y0 as f32), pos2(bounds.x1 as f32, bounds.y1 as f32));
            if theme == Palette::HighContrast {
                let out = frame(
                    &ctx,
                    &mut app,
                    vec![Event::AccessKitActionRequest(ActionRequest {
                        action: Action::Focus,
                        target_tree: TreeId::ROOT,
                        target_node: id,
                        data: None,
                    })],
                );
                assert!(out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(r)
                    if r.rect.intersects(label_rect) && r.stroke.color == T.accent && r.stroke.width >= 2.0)));
            } else {
                let out = frame(&ctx, &mut app, vec![]);
                assert!(
                    out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(r)
                    if r.rect.intersects(label_rect) && r.stroke.color == T.control_edge && r.stroke.width >= 1.0)),
                    "{theme:?}"
                );
            }
        }
        crate::theme::apply_palette(&Context::default(), Palette::Graphite);
    }

    #[test]
    fn stagger_escape_dismisses_padding_popup_before_the_preview() {
        let (mut app, ctx, _) = selected();
        let state = app.s.state;
        let selection = app.frame_sel;
        app.invoke(COMMAND);
        action(&ctx, &mut app, "Padding", Action::Click, None);
        assert!(egui::Popup::is_any_open(&ctx));
        frame(&ctx, &mut app, vec![key(Key::Escape)]);
        assert!(!egui::Popup::is_any_open(&ctx));
        assert!(app.stagger.is_some());
        frame(&ctx, &mut app, vec![key(Key::Escape)]);
        assert!(app.stagger.is_none());
        assert_eq!(app.s.state, state);
        assert_eq!(app.frame_sel, selection);
    }

    #[test]
    fn stagger_escape_from_the_editor_can_cancel_a_native_timeline_preview() {
        let (mut app, ctx, _) = selected();
        app.invoke(COMMAND);
        let sel = app.frame_sel;
        let state = app.s.state;
        app.stagger.as_mut().expect("draft").viewport = Some(ViewportId::from_hash_of("native Timeline"));
        frame(&ctx, &mut app, vec![key(Key::Escape)]);
        assert!(app.stagger.is_none());
        assert_eq!(app.frame_sel, sel);
        assert_eq!(app.s.state, state);

        app.invoke(COMMAND);
        app.stagger.as_mut().expect("draft").viewport = Some(ViewportId::from_hash_of("native Timeline"));
        app.path_pick = Some(ElementId(42));
        let input = RawInput { events: vec![key(Key::Escape)], ..Default::default() };
        ctx.run_ui(input, |ui| {
            escape(&mut app, ui.ctx());
            assert!(ui.input(|i| i.key_pressed(Key::Escape)));
        })
        .textures_delta
        .clear();
        assert!(app.stagger.is_some());
    }

    #[test]
    fn stagger_wheel_over_the_dialog_steps_and_expands_without_scrolling_the_timeline() {
        let (mut app, ctx, _) = selected();
        app.invoke(COMMAND);
        node(&ctx, &mut app, "Commit");
        let area = egui::AreaState::load(&ctx, egui::Id::unique("stagger_frames_dialog")).expect("dialog").rect();
        let title = pos2(area.center().x, area.top() + 10.0);
        let wheel = |unit, x, y| Event::MouseWheel {
            unit,
            delta: vec2(x, y),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        };
        let line = egui::MouseWheelUnit::Line;
        let point = egui::MouseWheelUnit::Point;
        let initial_scroll = app.tl_scroll;
        frame(&ctx, &mut app, vec![Event::PointerMoved(title), wheel(line, 0.0, 1.0)]);
        assert_eq!(node(&ctx, &mut app, "Stagger interval in frames").1.numeric_value(), Some(1.0));
        set(&ctx, &mut app, "Stagger interval in frames", 10.0);
        for _ in 0..4 {
            frame(&ctx, &mut app, vec![wheel(point, 0.0, 9.0)]);
        }
        assert_eq!(app.stagger.as_ref().expect("draft").settings.interval, 10);
        frame(&ctx, &mut app, vec![wheel(point, 0.0, 4.0)]);
        let rail = node(&ctx, &mut app, "Stagger interval slider").1;
        assert_eq!((rail.numeric_value(), rail.max_numeric_value()), (Some(11.0), Some(11.0)));
        frame(&ctx, &mut app, vec![wheel(line, 0.0, -1.0)]);
        assert_eq!(app.stagger.as_ref().expect("draft").settings.interval, 10);
        assert_eq!(app.tl_scroll, initial_scroll);
        assert!(app.stagger.as_ref().expect("draft").slider_drag.is_none());

        action(&ctx, &mut app, "Padding", Action::Click, None);
        frame(&ctx, &mut app, vec![wheel(line, 0.0, 1.0)]);
        assert_eq!(app.stagger.as_ref().expect("draft").settings.interval, 10);
        action(&ctx, &mut app, "None", Action::Click, None);
        frame(&ctx, &mut app, vec![Event::PointerMoved(pos2(700.0, 785.0)), wheel(line, -3.0, 0.0)]);
        assert!(app.tl_scroll > initial_scroll);
        assert_eq!(app.stagger.as_ref().expect("draft").settings.interval, 10);
    }

    #[test]
    fn stagger_dialog_drags_without_consuming_timeline_layout_space() {
        let (mut app, ctx, _) = selected();
        let selection_rects = |out: FullOutput| {
            out.shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Rect(rect) if rect.fill == T.selection.gamma_multiply(0.28) => Some(rect.rect),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let before = selection_rects(frame(&ctx, &mut app, vec![]));
        assert!(!before.is_empty());
        app.invoke(COMMAND);
        node(&ctx, &mut app, "Commit");
        assert_eq!(selection_rects(frame(&ctx, &mut app, vec![])), before);
        let dialog = egui::Id::unique("stagger_frames_dialog");
        let window_rect = || egui::AreaState::load(&ctx, dialog).expect("dialog area").rect();
        let original = window_rect();
        let title = pos2(original.center().x, original.top() + 10.0);
        let end = title + vec2(84.0, 34.0);
        frame(&ctx, &mut app, vec![Event::PointerMoved(title)]);
        frame(&ctx, &mut app, vec![pointer(title, true)]);
        frame(&ctx, &mut app, vec![Event::PointerMoved(end)]);
        frame(&ctx, &mut app, vec![pointer(end, false)]);
        assert!(window_rect().left() > original.left() + 30.0);
        assert_eq!(selection_rects(frame(&ctx, &mut app, vec![])), before);
        assert!(app.stagger.is_some());
    }

    #[test]
    fn stagger_padding_previews_after_anchor_material_and_resets() {
        let (mut app, ctx, rows) = selected();
        let first = *rows.first().expect("first row");
        let original_layer = app.s.doc.timeline_mut(0).layer_mut(first).expect("anchor");
        original_layer.keyframe_mut(0).expect("key").duration = 13;
        original_layer.keyframes.push(std::sync::Arc::new(anicraft_engine::doc::Keyframe::new(17, 2)));
        let original = app.s.doc.clone();
        app.invoke(COMMAND);
        action(&ctx, &mut app, "Padding", Action::Click, None);
        action(&ctx, &mut app, "Held frames", Action::Click, None);
        assert_eq!(app.stagger.as_ref().expect("draft").settings.padding, Padding::Held);
        set(&ctx, &mut app, "Stagger interval slider", 4.0);
        let draft = app.stagger.as_ref().expect("draft");
        let anchor = app.s.timeline().layer(first).expect("anchor");
        assert_eq!(draft.padding_span(anchor, 0, draft.padding_target(app.s.timeline())), Some((19, 103)));
        let out = frame(&ctx, &mut app, vec![]);
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == T.accent.gamma_multiply(0.14))));
        assert_eq!(app.s.doc, original);
        action(&ctx, &mut app, "Reset", Action::Click, None);
        assert_eq!(app.stagger.as_ref().expect("draft").settings, Settings::default());
        assert_eq!(app.s.doc, original);
    }
    #[test]
    fn stagger_review_sample_preview_uses_the_longest_displaced_layer() {
        let ctx = Context::default();
        let session = Session::new(anicraft_engine::doc::sample::demo());
        let mut app = App::with_context(&ctx, session, Some("unused.png".into()));
        let layers = &app.s.timeline().layers;
        app.frame_sel = Some(FrameSel { anchor: (layers[0].id, 5), head: (layers[3].id, 14) });
        app.s.set_frame(8);
        open(&mut app);
        let mut draft = app.stagger.take().expect("review draft");
        draft.settings.interval = 4;
        draft.settings.hold_first = true;
        draft.settings.padding = Padding::Empty;
        let timeline = app.s.timeline();
        let target = draft.padding_target(timeline);
        assert_eq!(target, 60);
        let spans: Vec<_> = timeline.layers.iter().take(4).enumerate().map(|(row, layer)| draft.padding_span(layer, row, target)).collect();
        assert_eq!(spans, [Some((48, 60)), Some((52, 60)), Some((56, 60)), None]);
        draft.settings.interval = 0;
        assert_eq!(draft.padding_target(timeline), 0);
    }

    #[test]
    fn stagger_preview_clips_partial_material_and_omits_a_wholly_short_row() {
        let (mut app, ctx, rows) = selected();
        for (row, end) in [(1, 8), (2, 3)] {
            app.s.doc.timeline_mut(0).layer_mut(rows[row]).expect("layer").keyframe_mut(0).expect("key").duration = end;
        }
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval slider", 4.0);
        action(&ctx, &mut app, "Padding", Action::Click, None);
        action(&ctx, &mut app, "Empty frames", Action::Click, None);
        let out = frame(&ctx, &mut app, vec![]);
        let moves: Vec<_> = out
            .shapes
            .into_iter()
            .filter_map(|shape| match shape.shape {
                egui::Shape::Rect(r) if r.fill == T.selection.gamma_multiply(0.25) => Some(r.rect),
                _ => None,
            })
            .collect();
        assert_eq!(moves.len(), 2, "only the partial row and fully covered delayed row move");
        let geo = app.drop.timeline.as_ref().expect("frame geometry");
        let x = |frame| geo.x0 + geo.cell_w * frame as f32;
        assert!((moves[0].left() - x(9)).abs() < 0.1);
        assert!((moves[0].right() + 1.0 - x(12)).abs() < 0.1);
        let draft = app.stagger.as_ref().expect("draft");
        let target = draft.padding_target(app.s.timeline());
        assert_eq!(draft.padding_span(app.s.timeline().layer(rows[1]).expect("row"), 1, target), Some((12, target)));
        assert_eq!(draft.padding_span(app.s.timeline().layer(rows[2]).expect("row"), 2, target), Some((3, target)));
    }

    #[test]
    fn stagger_overlay_tracks_scroll_and_zoom_in_the_actual_timeline() {
        let (mut app, ctx, _) = selected();
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval slider", 4.0);
        app.tl_cell_w = 16.0;
        let overlay = |out: FullOutput| {
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Rect(rect) if rect.fill == T.selection.gamma_multiply(0.25) => Some(rect.rect),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let start = overlay(frame(&ctx, &mut app, vec![]));
        assert_eq!(start.len(), 3);
        assert!(start.windows(2).all(|p| p[1].left() > p[0].left()));
        app.tl_scroll = 2.0;
        let scrolled = overlay(frame(&ctx, &mut app, vec![]));
        assert_eq!(scrolled.len(), start.len());
        for (before, after) in start.iter().zip(&scrolled) {
            assert!((before.left() - after.left() - 32.0).abs() < 0.1);
        }
        app.tl_cell_w = 20.0;
        let zoomed = overlay(frame(&ctx, &mut app, vec![]));
        assert!(zoomed.first().zip(scrolled.first()).is_some_and(|(a, b)| a.width() > b.width()));
        set(&ctx, &mut app, "Stagger interval slider", -4.0);
        let reversed = overlay(frame(&ctx, &mut app, vec![]));
        assert!(reversed.windows(2).all(|p| p[1].left() < p[0].left()));
        set(&ctx, &mut app, "Stagger interval slider", 0.0);
        assert!(overlay(frame(&ctx, &mut app, vec![])).is_empty());
        assert!(app.frame_sel.is_some());
    }

    #[test]
    fn stagger_controls_and_overlay_follow_a_floating_timeline() {
        let (mut app, ctx, _) = selected();
        app.dock_view.inside = true;
        app.dock.move_to(Panel::Timeline, crate::dock::Target::Float(Some([130.0, 160.0])));
        if let Some(float) = app.dock.floating.iter_mut().find(|f| f.tabs.contains(&Panel::Timeline)) {
            float.size = [920.0, 300.0];
        }
        // A floating egui window does a sizing pass before its widgets and shapes are public.
        for _ in 0..10 {
            frame(&ctx, &mut app, vec![]);
        }
        app.invoke(COMMAND);
        assert!(app.stagger.is_some());
        set(&ctx, &mut app, "Stagger interval slider", 3.0);
        let out = frame(&ctx, &mut app, vec![]);
        assert!(app.dock.is_floating(Panel::Timeline));
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == T.selection.gamma_multiply(0.25))));
        app.dock.close(Panel::Timeline);
        frame(&ctx, &mut app, vec![]);
        assert!(app.stagger.is_none());
    }

    #[test]
    fn stagger_cancel_then_commit_is_one_document_edit_and_clears_selection() {
        let (mut app, ctx, _) = selected();
        let original = app.s.doc.clone();
        let selection = app.frame_sel;
        let history = app.s.history().undo_len();
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval slider", 3.0);
        action(&ctx, &mut app, "Cancel", Action::Click, None);
        assert!(app.stagger.is_none());
        assert_eq!(app.frame_sel, selection);
        assert_eq!(app.s.doc, original);
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval slider", 3.0);
        action(&ctx, &mut app, "Commit", Action::Click, None);
        assert!(app.stagger.is_none() && app.frame_sel.is_none());
        assert_ne!(app.s.doc, original);
        assert_eq!(app.s.history().undo_len(), history + 1);
        app.s.undo().expect("undo Stagger");
        assert_eq!(app.s.doc, original);
    }

    #[test]
    fn stagger_caps_input_and_preserves_document_on_stale_selection_or_engine_error() {
        let (mut app, ctx, rows) = selected();
        let last = *rows.last().expect("last");
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval in frames", f64::from(MAX_FRAME));
        assert_eq!(node(&ctx, &mut app, "Stagger interval in frames").1.numeric_value(), Some(100.0));
        assert_eq!(node(&ctx, &mut app, "Stagger interval slider").1.max_numeric_value(), Some(100.0));
        app.s.execute("layer.rename", &json!({"layer": last.0, "name": "Externally renamed during preview"})).expect("external rename");
        frame(&ctx, &mut app, vec![]);
        assert!(app.stagger.is_none());

        // A deliberately invalid camera element on an ordinary layer exercises the engine's
        // destination validation without involving a file picker or changing the command.
        let camera = anicraft_engine::doc::Camera::rest(&app.s.doc.stage).to_element(ElementId(app.s.doc.alloc_id()));
        let layer = app.s.doc.timeline_mut(0).layer_mut(last).expect("last layer");
        layer.keyframe_mut(0).expect("key").elements.push(std::sync::Arc::new(camera));
        let original = app.s.doc.clone();
        let history = app.s.history().undo_len();
        let selection = app.frame_sel;
        app.invoke(COMMAND);
        set(&ctx, &mut app, "Stagger interval slider", 1.0);
        action(&ctx, &mut app, "Commit", Action::Click, None);
        assert_eq!(app.s.doc, original);
        assert_eq!(app.frame_sel, selection);
        assert_eq!(app.s.history().undo_len(), history);
        assert!(app.stagger.as_ref().and_then(|d| d.error.as_ref()).is_some_and(|message| message.contains("camera keyframes")));
    }

    #[test]
    fn stagger_context_cap_accounts_for_extension_and_padding_in_both_directions() {
        let (mut app, ctx, rows) = selected();
        let first = *rows.first().expect("top row");
        let last = *rows.last().expect("bottom row");
        app.s.doc.timeline_mut(0).layer_mut(first).expect("top layer").keyframe_mut(0).expect("key").duration = MAX_FRAME + 1 - 6;
        app.invoke(COMMAND);
        let slider = |app: &mut App| node(&ctx, app, "Stagger interval slider").1;
        set(&ctx, &mut app, "Stagger interval in frames", 90.0);
        assert_eq!(slider(&mut app).max_numeric_value(), Some(2.0));
        assert_eq!(slider(&mut app).numeric_value(), Some(2.0));
        set(&ctx, &mut app, "Stagger interval slider", -30.0);
        assert_eq!(slider(&mut app).numeric_value(), Some(-2.0));

        action(&ctx, &mut app, "Overwrite frames", Action::Click, None);
        set(&ctx, &mut app, "Stagger interval in frames", 27.0);
        assert_eq!(slider(&mut app).max_numeric_value(), Some(27.0));
        action(&ctx, &mut app, "Overwrite frames", Action::Click, None);
        assert_eq!(slider(&mut app).max_numeric_value(), Some(2.0));
        assert_eq!(slider(&mut app).numeric_value(), Some(2.0));
        action(&ctx, &mut app, "Overwrite frames", Action::Click, None);
        assert_eq!(slider(&mut app).max_numeric_value(), Some(27.0));

        // A void row keeps its rank but adds no material limit.
        app.s.doc.timeline_mut(0).layer_mut(last).expect("bottom layer").keyframes.clear();
        let mut draft = app.stagger.take().expect("draft");
        draft.source.head.1 = MAX_FRAME - 5;
        assert_eq!(draft.limits(&app), [2, 1]);
    }

    fn timed_frame(ctx: &Context, app: &mut App, time: f64, focused: bool, events: Vec<Event>) {
        let input = RawInput {
            time: Some(time),
            focused,
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 920.0))),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.frame(ui)).textures_delta.clear();
    }

    fn pointer(at: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
    }

    #[test]
    fn stagger_edge_hold_tracks_captured_motion_beyond_the_widget_to_the_limit() {
        for direction in [-1, 1] {
            let (mut app, ctx, rows) = selected();
            let first = *rows.first().expect("top row");
            app.s.doc.timeline_mut(0).layer_mut(first).expect("top layer").keyframe_mut(0).expect("key").duration = MAX_FRAME + 1 - 36;
            let original = app.s.doc.clone();
            app.invoke(COMMAND);
            set(&ctx, &mut app, "Stagger interval in frames", f64::from(10 * direction));
            let (_, slider) = node(&ctx, &mut app, "Stagger interval slider");
            let b = slider.bounds().expect("slider bounds");
            let center = pos2(((b.x0 + b.x1) * 0.5) as f32, ((b.y0 + b.y1) * 0.5) as f32);
            let edge = pos2(if direction < 0 { b.x0 as f32 + 1.0 } else { b.x1 as f32 - 1.0 }, center.y);
            let t = ctx.input(|i| i.time);
            let value = |app: &App| app.stagger.as_ref().expect("draft").settings.interval;

            timed_frame(&ctx, &mut app, t + 0.02, true, vec![Event::PointerMoved(edge)]);
            timed_frame(&ctx, &mut app, t + 0.7, true, vec![]);
            assert_eq!(value(&app), 10 * direction, "typing and hovering never arms the drag");
            timed_frame(&ctx, &mut app, t + 0.72, true, vec![pointer(edge, true)]);
            timed_frame(&ctx, &mut app, t + 1.34, true, vec![]);
            assert_eq!(value(&app), 10 * direction, "a stationary press is insufficient");
            timed_frame(&ctx, &mut app, t + 1.35, true, vec![pointer(edge, false)]);
            timed_frame(&ctx, &mut app, t + 1.38, true, vec![Event::PointerMoved(center)]);
            timed_frame(&ctx, &mut app, t + 1.4, true, vec![pointer(center, true)]);
            timed_frame(&ctx, &mut app, t + 1.45, true, vec![Event::PointerMoved(edge)]);
            let outside = edge + vec2(direction as f32 * 50.0, -80.0);
            timed_frame(&ctx, &mut app, t + 1.70, true, vec![Event::PointerMoved(outside)]);
            timed_frame(&ctx, &mut app, t + 1.94, true, vec![Event::PointerMoved(outside + vec2(direction as f32 * 20.0, 35.0))]);
            assert_eq!(value(&app), 10 * direction);
            timed_frame(&ctx, &mut app, t + 1.96, true, vec![]);
            assert_eq!(value(&app), 11 * direction);
            timed_frame(&ctx, &mut app, t + 2.07, true, vec![Event::PointerMoved(outside + vec2(0.0, 110.0))]);
            assert_eq!(value(&app), 12 * direction);
            timed_frame(&ctx, &mut app, t + 3.0, true, vec![]);
            assert_eq!(value(&app), 12 * direction);
            assert_eq!(app.stagger.as_ref().expect("draft").capacity, 12);
            timed_frame(&ctx, &mut app, t + 3.01, true, vec![pointer(outside + vec2(0.0, 110.0), false)]);
            timed_frame(&ctx, &mut app, t + 4.0, true, vec![]);
            assert_eq!(value(&app), 12 * direction);
            assert!(app.stagger.as_ref().expect("draft").slider_drag.is_none());
            assert_eq!(app.s.doc, original);
        }
    }

    #[test]
    fn stagger_edge_hold_stops_inside_the_track_on_release_or_on_focus_loss() {
        let (mut app, ctx, _) = selected();
        app.invoke(COMMAND);
        let (_, slider) = node(&ctx, &mut app, "Stagger interval slider");
        let b = slider.bounds().expect("slider bounds");
        let center = pos2(((b.x0 + b.x1) * 0.5) as f32, ((b.y0 + b.y1) * 0.5) as f32);
        let edge = pos2(b.x1 as f32 - 1.0, center.y);
        let t = ctx.input(|i| i.time);
        let draft = |app: &App| (app.stagger.as_ref().expect("draft").settings.interval, app.stagger.as_ref().expect("draft").capacity);

        timed_frame(&ctx, &mut app, t + 0.01, true, vec![Event::PointerMoved(center)]);
        timed_frame(&ctx, &mut app, t + 0.02, true, vec![pointer(center, true)]);
        timed_frame(&ctx, &mut app, t + 0.1, true, vec![Event::PointerMoved(edge)]);
        timed_frame(&ctx, &mut app, t + 0.3, true, vec![Event::PointerMoved(center + vec2(0.0, -60.0))]);
        assert_eq!(draft(&app), (0, 10), "ordinary slider dragging resumes anywhere inside the track's horizontal range");
        timed_frame(&ctx, &mut app, t + 0.65, true, vec![Event::PointerMoved(edge)]);
        timed_frame(&ctx, &mut app, t + 1.0, true, vec![]);
        assert_eq!(draft(&app), (10, 10), "returning to the rail end starts a fresh delay");
        let outside = edge + vec2(45.0, -45.0);
        timed_frame(&ctx, &mut app, t + 1.02, true, vec![Event::PointerMoved(outside), pointer(outside, false)]);
        timed_frame(&ctx, &mut app, t + 1.30, true, vec![]);
        assert_eq!(draft(&app).1, 10, "release outside the slider cancels the pending increment");
        timed_frame(&ctx, &mut app, t + 1.32, true, vec![Event::PointerMoved(center)]);
        timed_frame(&ctx, &mut app, t + 1.34, true, vec![pointer(center, true)]);
        timed_frame(&ctx, &mut app, t + 1.40, true, vec![Event::PointerMoved(outside)]);
        timed_frame(&ctx, &mut app, t + 1.50, false, vec![Event::WindowFocused(false)]);
        timed_frame(&ctx, &mut app, t + 2.0, true, vec![Event::WindowFocused(true)]);
        assert_eq!(draft(&app).1, 10);
        assert!(app.stagger.as_ref().expect("draft").slider_drag.is_none());
    }
}
