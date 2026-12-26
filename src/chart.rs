//! A value's last hour as a line – under a row of a list tab, under the overview's tiles, in the drives tab. The
//! values come from the monitor's memory (`history.rs`), one slot per 2 seconds. Where the monitor read a value less
//! often (the window closed: the graphics card every 30 s, the drives every minute) the line bridges the gap; a gap
//! longer than `BRIDGE` (the monitor was not running) stays open. The mouse over the line shows the value then.
//!
//! A click into that small chart opens it large (`Large`), over the window's content: zoom with the mouse wheel or a
//! pinch, drag, clock times and values on the axes, minimum, maximum and average of what is visible. The arithmetic
//! (`View`, `samples`, `stats`, the ticks) is in plain functions, without a screen.

use std::time::{Duration, UNIX_EPOCH};

use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Sense, Stroke};
use kit::t;
use kit::ui;

use crate::history::Series;
use crate::window::{fmt_value, says_line};

/// The height of a chart with its two lines of text.
pub const HEIGHT: f32 = 96.0;
/// Up to this many empty slots (90 s) the line goes on.
const BRIDGE: usize = 45;
/// The large chart does not zoom closer than this many seconds.
const MIN_WIDTH: f64 = 30.0;

/// Which value a large chart shows. `opener` is the small chart it came from: the keyboard goes back there.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartOf {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub opener: egui::Id,
}

/// What the small chart says back.
pub struct Small {
    /// The text for the footer while the mouse is over it.
    pub footer: Option<String>,
    /// It was clicked (by mouse, keyboard or screen reader): its id, to come back to.
    pub open: Option<egui::Id>,
}

/// Draws a value's last hour into `rect`; `title` names it, `kind` is its sensor type (for the unit). The whole of it
/// is a button that opens the large chart.
pub fn show(ui: &egui::Ui, rect: egui::Rect, title: &str, kind: &str, series: Option<&Series>) -> Small {
    let resp = ui.interact(rect, ui.scope_id().with("small_chart"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let name = t!("chart.open", name = title);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &name));
    let value = line(ui, rect, title, kind, series);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0, ui::accent(ui)), egui::StrokeKind::Inside);
    }
    let footer = match value {
        Some(value) => Some(t!("chart.click_value", value = value)),
        None => resp.hovered().then(|| t!("chart.click")),
    };
    Small { footer, open: resp.clicked().then_some(resp.id) }
}

/// The small chart itself. The value under the mouse comes back.
fn line(ui: &egui::Ui, rect: egui::Rect, title: &str, kind: &str, series: Option<&Series>) -> Option<String> {
    let painter = ui.painter_at(rect);
    let muted = ui::muted(ui);
    let small = FontId::proportional(11.5);
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color.gamma_multiply(0.6));
    let inner = rect.shrink2(egui::vec2(10.0, 6.0));
    let values: Vec<Option<f32>> = series.map(|s| s.values.clone()).unwrap_or_default();
    let known: Vec<f32> = values.iter().flatten().copied().collect();
    painter.text(inner.left_top(), Align2::LEFT_TOP, t!("chart.title", name = title), small.clone(), ui.visuals().text_color());
    let plot = egui::Rect::from_min_max(egui::pos2(inner.min.x, inner.min.y + 18.0), egui::pos2(inner.max.x, inner.max.y - 15.0));
    for y in [plot.min.y, plot.max.y] {
        painter.line_segment([egui::pos2(plot.min.x, y), egui::pos2(plot.max.x, y)], Stroke::new(1.0, muted.gamma_multiply(0.25)));
    }
    let bottom = inner.max.y;
    painter.text(egui::pos2(plot.min.x, bottom), Align2::LEFT_BOTTOM, t!("chart.minus60"), small.clone(), muted);
    painter.text(egui::pos2(plot.center().x, bottom), Align2::CENTER_BOTTOM, t!("chart.minus30"), small.clone(), muted);
    painter.text(egui::pos2(plot.max.x, bottom), Align2::RIGHT_BOTTOM, t!("chart.now"), small.clone(), muted);
    if known.is_empty() {
        painter.text(plot.center(), Align2::CENTER_CENTER, t!("chart.empty"), small, muted);
        return None;
    }
    let (lo, hi) = known.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    painter.text(inner.right_top(), Align2::RIGHT_TOP, t!("chart.min_max", min = fmt_value(kind, lo as f64), max = fmt_value(kind, hi as f64)), small, muted);
    // A flat line in the middle; otherwise a little room above and below.
    let pad = if hi > lo { (hi - lo) * 0.08 } else { lo.abs().max(1.0) * 0.05 };
    let (lo, hi) = (lo - pad, hi + pad);
    let n = values.len().max(2);
    let x = |i: usize| plot.min.x + i as f32 / (n - 1) as f32 * plot.width();
    let y = |v: f32| plot.max.y - (v - lo) / (hi - lo) * plot.height();
    let accent = ui::accent(ui);
    let mut line: Vec<egui::Pos2> = vec![];
    let mut empty = 0;
    let draw = |line: &mut Vec<egui::Pos2>| {
        match line.len() {
            0 => {}
            1 => {
                painter.circle_filled(line[0], 1.5, accent);
            }
            _ => {
                painter.add(egui::Shape::line(std::mem::take(line), Stroke::new(1.5, accent)));
            }
        }
        line.clear();
    };
    for (i, v) in values.iter().enumerate() {
        match v {
            Some(v) => {
                if empty > BRIDGE {
                    draw(&mut line);
                }
                empty = 0;
                line.push(egui::pos2(x(i), y(*v)));
            }
            None => empty += 1,
        }
    }
    draw(&mut line);

    // The value under the mouse: the nearest slot that has one.
    let pointer = ui.ctx().pointer_hover_pos().filter(|p| plot.expand2(egui::vec2(0.0, 6.0)).contains(*p))?;
    let at = (((pointer.x - plot.min.x) / plot.width()) * (n - 1) as f32).round().clamp(0.0, (n - 1) as f32) as usize;
    let near = (0..=BRIDGE).flat_map(|d| [at.checked_sub(d), Some(at + d)]).flatten().find(|&i| values.get(i).copied().flatten().is_some())?;
    let v = values[near]?;
    let p = egui::pos2(x(near), y(v));
    painter.line_segment([egui::pos2(p.x, plot.min.y), egui::pos2(p.x, plot.max.y)], Stroke::new(1.0, muted.gamma_multiply(0.5)));
    painter.circle_filled(p, 3.0, accent);
    let step = series.map_or(2, |s| s.step);
    let minutes = ((n - 1 - near) as u64 * step).div_ceil(60);
    let value = fmt_value(kind, v as f64);
    Some(if minutes == 0 { t!("chart.at_now", value = value) } else { t!("chart.at", value = value, minutes = minutes) })
}

/// The stretch of time a large chart shows, in seconds since 1970 (so that it stays put while new values come in),
/// within the data's bounds `lo` to `hi` (the newest moment).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub from: f64,
    pub to: f64,
    lo: f64,
    hi: f64,
}

/// The hour a series covers. (At least `MIN_WIDTH`, so that an empty one still has a width.)
pub fn bounds(series: &Series) -> (f64, f64) {
    let hi = series.end as f64;
    (hi - (series.values.len() as f64 * series.step as f64).max(MIN_WIDTH), hi)
}

impl View {
    /// All of it.
    pub fn new((lo, hi): (f64, f64)) -> View {
        View { from: lo, to: hi, lo, hi }
    }

    pub fn width(&self) -> f64 {
        self.to - self.from
    }

    /// The right edge is at the newest moment: the view follows it.
    pub fn at_now(&self) -> bool {
        self.to >= self.hi - 0.5
    }

    /// New data: at "now" the view moves along; in the past it stays where it is, until that falls out of the hour –
    /// then it is pushed along.
    pub fn advance(&mut self, (lo, hi): (f64, f64)) {
        let (follow, whole, width) = (self.at_now(), self.width() >= self.hi - self.lo - 0.5, self.width());
        (self.lo, self.hi) = (lo, hi);
        if whole {
            self.all();
            return;
        }
        if follow {
            (self.from, self.to) = (hi - width, hi);
        }
        self.clamp();
    }

    /// Zooms by `factor` (above 1: closer) so that the moment `at` stays where it is on the screen.
    pub fn zoom(&mut self, factor: f64, at: f64) {
        if !(factor.is_finite() && factor > 0.0) {
            return;
        }
        let all = self.hi - self.lo;
        let width = (self.width() / factor).clamp(MIN_WIDTH.min(all), all);
        let at = at.clamp(self.from, self.to);
        let share = (at - self.from) / self.width();
        self.from = at - share * width;
        self.to = self.from + width;
        self.clamp();
    }

    /// Moves by `seconds` (positive: towards now).
    pub fn pan(&mut self, seconds: f64) {
        self.from += seconds;
        self.to += seconds;
        self.clamp();
    }

    pub fn all(&mut self) {
        (self.from, self.to) = (self.lo, self.hi);
    }

    /// Back within the bounds, with the same width if that fits.
    fn clamp(&mut self) {
        let width = self.width().min(self.hi - self.lo);
        self.from = self.from.min(self.hi - width).max(self.lo);
        self.to = self.from + width;
    }
}

/// One reading of a series: when, what, and until when it counts. `joined`: the line goes on to the next one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub t: f64,
    pub until: f64,
    pub v: f32,
    pub joined: bool,
}

/// The readings of a series. A value counts until the next one, but not across a gap longer than `BRIDGE` (the monitor
/// was not running): then only for its own slot. With the window closed values are read only every 30 to 60 s instead
/// of every 2 s, so lines are coarser there and each reading counts that much longer.
pub fn samples(series: &Series) -> Vec<Sample> {
    let (n, step, end) = (series.values.len(), series.step as f64, series.end as f64);
    let known: Vec<(usize, f32)> = series.values.iter().enumerate().filter_map(|(i, v)| v.map(|v| (i, v))).collect();
    let time = |i: usize| end - (n - i) as f64 * step;
    known
        .iter()
        .enumerate()
        .map(|(k, &(i, v))| {
            let t = time(i);
            let (until, joined) = match known.get(k + 1) {
                Some(&(j, _)) if j - i <= BRIDGE + 1 => (time(j), true),
                None if n - i <= BRIDGE + 1 => (end, false),
                _ => (t + step, false),
            };
            Sample { t, until, v, joined }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    pub min: f32,
    pub max: f32,
    pub avg: f64,
}

/// Minimum, maximum and average of the stretch `from`–`to`; the average weighted by how long each value counts there.
pub fn stats(samples: &[Sample], from: f64, to: f64) -> Option<Stats> {
    let (mut min, mut max, mut sum, mut time) = (f32::MAX, f32::MIN, 0.0, 0.0);
    for s in samples {
        let counts = s.until.min(to) - s.t.max(from);
        if counts > 0.0 {
            min = min.min(s.v);
            max = max.max(s.v);
            sum += s.v as f64 * counts;
            time += counts;
        }
    }
    (time > 0.0).then(|| Stats { min, max, avg: sum / time })
}

/// Fewer points for one unbroken line: where several fall on one pixel (`x` in pixels, rising), only the lowest and
/// the highest stay, in their order – so a spike is still there.
pub fn thin(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut out = vec![];
    for column in points.chunk_by(|a, b| a.0.floor() == b.0.floor()) {
        if column.len() <= 2 {
            out.extend_from_slice(column);
            continue;
        }
        let (mut low, mut high) = (0, 0);
        for (i, p) in column.iter().enumerate() {
            if p.1 < column[low].1 {
                low = i;
            }
            if p.1 > column[high].1 {
                high = i;
            }
        }
        out.push(column[low.min(high)]);
        if low != high {
            out.push(column[low.max(high)]);
        }
    }
    out
}

/// The steps between two times on the axis, in seconds.
const TIME_STEPS: [u64; 14] = [5, 10, 15, 30, 60, 120, 300, 600, 900, 1200, 1800, 3600, 7200, 14400];

/// The smallest step at which two labels of a stretch `width` seconds wide, drawn `pixels` wide, are `apart` pixels
/// from each other.
pub fn time_step(width: f64, pixels: f32, apart: f32) -> u64 {
    TIME_STEPS.into_iter().find(|&s| s as f64 / width * pixels as f64 >= apart as f64).unwrap_or(TIME_STEPS[TIME_STEPS.len() - 1])
}

/// The moments of a stretch that are whole steps on the clock; `offset`: how far the local clock is ahead of UTC.
pub fn time_ticks(from: f64, to: f64, step: u64, offset: u64) -> Vec<f64> {
    let (step, offset) = (step.max(1) as f64, offset as f64);
    let first = ((from + offset) / step).ceil();
    (0..1000).map(|i| (first + i as f64) * step - offset).take_while(|t| *t <= to).collect()
}

/// The unit a value is shown in, as a factor: 1/2/5 steps are round in MB/s or GB, not in bytes.
pub fn unit_scale(kind: &str, magnitude: f64) -> f64 {
    match kind {
        "Throughput" => (0..3).fold(1.0, |unit, _| if magnitude / unit >= 1024.0 { unit * 1024.0 } else { unit }),
        "Data" | "SmallData" if magnitude >= 1024.0 => 1024.0,
        "TimeSpan" => 60.0,
        "Energy" => 1000.0,
        _ => 1.0,
    }
}

/// The smallest of 1, 2, 5 times a power of ten that is at least `raw`.
pub fn nice_step(raw: f64) -> f64 {
    let raw = if raw.is_finite() && raw > 0.0 { raw } else { 1.0 };
    let power = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 5.0].into_iter().map(|m| m * power).find(|s| *s >= raw * 0.999_999).unwrap_or(10.0 * power)
}

/// The value axis: from `lo` to `hi` with its labelled lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Axis {
    pub lo: f64,
    pub hi: f64,
    pub ticks: Vec<(f64, String)>,
}

/// An axis around the values `lo`–`hi`: ends on round steps, at most `most` lines (at least 3), and no two labels
/// that read the same – a flat line or a tiny range gets larger steps until they differ.
pub fn value_axis(lo: f64, hi: f64, most: usize, scale: f64, label: impl Fn(f64) -> String) -> Axis {
    let most = most.max(3);
    let zero = label(0.0);
    let mut step = nice_step((hi - lo) / scale / (most - 1) as f64);
    if hi <= lo {
        step = nice_step(lo.abs() / scale * 0.05);
    }
    loop {
        let unit = step * scale;
        // (A rounding error must not add a step.)
        let (mut a, mut b) = ((lo / unit + 1e-6).floor(), (hi / unit - 1e-6).ceil());
        if b <= a {
            (a, b) = (a - 1.0, b + 1.0);
        }
        // What is never negative gets no line below zero.
        if lo >= 0.0 && a < 0.0 {
            (a, b) = (0.0, b.max(1.0));
        }
        if b - a < most as f64 {
            let ticks: Vec<(f64, String)> = (0..=(b - a) as usize).map(|i| (a + i as f64) * unit + 0.0).map(|v| (v, label(v))).collect();
            let same = ticks.windows(2).any(|w| w[0].1 == w[1].1) || ticks.iter().any(|t| t.1.strip_prefix('-') == Some(zero.as_str()));
            if !same || step > 1e15 {
                return Axis { lo: a * unit, hi: b * unit, ticks };
            }
        }
        step = nice_step(step * 1.5);
    }
}

fn local_minute(t: f64) -> (u16, u16) {
    let (_, _, _, h, mi) = crate::energy::local_minute(UNIX_EPOCH + Duration::from_secs(t.max(0.0) as u64));
    (h, mi)
}

/// "14:30", with seconds "14:30:10".
fn clock(t: f64, seconds: bool) -> String {
    let (h, mi) = local_minute(t);
    if seconds { format!("{h:02}:{mi:02}:{:02}", t.max(0.0) as u64 % 60) } else { format!("{h:02}:{mi:02}") }
}

/// How far the local clock is ahead of UTC, within the hour (some places are half or three quarters ahead).
fn offset_in_hour(t: f64) -> u64 {
    let utc = t.max(0.0) as u64;
    let local = local_minute(t).1 as u64 * 60 + utc % 60;
    (local + 3600 - utc % 3600) % 3600
}

/// The chart large, over the window's content, until ✕ or Esc.
pub struct Large {
    pub of: ChartOf,
    view: Option<View>,
    /// Just opened: the keyboard goes to the chart.
    fresh: bool,
}

/// What a frame of the large chart wants.
pub struct LargeOut {
    pub close: bool,
    pub footer: String,
}

impl Large {
    pub fn new(of: ChartOf) -> Large {
        Large { of, view: None, fresh: true }
    }

    /// Draws it into all the room there is.
    pub fn show(&mut self, ui: &mut egui::Ui, series: Option<&Series>) -> LargeOut {
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, Sense::hover());
        let inner = rect.shrink(4.0);
        let text_color = ui.visuals().text_color();
        let muted = ui::muted(ui);
        let small = FontId::proportional(11.5);
        let mut close = false;
        let mut footer = t!("chart.big_help");

        // ✕ at the top right, the name beside it.
        let button = egui::Rect::from_min_size(egui::pos2(inner.max.x - 28.0, inner.min.y), egui::vec2(28.0, 24.0));
        let x = ui.put(button, egui::Button::new("✕"));
        ui.ctx().accesskit_node_builder(x.id, |node| node.set_label(t!("chart.close")));
        close |= x.clicked();
        if x.hovered() {
            footer = t!("chart.close");
        }
        let mut job = egui::text::LayoutJob::simple_singleline(t!("chart.big", name = self.of.title.clone()), FontId::proportional(14.0), text_color);
        job.wrap = egui::text::TextWrapping::truncate_at_width((button.min.x - inner.min.x - 8.0).max(0.0));
        let title = ui.painter().layout_job(job);
        ui.painter().galley(egui::pos2(inner.min.x, inner.min.y + 4.0), title, text_color);

        let data = series.map(samples).unwrap_or_default();
        if let Some(series) = series {
            match &mut self.view {
                Some(view) => view.advance(bounds(series)),
                None => self.view = Some(View::new(bounds(series))),
            }
        }

        let kind = self.of.kind.clone();
        let stats_text = |view: Option<View>| {
            view.and_then(|v| stats(&data, v.from, v.to)).map(|s| {
                t!("chart.stats", min = fmt_value(&kind, s.min as f64), max = fmt_value(&kind, s.max as f64), avg = fmt_value(&kind, s.avg))
            })
        };
        let wrapped = |ui: &egui::Ui, text: String| ui.painter().layout(text, small.clone(), muted, inner.width().max(1.0));
        let stats_top = inner.min.y + 28.0;
        // Room for the figures (they wrap in a narrow window), then the plot, then the times.
        let stats_height = stats_text(self.view).map_or(0.0, |s| wrapped(ui, s).size().y);
        let top = stats_top + stats_height + 8.0;
        let bottom = (inner.max.y - 18.0).max(top + 1.0);

        let axis = |view: View| {
            let most = ((bottom - top) / 28.0) as usize + 1;
            stats(&data, view.from, view.to).map(|s| {
                let (lo, hi) = (s.min as f64, s.max as f64);
                value_axis(lo, hi, most, unit_scale(&kind, lo.abs().max(hi.abs())), |v| fmt_value(&kind, v))
            })
        };
        let layout = |ui: &egui::Ui, text: String| ui.painter().layout_no_wrap(text, small.clone(), muted);
        let gutter = |ui: &egui::Ui, axis: &Option<Axis>| axis.iter().flat_map(|a| &a.ticks).map(|t| layout(ui, t.1.clone()).size().x).fold(0.0, f32::max) + 6.0;
        let plot_of = |gutter: f32| {
            let left = inner.min.x + gutter;
            egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2((inner.max.x - 4.0).max(left + 1.0), bottom))
        };

        // The plot takes the mouse and, from the start, the keyboard.
        let before = plot_of(gutter(ui, &self.view.and_then(axis)));
        let area = egui::Rect::from_min_max(egui::pos2(inner.min.x, top), egui::pos2(inner.max.x.max(inner.min.x + 1.0), bottom));
        let resp = ui.interact(area, ui.scope_id().with("large_chart"), Sense::click_and_drag());
        if self.fresh {
            self.fresh = false;
            resp.request_focus();
        }
        // The arrows move the chart, not the focus.
        for id in [resp.id, x.id] {
            ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() }));
        }
        close |= ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));

        if let Some(view) = &mut self.view {
            let per_second = before.width() as f64 / view.width();
            if resp.contains_pointer() {
                let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta(), i.zoom_delta()));
                let factor = pinch as f64 * (scroll.y as f64 * 0.005).exp();
                if let Some(p) = ui.input(|i| i.pointer.hover_pos())
                    && factor != 1.0
                {
                    view.zoom(factor, view.from + (p.x - before.min.x) as f64 / per_second);
                }
                if scroll.x != 0.0 {
                    view.pan(-scroll.x as f64 / per_second);
                }
            }
            if resp.dragged() {
                view.pan(-resp.drag_delta().x as f64 / per_second);
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if resp.double_clicked() {
                view.all();
            }
            // Keys – not while the focus is on something else, e.g. a tab.
            let focused = ui.memory(|m| m.focused());
            if focused.is_none_or(|f| f == resp.id || f == x.id) {
                let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
                // At "now" the keys zoom without leaving it, else around the middle.
                let anchor = |v: &View| if v.at_now() { v.to } else { v.from + v.width() / 2.0 };
                if pressed(Key::Plus) | pressed(Key::Equals) {
                    view.zoom(1.5, anchor(view));
                }
                if pressed(Key::Minus) {
                    view.zoom(1.0 / 1.5, anchor(view));
                }
                if pressed(Key::ArrowLeft) {
                    view.pan(-view.width() / 5.0);
                }
                if pressed(Key::ArrowRight) {
                    view.pan(view.width() / 5.0);
                }
                if pressed(Key::Home) | pressed(Key::Num0) {
                    view.all();
                }
            }
        }

        let mut words = vec![];
        if let Some(text) = stats_text(self.view) {
            let galley = wrapped(ui, text.clone());
            let line = egui::Rect::from_min_size(egui::pos2(inner.min.x, stats_top), galley.size());
            let r = ui.interact(line, ui.scope_id().with("large_stats"), Sense::hover());
            says_line(ui, &r, &text);
            ui.painter().galley(line.min, galley, muted);
            words.push(text);
        }
        let axis_now = self.view.and_then(axis);
        let plot = plot_of(gutter(ui, &axis_now));
        // Behind the plot only; the labels stand beside it.
        ui.painter_at(area).rect_filled(plot.expand(3.0), 4.0, ui.visuals().extreme_bg_color.gamma_multiply(0.6));
        let name = t!("chart.big", name = self.of.title.clone());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &name));

        let Some(view) = self.view.filter(|_| !data.is_empty()) else {
            let galley = ui.painter().layout(t!("chart.none"), small.clone(), muted, area.width().max(1.0));
            let at = area.center() - galley.size() / 2.0;
            let r = ui.interact(egui::Rect::from_min_size(at, galley.size()), ui.scope_id().with("large_none"), Sense::hover());
            says_line(ui, &r, &t!("chart.none"));
            ui.painter_at(area).galley(at, galley, muted);
            return LargeOut { close, footer };
        };
        let x_of = |t: f64| plot.min.x + ((t - view.from) / view.width()) as f32 * plot.width();
        let painter = ui.painter_at(rect);
        let grid = Stroke::new(1.0, muted.gamma_multiply(0.25));

        // Times: with seconds once the steps are shorter than a minute.
        let coarse = layout(ui, "00:00".into()).size().x;
        let mut step = time_step(view.width(), plot.width(), coarse + 14.0);
        if step < 60 {
            step = time_step(view.width(), plot.width(), layout(ui, "00:00:00".into()).size().x + 14.0);
        }
        let mut free = inner.min.x;
        for t in time_ticks(view.from, view.to, step, offset_in_hour(view.from)) {
            let at = x_of(t);
            painter.line_segment([egui::pos2(at, plot.min.y), egui::pos2(at, plot.max.y)], grid);
            let galley = layout(ui, clock(t, step < 60));
            // Within the window, and apart from the one before.
            let left = (at - galley.size().x / 2.0).clamp(inner.min.x, (inner.max.x - galley.size().x).max(inner.min.x));
            if left >= free {
                free = left + galley.size().x + 6.0;
                painter.galley(egui::pos2(left, bottom + 3.0), galley, muted);
            }
        }
        words.push(format!("{}–{}", clock(view.from, true), clock(view.to, true)));
        ui.ctx().accesskit_node_builder(resp.id, |node| node.set_description(words.join(", ")));

        let Some(axis) = axis_now else {
            painter.text(plot.center(), Align2::CENTER_CENTER, t!("chart.none_here"), small.clone(), muted);
            return LargeOut { close, footer };
        };
        let y_of = |v: f64| plot.max.y - ((v - axis.lo) / (axis.hi - axis.lo)) as f32 * plot.height();
        let mut free = f32::MAX;
        for (v, label) in &axis.ticks {
            let at = y_of(*v);
            painter.line_segment([egui::pos2(plot.min.x, at), egui::pos2(plot.max.x, at)], grid);
            let galley = layout(ui, label.clone());
            let top = at - galley.size().y / 2.0;
            // From the bottom up; one that would touch the one before is left out.
            if top + galley.size().y <= free {
                free = top;
                painter.galley(egui::pos2(plot.min.x - 6.0 - galley.size().x, top), galley, muted);
            }
        }

        let accent = ui::accent(ui);
        self.lines(ui, &data, plot, x_of, y_of, accent);

        // The value under the mouse: the nearest reading in sight, else the one that counts there.
        if let Some(p) = resp.hover_pos().filter(|p| plot.expand2(egui::vec2(0.0, 6.0)).contains(*p)) {
            let pointer = view.from + ((p.x - plot.min.x) / plot.width()) as f64 * view.width();
            let reach = BRIDGE as f64 * series.map_or(2, |s| s.step) as f64;
            let near = data
                .iter()
                .filter(|s| s.t >= view.from && s.t <= view.to && (s.t - pointer).abs() <= reach)
                .min_by(|a, b| (a.t - pointer).abs().total_cmp(&(b.t - pointer).abs()))
                .map(|s| (s.t, s.v))
                .or_else(|| data.iter().find(|s| s.t <= pointer && pointer < s.until).map(|s| (pointer, s.v)));
            if let Some((t, v)) = near {
                let dot = egui::pos2(x_of(t), y_of(v as f64));
                let inside = ui.painter_at(plot.expand(3.0));
                inside.line_segment([egui::pos2(dot.x, plot.min.y), egui::pos2(dot.x, plot.max.y)], Stroke::new(1.0, muted.gamma_multiply(0.5)));
                inside.circle_filled(dot, 3.0, accent);
                let text = t!("chart.point", time = clock(t, true), value = fmt_value(&self.of.kind, v as f64));
                let galley = ui.painter().layout_no_wrap(text.clone(), small.clone(), text_color);
                // In the corner the pointer is not in.
                let left = if p.x > plot.center().x { plot.min.x + 4.0 } else { plot.max.x - galley.size().x - 4.0 };
                let at = egui::pos2(left.max(plot.min.x), plot.min.y + 2.0);
                inside.rect_filled(egui::Rect::from_min_size(at, galley.size()).expand(2.0), 3.0, ui.visuals().extreme_bg_color);
                inside.galley(at, galley, text_color);
                footer = text;
            }
        }
        if resp.has_focus() {
            painter.rect_stroke(plot.expand(3.0), 4.0, Stroke::new(1.0, accent.gamma_multiply(0.4)), egui::StrokeKind::Inside);
        }
        LargeOut { close, footer }
    }

    /// The line, broken where the gap is too long; only what is in sight, thinned to the screen's pixels.
    fn lines(&self, ui: &egui::Ui, data: &[Sample], plot: egui::Rect, x_of: impl Fn(f64) -> f32, y_of: impl Fn(f64) -> f32, color: Color32) {
        let Some(view) = self.view else { return };
        let painter = ui.painter_at(plot.expand(2.0));
        let pixels = ui.pixels_per_point();
        let mut start = 0;
        for run in data.chunk_by(|a, _| a.joined) {
            start += run.len();
            let mut points: Vec<(f64, f32)> = run.iter().map(|s| (s.t, s.v)).collect();
            // The newest value counts until now: the line reaches the right edge.
            if let Some(last) = run.last().filter(|_| start == data.len())
                && last.until >= view.hi
            {
                points.push((last.until, last.v));
            }
            // One beyond each edge, so that the line runs out of the picture.
            let first = points.partition_point(|p| p.0 < view.from).saturating_sub(1);
            let end = (points.partition_point(|p| p.0 <= view.to) + 1).min(points.len());
            let in_pixels: Vec<(f32, f32)> = points[first.min(end)..end].iter().map(|&(t, v)| (x_of(t) * pixels, v)).collect();
            let line: Vec<egui::Pos2> = thin(&in_pixels).into_iter().map(|(x, v)| egui::pos2(x / pixels, y_of(v as f64))).collect();
            match line.len() {
                0 => {}
                1 => {
                    painter.circle_filled(line[0], 1.5, color);
                }
                _ => {
                    painter.add(egui::Shape::line(line, Stroke::new(1.5, color)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A series ending at second 10000 with a reading every slot given (`None` = nothing read).
    fn series(values: Vec<Option<f32>>) -> Series {
        Series { id: "a".into(), step: 2, end: 10_000, values }
    }

    fn hour(f: impl Fn(usize) -> Option<f32>) -> Series {
        series((0..1800).map(f).collect())
    }

    #[test]
    fn an_empty_series_and_one_without_values() {
        for s in [series(vec![]), hour(|_| None)] {
            let (lo, hi) = bounds(&s);
            assert!(hi - lo >= MIN_WIDTH);
            assert!(samples(&s).is_empty());
            assert_eq!(stats(&samples(&s), lo, hi), None);
            let mut v = View::new((lo, hi));
            v.zoom(10.0, lo);
            v.pan(1e9);
            assert!(v.from >= lo && v.to <= hi && v.width() >= MIN_WIDTH - 1e-6);
        }
    }

    #[test]
    fn one_value() {
        let s = hour(|i| (i == 1799).then_some(5.0));
        let d = samples(&s);
        assert_eq!(d, vec![Sample { t: 9998.0, until: 10_000.0, v: 5.0, joined: false }]);
        assert_eq!(stats(&d, 6400.0, 10_000.0), Some(Stats { min: 5.0, max: 5.0, avg: 5.0 }));
        assert_eq!(stats(&d, 6400.0, 9998.0), None, "not in sight");
        // An old one counts for its own slot only.
        let d = samples(&hour(|i| (i == 0).then_some(5.0)));
        assert_eq!((d[0].t, d[0].until), (6400.0, 6402.0));
    }

    #[test]
    fn the_average_is_weighted_by_time_and_stops_at_a_real_gap() {
        // 10 for 2 s, then 40 read once and standing for 60 s (30 slots: bridged).
        let d = samples(&series((0..32).map(|i| match i { 0 => Some(10.0), 1 => Some(40.0), 31 => Some(40.0), _ => None }).collect()));
        let (lo, hi) = (10_000.0 - 64.0, 10_000.0);
        let s = stats(&d, lo, hi).unwrap();
        assert!((s.avg - (10.0 * 2.0 + 40.0 * 62.0) / 64.0).abs() < 1e-9, "{}", s.avg);
        // The part in sight only.
        assert_eq!(stats(&d, lo + 2.0, hi), Some(Stats { min: 40.0, max: 40.0, avg: 40.0 }));
        assert_eq!(stats(&d, lo, lo + 2.0), Some(Stats { min: 10.0, max: 10.0, avg: 10.0 }));
        // A gap longer than BRIDGE: the value before it counts for its slot only, and the line breaks.
        let d = samples(&series((0..100).map(|i| match i { 0 => Some(10.0), 99 => Some(40.0), _ => None }).collect()));
        assert_eq!((d[0].until - d[0].t, d[0].joined), (2.0, false));
        assert_eq!(stats(&d, 9800.0, 10_000.0).unwrap().avg, 25.0);
        assert_eq!(stats(&d, 9850.0, 9900.0), None, "in the gap");
        // Exactly BRIDGE empty slots are still bridged.
        let d = samples(&series((0..BRIDGE + 2).map(|i| (i == 0 || i == BRIDGE + 1).then_some(1.0)).collect()));
        assert!(d[0].joined);
    }

    #[test]
    fn zoom_keeps_the_time_under_the_pointer() {
        let mut v = View::new((0.0, 3600.0));
        v.zoom(4.0, 900.0);
        assert_eq!((v.from, v.to), (675.0, 1575.0));
        assert!(!v.at_now());
        // At both edges.
        let mut v = View::new((0.0, 3600.0));
        v.zoom(10.0, 0.0);
        assert_eq!((v.from, v.to), (0.0, 360.0));
        let mut v = View::new((0.0, 3600.0));
        v.zoom(10.0, 3600.0);
        assert_eq!((v.from, v.to, v.at_now()), (3240.0, 3600.0, true));
        // Not closer than MIN_WIDTH, not beyond the hour; nonsense changes nothing.
        v.zoom(1e9, 3600.0);
        assert_eq!(v.width(), MIN_WIDTH);
        let before = v;
        for f in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            v.zoom(f, 100.0);
        }
        assert_eq!(v, before);
        v.zoom(1e-9, 0.0);
        assert_eq!((v.from, v.to), (0.0, 3600.0));
    }

    #[test]
    fn pan_stops_at_the_ends() {
        let mut v = View::new((0.0, 3600.0));
        v.zoom(6.0, 1800.0);
        v.pan(-1e6);
        assert_eq!((v.from, v.to), (0.0, 600.0));
        v.pan(1e6);
        assert_eq!((v.from, v.to), (3000.0, 3600.0));
        v.all();
        v.pan(100.0);
        assert_eq!((v.from, v.to), (0.0, 3600.0));
    }

    #[test]
    fn the_hour_moving_on() {
        // At "now": the view follows.
        let mut v = View::new((0.0, 3600.0));
        v.zoom(6.0, 3600.0);
        v.advance((10.0, 3610.0));
        assert_eq!((v.from, v.to), (3010.0, 3610.0));
        // In the past: it stays put …
        v.pan(-2000.0);
        v.advance((20.0, 3620.0));
        assert_eq!((v.from, v.to), (1010.0, 1610.0));
        // … until that falls out of the hour, then it is pushed along.
        v.advance((1500.0, 5100.0));
        assert_eq!((v.from, v.to), (1500.0, 2100.0));
        // The whole hour stays the whole hour.
        let mut v = View::new((0.0, 3600.0));
        v.advance((2.0, 3602.0));
        assert_eq!((v.from, v.to), (2.0, 3602.0));
    }

    #[test]
    fn many_points_on_a_pixel_keep_the_spike() {
        let mut points: Vec<(f32, f32)> = (0..1800).map(|i| (i as f32 / 10.0, 20.0)).collect();
        points[905].1 = 99.0;
        points[907].1 = 1.0;
        let out = thin(&points);
        assert!(out.len() <= 2 * 180, "{}", out.len());
        assert!(out.windows(2).all(|w| w[0].0 <= w[1].0));
        assert!(out.iter().any(|p| p.1 == 99.0) && out.iter().any(|p| p.1 == 1.0));
        let few = [(0.0, 1.0), (5.0, 2.0)];
        assert_eq!(thin(&few), few);
        assert!(thin(&[]).is_empty());
    }

    #[test]
    fn round_times() {
        // 600 pixels, labels 70 apart.
        assert_eq!(time_step(3600.0, 600.0, 70.0), 600);
        assert_eq!(time_step(900.0, 600.0, 70.0), 120);
        assert_eq!(time_step(60.0, 600.0, 70.0), 10);
        assert_eq!(time_step(30.0, 600.0, 70.0), 5);
        for (width, pixels) in [(3600.0, 100.0), (3600.0, 1.0), (30.0, 3000.0), (500.0, 250.0)] {
            let step = time_step(width, pixels, 70.0);
            let ticks = time_ticks(1000.0, 1000.0 + width, step, 0);
            assert!(ticks.len() as f32 <= pixels / 70.0 + 1.0, "{width} {pixels}: {ticks:?}");
            assert!(ticks.iter().all(|t| (*t as u64) % step == 0 && *t >= 1000.0 && *t <= 1000.0 + width));
        }
        // Three quarters of an hour ahead: the steps are round on the local clock.
        assert_eq!(time_ticks(0.0, 2000.0, 900, 2700), vec![0.0, 900.0, 1800.0]);
        assert_eq!(time_ticks(0.0, 2000.0, 600, 2700), vec![300.0, 900.0, 1500.0]);
    }

    fn check(axis: &Axis, lo: f64, hi: f64, most: usize) {
        assert!(axis.lo <= lo + 1e-6 * lo.abs().max(1e-3) && axis.hi >= hi - 1e-6 * hi.abs().max(1e-3), "{lo} {hi}: {axis:?}");
        assert!(axis.ticks.len() >= 2 && axis.ticks.len() <= most.max(3), "{lo} {hi} {most}: {axis:?}");
        assert!(axis.ticks.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 != w[1].1), "{axis:?}");
    }

    #[test]
    fn value_ticks_over_many_magnitudes() {
        let label = |v: f64| format!("{v:.6}");
        let mut size = 0.001;
        while size <= 1e9 {
            for most in [2, 3, 5, 12] {
                for (lo, hi) in [(0.0, size), (size, 2.0 * size), (-size, size), (-3.0 * size, -size), (1234.5, 1234.5 + size)] {
                    check(&value_axis(lo, hi, most, 1.0, label), lo, hi, most);
                }
            }
            size *= 10.0;
        }
        for step in [0.0013, 0.3, 7.0, 4100.0] {
            let s = nice_step(step);
            let first = s / 10f64.powf(s.log10().floor());
            assert!(s >= step && [1.0, 2.0, 5.0].iter().any(|m| (first - m).abs() < 1e-6), "{step} {s}");
        }
    }

    #[test]
    fn flat_tiny_and_negative_values_get_labels_that_differ() {
        kit::texts!();
        kit::i18n::set_language("en");
        for kind in ["Temperature", "Load", "Voltage", "Throughput", "Data", "SmallData", "TimeSpan", "Energy", "Factor", "Power"] {
            for (lo, hi) in [(0.0, 0.0), (45.0, 45.0), (45.0, 45.01), (-7.0, -7.0), (-0.4, 0.4), (1.2, 1.2001), (3.0e9, 3.0e9), (0.0, 5.0e9)] {
                let axis = value_axis(lo, hi, 6, unit_scale(kind, f64::abs(lo).max(f64::abs(hi))), |v| fmt_value(kind, v));
                check(&axis, lo, hi, 6);
                assert!(lo < 0.0 || axis.lo >= 0.0, "{kind} {lo} {hi}: {axis:?}");
            }
        }
        let axis = value_axis(45.0, 45.4, 6, 1.0, |v| fmt_value("Temperature", v));
        assert_eq!(axis.ticks.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["45 °C", "46 °C"]);
        // Round in the unit shown.
        let axis = value_axis(0.0, 3.5 * 1048576.0, 6, unit_scale("Throughput", 3.5 * 1048576.0), |v| fmt_value("Throughput", v));
        assert_eq!(axis.ticks.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["0 B/s", "1.0 MB/s", "2.0 MB/s", "3.0 MB/s", "4.0 MB/s"]);
    }
}
