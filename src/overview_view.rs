//! The tab "Overview" of the detail window: one tile per device with its most important value large, a line of
//! what else matters, and its minimum and maximum since the monitor started; a click on a tile shows that value's
//! last hour below the tiles. The values stand in the device tabs too – on purpose, the overview is for a glance.
//! "Reset" here starts the minimum and maximum of every tab again.

use eframe::egui::{self, Align2, Color32, FontId, Sense, Stroke};
use kit::t;
use kit::ui;

use crate::chart;
use crate::drive_view;
use crate::energy::{fmt_kwh, num};
use crate::link::{self, State, ToMonitor};
use crate::sensors::{self, Hardware, Sensor};
use crate::window::{ViewOut, extremes_bar, fmt_value, says};

const TILE_HEIGHT: f32 = 94.0;
const GAP: f32 = 8.0;
/// Named temperatures of a motherboard, the most telling first; without one the warmest sensor is shown.
const BOARD_TEMPS: [&str; 7] = ["VRM", "VRM MOS", "MOS", "System", "Motherboard", "Chipset", "PCH"];
const GPU_POWER: [&str; 4] = ["GPU Board Power", "GPU Package", "GPU PPT", "GPU Power"];

fn min_max(tile: &Tile) -> String {
    match (tile.sensor.min, tile.sensor.max) {
        (Some(lo), Some(hi)) => t!("chart.min_max", min = fmt_value(&tile.sensor.kind, lo), max = fmt_value(&tile.sensor.kind, hi)),
        _ => String::new(),
    }
}

/// One tile.
struct Tile {
    /// Which one ("cpu", "gpu", …) – the choice stays while the values change.
    key: &'static str,
    title: String,
    /// The large value and its colour.
    big: String,
    color: Option<Color32>,
    line: String,
    chip: Option<(String, Color32)>,
    /// The large value's sensor: its minimum, maximum and history.
    sensor: Sensor,
}

#[derive(Default)]
pub struct OverviewView {
    selected: Option<&'static str>,
}

/// The first sensor of these names (in this order) and type among the sensors of some devices.
fn named<'a>(hardware: &[&'a Hardware], kind: &str, names: &[String]) -> Option<&'a Sensor> {
    names.iter().find_map(|n| hardware.iter().flat_map(|h| &h.sensors).find(|s| s.kind == kind && s.name == *n))
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// A text shortened with "…" to fit a width.
fn fit(ui: &egui::Ui, text: &str, font: &FontId, width: f32) -> String {
    let wide = |s: &str| ui.painter().layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x;
    if wide(text) <= width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |n: usize| format!("{}…", chars[..n].iter().collect::<String>().trim_end());
    // The longest beginning that fits, by halving.
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if wide(&cut(mid)) <= width { lo = mid } else { hi = mid - 1 }
    }
    cut(lo)
}

/// "Load 23 % · 48.3 W · 4450 MHz" – the parts that are there.
fn joined(parts: Vec<Option<String>>) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join("  ·  ")
}

impl OverviewView {
    fn tiles(&self, ui: &egui::Ui, state: &State) -> Vec<Tile> {
        let hardware = state.hardware.as_deref().unwrap_or_default();
        let of = |device: &str| -> Vec<&Hardware> { hardware.iter().filter(|h| h.device == device).collect() };
        let s = &state.settings;
        let temp_color = |v: f64, gpu: bool| {
            let (warn, hot) = if gpu { (s.gpu_warn_temp, s.gpu_hot_temp) } else { (s.cpu_warn_temp, s.cpu_hot_temp) };
            Some(if v >= hot as f64 {
                ui::bad(ui)
            } else if v >= warn as f64 {
                ui::warn(ui)
            } else {
                ui::good(ui)
            })
        };
        let value = |x: Option<&Sensor>| x.map(|x| fmt_value(&x.kind, x.value));
        let mut tiles = vec![];

        // FPS: only while a game runs (and the switch on the page is on) – first, it is what one looks at then.
        if let (Some(game), Some(fps)) = (&state.game, state.own.iter().find(|x| x.id == link::OWN_FPS)) {
            let name = if game.name.is_empty() { t!("ov.fps.unknown") } else { game.name.clone() };
            let line = (game.fps >= 1.0).then(|| t!("ov.fps.line", ms = num(1000.0 / game.fps, 1))).unwrap_or_default();
            tiles.push(Tile { key: "fps", title: t!("ov.fps", name = name), big: fmt_value("Fps", game.fps), color: None, line, chip: None, sensor: fps.clone() });
        }

        // CPU: the temperature the taskbar shows.
        let cpu = of("cpu");
        if let Some(temp) = named(&cpu, "Temperature", &sensors::priority(&s.cpu_sensor, &sensors::CPU_SENSORS)) {
            let line = joined(vec![
                value(named(&cpu, "Load", &names(&["CPU Total"]))).map(|v| t!("ov.load", value = v)),
                value(named(&cpu, "Power", &names(&["Package", "CPU Package"]))),
                value(named(&cpu, "Clock", &names(&["Cores (Average)"]))),
            ]);
            let name = cpu.iter().find(|h| h.parent.is_none()).map_or(String::new(), |h| state.names.of(&h.name));
            tiles.push(Tile { key: "cpu", title: t!("ov.cpu", name = name), big: fmt_value("Temperature", temp.value), color: temp_color(temp.value, false), line, chip: None, sensor: temp.clone() });
        }

        // GPU: the first card of its own.
        if let Some(card) = hardware.iter().find(|h| h.device == "gpu" && h.parent.is_none() && !sensors::integrated_gpu(&h.name)) {
            let card = vec![card];
            if let Some(temp) = named(&card, "Temperature", &sensors::priority(&s.gpu_sensor, &sensors::GPU_SENSORS)) {
                let line = joined(vec![value(named(&card, "Load", &names(&["GPU Core"]))).map(|v| t!("ov.load", value = v)), value(named(&card, "Power", &names(&GPU_POWER)))]);
                tiles.push(Tile { key: "gpu", title: t!("ov.gpu", name = state.names.of(&card[0].name)), big: fmt_value("Temperature", temp.value), color: temp_color(temp.value, true), line, chip: None, sensor: temp.clone() });
            }
        }

        // Motherboard: a named temperature, else the warmest; how many fan headers have a fan that turns.
        let board = of("motherboard");
        let temps: Vec<&Sensor> = board.iter().flat_map(|h| &h.sensors).filter(|x| x.kind == "Temperature" && x.value > 0.0 && x.value < 125.0).collect();
        let chosen = named(&board, "Temperature", &names(&BOARD_TEMPS)).map(|x| (x, true)).or_else(|| temps.iter().copied().max_by(|a, b| a.value.total_cmp(&b.value)).map(|x| (x, false)));
        if let Some((temp, is_named)) = chosen {
            let fans: Vec<&Sensor> = board.iter().flat_map(|h| &h.sensors).filter(|x| x.kind == "Fan").collect();
            let turning = fans.iter().filter(|f| f.value > 0.0).count();
            let line = joined(vec![(!is_named).then(|| temp.name.clone()), (!fans.is_empty()).then(|| t!("ov.fans", n = turning, m = fans.len()))]);
            let title = if is_named { t!("ov.board", name = temp.name.clone()) } else { t!("ov.board_warmest") };
            tiles.push(Tile { key: "board", title, big: fmt_value("Temperature", temp.value), color: temp_color(temp.value, false), line, chip: None, sensor: temp.clone() });
        }

        // RAM: how much is in use.
        let ram: Vec<&Hardware> = of("ram").into_iter().filter(|h| h.name == "Total Memory").collect();
        if let Some(load) = named(&ram, "Load", &names(&["Memory"])) {
            let used = named(&ram, "Data", &names(&["Memory Used"])).map(|x| x.value);
            let free = named(&ram, "Data", &names(&["Memory Available"])).map(|x| x.value);
            let line = match (used, free) {
                (Some(u), Some(f)) => t!("ov.ram", used = num(u, 1), total = num(u + f, 0)),
                _ => String::new(),
            };
            tiles.push(Tile { key: "ram", title: t!("ov.ram.title"), big: fmt_value("Load", load.value), color: None, line, chip: None, sensor: load.clone() });
        }

        // Drives: the warmest, and the health of all of them.
        let drives: Vec<&Hardware> = of("drive").into_iter().filter(|h| h.parent.is_none()).collect();
        let warmest = drives
            .iter()
            .filter_map(|h| named(&[*h], "Temperature", &names(&["Composite Temperature", "Temperature"])).map(|x| (*h, x)))
            .max_by(|a, b| a.1.value.total_cmp(&b.1.value));
        if let Some((drive, temp)) = warmest {
            let health = state.drives.as_ref().map(drive_view::parse).filter(|d| !d.is_empty());
            let chip = health.map(|d| {
                let rank = |s: &str| ["good", "caution", "bad"].iter().position(|x| *x == s).unwrap_or(1);
                let worst = d.iter().map(|x| x.status.as_str()).max_by_key(|s| rank(s)).unwrap_or("unknown").to_string();
                let count = d.iter().filter(|x| x.status == worst).count();
                let word = drive_view::status_word(&worst);
                let text = if count == d.len() { t!("ov.drives.all", n = d.len(), status = word) } else { t!("ov.drives.some", n = count, m = d.len(), status = word) };
                (format!("●  {text}"), drive_view::status_color(ui, &worst))
            });
            tiles.push(Tile { key: "drives", title: t!("ov.drives"), big: fmt_value("Temperature", temp.value), color: temp_color(temp.value, false), line: state.names.of(&drive.name), chip, sensor: temp.clone() });
        }

        // Power: measured at the plug, else the estimate.
        let plug = state.own.iter().find(|x| x.id == link::OWN_PLUG);
        let estimate = state.own.iter().find(|x| x.id == link::OWN_ESTIMATE);
        if let Some(p) = plug.or(estimate) {
            let title = if plug.is_some() { t!("ov.plug") } else { t!("ov.estimate") };
            let line = state.power.today.map(|wh| t!("ov.today", energy = fmt_kwh(wh))).unwrap_or_default();
            tiles.push(Tile { key: "power", title, big: format!("{} W", num(p.value, 0)), color: None, line, chip: None, sensor: p.clone() });
        }
        tiles
    }

    pub fn show(&mut self, ui: &mut egui::Ui, state: &State, out: &mut ViewOut) {
        out.footer = Some(t!("ov.hint"));
        if state.started == 0 {
            ui.add_space(12.0);
            ui.label(egui::RichText::new(t!("ov.old_monitor")).color(ui::warn(ui)));
            return;
        }
        let tiles = self.tiles(ui, state);
        if tiles.is_empty() {
            ui.add_space(12.0);
            ui.label(egui::RichText::new(t!("window.loading_sensors")).color(ui::muted(ui)));
            return;
        }
        // The tile chosen – the FPS tile comes and goes with the game: while it is away the first one shows, and the
        // choice comes back with it.
        let current = self.selected.filter(|k| tiles.iter().any(|t| t.key == *k)).unwrap_or(tiles[0].key);
        let sensors: Vec<&Sensor> = tiles.iter().map(|t| &t.sensor).collect();
        extremes_bar(ui, &sensors, state.started, ToMonitor::Reset { ids: vec![] }, t!("minmax.reset_all.help"), out);
        ui.add_space(4.0);

        let width = ui.available_width();
        let columns = if width >= 470.0 { 3 } else if width >= 300.0 { 2 } else { 1 };
        let tile_width = (width - GAP * (columns - 1) as f32) / columns as f32;
        let mut clicked = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for row in tiles.chunks(columns) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    for tile in row {
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(tile_width, TILE_HEIGHT), Sense::click());
                        self.tile(ui, rect, tile, current == tile.key, resp.hovered());
                        let words = [tile.big.clone(), tile.line.clone(), tile.chip.as_ref().map_or(String::new(), |c| c.0.clone()), min_max(tile)];
                        says(ui, &resp, current == tile.key, &tile.title, &words.into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(", "));
                        if resp.hovered() {
                            out.footer = Some(t!("ov.tile.help", what = tile.title.clone()));
                        }
                        if resp.clicked() {
                            clicked = Some(tile.key);
                        }
                    }
                });
                ui.add_space(GAP);
            }
            if let Some(tile) = tiles.iter().find(|t| t.key == current) {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(width, chart::HEIGHT), Sense::hover());
                let series = state.history.iter().find(|h| h.id == tile.sensor.id);
                let small = chart::show(ui, rect, &tile.title, &tile.sensor.kind, series);
                if small.footer.is_some() {
                    out.footer = small.footer;
                }
                if let Some(opener) = small.open {
                    out.open = Some(chart::ChartOf { id: tile.sensor.id.clone(), kind: tile.sensor.kind.clone(), title: tile.title.clone(), opener });
                }
                out.history = vec![tile.sensor.id.clone()];
            }
        });
        if clicked.is_some() {
            self.selected = clicked;
        }
    }

    fn tile(&self, ui: &egui::Ui, rect: egui::Rect, tile: &Tile, selected: bool, hovered: bool) {
        let painter = ui.painter_at(rect);
        let fill = if hovered { ui.visuals().widgets.hovered.weak_bg_fill } else { ui.visuals().extreme_bg_color };
        painter.rect_filled(rect, 6.0, fill);
        if selected {
            painter.rect_stroke(rect.shrink(0.75), 6.0, Stroke::new(1.5, ui::accent(ui)), egui::StrokeKind::Inside);
        }
        let text = ui.visuals().text_color();
        let muted = ui::muted(ui);
        let x = rect.min.x + 10.0;
        let room = rect.width() - 20.0;
        let small = FontId::proportional(12.0);
        let mut y = rect.min.y + 8.0;
        painter.text(egui::pos2(x, y), Align2::LEFT_TOP, fit(ui, &tile.title, &small, room), small.clone(), muted);
        y += 17.0;
        painter.text(egui::pos2(x, y), Align2::LEFT_TOP, &tile.big, FontId::proportional(24.0), tile.color.unwrap_or(text));
        y += 31.0;
        if !tile.line.is_empty() {
            painter.text(egui::pos2(x, y), Align2::LEFT_TOP, fit(ui, &tile.line, &small, room), small.clone(), text);
        }
        y += 16.0;
        let min_max = min_max(tile);
        match &tile.chip {
            Some((chip, color)) => {
                painter.text(egui::pos2(x, y), Align2::LEFT_TOP, fit(ui, chip, &small, room), small.clone(), *color);
                // The minimum and maximum beside the big value instead.
                painter.text(egui::pos2(rect.max.x - 10.0, rect.min.y + 8.0 + 17.0 + 12.0), Align2::RIGHT_CENTER, &min_max, FontId::proportional(11.5), muted);
            }
            None => {
                painter.text(egui::pos2(x, y), Align2::LEFT_TOP, &min_max, FontId::proportional(11.5), muted);
            }
        }
    }
}
