//! The detail window (M4, step 3) – the "window role" of HardwareMonitor.exe (Toolbox\DESIGN.md 5): started by the
//! monitor with `--window [tab]` on a click, it shows what the monitor sends over `link::PIPE` and ends when it is
//! closed, giving all its memory back. What it shows comes from `detail_window.json` (`content.rs`).
//!
//! The two temperatures large at the top, privacy mode, "Loading data …" / "● Live", the
//! gear (the settings); tabs that wrap; in a list tab the devices with their values, each with its minimum
//! and maximum since the monitor started (or since "Reset") – a click on a row shows its last hour below it
//! (`chart.rs`; a click into that opens it large, with zoom), a click on a value or a device name copies it, rows can be selected (click, Ctrl/Shift+click,
//! dragging) and copied (Ctrl+C, right click), the footer explains the value under the mouse. Size and position are
//! kept.

use std::collections::BTreeSet;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Align2, Color32, FontId, Key, RichText, Sense, ViewportCommand};
use kit::ipc::{self, Conn};
use kit::t;
use kit::ui;

use crate::chart;
use crate::content::{self, Content, Row, RowKind};
use crate::history::Series;
use crate::hardware_data::{self, HardwareData};
use crate::energy::num;
use crate::link::{self, State, ToMonitor, ToWindow, Want};
use crate::sensors::Sensor;

/// At 100 % scaling, the first time.
const SIZE: [f32; 2] = [560.0, 640.0];
const ROW: f32 = 22.0;
/// A value's bar – wider when a second value ("97 %") stands behind it.
const BAR_WIDTH: f32 = 90.0;
const BAR_WITH_PERCENT: f32 = 140.0;
const BAR_TYPES: [&str; 5] = ["Temperature", "Load", "Control", "Level", "Humidity"];
/// Limits, not measurements – no traffic light.
const NO_TRAFFIC_LIGHT: [&str; 3] = ["*Distance to TjMax", "Warning Temperature", "Critical Temperature"];
/// A window lower than this (in points) gives the large chart all of itself.
const ROOM_FOR_CHART: f32 = 420.0;
/// How long "… copied" stays in the footer.
const MESSAGE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Shared {
    state: Option<State>,
    /// `Front` came: come forward, maybe on a tab.
    front: Option<Option<String>>,
    /// The monitor has gone – the window closes.
    gone: bool,
}

fn lock(s: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs the window until it is closed. `tab`: the tab to open on (a title id, e.g. "tab.power").
pub fn run(tab: Option<String>) {
    let Ok(conn) = ipc::connect_wait(link::PIPE, Duration::from_secs(5)) else {
        return kit::app::log("the window was started, but the monitor does not answer");
    };
    let (content, error) = match Content::load() {
        Ok(c) => (c, None),
        Err(e) => {
            kit::app::log(&format!("detail_window.json could not be read: {e}"));
            (Content::fallback(), Some(e))
        }
    };
    let shared = Arc::new(Mutex::new(Shared::default()));
    // The first state says the language and where the window was – read before the window exists.
    let (first_tx, first_rx) = std::sync::mpsc::channel::<()>();
    let reader_ctx: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
    {
        let (conn, shared, ctx) = (conn.clone(), shared.clone(), reader_ctx.clone());
        std::thread::spawn(move || {
            while let Some(line) = conn.read_line() {
                match serde_json::from_str::<ToWindow>(&line) {
                    Ok(ToWindow::State(state)) => {
                        lock(&shared).state = Some(*state);
                        let _ = first_tx.send(());
                    }
                    Ok(ToWindow::Front { tab }) => lock(&shared).front = Some(tab),
                    Err(_) => continue,
                }
                if let Some(ctx) = ctx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    ctx.request_repaint();
                }
            }
            lock(&shared).gone = true;
            if let Some(ctx) = ctx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                ctx.request_repaint();
            }
        });
    }
    let mut app = App::new(conn, shared.clone(), content, error);
    if let Some(tab) = tab {
        app.select_title(&tab);
    }
    app.send_want(false);
    let _ = first_rx.recv_timeout(Duration::from_secs(5));
    // Only the first one counts; without a receiver the later ones are not kept.
    drop(first_rx);
    let settings = lock(&shared).state.as_ref().map(|s| s.settings.clone()).unwrap_or_default();
    kit::i18n::set_language(if settings.language.is_empty() { "en" } else { &settings.language });

    let title = window_title(settings.privacy_mode);
    let mut viewport = ui::viewport(&title).with_min_inner_size([320.0, 240.0]);
    let (size, position) = placement(&settings.window);
    viewport = viewport.with_inner_size(size).with_position(position);
    let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, ..Default::default() };
    let result = eframe::run_native(
        &title,
        options,
        Box::new(move |cc| {
            ui::theme_with(&cc.egui_ctx, if settings.theme.is_empty() { "dark" } else { &settings.theme }, if settings.zoom > 0.0 { settings.zoom } else { 1.0 }, ui::Density::Compact);
            *reader_ctx.lock().unwrap_or_else(|e| e.into_inner()) = Some(cc.egui_ctx.clone());
            Ok(Box::new(app))
        }),
    );
    if let Err(e) = result {
        ui::no_window(&t!("program.name"), &e);
    }
}

/// The window's title: the program's path, like Explorer shows its folder – in privacy mode only the name (the path
/// can hold the Windows user name).
fn window_title(private: bool) -> String {
    if private { t!("program.name") } else { std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| t!("program.name")) }
}

/// Size and position in points: the saved ones ("WxH+X+Y" in pixels) if that place is still on a screen, else at
/// the bottom right of the screen where the mouse is (`ui::bottom_right`, the same place every window of ours starts
/// at).
fn placement(saved: &str) -> ([f32; 2], [f32; 2]) {
    let scale = ui::system_scale();
    if let Some([w, h, x, y]) = parse_place(saved)
        && ui::work_area(x + w / 2, y + h / 2).is_some()
    {
        return ([w as f32 / scale, h as f32 / scale], [x as f32 / scale, y as f32 / scale]);
    }
    ui::bottom_right(SIZE)
}

/// "WxH+X+Y" as four numbers. X and Y are negative on a screen left of or above the main one ("800x600+-1200+40").
fn parse_place(saved: &str) -> Option<[i32; 4]> {
    let (size, rest) = saved.split_once('+')?;
    let (w, h) = size.split_once('x')?;
    // The sign of X is not its end.
    let i = rest.char_indices().skip(1).find(|(_, c)| matches!(c, '+' | '-'))?.0;
    let (x, y) = (&rest[..i], rest[i..].trim_start_matches('+'));
    Some([w.parse().ok()?, h.parse().ok()?, x.parse().ok()?, y.parse().ok()?])
}

/// How long a clicked privacy switch is shown before the monitor's word counts again.
const PRIVACY_WAIT: Duration = Duration::from_secs(3);

/// What a tab's view wants after a frame: the footer's text, something copied (text, message), a message to the
/// monitor.
#[derive(Default)]
pub struct ViewOut {
    pub footer: Option<String>,
    pub copy: Option<(String, String)>,
    pub send: Vec<ToMonitor>,
    /// The values whose last hour the view shows this frame.
    pub history: Vec<String>,
    /// A link was clicked: go to this tab (its title).
    pub goto: Option<String>,
    /// A small chart was clicked: show it large.
    pub open: Option<chart::ChartOf>,
}

/// The row whose last hour is shown below it.
#[derive(Clone, PartialEq)]
struct ChartRow {
    key: String,
    sensor: String,
}

/// What a list of values has besides its rows: the histories the monitor sent, the line at its end.
struct Extras<'a> {
    history: &'a [Series],
    hint: Option<(String, String)>,
}

/// A short message in the footer.
struct Message {
    text: String,
    error: bool,
    since: Instant,
}

struct App {
    conn: Arc<Conn>,
    shared: Arc<Mutex<Shared>>,
    content: Content,
    /// A mistake in `detail_window.json` – stays in the footer.
    error: Option<String>,
    tab: usize,
    want: Option<Want>,
    /// Shown "● Live" since the window opened.
    live: bool,
    collapsed: BTreeSet<String>,
    selected: BTreeSet<String>,
    /// Where Shift+click and dragging start.
    anchor: Option<String>,
    dragging: bool,
    message: Option<Message>,
    first_frame: bool,
    title: String,
    /// The last size and position in pixels, sent when the window closes.
    geometry: Option<String>,
    /// What the footer shows.
    footer: (String, Color32),
    opened: Instant,
    /// The privacy switch as just clicked – shown at once, until the monitor's answer says the same (or it is late).
    privacy_clicked: Option<(bool, Instant)>,
    power: crate::power_view::PowerView,
    overview: crate::overview_view::OverviewView,
    fans: crate::fan_view::FanView,
    drives: crate::drive_view::DriveView,
    /// Hardware data: read once per window, when the tab is first shown.
    hw: Option<HardwareData>,
    hw_reading: Option<mpsc::Receiver<Result<HardwareData, String>>>,
    /// The sub-tab: Overview (model names only) or Details.
    hw_overview: bool,
    /// A category's "Copy" was clicked.
    hw_copy: Option<usize>,
    /// A list tab: the row whose last hour is shown.
    chart: Option<ChartRow>,
    /// The values whose history the monitor was last asked for.
    history_asked: Vec<String>,
    /// The chart shown large, over the tab's content.
    big: Option<chart::Large>,
}

/// The row under the mouse this frame, and what a click there would copy.
struct Hover {
    explain: String,
}

impl App {
    fn new(conn: Arc<Conn>, shared: Arc<Mutex<Shared>>, content: Content, error: Option<String>) -> App {
        App {
            conn,
            shared,
            content,
            error,
            tab: 0,
            want: None,
            live: false,
            collapsed: BTreeSet::new(),
            selected: BTreeSet::new(),
            anchor: None,
            dragging: false,
            message: None,
            first_frame: true,
            title: String::new(),
            geometry: None,
            footer: (String::new(), Color32::GRAY),
            opened: Instant::now(),
            privacy_clicked: None,
            power: Default::default(),
            overview: Default::default(),
            fans: Default::default(),
            drives: Default::default(),
            hw: None,
            hw_reading: None,
            hw_overview: true,
            hw_copy: None,
            chart: None,
            history_asked: vec![],
            big: None,
        }
    }

    fn select_title(&mut self, title: &str) {
        if let Some(i) = self.content.tabs.iter().position(|t| t.title == title) {
            self.show_tab(i);
        }
    }

    fn show_tab(&mut self, i: usize) {
        if self.tab != i {
            self.tab = i;
            self.selected.clear();
            self.anchor = None;
            self.chart = None;
            self.big = None;
        }
    }

    fn send(&self, msg: &ToMonitor) {
        let _ = self.conn.send(msg);
    }

    /// Tells the monitor what to read – only when it changed. `minimized`: nothing.
    fn send_want(&mut self, minimized: bool) {
        let want = if minimized { Want::default() } else { self.content.tabs.get(self.tab).map(content::want).unwrap_or_default() };
        if self.want.as_ref() != Some(&want) {
            self.send(&ToMonitor::Want(want.clone()));
            self.want = Some(want);
        }
    }

    fn confirm(&mut self, text: String, error: bool) {
        self.message = Some(Message { text, error, since: Instant::now() });
    }

    fn copy(&mut self, ctx: &egui::Context, text: String, message: String) {
        ctx.copy_text(text);
        self.confirm(message, false);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.first_frame {
            self.first_frame = false;
            ui::use_program_icon();
        }
        let (state, front, gone) = {
            let mut s = lock(&self.shared);
            (s.state.clone(), s.front.take(), s.gone)
        };
        if gone {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if let Some(tab) = front {
            if let Some(tab) = tab {
                self.select_title(&tab);
            }
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        let Some(mut state) = state else {
            // Nothing from the monitor: it is starting – or it is not the Rust version that runs.
            let waited = self.opened.elapsed() > Duration::from_secs(5);
            egui::CentralPanel::default().show(ui, |ui| {
                if waited {
                    ui.label(RichText::new(t!("window.no_monitor")).color(ui::warn(ui)));
                } else {
                    ui.spinner();
                }
            });
            if !waited {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            return;
        };
        if let Some((on, at)) = self.privacy_clicked {
            if state.settings.privacy_mode == on || at.elapsed() > PRIVACY_WAIT {
                self.privacy_clicked = None;
            } else {
                state.settings.privacy_mode = on;
            }
        }
        if kit::i18n::language() != state.settings.language && !state.settings.language.is_empty() {
            kit::i18n::set_language(&state.settings.language);
        }
        let (minimized, close, geometry) = ctx.input(|i| {
            let v = i.viewport();
            let ppp = v.native_pixels_per_point.unwrap_or(1.0);
            let geometry = match (v.inner_rect, v.outer_rect) {
                (Some(inner), Some(outer)) if v.minimized != Some(true) && v.maximized != Some(true) => Some(format!(
                    "{}x{}+{}+{}",
                    (inner.width() * ppp).round() as i32,
                    (inner.height() * ppp).round() as i32,
                    (outer.min.x * ppp).round() as i32,
                    (outer.min.y * ppp).round() as i32
                )),
                _ => None,
            };
            (v.minimized == Some(true), v.close_requested(), geometry)
        });
        if geometry.is_some() {
            self.geometry = geometry;
        }
        if close && let Some(g) = &self.geometry {
            self.send(&ToMonitor::Geometry { value: g.clone() });
        }
        let title = window_title(state.settings.privacy_mode);
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        // Which tabs this PC has.
        let present = state.present.clone();
        let visible: Vec<usize> = (0..self.content.tabs.len()).filter(|&i| present.as_ref().is_none_or(|p| content::shown(&self.content.tabs[i], p))).collect();
        if !visible.contains(&self.tab) {
            self.show_tab(visible.first().copied().unwrap_or(0));
        }
        self.send_want(minimized);
        let tab = self.content.tabs.get(self.tab).cloned();
        let want = self.want.clone().unwrap_or_default();
        // (A monitor of the previous version – `started` 0 – sends no hardware for the overview: it says so there.)
        let answered = state.answers == want && (state.hardware.is_some() || !matches!(want.view.as_str(), "list" | "fans" | "overview") || (want.view == "overview" && state.started == 0));
        let loaded = answered && !(state.loading && matches!(want.view.as_str(), "list" | "overview"));
        if loaded {
            self.live = true;
        }

        let mut footer: Option<(String, Color32)> = None;
        // In a low window the large chart takes all of it: between the tabs and the footer it would get hardly a line.
        let whole = self.big.is_some() && ui.max_rect().height() < ROOM_FOR_CHART;
        if !whole {
        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(6.0);
            egui::Sides::new().show(
                ui,
                |ui| {
                    for (kind, value) in &state.temps {
                        ui.label(RichText::new(kind.to_uppercase()).size(14.0).color(ui::muted(ui)));
                        let (warn, hot) = limits(&state.settings, kind);
                        let text = value.map_or("–".to_string(), |v| format!("{v:.0} °C"));
                        ui.label(RichText::new(text).size(24.0).strong().color(level_color(ui, *value, warn, hot)));
                        ui.add_space(18.0);
                    }
                },
                |ui| {
                    let gear = ui.add(egui::Button::new(RichText::new("⚙").size(18.0)).frame(false));
                    if gear.hovered() {
                        footer = Some((t!("window.gear"), ui::muted(ui)));
                    }
                    if gear.clicked() {
                        // In the Toolbox, else in a window of their own.
                        std::thread::spawn(crate::show_settings);
                    }
                    let (status, color) = if self.live { (format!("●  {}", t!("window.live")), ui::accent(ui)) } else { (t!("window.loading"), ui::muted(ui)) };
                    ui.label(RichText::new(status).color(color));
                    ui.add_space(12.0);
                    let on = state.settings.privacy_mode;
                    let privacy = ui.add(egui::Button::new(RichText::new(format!("{}  {}", if on { "☑" } else { "☐" }, t!("window.privacy"))).color(if on { ui::accent(ui) } else { ui::muted(ui) })).frame(false));
                    if privacy.hovered() {
                        footer = Some((t!(if on { "window.privacy.on_help" } else { "window.privacy.off_help" }), ui::muted(ui)));
                    }
                    if privacy.clicked() {
                        self.privacy_clicked = Some((!on, Instant::now()));
                        self.send(&ToMonitor::Privacy { on: !on });
                    }
                },
            );
            ui.add_space(2.0);
            let labels: Vec<String> = visible.iter().map(|&i| content::label(&self.content.tabs[i].title)).collect();
            let chosen = visible.iter().position(|&i| i == self.tab).unwrap_or(usize::MAX);
            if let Some(k) = ui::tab_bar(ui, &labels, chosen) {
                self.show_tab(visible[k]);
            }
        });
        }

        // The footer: what the last frame found under the mouse (egui draws again whenever the mouse moves).
        let (text, color) = self.footer.clone();
        if !whole {
        egui::Panel::bottom("footer").show(ui, |ui| {
            ui.add_space(4.0);
            // Always room for two lines – a text of one line or two does not make the window below jump.
            let line = ui.painter().layout_no_wrap("Ag".into(), FontId::proportional(12.0), color).size().y;
            ui.vertical(|ui| {
                ui.set_min_height(2.0 * line);
                ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).wrap());
            });
            ui.add_space(4.0);
        });
        }
        let mut hover: Option<Hover> = None;
        let mut out = ViewOut::default();
        let mut close_big = false;
        // While a chart is large, the tab behind it is not drawn: nothing there scrolls, is clicked or takes a key.
        egui::CentralPanel::default().show(ui, |ui| match tab.as_ref().and_then(|t| t.view.clone()).as_deref() {
            _ if self.big.is_some() => {
                if let Some(big) = &mut self.big {
                    let result = big.show(ui, state.history.iter().find(|h| h.id == big.of.id));
                    out.footer = Some(result.footer);
                    // Asked for also in the frame that closes it, so the small chart behind does not blink.
                    out.history = vec![big.of.id.clone()];
                    close_big = result.close;
                }
            }
            None | Some("all") => {
                if let Some(tab) = &tab {
                    let rows = if answered { with_fan_names(content::rows(tab, state.hardware.as_deref().unwrap_or_default()), &state.fans) } else { vec![] };
                    let empty = if answered { t!("window.no_sensors") } else { t!("window.loading_sensors") };
                    // The box above the values, if the tab has one.
                    match tab.panel.as_deref() {
                        Some("gpu") => {
                            if let Some(f) = &state.gpu {
                                crate::panels::gpu(ui, f, &mut out);
                            }
                        }
                        Some("ram") => {
                            self.ensure_hw(&ctx);
                            crate::panels::ram(ui, self.hw.as_ref().and_then(|h| h.speed.as_ref()), self.hw.is_none(), &mut out);
                        }
                        Some("ryzen") => {
                            if let Some(l) = &state.ryzen {
                                crate::panels::ryzen(ui, l, &mut out);
                            }
                        }
                        Some("voltages") => {
                            if rows.iter().any(|r| matches!(&r.kind, RowKind::Value { sensor, .. } if content::voltage_level(sensor).is_some())) {
                                crate::panels::voltages(ui, &mut out);
                            }
                        }
                        _ => {}
                    }
                    if !rows.is_empty() {
                        list_extremes_bar(ui, &rows, &state, &mut out);
                    }
                    let hint = tab.hint.as_ref().map(|h| (content::label(h), tab.hint_tab.clone().unwrap_or_default()));
                    hover = self.list(ui, &ctx, rows, empty, &state.settings, Some(Extras { history: &state.history, hint }), &mut out);
                    out.history = self.chart.iter().map(|c| c.sensor.clone()).collect();
                }
            }
            Some("overview") => {
                if answered {
                    self.overview.show(ui, &state, &mut out);
                } else {
                    ui.add_space(12.0);
                    ui.label(RichText::new(t!("window.loading_sensors")).color(ui::muted(ui)));
                }
            }
            Some("power") => self.power.show(ui, &state, &mut out),
            Some("fans") => self.fans.show(ui, &state, answered, &mut out),
            Some("health") => self.drives.show(ui, &state, &mut out),
            Some("hardware_data") => hover = self.hardware_tab(ui, &ctx, &state, &mut out),
            Some(_) => {}
        });
        for msg in &out.send {
            self.send(msg);
        }
        // The last hour of what is shown – the monitor sends it each round until told otherwise.
        if out.history != self.history_asked {
            self.send(&ToMonitor::History { ids: out.history.clone() });
            self.history_asked = out.history.clone();
        }
        if let Some(tab) = out.goto.take() {
            self.select_title(&tab);
        }
        if let Some((text, message)) = out.copy {
            self.copy(&ctx, text, message);
        }
        if close_big && let Some(big) = self.big.take() {
            ctx.memory_mut(|m| m.request_focus(big.of.opener));
            ctx.request_repaint();
        }
        if let Some(of) = out.open.take() {
            self.big = Some(chart::Large::new(of));
            ctx.request_repaint();
        }
        if footer.is_none() {
            footer = out.footer.map(|f| (f, ui::muted(ui)));
        }

        // Next frame's footer: a message, a mistake in the file, a button's help, the row under the mouse – or the hint.
        if let Some(m) = &self.message {
            if m.since.elapsed() > if m.error { MESSAGE * 2 } else { MESSAGE } {
                self.message = None;
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        let muted = ui::muted(ui);
        let next = if let Some(m) = &self.message {
            (format!("{}  {}", if m.error { "⚠" } else { "✓" }, m.text), if m.error { ui::bad(ui) } else { ui::accent(ui) })
        } else if let Some(e) = &self.error {
            (format!("⚠  {}", t!("window.content_error", error = e)), ui::bad(ui))
        } else if let Some(f) = footer {
            f
        } else if let Some(h) = hover {
            (h.explain, muted)
        } else {
            (t!("window.hint"), muted)
        };
        if next != self.footer {
            self.footer = next;
            ctx.request_repaint();
        }
    }
}

fn limits(s: &link::Settings, kind: &str) -> (u32, u32) {
    if kind == "gpu" { (s.gpu_warn_temp, s.gpu_hot_temp) } else { (s.cpu_warn_temp, s.cpu_hot_temp) }
}

fn level_color(ui: &egui::Ui, value: Option<f64>, warn: u32, hot: u32) -> Color32 {
    match value {
        None => ui::muted(ui),
        Some(v) if v >= hot as f64 => ui::bad(ui),
        Some(v) if v >= warn as f64 => ui::warn(ui),
        Some(_) => ui::good(ui),
    }
}

/// A value as the window shows it.
pub fn fmt_value(kind: &str, value: f64) -> String {
    match kind {
        "Throughput" => {
            let mut v = value;
            for unit in ["B/s", "KB/s", "MB/s", "GB/s"] {
                if v < 1024.0 || unit == "GB/s" {
                    return format!("{} {unit}", num(v, if unit == "B/s" { 0 } else { 1 }));
                }
                v /= 1024.0;
            }
            unreachable!()
        }
        "TimeSpan" => {
            let minutes = (value / 60.0) as i64;
            format!("{}:{:02} h", minutes / 60, minutes % 60)
        }
        "Data" if value >= 1024.0 => format!("{} TB", num(value / 1024.0, 2)),
        // LHM gives mWh, e.g. a battery's capacity.
        "Energy" => format!("{} Wh", num(value / 1000.0, 1)),
        "SmallData" if value >= 1024.0 => format!("{} GB", num(value / 1024.0, 1)),
        "Factor" if value.fract() == 0.0 => num(value, 0),
        _ => {
            let (decimals, unit) = match kind {
                "Temperature" => (0, "°C"),
                "Load" | "Control" | "Level" | "Humidity" => (0, "%"),
                "Clock" => (0, "MHz"),
                "Frequency" => (0, "Hz"),
                "Power" => (1, "W"),
                "Voltage" => (3, "V"),
                "Current" => (2, "A"),
                "Fan" => (0, "RPM"),
                "Flow" => (0, "L/h"),
                "Data" => (1, "GB"),
                "SmallData" => (0, "MB"),
                "Timing" => (1, "ns"),
                "Noise" => (0, "dBA"),
                // The game's frames per second (the overview's FPS tile).
                "Fps" => (0, "FPS"),
                "Conductivity" => (0, "µS/cm"),
                "Factor" => (2, ""),
                _ => (1, ""),
            };
            format!("{} {unit}", num(value, decimals)).trim().to_string()
        }
    }
}

/// What a value row shows: its value text and colour, and the text behind its bar.
fn shown(ui: &egui::Ui, settings: &link::Settings, sensor: &Sensor, second: &Option<Box<Sensor>>, device: &str) -> (String, Color32) {
    if second.is_some() && sensor.kind == "Fan" && sensor.value == 0.0 {
        // Driven, but not spinning (or nothing attached).
        return (t!("value.stopped"), ui::muted(ui));
    }
    let text = fmt_value(&sensor.kind, sensor.value);
    // +12 V, +5 V, +3.3 V: within the ATX tolerance or not.
    if let Some(level) = content::voltage_level(sensor) {
        return (text, crate::panels::color(ui, level));
    }
    let temp = sensor.kind == "Temperature" && !NO_TRAFFIC_LIGHT.iter().any(|p| content::glob(p, &sensor.name));
    if temp {
        // The graphics card by the GPU's limits, everything else (CPU, motherboard, drives …) by the CPU's.
        let (warn, hot) = limits(settings, if device == "gpu" { "gpu" } else { "cpu" });
        return (text, level_color(ui, Some(sensor.value), warn, hot));
    }
    (text, ui.visuals().text_color())
}

impl App {
    /// The tab "Hardware data": Overview / Details and "Copy all" on top, the list below.
    /// Reads the hardware data once per window, on a thread of its own (the bridge's `--hardware-data`, a second or
    /// two); `hw` is there when it is done.
    fn ensure_hw(&mut self, ctx: &egui::Context) {
        if self.hw.is_none() && self.hw_reading.is_none() {
            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(hardware_data::read());
                ctx.request_repaint();
            });
            self.hw_reading = Some(rx);
        }
        if let Some(rx) = &self.hw_reading
            && let Ok(result) = rx.try_recv()
        {
            self.hw = Some(result.unwrap_or_else(|e| {
                kit::app::log(&format!("the hardware data could not be read: {e}"));
                HardwareData { data: vec![], computer: String::new(), speed: None }
            }));
            self.hw_reading = None;
        }
    }

    fn hardware_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, state: &State, out: &mut ViewOut) -> Option<Hover> {
        self.ensure_hw(ctx);
        // The drives' health comes from the monitor and changes – added each frame, also to what is copied.
        let drives = state.drives.as_ref().map(crate::drive_view::parse).unwrap_or_default();
        let hw = self.hw.as_ref().map(|h| HardwareData { data: hardware_data::with_health(&h.data, &drives), ..h.clone() });
        let private = state.settings.privacy_mode;
        let mut not_yet = false;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (overview, id) in [(true, "hw.overview"), (false, "hw.details")] {
                let b = ui.add(egui::Button::new(t!(id)).selected(self.hw_overview == overview));
                if b.hovered() {
                    out.footer = Some(t!(&format!("{id}.help")));
                }
                if b.clicked() && self.hw_overview != overview {
                    self.hw_overview = overview;
                    self.selected.clear();
                    self.anchor = None;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = ui.button(format!("⧉  {}", t!("hw.copy_all")));
                if b.hovered() {
                    out.footer = Some(t!(if self.hw_overview { "hw.copy_all.overview" } else { "hw.copy_all.details" }));
                }
                if b.clicked() {
                    match hw.as_ref().filter(|hw| !hw.data.is_empty()) {
                        None => not_yet = true,
                        Some(hw) if self.hw_overview => out.copy = Some((hardware_data::model_names_as_text(&hw.data), t!("hw.all_models_copied"))),
                        Some(hw) => out.copy = Some((hardware_data::all_as_text(hw, private), t!("hw.all_data_copied"))),
                    }
                }
            });
        });
        if not_yet {
            self.confirm(t!("hw.not_read_yet"), true);
        }
        ui.add_space(4.0);
        let rows = hw.as_ref().map(|hw| content::hardware_rows(&hw.data, self.hw_overview, private)).unwrap_or_default();
        let empty = if hw.is_some() { t!("hw.no_data") } else { t!("hw.reading") };
        let hover = self.list(ui, ctx, rows, empty, &state.settings, None, out);
        if let Some(i) = self.hw_copy.take()
            && let Some((category, devices)) = hw.as_ref().and_then(|hw| hw.data.get(i))
        {
            let name = hardware_data::category_name(category);
            out.copy = Some(if self.hw_overview {
                (hardware_data::model_names_as_text(&[(category.clone(), devices.clone())]), t!("hw.copied.overview", category = name))
            } else {
                (hardware_data::as_text(category, devices, private), t!("hw.copied.details", category = name))
            });
        }
        hover
    }

    /// A list of rows (a list tab, or the hardware data); `empty`: what stands there without rows. With `extras` (a
    /// list tab) a value has its minimum and maximum beside it and a click on its row shows its last hour. The row
    /// under the mouse comes back for the footer.
    fn list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, rows: Vec<Row>, empty: String, settings: &link::Settings, extras: Option<Extras>, out: &mut ViewOut) -> Option<Hover> {
        if rows.is_empty() {
            ui.add_space(12.0);
            ui.label(RichText::new(empty).color(ui::muted(ui)));
            return None;
        }
        // What is folded away is not shown.
        let mut visible: Vec<&Row> = vec![];
        let mut hidden_below: Option<usize> = None;
        for row in &rows {
            if hidden_below.is_some_and(|d| row.depth > d) {
                continue;
            }
            hidden_below = None;
            visible.push(row);
            if row.kind.folds() && self.folded(row) {
                hidden_below = Some(row.depth);
            }
        }
        // A chart whose row is gone (its device folded away, another reading) closes.
        if self.chart.as_ref().is_some_and(|c| !visible.iter().any(|r| r.key == c.key)) {
            self.chart = None;
        }
        let extremes = extras.is_some();
        let with_percent = rows.iter().any(|r| matches!(&r.kind, RowKind::Value { second: Some(_), .. }));
        let bar_width = if with_percent { BAR_WITH_PERCENT } else { BAR_WIDTH };
        let keys: Vec<String> = visible.iter().map(|r| r.key.clone()).collect();
        self.keyboard(ctx, &visible, &keys);

        let mut hover = None;
        let mut rects: Vec<(String, egui::Rect)> = vec![];
        let mut clicked: Option<(String, egui::Modifiers)> = None;
        let mut toggled: Option<String> = None;
        // What to copy and the footer's message for it.
        let mut copied: Option<(String, String)> = None;
        let mut menu_action: Option<(&'static str, Option<String>)> = None;
        let mut chart_clicked: Option<ChartRow> = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if extremes {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 18.0), Sense::hover());
                let cols = Columns::of(rect);
                let painter = ui.painter_at(rect);
                let headers = [(cols.now, "col.now"), (cols.min, "col.min"), (cols.max, "col.max")];
                for (x, id) in headers.into_iter().take(if cols.extremes { 3 } else { 1 }) {
                    let g = ui::caption_galley(ui, &t!(id));
                    painter.galley(egui::pos2(x - g.size().x, rect.center().y - g.size().y / 2.0), g, ui::muted(ui));
                }
            }
            for row in &visible {
                let width = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, ROW), Sense::click_and_drag());
                rects.push((row.key.clone(), rect));
                let painter = ui.painter_at(rect);
                let selected = self.selected.contains(&row.key);
                if selected {
                    painter.rect_filled(rect, 2.0, ui.visuals().selection.bg_fill.gamma_multiply(0.6));
                } else if resp.hovered() {
                    painter.rect_filled(rect, 2.0, ui.visuals().widgets.hovered.weak_bg_fill.gamma_multiply(0.5));
                }
                let indent = 6.0 + row.depth as f32 * 18.0;
                let y = rect.center().y;
                let text_color = ui.visuals().text_color();
                let pointer = resp.hover_pos();
                let mut over_copyable: Option<String> = None;
                match &row.kind {
                    RowKind::Device { .. } | RowKind::Section { .. } => {
                        let folded = self.folded(row);
                        let arrow = egui::Rect::from_center_size(egui::pos2(rect.min.x + indent + 6.0, y), egui::vec2(14.0, ROW));
                        painter.text(arrow.center(), Align2::CENTER_CENTER, if folded { "▸" } else { "▾" }, FontId::proportional(12.0), ui::muted(ui));
                        let device = matches!(row.kind, RowKind::Device { .. });
                        let font = if device { FontId::proportional(14.5) } else { FontId::proportional(12.0) };
                        let color = if device { ui::accent(ui) } else { ui::muted(ui) };
                        let name = painter.text(egui::pos2(arrow.max.x + 4.0, y), Align2::LEFT_CENTER, &row.text, font, color);
                        // How many values it holds, as "(3)".
                        if let RowKind::Section { count } | RowKind::Device { count: Some(count), .. } = &row.kind {
                            painter.text(egui::pos2(name.max.x + 6.0, y), Align2::LEFT_CENTER, format!("({count})"), FontId::proportional(11.5), ui::muted(ui).gamma_multiply(0.8));
                        }
                        if resp.clicked() && pointer.is_some_and(|p| arrow.expand2(egui::vec2(4.0, 0.0)).contains(p)) {
                            toggled = Some(row.key.clone());
                        } else if device && pointer.is_some_and(|p| name.expand(3.0).contains(p)) {
                            over_copyable = Some(row.text.clone());
                        }
                        if resp.double_clicked() {
                            toggled = Some(row.key.clone());
                        }
                        if device && resp.hovered() {
                            hover = Some(Hover { explain: t!("window.click_name", name = row.text) });
                        }
                    }
                    RowKind::Category { index } => {
                        let folded = self.folded(row);
                        let arrow = egui::Rect::from_center_size(egui::pos2(rect.min.x + indent + 6.0, y), egui::vec2(14.0, ROW));
                        painter.text(arrow.center(), Align2::CENTER_CENTER, if folded { "▸" } else { "▾" }, FontId::proportional(12.0), ui::muted(ui));
                        painter.text(egui::pos2(arrow.max.x + 4.0, y), Align2::LEFT_CENTER, &row.text, FontId::proportional(14.5), ui::accent(ui));
                        if (resp.clicked() && pointer.is_some_and(|p| arrow.expand2(egui::vec2(4.0, 0.0)).contains(p))) || resp.double_clicked() {
                            toggled = Some(row.key.clone());
                        }
                        // As wide as its text needs it, in every language.
                        let text = format!("⧉  {}", t!("hw.copy"));
                        let wide = painter.layout_no_wrap(text.clone(), FontId::proportional(12.0), text_color).size().x + 2.0 * ui.spacing().button_padding.x + 2.0;
                        let button = egui::Rect::from_min_max(egui::pos2(rect.max.x - 4.0 - wide.max(80.0), rect.min.y + 1.0), egui::pos2(rect.max.x - 4.0, rect.max.y - 1.0));
                        let b = ui.put(button, egui::Button::new(RichText::new(text).size(12.0)).wrap_mode(egui::TextWrapMode::Extend));
                        ctx.accesskit_node_builder(b.id, |node| node.set_description(row.text.as_str()));
                        if b.hovered() {
                            hover = Some(Hover { explain: t!(if self.hw_overview { "hw.copy.overview" } else { "hw.copy.details" }, category = row.text) });
                        }
                        if b.clicked() {
                            self.hw_copy = Some(*index);
                        }
                    }
                    RowKind::Name { leaf } => {
                        let mut left = rect.min.x + indent;
                        if !leaf {
                            let folded = self.folded(row);
                            let arrow = egui::Rect::from_center_size(egui::pos2(left + 6.0, y), egui::vec2(14.0, ROW));
                            painter.text(arrow.center(), Align2::CENTER_CENTER, if folded { "▸" } else { "▾" }, FontId::proportional(12.0), ui::muted(ui));
                            if (resp.clicked() && pointer.is_some_and(|p| arrow.expand2(egui::vec2(4.0, 0.0)).contains(p))) || resp.double_clicked() {
                                toggled = Some(row.key.clone());
                            }
                            left = arrow.max.x;
                        }
                        let name = painter.text(egui::pos2(left + 4.0, y), Align2::LEFT_CENTER, &row.text, FontId::proportional(13.5), text_color);
                        if pointer.is_some_and(|p| name.expand(3.0).contains(p)) {
                            over_copyable = Some(row.text.clone());
                        }
                        if resp.hovered() {
                            hover = Some(Hover { explain: t!("window.click_name", name = row.text) });
                        }
                    }
                    RowKind::Info { field, value, level } => {
                        painter.text(egui::pos2(rect.min.x + indent + 18.0, y), Align2::LEFT_CENTER, &row.text, FontId::proportional(13.0), ui::muted(ui));
                        let hidden = value == hardware_data::HIDDEN;
                        let value_left = rect.min.x + (rect.width() * 0.46).max(indent + 160.0);
                        let color = match (hidden, level) {
                            (true, _) => ui::muted(ui),
                            (false, Some(l)) => crate::panels::color(ui, *l),
                            (false, None) => text_color,
                        };
                        let value_rect = painter.text(egui::pos2(value_left, y), Align2::LEFT_CENTER, value, FontId::proportional(13.0), color);
                        if !hidden && pointer.is_some_and(|p| value_rect.expand(4.0).contains(p)) {
                            over_copyable = Some(value.clone());
                        }
                        if resp.hovered() {
                            hover = Some(Hover { explain: hardware_data::explanation(field).unwrap_or_else(|| format!("{}: {value}", row.text)) });
                        }
                    }
                    RowKind::Value { sensor, second, device } if extremes && second.is_none() => {
                        // jetzt | Min | Max | ▸ – the name takes what is left.
                        let (value, color) = shown(ui, settings, sensor, second, device);
                        let cols = Columns::of(rect);
                        let name_area = egui::Rect::from_min_max(rect.min, egui::pos2(cols.now - 78.0, rect.max.y));
                        ui.painter_at(name_area).text(egui::pos2(rect.min.x + indent + 18.0, y), Align2::LEFT_CENTER, &row.text, FontId::proportional(13.0), text_color);
                        let value_rect = painter.text(egui::pos2(cols.now, y), Align2::RIGHT_CENTER, &value, FontId::proportional(13.0), color);
                        let muted = ui::muted(ui);
                        if let (Some(lo), Some(hi), true) = (sensor.min, sensor.max, cols.extremes) {
                            painter.text(egui::pos2(cols.min, y), Align2::RIGHT_CENTER, fmt_value(&sensor.kind, lo), FontId::proportional(12.5), muted);
                            let hot = if sensor.kind == "Temperature" && !NO_TRAFFIC_LIGHT.iter().any(|p| content::glob(p, &sensor.name)) {
                                let (warn, hot) = limits(settings, if device == "gpu" { "gpu" } else { "cpu" });
                                if hi >= warn as f64 { level_color(ui, Some(hi), warn, hot) } else { muted }
                            } else {
                                muted
                            };
                            painter.text(egui::pos2(cols.max, y), Align2::RIGHT_CENTER, fmt_value(&sensor.kind, hi), FontId::proportional(12.5), hot);
                        }
                        let open = self.chart.as_ref().is_some_and(|c| c.key == row.key);
                        painter.text(egui::pos2(cols.arrow, y), Align2::CENTER_CENTER, if open { "▾" } else { "▸" }, FontId::proportional(11.0), muted);
                        if pointer.is_some_and(|p| value_rect.expand(4.0).contains(p)) {
                            over_copyable = Some(value.clone());
                        }
                        let plain = ctx.input(|i| !i.modifiers.ctrl && !i.modifiers.shift);
                        if resp.clicked() && plain && over_copyable.is_none() {
                            chart_clicked = Some(ChartRow { key: row.key.clone(), sensor: sensor.id.clone() });
                        }
                        if resp.hovered() {
                            hover = Some(Hover { explain: format!("{}: {}", sensor.name, self.content.explain(sensor)) });
                        }
                    }
                    RowKind::Value { sensor, second, device } => {
                        let (value, color) = shown(ui, settings, sensor, second, device);
                        let bar_left = rect.max.x - bar_width;
                        let value_right = bar_left - 8.0;
                        painter.text(egui::pos2(rect.min.x + indent + 18.0, y), Align2::LEFT_CENTER, &row.text, FontId::proportional(13.0), text_color);
                        let value_rect = painter.text(egui::pos2(value_right, y), Align2::RIGHT_CENTER, &value, FontId::proportional(13.0), color);
                        let (bar_value, behind) = match second {
                            Some(s) => (Some(s.value), Some(fmt_value(&s.kind, s.value))),
                            None if BAR_TYPES.contains(&sensor.kind.as_str()) => (Some(sensor.value), None),
                            None => (None, None),
                        };
                        if let Some(v) = bar_value {
                            let bar = egui::Rect::from_min_size(egui::pos2(bar_left, y - 4.0), egui::vec2(70.0, 8.0));
                            painter.rect_filled(bar, 3.0, ui.visuals().extreme_bg_color);
                            let filled = egui::Rect::from_min_size(bar.min, egui::vec2(70.0 * (v.clamp(0.0, 100.0) / 100.0) as f32, 8.0));
                            painter.rect_filled(filled, 3.0, if second.is_some() { ui::accent(ui) } else { color.gamma_multiply(0.8) });
                            if let Some(b) = behind {
                                painter.text(egui::pos2(bar.max.x + 8.0, y), Align2::LEFT_CENTER, b, FontId::proportional(12.0), ui::muted(ui));
                            }
                        }
                        if pointer.is_some_and(|p| value_rect.expand(4.0).contains(p)) {
                            over_copyable = Some(value.clone());
                        }
                        if resp.hovered() {
                            let mut text = format!("{}: {}", sensor.name, self.content.explain(sensor));
                            if let Some(s) = second {
                                text += &format!(" {}", t!("window.the_bar", text = self.content.explain(s)));
                                if sensor.kind == "Fan" && sensor.value == 0.0 {
                                    text += &format!(" {}", t!("window.stopped_explained"));
                                }
                            }
                            hover = Some(Hover { explain: text });
                        }
                    }
                }
                let more = match &row.kind {
                    RowKind::Device { count: Some(count), .. } | RowKind::Section { count } => count.to_string(),
                    RowKind::Info { value, .. } => value.clone(),
                    RowKind::Value { sensor, second, device } => {
                        let mut words = vec![shown(ui, settings, sensor, second, device).0];
                        words.extend(second.as_ref().map(|s| fmt_value(&s.kind, s.value)));
                        if let (Some(lo), Some(hi), true, None) = (sensor.min, sensor.max, extremes, second) {
                            words.push(t!("chart.min_max", min = fmt_value(&sensor.kind, lo), max = fmt_value(&sensor.kind, hi)));
                        }
                        words.join(", ")
                    }
                    _ => String::new(),
                };
                if row.kind.folds() {
                    let folded = self.folded(row);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::DisclosureTriangle, ui.is_enabled(), &row.text));
                    describe(ui, resp.id, &more);
                    ui::says_folding(ui, resp.id, !folded);
                    // By keyboard or screen reader there is no arrow to aim at: the row folds.
                    if ui::fold_asked(ui, resp.id) == Some(folded) || pressed(&resp) {
                        toggled = Some(row.key.clone());
                    }
                } else {
                    says(ui, &resp, selected, &row.text, &more);
                }
                if over_copyable.is_some() {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() && toggled.as_ref() != Some(&row.key) {
                    let modifiers = ctx.input(|i| i.modifiers);
                    clicked = Some((row.key.clone(), modifiers));
                    if let (Some(text), false) = (&over_copyable, modifiers.ctrl || modifiers.shift) {
                        copied = Some((text.clone(), t!("window.copied", text = text)));
                    }
                }
                if resp.secondary_clicked() && !selected {
                    self.selected = BTreeSet::from([row.key.clone()]);
                    self.anchor = Some(row.key.clone());
                }
                if resp.drag_started() {
                    self.dragging = true;
                    self.anchor = Some(row.key.clone());
                }
                if let (Some(c), RowKind::Value { sensor, .. }, Some(x)) = (&self.chart, &row.kind, &extras)
                    && c.key == row.key
                {
                    let (area, _) = ui.allocate_exact_size(egui::vec2(width, chart::HEIGHT + 6.0), Sense::hover());
                    let area = egui::Rect::from_min_max(egui::pos2(area.min.x + indent + 18.0, area.min.y + 2.0), egui::pos2(area.max.x - 4.0, area.max.y - 4.0));
                    let small = chart::show(ui, area, &row.text, &sensor.kind, x.history.iter().find(|h| h.id == sensor.id));
                    if let Some(text) = small.footer {
                        hover = Some(Hover { explain: text });
                    }
                    if let Some(opener) = small.open {
                        out.open = Some(chart::ChartOf { id: sensor.id.clone(), kind: sensor.kind.clone(), title: row.text.clone(), opener });
                    }
                }
                let copy_one = self.copy_one(row);
                resp.context_menu(|ui| {
                    let label = if matches!(row.kind, RowKind::Value { .. } | RowKind::Info { .. }) { t!("menu.copy_value") } else { t!("menu.copy_name") };
                    if ui.add_enabled(copy_one.is_some(), egui::Button::new(label)).clicked() {
                        menu_action = Some(("one", copy_one.clone()));
                        ui.close();
                    }
                    if ui.add(egui::Button::new(t!("menu.copy_selected")).shortcut_text(t!("menu.ctrl_c"))).clicked() {
                        menu_action = Some(("selected", None));
                        ui.close();
                    }
                    ui.separator();
                    if ui.add(egui::Button::new(t!("menu.select_all")).shortcut_text(t!("menu.ctrl_a"))).clicked() {
                        menu_action = Some(("all", None));
                        ui.close();
                    }
                });
            }
            // The line at the end: a text and a link to another tab.
            if let Some((text, tab)) = extras.as_ref().and_then(|x| x.hint.clone()) {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add_space(6.0);
                    ui.label(RichText::new(text).size(12.0).color(ui::muted(ui)));
                    if !tab.is_empty() && ui.link(RichText::new(content::label(&tab)).size(12.0)).clicked() {
                        out.goto = Some(tab.clone());
                    }
                });
            }
        });
        if let Some(c) = chart_clicked {
            self.chart = if self.chart.as_ref() == Some(&c) { None } else { Some(c) };
        }

        // Dragging with the button down selects everything between where it started and the row under the mouse.
        if self.dragging {
            if ctx.input(|i| i.pointer.primary_down()) {
                if let (Some(pos), Some(anchor)) = (ctx.input(|i| i.pointer.hover_pos()), self.anchor.clone()) {
                    let under = rects.iter().find(|(_, r)| pos.y >= r.min.y && pos.y < r.max.y).map(|(k, _)| k.clone()).or_else(|| {
                        if rects.first().is_some_and(|(_, r)| pos.y < r.min.y) { rects.first().map(|(k, _)| k.clone()) } else { rects.last().map(|(k, _)| k.clone()) }
                    });
                    if let Some(under) = under {
                        self.select_range(&keys, &anchor, &under);
                    }
                }
            } else {
                self.dragging = false;
            }
        }
        if let Some(key) = toggled {
            if !self.collapsed.remove(&key) {
                self.collapsed.insert(key);
            }
        } else if let Some((key, m)) = clicked {
            if m.ctrl {
                if !self.selected.remove(&key) {
                    self.selected.insert(key.clone());
                }
                self.anchor = Some(key);
            } else if m.shift {
                let anchor = self.anchor.clone().unwrap_or_else(|| key.clone());
                self.select_range(&keys, &anchor, &key);
            } else {
                self.selected = BTreeSet::from([key.clone()]);
                self.anchor = Some(key);
            }
        }
        if let Some((text, message)) = copied {
            self.copy(ctx, text, message);
        }
        match menu_action {
            Some(("one", Some(text))) => self.copy(ctx, text.clone(), t!("window.copied", text = text)),
            Some(("selected", _)) => self.copy_selected(ctx, &visible),
            Some(("all", _)) => self.selected = keys.iter().cloned().collect(),
            _ => {}
        }
        hover
    }

    /// Whether a heading is folded: as it starts (`Row::shut`), or the other way round once clicked.
    fn folded(&self, row: &Row) -> bool {
        self.collapsed.contains(&row.key) != row.shut
    }

    fn select_range(&mut self, keys: &[String], from: &str, to: &str) {
        let (Some(a), Some(b)) = (keys.iter().position(|k| k == from), keys.iter().position(|k| k == to)) else { return };
        let (a, b) = (a.min(b), a.max(b));
        self.selected = keys[a..=b].iter().cloned().collect();
    }

    /// Ctrl+C, Ctrl+A, Escape.
    fn keyboard(&mut self, ctx: &egui::Context, visible: &[&Row], keys: &[String]) {
        let (copy, all, escape) = ctx.input(|i| {
            (
                i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                i.modifiers.command && i.key_pressed(Key::A),
                i.key_pressed(Key::Escape),
            )
        });
        if copy {
            self.copy_selected(ctx, visible);
        }
        if all {
            self.selected = keys.iter().cloned().collect();
        }
        if escape {
            self.selected.clear();
        }
    }

    /// What "Copy value" / "Copy name" copies for one row.
    fn copy_one(&self, row: &Row) -> Option<String> {
        match &row.kind {
            RowKind::Device { .. } | RowKind::Category { .. } | RowKind::Name { .. } => Some(row.text.clone()),
            RowKind::Section { .. } => None,
            RowKind::Info { value, .. } => Some(value.clone()),
            RowKind::Value { sensor, second, .. } => {
                if second.is_some() && sensor.kind == "Fan" && sensor.value == 0.0 { Some(t!("value.stopped")) } else { Some(fmt_value(&sensor.kind, sensor.value)) }
            }
        }
    }

    /// The selected rows as text, indented like the list: "Name: value".
    fn copy_selected(&mut self, ctx: &egui::Context, visible: &[&Row]) {
        let rows: Vec<&&Row> = visible.iter().filter(|r| self.selected.contains(&r.key)).collect();
        if rows.is_empty() {
            self.confirm(t!("window.nothing_selected"), true);
            return;
        }
        let top = rows.iter().map(|r| r.depth).min().unwrap_or(0);
        let text = rows
            .iter()
            .map(|r| {
                let line = match &r.kind {
                    RowKind::Value { second, .. } => {
                        let mut v = self.copy_one(r).unwrap_or_default();
                        if let Some(s) = second {
                            v += &format!(", {}", fmt_value(&s.kind, s.value));
                        }
                        format!("{}: {v}", r.text)
                    }
                    RowKind::Info { value, .. } => format!("{}: {value}", r.text),
                    _ => r.text.clone(),
                };
                format!("{}{line}", "  ".repeat(r.depth - top))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let message = if rows.len() == 1 { t!("window.one_row_copied") } else { t!("window.rows_copied", n = rows.len()) };
        self.copy(ctx, text, message);
    }
}

/// A click by keyboard or screen reader, not with the mouse.
fn pressed(resp: &egui::Response) -> bool {
    resp.clicked() && !resp.clicked_by(egui::PointerButton::Primary)
}

fn describe(ui: &egui::Ui, id: egui::Id, more: &str) {
    if !more.is_empty() {
        ui.ctx().accesskit_node_builder(id, |node| node.set_description(more));
    }
}

/// Tells a screen reader what a row painted by hand says: one of several to choose from, its name, and what else
/// stands in it.
pub fn says(ui: &egui::Ui, resp: &egui::Response, selected: bool, name: &str, more: &str) {
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListBoxOption, ui.is_enabled(), selected, name));
    ui.ctx().accesskit_node_builder(resp.id, |node| node.set_selected(selected));
    describe(ui, resp.id, more);
}

/// The same for a line that is only read.
pub fn says_line(ui: &egui::Ui, resp: &egui::Response, text: &str) {
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
}

/// Where the columns of a value row end (right edges; the arrow's middle).
struct Columns {
    now: f32,
    min: f32,
    max: f32,
    arrow: f32,
    /// Minimum and maximum shown: not in a narrow window (below `NARROW`), where they left the names no room – they
    /// stay in the chart a click opens.
    extremes: bool,
}

/// Below this width a list tab shows no minimum and maximum columns.
const NARROW: f32 = 440.0;

impl Columns {
    fn of(rect: egui::Rect) -> Columns {
        let arrow = rect.max.x - 12.0;
        let max = arrow - 14.0;
        let min = max - 72.0;
        if rect.width() < NARROW {
            return Columns { now: max, min, max, arrow, extremes: false };
        }
        Columns { now: min - 80.0, min, max, arrow, extremes: true }
    }
}

/// A moment as "14:30" – with the date when it was not today.
fn moment(seconds: u64) -> String {
    let at = UNIX_EPOCH + Duration::from_secs(seconds);
    let (y, m, d, _) = crate::energy::local(at);
    let (ty, tm, td, _) = crate::energy::local(SystemTime::now());
    let time = crate::energy::clock(at);
    if (y, m, d) == (ty, tm, td) { time } else { format!("{} {time}", crate::energy::day_month(d as u32, m as u32)) }
}

/// "Min / Max since 08:02 (program start)", "… since 14:30" after a reset – or, when some of the values were reset
/// later than others (a reset in one tab, the overview shows them all), "… since 08:02, some only since 14:30".
/// `sinces`: each value's `Sensor::since` (`None` = since the start).
pub fn since_text(sinces: &[Option<u64>], started: u64) -> String {
    let all: Vec<u64> = sinces.iter().map(|s| s.unwrap_or(started)).collect();
    let oldest = all.iter().copied().min().unwrap_or(started);
    let newest = all.iter().copied().max().unwrap_or(started);
    if newest > oldest {
        t!("minmax.since_partly", time = moment(oldest), later = moment(newest))
    } else if oldest <= started {
        t!("minmax.since_start", time = moment(started))
    } else {
        t!("minmax.since", time = moment(oldest))
    }
}

/// Since when the minimum and maximum of these values count, and "Reset" – which sends `reset`. Nothing with a
/// monitor of the previous version (it sends no minimum and maximum, `started` is 0).
pub fn extremes_bar(ui: &mut egui::Ui, sensors: &[&Sensor], started: u64, reset: ToMonitor, help: String, out: &mut ViewOut) {
    if started == 0 {
        return;
    }
    let sinces: Vec<Option<u64>> = sensors.iter().filter(|s| s.min.is_some()).map(|s| s.since).collect();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let l = ui.label(RichText::new(since_text(&sinces, started)).size(12.0).color(ui::muted(ui)));
        if l.hovered() {
            out.footer = Some(t!("minmax.help"));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let b = ui.button(t!("minmax.reset"));
            if b.hovered() {
                out.footer = Some(help);
            }
            if b.clicked() {
                out.send.push(reset);
            }
        });
    });
    ui.add_space(2.0);
}

/// Above a list tab: `extremes_bar` for its values; "Reset" resets those.
fn list_extremes_bar(ui: &mut egui::Ui, rows: &[Row], state: &State, out: &mut ViewOut) {
    let sensors: Vec<&Sensor> = rows
        .iter()
        .flat_map(|r| match &r.kind {
            RowKind::Value { sensor, second, .. } => vec![Some(sensor.as_ref()), second.as_deref()],
            _ => vec![],
        })
        .flatten()
        .collect();
    let mut ids: Vec<String> = sensors.iter().map(|s| s.id.clone()).collect();
    ids.sort();
    ids.dedup();
    extremes_bar(ui, &sensors, state.started, ToMonitor::Reset { ids }, t!("minmax.reset.help"), out);
}

/// The names given in the tab "Fans" stand before LHM's: "CPU cooler (Fan #2)".
fn with_fan_names(mut rows: Vec<Row>, fans: &[link::Fan]) -> Vec<Row> {
    for row in &mut rows {
        if let RowKind::Value { sensor, .. } = &row.kind
            && let Some(f) = fans.iter().find(|f| f.kind == "case" && !f.label.trim().is_empty() && (f.fan_ids.contains(&sensor.id) || f.control_ids.contains(&sensor.id)))
        {
            row.text = format!("{} ({})", f.label.trim(), row.text);
        }
    }
    rows
}

/// Draws a view without a window and hands out what a screen reader gets – for the tests of the views.
#[cfg(test)]
pub(crate) mod testing {
    use eframe::egui::{self, Event, Role, accesskit::Node};

    pub struct Screen {
        pub ctx: egui::Context,
        /// The window's size in points.
        pub size: egui::Vec2,
        out: egui::FullOutput,
    }

    impl Screen {
        pub fn new() -> Screen {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            kit::ui::theme(&ctx, "dark", 1.0);
            Screen { ctx, size: egui::vec2(560.0, 640.0), out: Default::default() }
        }

        pub fn draw(&mut self, events: Vec<Event>, ui: impl FnMut(&mut egui::Ui)) {
            let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size));
            self.out = self.ctx.run_ui(egui::RawInput { screen_rect, events, ..Default::default() }, ui);
            self.out.textures_delta.clear();
        }

        fn nodes(&self) -> impl Iterator<Item = &(egui::accesskit::NodeId, Node)> {
            self.out.platform_output.accesskit_update.iter().flat_map(|u| &u.nodes)
        }

        /// Every widget with this role: its name and its description.
        pub fn all(&self, role: Role) -> Vec<(String, String)> {
            let text = |t: Option<&str>| t.unwrap_or_default().to_string();
            self.nodes().filter(|(_, n)| n.role() == role).map(|(_, n)| (text(n.label().or(n.value())), text(n.description()))).collect()
        }

        pub fn named(&self, name: &str) -> &Node {
            &self.nodes().find(|(_, n)| n.label() == Some(name)).unwrap_or_else(|| panic!("no {name:?}")).1
        }

        /// What a screen reader asks of the widget with this name.
        pub fn ask(&self, name: &str, action: egui::accesskit::Action) -> Vec<Event> {
            let target_node = self.nodes().find(|(_, n)| n.label() == Some(name)).unwrap_or_else(|| panic!("no {name:?}")).0;
            vec![Event::AccessKitActionRequest(egui::accesskit::ActionRequest { action, target_tree: egui::accesskit::TreeId::ROOT, target_node, data: None })]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_left_of_the_main_screen() {
        assert_eq!(parse_place("800x600+120+40"), Some([800, 600, 120, 40]));
        assert_eq!(parse_place("800x600+-1200+40"), Some([800, 600, -1200, 40]));
        assert_eq!(parse_place("800x600+-1200+-40"), Some([800, 600, -1200, -40]));
        assert_eq!(parse_place("800x600+120-40"), Some([800, 600, 120, -40]));
        for broken in ["", "800x600", "800x600+", "800x600+-", "800x600+5", "ax6+1+1", "800x600+ü+1"] {
            assert_eq!(parse_place(broken), None, "{broken}");
        }
    }

    #[test]
    fn since_when() {
        kit::texts!();
        kit::i18n::set_language("en");
        let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() - 3600;
        let at = |s: u64| moment(s);
        assert_eq!(since_text(&[None, None], started), format!("Min / max since {} (program start)", at(started)));
        // A reset of all of them.
        assert_eq!(since_text(&[Some(started + 600), Some(started + 600)], started), format!("Min / max since {}", at(started + 600)));
        // Some reset later (a reset in another tab) – said so.
        assert_eq!(since_text(&[None, Some(started + 600)], started), format!("Min / max since {}, some only since {}", at(started), at(started + 600)));
    }

    /// A click of the mouse, and the frames after it.
    fn click(w: &mut Window, pos: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        w.draw(vec![egui::Event::PointerMoved(pos)]);
        w.draw(vec![button(true), button(false)]);
        w.draw(vec![]);
        w.draw(vec![]);
    }

    /// The middle of the widget with this name.
    fn middle(w: &Window, name: &str) -> egui::Pos2 {
        let r = w.screen.named(name).bounds().unwrap();
        egui::pos2((r.x0 + r.x1) as f32 / 2.0, (r.y0 + r.y1) as f32 / 2.0)
    }

    /// The window with a pipe of its own to a pretend monitor, drawn off screen: the RAM tab with one value and its
    /// last hour.
    struct Window {
        app: App,
        screen: testing::Screen,
        _server: ipc::Server,
    }

    const LOAD: &str = "/ram/load/0";

    impl Window {
        fn new(name: &str) -> Window {
            kit::texts!();
            kit::i18n::set_language("en");
            let pipe = format!("hm_chart_test_{}_{name}", std::process::id());
            let server = ipc::Server::bind(&pipe).unwrap();
            let conn = ipc::connect(&pipe).unwrap();
            let monitor = server.accept().unwrap();
            std::thread::spawn(move || while monitor.read_line().is_some() {});
            let content = Content::parse(include_str!("../detail_window.json")).unwrap();
            let shared = Arc::new(Mutex::new(Shared::default()));
            let mut app = App::new(conn, shared, content, None);
            app.first_frame = false;
            app.select_title("tab.ram");
            let reading = crate::sensors::Reading::parse(&serde_json::json!({"hardware": [
                {"id": "/ram", "type": "Memory", "name": "Total Memory", "parent": null, "sensors": [
                    {"id": LOAD, "type": "Load", "name": "Memory", "value": 36.0}]}]}));
            let end = 1_800_000_000;
            let history = vec![Series { id: LOAD.into(), step: 2, end, values: (0..1800).map(|i| Some((i % 50) as f32)).collect() }];
            let answers = content::want(&app.content.tabs[app.tab]);
            lock(&app.shared).state = Some(State { hardware: Some(reading.hardware), answers, history, started: end - 4000, ..Default::default() });
            let mut window = Window { app, screen: testing::Screen::new(), _server: server };
            // (The box above the values would read the hardware data through the bridge.)
            window.app.hw = Some(HardwareData { data: vec![], computer: String::new(), speed: None });
            window.draw(vec![]);
            window.draw(vec![]);
            window
        }

        fn draw(&mut self, events: Vec<egui::Event>) {
            let Window { app, screen, .. } = self;
            let mut frame = eframe::Frame::_new_kittest();
            screen.draw(events, |ui| eframe::App::ui(app, ui, &mut frame));
        }

        /// A click by screen reader on the widget with this name, and the frames after it.
        fn press(&mut self, name: &str) {
            let events = self.screen.ask(name, egui::accesskit::Action::Click);
            self.draw(events);
            self.draw(vec![]);
            self.draw(vec![]);
        }

        fn key(&mut self, key: Key) {
            let event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
            self.draw(vec![event(true), event(false)]);
            self.draw(vec![]);
        }

        /// The times the large chart shows, as it tells a screen reader ("…, 14:00:00–15:00:00").
        fn shown_times(&self) -> String {
            let description = self.screen.named("Chart: In use").description().unwrap().to_string();
            description.rsplit(", ").next().unwrap().to_string()
        }

        fn has(&self, role: egui::Role, name: &str) -> bool {
            self.screen.all(role).iter().any(|w| w.0 == name)
        }

        /// The row clicked (its small chart opens), then a click into that.
        fn open(&mut self) {
            self.press("In use");
            self.press("Show In use large");
            assert!(self.app.big.is_some());
        }
    }

    #[test]
    fn a_small_chart_opens_large_and_esc_closes_only_that() {
        let mut w = Window::new("esc");
        w.open();
        assert_eq!(w.app.selected.len(), 1, "the row is selected");
        assert!(w.has(egui::Role::Button, "Close the large chart"));
        assert_eq!(w.app.history_asked, vec![LOAD.to_string()]);
        assert!(w.screen.all(egui::Role::Label).iter().any(|l| l.0.starts_with("Min 0 % · Max 49 % · Average")));
        w.key(Key::Escape);
        assert!(w.app.big.is_none());
        assert_eq!(w.app.selected.len(), 1, "Esc did not clear the selection");
        assert!(w.app.chart.is_some(), "the small chart is still there");
        assert_eq!(w.app.history_asked, vec![LOAD.to_string()]);
    }

    #[test]
    fn the_close_button_and_another_tab_close_the_large_chart() {
        let mut w = Window::new("x");
        w.open();
        w.press("Close the large chart");
        assert!(w.app.big.is_none());
        w.press("Show In use large");
        assert!(w.app.big.is_some());
        w.app.select_title("tab.overview");
        w.draw(vec![]);
        assert!(w.app.big.is_none());
    }

    #[test]
    fn wheel_keys_and_a_double_click_zoom_the_large_chart() {
        let mut w = Window::new("zoom");
        w.open();
        let all = w.shown_times();
        // The wheel over the middle of the chart, away from "now".
        let at = egui::pos2(250.0, 400.0);
        w.draw(vec![egui::Event::PointerMoved(at)]);
        w.draw(vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, source: egui::MouseWheelSource::Unknown, delta: egui::vec2(0.0, 200.0), phase: egui::TouchPhase::Move, modifiers: Default::default() }]);
        for _ in 0..40 {
            w.draw(vec![]);
        }
        let closer = w.shown_times();
        assert_ne!(closer, all);
        // A pinch.
        w.draw(vec![egui::Event::Zoom(2.0)]);
        w.draw(vec![]);
        assert_ne!(w.shown_times(), closer);
        w.key(Key::Home);
        assert_eq!(w.shown_times(), all);
        w.key(Key::Plus);
        let near_now = w.shown_times();
        assert_ne!(near_now, all);
        assert_eq!(near_now.split('–').nth(1), all.split('–').nth(1), "the keys stay at now");
        w.key(Key::ArrowLeft);
        assert_ne!(w.shown_times(), near_now);
        w.key(Key::ArrowRight);
        assert_eq!(w.shown_times(), near_now);
        w.key(Key::Minus);
        assert_eq!(w.shown_times(), all);
        w.key(Key::Plus);
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        w.draw(vec![button(true), button(false)]);
        w.draw(vec![button(true), button(false)]);
        w.draw(vec![]);
        assert_eq!(w.shown_times(), all, "a double click shows all");
        assert!(w.app.big.is_some());
    }

    #[test]
    fn a_value_that_vanishes_and_the_smallest_window() {
        let mut w = Window::new("gone");
        w.open();
        for size in [egui::vec2(320.0, 240.0), egui::vec2(120.0, 60.0), egui::vec2(1.0, 1.0), egui::vec2(560.0, 640.0)] {
            w.screen.size = size;
            w.draw(vec![egui::Event::PointerMoved(egui::pos2(size.x / 2.0, size.y / 2.0))]);
            w.draw(vec![egui::Event::Zoom(3.0)]);
            w.draw(vec![]);
        }
        kit::ui::theme(&w.screen.ctx, "light", 3.0);
        w.draw(vec![]);
        kit::ui::theme(&w.screen.ctx, "dark", 1.0);
        // The device gone for a moment: the row is not there, the value is still asked for.
        lock(&w.app.shared).state.as_mut().unwrap().hardware = Some(vec![]);
        w.draw(vec![]);
        w.draw(vec![]);
        assert!(w.app.big.is_some());
        assert_eq!(w.app.history_asked, vec![LOAD.to_string()]);
        lock(&w.app.shared).state.as_mut().unwrap().history.clear();
        w.draw(vec![]);
        w.draw(vec![]);
        assert!(w.app.big.is_some() && w.has(egui::Role::Label, "No values for this in the last hour."));
        w.press("Close the large chart");
        assert!(w.app.big.is_none());
    }

    #[test]
    fn a_click_into_the_small_chart_and_dragging_the_large_one() {
        let mut w = Window::new("mouse");
        w.press("In use");
        let at = middle(&w, "Show In use large");
        click(&mut w, at);
        assert!(w.app.big.is_some() && w.app.footer.0.len() > 1);
        let x = middle(&w, "Close the large chart");
        w.key(Key::Plus);
        w.key(Key::Plus);
        let near_now = w.shown_times();
        // Dragging to the right goes into the past.
        let from = egui::pos2(200.0, 400.0);
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        w.draw(vec![egui::Event::PointerMoved(from)]);
        w.draw(vec![button(from, true)]);
        w.draw(vec![egui::Event::PointerMoved(from + egui::vec2(100.0, 0.0))]);
        w.draw(vec![button(from + egui::vec2(100.0, 0.0), false)]);
        w.draw(vec![]);
        let dragged = w.shown_times();
        assert_ne!(dragged, near_now);
        // New data while in the past: the stretch stays put.
        for series in &mut lock(&w.app.shared).state.as_mut().unwrap().history {
            series.end += 60;
        }
        w.draw(vec![]);
        w.draw(vec![]);
        assert_eq!(w.shown_times(), dragged);
        click(&mut w, x);
        assert!(w.app.big.is_none());
    }

    #[test]
    fn the_overview_and_the_drives_open_the_large_chart_too() {
        let mut w = Window::new("drives");
        let temp = "/nvme/0/temperature/0";
        let reading = crate::sensors::Reading::parse(&serde_json::json!({"hardware": [
            {"id": "/nvme/0", "type": "Storage", "name": "Example SSD", "parent": null, "sensors": [
                {"id": temp, "type": "Temperature", "name": "Composite Temperature", "value": 41.0}]}]}));
        for (tab, clicks) in [("tab.overview", vec!["Show Drives · warmest large"]), ("tab.drives", vec!["Temperature: 41 °C", "Show Example SSD  ·  Temperature large"])] {
            w.app.select_title(tab);
            {
                let answers = content::want(&w.app.content.tabs[w.app.tab]);
                let mut shared = lock(&w.app.shared);
                let state = shared.state.as_mut().unwrap();
                state.answers = answers;
                state.hardware = Some(reading.hardware.clone());
                state.drives = Some(serde_json::json!({"drives": [{"number": 0, "model": "Example SSD", "nvme": true, "ssd": true, "status": "Good", "temp": 41.0, "hours": 10, "attributes": []}]}));
                state.history = vec![Series { id: temp.into(), step: 2, end: 1_800_000_000, values: vec![Some(41.0); 1800] }];
            }
            w.draw(vec![]);
            w.draw(vec![]);
            for name in clicks {
                w.press(name);
            }
            assert!(w.app.big.is_some(), "{tab}");
            assert_eq!(w.app.history_asked, vec![temp.to_string()], "{tab}");
            w.key(Key::Escape);
            assert!(w.app.big.is_none(), "{tab}");
            assert_eq!(w.app.history_asked, vec![temp.to_string()], "{tab}: the small chart stays");
        }
        // Another click on the value closes its chart again.
        w.press("Temperature: 41 °C");
        assert!(!w.has(egui::Role::Button, "Show Example SSD  ·  Temperature large"));
    }
}
