//! A value's last hour as a line – under a row of a list tab, under the overview's tiles, in the drives tab. The
//! values come from the monitor's memory (`history.rs`), one slot per 2 seconds. Where the monitor read a value less
//! often (the window closed: the graphics card every 30 s, the drives every minute) the line bridges the gap; a gap
//! longer than `BRIDGE` (the monitor was not running) stays open. The mouse over the line shows the value then.

use eframe::egui::{self, Align2, FontId, Stroke};
use kit::t;
use kit::ui;

use crate::history::Series;
use crate::window::fmt_value;

/// The height of a chart with its two lines of text.
pub const HEIGHT: f32 = 96.0;
/// Up to this many empty slots (90 s) the line goes on.
const BRIDGE: usize = 45;

/// Draws a value's last hour into `rect`; `title` names it, `kind` is its sensor type (for the unit). The text for
/// the footer comes back while the mouse is over the line.
pub fn show(ui: &egui::Ui, rect: egui::Rect, title: &str, kind: &str, series: Option<&Series>) -> Option<String> {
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
