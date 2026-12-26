//! Hardware Monitor – CPU and GPU temperature in the taskbar, and a detail window with almost every value of the
//! hardware, the power consumption, fan curves and the drives' health.
//!
//! One exe, two roles (Toolbox\DESIGN.md 5): the monitor – a kit program with its page in the Toolbox, its worker
//! reads the sensors (`monitor.rs`) – and, started with `--window`, its detail window (`window.rs`), a process of its
//! own that asks the monitor over a pipe (`link.rs`) and ends when it is closed.
//!
//! The sensors come from LibreHardwareMonitor, which needs admin rights. Only the bridge `LhmBridge.exe`
//! (`bridge\LhmBridge.cs`, `bridge.rs`) has them: "Set up" puts it into a folder only admins can write to and
//! registers a task that starts it without a prompt. Everything else runs as the user.
//!
//! The settings, fan curves and the window's place are in `data\settings.json` (the kit's file); the power logs in
//! `data\power_per_hour_estimated.json` and `data\power_per_hour_smart_plug.json` (`data_files.rs`).
#![windows_subsystem = "windows"]

mod bridge;
mod chart;
mod content;
mod data_files;
mod device_names;
mod display_view;
mod displays;
mod drive_log;
mod drive_view;
mod energy;
mod fan_view;
mod fans;
mod forecast;
mod fps;
mod hardware_data;
mod history;
mod link;
mod monitor;
mod nvml;
mod overview_view;
mod panels;
mod plug;
mod power_view;
mod probe;
mod ryzen;
mod sensors;
mod window;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kit::app::{self, Program, Runtime};
use kit::page::Builder;
use kit::proto::{Health, Live, MenuEntry, Status, Tray};
use kit::setup::{self, Done};
use kit::{i18n, process, t};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The Python version kept fan curves and the window's place in this file; taken over once.
const OLD_FILE: &str = "hardware_monitor.json";

const ICON_RATES: [f64; 4] = [1.0, 2.0, 5.0, 10.0];
const POPUP_RATES: [f64; 4] = [0.5, 1.0, 2.0, 5.0];
/// Sensor names of LibreHardwareMonitor – they stay English.
const CPU_SENSORS: [&str; 6] = ["Core (Tctl/Tdie)", "CPU Package", "Core Max", "Core Average", "CCD1 (Tdie)", "CCD2 (Tdie)"];
const GPU_SENSORS: [&str; 3] = ["GPU Core", "GPU Hot Spot", "GPU Memory Junction"];

/// The settings. A new one = one field here + one line in `page`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub icon_interval: f64,
    pub popup_interval: f64,
    /// "auto", "on", "off".
    pub efficiency_mode: String,
    /// The temperatures from left to right as their icons stand in the taskbar – not set on the page any more, but
    /// read when the user drags the icons (`arranged`, 2026-12-09). The status line and the detail window follow it.
    pub icon_order: Vec<String>,
    /// "auto" or a sensor name.
    pub cpu_sensor: String,
    pub gpu_sensor: String,
    pub cpu_warn_temp: u32,
    pub cpu_hot_temp: u32,
    pub gpu_warn_temp: u32,
    pub gpu_hot_temp: u32,
    pub privacy_mode: bool,
    pub energy_logging: bool,
    /// As typed ("0,35" works too).
    pub energy_price: String,
    pub energy_currency: String,
    pub energy_other_watts: u32,
    pub energy_psu_efficiency: u32,
    /// The Power tab's chart: "bars" or "line" (separate lines for the total, CPU + GPU and the rest).
    pub power_chart: String,
    /// The two temperatures as numbers next to the Toolbox's icon (DESIGN.md 6) – off by default.
    pub taskbar_temps: bool,
    /// Which of them: "both", "cpu" or "gpu".
    pub taskbar_which: String,
    /// Read a smart plug's measured power.
    pub plug: bool,
    /// The FPS of the game as a tile in the overview (an ETW session in the bridge while the overview is shown).
    pub fps: bool,
    /// "" = found by itself on the home network.
    pub plug_address: String,
    /// "" = the name from its serial number.
    pub plug_name: String,
    /// Each fan's settings (`fans.rs`): set in the detail window's tab "Fans".
    pub fan_control: Map<String, Value>,
    /// Names given to the motherboard's fan headers there (control id → name) – LHM only knows "Fan #2".
    pub fan_names: BTreeMap<String, String>,
    /// Names given to devices in the detail window's tab "Hardware data", by the device's key (`device_names.rs`).
    pub device_names: device_names::DeviceNames,
    /// The headers marked as CPU fans there – listed under "CPU".
    pub cpu_fans: Vec<String>,
    /// The headers marked as pumps there: never below `fans::PUMP_MIN`, not checked, an alarm when they stop.
    pub pumps: Vec<String>,
    /// A pump that stops opens a message in front of everything else – off by default; the status line says it anyway.
    pub pump_alarm: bool,
    /// The detail window's size and place: "WxH+X+Y" in pixels, or "".
    pub window: String,
}

impl Settings {
    /// Within what the page's sliders allow: a value typed into the file by hand must not stop the monitor.
    pub fn checked(mut self) -> Settings {
        self.icon_interval = self.icon_interval.clamp(0.5, 60.0);
        self.popup_interval = self.popup_interval.clamp(0.5, 60.0);
        self.energy_psu_efficiency = self.energy_psu_efficiency.clamp(50, 100);
        self.cpu_hot_temp = self.cpu_hot_temp.clamp(41, 110);
        self.cpu_warn_temp = self.cpu_warn_temp.clamp(40, self.cpu_hot_temp - 1);
        self.gpu_hot_temp = self.gpu_hot_temp.clamp(41, 110);
        self.gpu_warn_temp = self.gpu_warn_temp.clamp(40, self.gpu_hot_temp - 1);
        self
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            icon_interval: 2.0,
            popup_interval: 1.0,
            efficiency_mode: "auto".into(),
            icon_order: vec!["cpu".into(), "gpu".into()],
            cpu_sensor: "auto".into(),
            gpu_sensor: "auto".into(),
            cpu_warn_temp: 75,
            cpu_hot_temp: 90,
            gpu_warn_temp: 70,
            gpu_hot_temp: 83,
            privacy_mode: false,
            energy_logging: false,
            energy_price: "0.35".into(),
            energy_currency: "€".into(),
            energy_other_watts: 40,
            energy_psu_efficiency: 87,
            power_chart: "bars".into(),
            taskbar_temps: false,
            taskbar_which: "both".into(),
            plug: false,
            fps: false,
            plug_address: String::new(),
            plug_name: String::new(),
            fan_control: Map::new(),
            fan_names: BTreeMap::new(),
            device_names: Default::default(),
            cpu_fans: vec![],
            pumps: vec![],
            pump_alarm: false,
            window: String::new(),
        }
    }
}

/// "0.35", "0,35", " 0.35 " → 0.35; a price from 0 to below 100, else `None`.
fn parse_price(text: &str) -> Option<f64> {
    text.trim().replace(',', ".").parse::<f64>().ok().filter(|p| (0.0..100.0).contains(p))
}

fn read_json(file: &Path) -> Map<String, Value> {
    std::fs::read_to_string(file).ok().and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()).unwrap_or_default()
}

/// The Python version's `data\hardware_monitor.json`: its fan curves and the window's place come into the settings. The file
/// goes once the settings with them are saved – at the next start.
fn take_over_old_file(rt: &Runtime<Monitor>) {
    let old = app::data_dir().join(OLD_FILE);
    if !old.exists() {
        return;
    }
    if read_json(&app::data_dir().join("settings.json")).contains_key("fan_control") {
        match std::fs::remove_file(&old) {
            Ok(()) => app::log(&format!("{OLD_FILE} was taken over earlier and is deleted now")),
            Err(e) => app::log(&format!("{OLD_FILE} could not be deleted: {e}")),
        }
        return;
    }
    let map = read_json(&old);
    let fans = map.get("fan_control").and_then(Value::as_object).cloned().unwrap_or_default();
    let window = map.get("window").and_then(Value::as_str).unwrap_or_default().to_string();
    rt.update(|s| {
        if s.fan_control.is_empty() {
            s.fan_control = fans;
        }
        if s.window.is_empty() {
            s.window = window;
        }
    });
    app::log(&format!("fan curves and the window's place taken over from {OLD_FILE}"));
}

// ---------- the program ----------

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Starting,
    NotSetUp,
    Running,
    Failed,
}

/// What the worker last found out – for the status line, the tray and the page.
#[derive(Debug, Clone, PartialEq)]
struct Report {
    phase: Phase,
    message: String,
    /// "CPU 45 °C · GPU 38 °C"; one from its red limit on says so: "CPU 97 °C (too hot)".
    temps: String,
    /// One of them is at its red limit. The Toolbox makes an alarm of it when it lasts.
    too_hot: bool,
    power_summary: Option<String>,
    /// The numbers for the taskbar (empty when switched off), always in the order of `monitor::LIVE`.
    live: Vec<Live>,
    /// With a smart plug: what it says.
    plug: Option<monitor::PlugView>,
}

impl Report {
    fn starting() -> Report {
        Report { phase: Phase::Starting, message: t!("message.starting"), temps: String::new(), too_hot: false, power_summary: None, live: vec![], plug: None }
    }

    fn health(&self) -> Health {
        match self.phase {
            Phase::Running if self.too_hot => Health::Bad,
            Phase::Running => Health::Ok,
            Phase::Failed => Health::Bad,
            _ => Health::Warn,
        }
    }

    fn line(&self) -> String {
        if self.phase == Phase::Running && !self.temps.is_empty() { self.temps.clone() } else { self.message.clone() }
    }
}

/// What the page asks the worker to do with the bridge: set up, uninstall, test, look again.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Order {
    SetUp,
    Remove,
    Test,
    Check,
}

/// What the page shows about the setup.
#[derive(Debug, Clone, PartialEq, Default)]
struct BridgeView {
    /// Each step's name and how far it is; `None` = not checked yet.
    steps: Option<Vec<(String, Done)>>,
    /// Something of it is in Windows (task or protected folder).
    present: bool,
    /// An order runs right now.
    busy: Option<Order>,
    /// The last result: a line and its colour.
    result: Option<(String, Health)>,
}

impl BridgeView {
    fn ready(&self) -> bool {
        self.steps.as_ref().is_some_and(|s| s.iter().all(|(_, d)| *d == Done::Yes))
    }
}

struct Monitor {
    settings: Settings,
    report: Report,
    orders: Vec<Order>,
    /// The workers are at work.
    running: bool,
    bridge: BridgeView,
    /// Each controllable fan and what the control does with it.
    fan_info: Vec<(String, fans::State)>,
    /// Fans the window asked to boost ("Boost") – the monitor takes them at its next round.
    fan_boosts: Vec<String>,
    /// Headers the window asked to check ("Check", "Check all") – likewise.
    fan_checks: Vec<String>,
    /// The names of pumps that stopped (0 rpm after turning) – for the status, the tray and the page.
    pumps_stopped: Vec<String>,
    /// Where the logs lie (`data_files.rs`).
    files: data_files::Files,
    /// "Delete all saved data" while the monitor runs – it holds the logs and deletes them.
    energy_delete_asked: bool,
    /// The detail window's connection, while one is open (`link.rs`).
    window: Option<Arc<kit::ipc::Conn>>,
    /// What it shows – and so what the monitor reads for it.
    window_want: link::Want,
    /// A window was just started – a second click does not start another.
    window_started: Option<Instant>,
    /// The values whose last hour the window shows.
    history_wanted: Vec<String>,
    /// "Reset" in the window: the values whose minimum and maximum start again (empty = all) – the monitor takes them at
    /// its next round.
    resets: Vec<Vec<String>>,
}

impl Monitor {
    fn new() -> Monitor {
        Monitor {
            settings: Settings::default(),
            report: Report::starting(),
            orders: vec![],
            running: false,
            bridge: BridgeView::default(),
            fan_info: vec![],
            fan_boosts: vec![],
            fan_checks: vec![],
            pumps_stopped: vec![],
            files: data_files::Files::new(&app::data_dir()),
            energy_delete_asked: false,
            window: None,
            window_want: link::Want::default(),
            window_started: None,
            history_wanted: vec![],
            resets: vec![],
        }
    }

    /// Brings the detail window forward – or starts it: the same exe in its window role (`link::ARGUMENT`).
    fn open_window(&mut self, tab: Option<&str>) {
        if let Some(c) = &self.window {
            let _ = c.send(&link::ToWindow::Front { tab: tab.map(str::to_string) });
            return;
        }
        if self.window_started.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let mut args = vec![link::ARGUMENT];
        args.extend(tab);
        match process::spawn(&exe, &args) {
            Ok(_) => self.window_started = Some(Instant::now()),
            Err(e) => app::log(&format!("the detail window could not be started: {e}")),
        }
    }

    /// "Set up": PawnIO, LibreHardwareMonitor and the bridge in the protected folder, the task.
    fn setup_tab(&self, p: &mut Builder) {
        let b = &self.bridge;
        p.text(t!("page.setup.text", folder = setup::protected_dir(bridge::ID).display(), task = setup::task_name(bridge::ID)));
        for (name, done) in b.steps.iter().flatten() {
            match done {
                Done::Yes => p.status(t!("page.setup.there", what = name), Health::Ok),
                Done::No => p.status(t!("page.setup.missing", what = name), Health::Warn),
                Done::Outdated => p.status(t!("page.bridge.outdated", what = name), Health::Warn),
            }
        }
        if let Some(order) = b.busy {
            p.status(
                match order {
                    Order::SetUp => t!("page.bridge.setting_up"),
                    Order::Remove => t!("page.bridge.removing"),
                    Order::Test => t!("page.bridge.testing"),
                    Order::Check => t!("page.setup.checking"),
                },
                Health::Warn,
            );
        } else if let Some((line, health)) = &b.result {
            p.status(line.clone(), *health);
        }
        if b.busy.is_none() {
            let ready = b.ready();
            p.buttons(|x| {
                if ready {
                    x.button(t!("page.bridge.test"), "bridge_test");
                } else {
                    x.primary(t!("page.setup.button"), "bridge_set_up");
                }
                x.button(t!("page.setup.again"), "bridge_check");
                if b.present {
                    x.danger(t!("page.bridge.remove"), "bridge_remove", t!("page.bridge.remove_question"));
                }
            });
            if b.present {
                p.text(t!("page.bridge.pawnio"));
            }
        }
    }

    fn display_tab(&self, p: &mut Builder, s: &Settings) {
        p.section(t!("page.taskbar"), |p| {
            p.text(t!("page.taskbar.text"));
            p.switch(t!("page.taskbar.switch"), "taskbar_temps");
            p.choice(t!("page.taskbar.which"), "taskbar_which", &[("both".to_string(), t!("page.taskbar.both")), ("cpu".to_string(), "CPU".to_string()), ("gpu".to_string(), "GPU".to_string())]);
            p.text(t!("page.taskbar.hidden"));
            p.buttons(|b| {
                b.link(t!("page.taskbar.open"), "open_taskbar_settings");
            });
        });
        p.section(t!("page.temperatures"), |p| {
            let sensors = |known: &[&str], current: &str| {
                let mut v = vec![("auto".to_string(), t!("page.automatic"))];
                v.extend(known.iter().map(|n| (n.to_string(), n.to_string())));
                // A name typed into the file stays choosable.
                if current != "auto" && !known.contains(&current) {
                    v.push((current.to_string(), current.to_string()));
                }
                v
            };
            p.choice(t!("page.sensor_cpu"), "cpu_sensor", &sensors(&CPU_SENSORS, &s.cpu_sensor));
            p.choice(t!("page.sensor_gpu"), "gpu_sensor", &sensors(&GPU_SENSORS, &s.gpu_sensor));
            p.text(t!("page.sensor.text"));
            p.text(t!("page.colors.text"));
            // Yellow always below red: each slider ends where the other one starts.
            p.slider(t!("page.cpu_yellow"), "cpu_warn_temp", 40.0, (s.cpu_hot_temp.clamp(41, 101) - 1) as f64, 1.0, "°C");
            p.slider(t!("page.cpu_red"), "cpu_hot_temp", (s.cpu_warn_temp.max(40) + 1) as f64, 110.0, 1.0, "°C");
            p.slider(t!("page.gpu_yellow"), "gpu_warn_temp", 40.0, (s.gpu_hot_temp.clamp(41, 101) - 1) as f64, 1.0, "°C");
            p.slider(t!("page.gpu_red"), "gpu_hot_temp", (s.gpu_warn_temp.max(40) + 1) as f64, 110.0, 1.0, "°C");
        });
        p.section(t!("page.refresh"), |p| {
            p.text(t!("page.refresh.text"));
            let rates = |r: &[f64]| r.iter().map(|v| (*v, format!("{} s", v.to_string().replace('.', if i18n::language() == "de" { "," } else { "." })))).collect::<Vec<_>>();
            p.choice(t!("page.refresh.icons"), "icon_interval", &rates(&ICON_RATES));
            p.choice(t!("page.refresh.window"), "popup_interval", &rates(&POPUP_RATES));
            p.choice(t!("page.efficiency"), "efficiency_mode", &[("auto", t!("page.automatic")), ("on", t!("page.efficiency.on")), ("off", t!("page.efficiency.off"))]);
            p.text(t!("page.efficiency.info"));
        });
        p.section(t!("page.privacy"), |p| {
            p.text(t!("page.privacy.text"));
            p.switch(t!("page.privacy.switch"), "privacy_mode");
        });
        p.section(t!("page.fps"), |p| {
            p.text(t!("page.fps.text"));
            p.switch(t!("page.fps.switch"), "fps");
        });
    }

    fn power_tab(&self, p: &mut Builder, s: &Settings) {
        let r = &self.report;
        p.section(t!("page.power"), |p| {
            p.text(t!("page.power.text"));
            p.switch(t!("page.power.switch"), "energy_logging");
            match (&r.power_summary, self.running) {
                (Some(summary), true) => p.status(summary.clone(), if s.energy_logging { Health::Ok } else { Health::Warn }),
                _ => p.text(t!("page.power.summary_stopped")),
            }
            p.entry(t!("page.power.price"), "energy_price");
            p.entry(t!("page.power.currency"), "energy_currency");
            p.slider(t!("page.power.other"), "energy_other_watts", 0.0, 300.0, 5.0, "W");
            p.slider(t!("page.power.efficiency"), "energy_psu_efficiency", 50.0, 100.0, 1.0, "%");
            p.choice(t!("page.power.chart"), "power_chart", &[("bars", t!("page.power.chart.bars")), ("line", t!("page.power.chart.line"))]);
            p.text(t!("page.power.calibrate"));
            p.buttons(|b| {
                b.primary(t!("page.power.show"), "show_power");
                b.danger(t!("page.power.delete"), "delete_power", t!("page.power.delete_question"));
            });
        });
        p.section(t!("page.plug"), |p| {
            p.text(t!("page.plug.text"));
            p.text(t!("page.plug.steps"));
            p.switch(t!("page.plug.switch"), "plug");
            if s.plug {
                p.entry(t!("page.plug.address"), "plug_address");
                p.entry(t!("page.plug.name"), "plug_name");
                match (&r.plug, self.running) {
                    (Some(view), true) => p.status(view.line.clone(), view.health),
                    _ => p.text(t!("page.plug.stopped")),
                }
            }
        });
    }

    fn fans_tab(&self, p: &mut Builder) {
        if self.running {
            for name in &self.pumps_stopped {
                p.status(t!("page.pump.stopped", name = name), Health::Bad);
            }
        }
        p.text(t!("page.fans.text"));
        for (name, state) in self.fan_info.iter().filter(|_| self.running) {
            let text = match (state.software, state.pct, state.note.as_deref()) {
                (true, _, Some("boost")) => {
                    p.status(t!("page.fan.boost", name = name), Health::Ok);
                    continue;
                }
                (true, _, Some("check")) => {
                    p.status(t!("page.fan.check", name = name), Health::Ok);
                    continue;
                }
                (true, Some(pct), Some("hot")) => t!("page.fan.hot", name = name, pct = pct),
                (true, Some(pct), _) => t!("page.fan.controlled", name = name, pct = pct),
                (_, _, Some("no_temperature")) => t!("page.fan.no_temperature", name = name),
                (_, _, Some("error")) => t!("page.fan.error", name = name),
                (_, _, Some("too_hot")) => t!("page.fan.too_hot", name = name),
                _ => continue,
            };
            p.status(text, if state.note.is_some() { Health::Warn } else { Health::Ok });
        }
        p.buttons(|b| {
            b.primary(t!("page.fans.show"), "show_fans");
        });
        p.switch(t!("page.pump_alarm.switch"), "pump_alarm");
        p.text(t!("page.pump_alarm.text"));
    }

    /// The status line, here and in the tray: a stopped pump before everything else.
    fn line(&self) -> String {
        let pumps = self.pumps_stopped.iter().map(|name| t!("page.pump.stopped", name = name));
        pumps.chain([self.report.line()]).collect::<Vec<_>>().join("  ·  ")
    }

    fn health(&self) -> Health {
        if self.pumps_stopped.is_empty() { self.report.health() } else { Health::Bad }
    }
}

/// The kit's own `show`, which `Monitor` replaces with its detail window: the settings, in the Toolbox or in a window of
/// their own. A trait's default can only be reached through a type that keeps it.
struct SettingsPage;

impl Program for SettingsPage {
    type Settings = ();
    const META: kit::Meta = Monitor::META;

    fn page(&self, _p: &mut Builder, _s: &()) {}

    fn status(&self, _running: bool) -> Status {
        Status::default()
    }
}

/// Opens the settings – or brings them to the front.
fn show_settings() {
    SettingsPage.show();
}

impl Program for Monitor {
    type Settings = Settings;
    const META: kit::Meta = kit::meta!();

    fn page(&self, p: &mut Builder, s: &Settings) {
        // Not known for a moment after the start whether the setup is needed – and with it which tab comes first. The
        // frame remembers the tab it starts with, so there are none until then.
        if self.bridge.steps.is_none() {
            return p.status(t!("page.setup.checking"), Health::Unknown);
        }
        let ready = self.bridge.ready();
        if !ready {
            p.tab("setup", t!("page.setup"), true, |p| self.setup_tab(p));
        }
        p.tab("display", t!("page.display"), true, |p| self.display_tab(p, s));
        p.tab("power", t!("page.tab.power"), true, |p| self.power_tab(p, s));
        p.tab("fans", t!("page.tab.fans"), true, |p| self.fans_tab(p));
        if ready {
            p.tab("setup", t!("page.setup"), false, |p| self.setup_tab(p));
        }
        p.tab("good", t!("page.good"), false, |p| {
            p.section(t!("page.detail_window"), |p| {
                p.text(t!("page.detail_window.text"));
                p.buttons(|b| {
                    b.link(t!("page.open_folder"), "open_folder");
                });
            });
            p.section(t!("page.pc"), |p| {
                p.text(t!("page.pc.text", folder = setup::protected_dir(bridge::ID).display(), task = setup::task_name(bridge::ID)));
            });
            p.buttons(|b| {
                b.danger(t!("page.reset"), "reset", t!("page.reset.question"));
            });
        });
    }

    fn status(&self, running: bool) -> Status {
        if running { Status { running, state: self.health(), text: self.line() } } else { Status::default() }
    }

    fn tray(&self) -> Tray {
        if !self.running {
            return Tray::default();
        }
        let label = if self.settings.privacy_mode { t!("tray.privacy_on") } else { t!("tray.privacy_off") };
        let mut menu = vec![MenuEntry { label, action: "toggle_privacy".into() }];
        // Not set up yet: the page's button in the menu too – a monitor without a Toolbox has no page (DESIGN.md 9).
        if self.report.phase == Phase::NotSetUp && self.bridge.busy.is_none() {
            menu.insert(0, MenuEntry { label: t!("tray.set_up"), action: "bridge_set_up".into() });
        }
        Tray { line: self.line(), menu, live: self.report.live.clone() }
    }

    /// The user dragged the temperature icons: the line follows their order and keeps it. Each temperature keeps its
    /// own icon (`monitor::LIVE`), so Windows keeps each where it was put.
    fn arranged(&mut self, order: &[usize], s: &mut Settings) {
        let kinds: Vec<String> = order.iter().filter_map(|&i| monitor::LIVE.get(i)).map(|k| k.to_string()).collect();
        if kinds.len() == monitor::LIVE.len() && kinds != s.icon_order {
            app::log(&format!("the taskbar icons were moved: {}", kinds.join(", ")));
            s.icon_order = kinds;
        }
    }

    fn applied(&mut self, s: &Settings) {
        self.settings = s.clone();
    }

    fn action(&mut self, name: &str, s: &mut Settings) -> Option<String> {
        match name {
            "bridge_set_up" | "bridge_remove" | "bridge_test" | "bridge_check" if self.bridge.busy.is_none() => {
                let order = match name {
                    "bridge_set_up" => Order::SetUp,
                    "bridge_remove" => Order::Remove,
                    "bridge_test" => Order::Test,
                    _ => Order::Check,
                };
                self.bridge.busy = Some(order);
                self.orders.push(order);
            }
            "toggle_privacy" => s.privacy_mode = !s.privacy_mode,
            "open_taskbar_settings" => {
                process::open("ms-settings:taskbar");
            }
            "show_power" | "show_fans" => {
                if !self.running {
                    return Some(t!("toast.not_running"));
                }
                if self.report.phase == Phase::NotSetUp {
                    return Some(t!("message.bridge_not_set_up"));
                }
                self.open_window(Some(if name == "show_power" { "tab.power" } else { "tab.fans" }));
            }
            "delete_power" => {
                // The running monitor holds the logs in memory – it deletes them itself.
                if self.running {
                    self.energy_delete_asked = true;
                    return Some(t!("toast.deleted"));
                }
                return Some(if delete_logs() { t!("toast.deleted") } else { t!("toast.delete_failed") });
            }
            "open_folder" => {
                let file = content::file();
                process::open(&file.parent().unwrap_or(&file).to_string_lossy());
            }
            "reset" => {
                // Everything goes back – the fan curves too (fans back to Auto) and the window's place.
                *s = Settings::default();
                return Some(t!("toast.reset"));
            }
            _ => {}
        }
        None
    }

    /// A second start of HardwareMonitor.exe, or "show" from the Toolbox (a click on a temperature): the detail
    /// window while the monitor runs, else the settings – also before "Set up": the window would stay empty.
    fn show(&mut self) {
        if self.running && self.report.phase != Phase::NotSetUp {
            self.open_window(None);
        } else {
            show_settings();
        }
    }
}

// ---------- the worker ----------

/// The power logs on the disk – while no session holds them in memory.
fn delete_logs() -> bool {
    data_files::delete_power_logs(&app::data_dir())
}

/// "Delete all saved data" while the monitor is started but reads nothing (not set up, or waiting after an error).
fn delete_logs_if_asked(rt: &Runtime<Monitor>) {
    if rt.with(|p, _| std::mem::take(&mut p.energy_delete_asked)) {
        app::log(if delete_logs() { "the power logs were deleted" } else { "the power logs could not be deleted" });
    }
}

fn publish(rt: &Runtime<Monitor>, report: Report) {
    let changed = rt.with(|p, _| std::mem::replace(&mut p.report, report.clone()) != report);
    if changed {
        rt.changed();
    }
}

/// Runs the page's orders: "Set up", "Uninstall", "Test", "Check again".
fn do_orders(rt: &Runtime<Monitor>, running: Option<(&bridge::Bridge, &Value)>) {
    let orders = rt.with(|p, _| std::mem::take(&mut p.orders));
    for order in orders {
        rt.changed();
        let result = match order {
            Order::SetUp => Some(match setup::run() {
                Ok(()) => (t!("page.bridge.set_up"), Health::Ok),
                Err(why) => (t!("page.bridge.failed", why = why), Health::Bad),
            }),
            // PawnIO stays: other programs may use it.
            Order::Remove => Some(match setup::remove(bridge::ID) {
                Ok(()) => (t!("page.bridge.removed"), Health::Ok),
                Err(why) => (t!("page.bridge.failed", why = why), Health::Bad),
            }),
            Order::Test => Some(match bridge::test(running) {
                Ok(line) => (line, Health::Ok),
                Err(why) => (t!("page.bridge.failed", why = why), Health::Bad),
            }),
            Order::Check => None,
        };
        app::log(&format!("bridge {order:?}: {result:?}"));
        // The page shows the result; started from the tray menu with no page open, a message says it.
        if let (Some((text, health)), false) = (&result, rt.page_shown()) {
            if matches!(order, Order::SetUp | Order::Remove) {
                app::tell("Hardware Monitor", text, *health == Health::Bad);
            }
        }
        rt.with(|p, _| {
            p.bridge.busy = None;
            if result.is_some() {
                p.bridge.result = result;
            }
        });
        check_bridge(rt);
    }
}

/// The detail window's pipe: one window at a time; what it says is done here, what it wants is read by the monitor.
fn window_server(rt: Runtime<Monitor>) {
    let server = match kit::ipc::Server::bind(link::PIPE) {
        Ok(s) => s,
        Err(e) => return app::log(&format!("the window's pipe could not be created: {e}")),
    };
    loop {
        let Ok(conn) = server.accept() else {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };
        let taken = rt.with(|p, _| {
            p.window_started = None;
            p.running.then(|| p.window.replace(conn.clone()))
        });
        // Stopped before the window was there: the connection ends here, and with it the window.
        let Some(old) = taken else {
            conn.close();
            continue;
        };
        if let Some(old) = old {
            old.close();
        }
        let rt = rt.clone();
        std::thread::spawn(move || {
            while let Some(line) = conn.read_line() {
                let Ok(msg) = serde_json::from_str::<link::ToMonitor>(&line) else { continue };
                window_said(&rt, msg);
            }
            rt.with(|p, _| {
                if p.window.as_ref().is_some_and(|w| Arc::ptr_eq(w, &conn)) {
                    p.window = None;
                    p.window_want = link::Want::default();
                    p.history_wanted.clear();
                }
            });
            rt.nudge();
        });
    }
}

/// The detail window closes, and what it wanted to see is no longer read.
fn close_window(rt: &Runtime<Monitor>) {
    let window = rt.with(|p, _| {
        p.window_want = link::Want::default();
        p.history_wanted.clear();
        p.window.take()
    });
    if let Some(window) = window {
        window.close();
    }
}

fn window_said(rt: &Runtime<Monitor>, msg: link::ToMonitor) {
    match msg {
        link::ToMonitor::Want(want) => {
            rt.with(|p, _| p.window_want = want);
            rt.nudge();
        }
        link::ToMonitor::Privacy { on } => rt.update(|s| s.privacy_mode = on),
        link::ToMonitor::Fan { id, config } => rt.update(|s| {
            s.fan_control.insert(id, config);
        }),
        link::ToMonitor::FanName { id, name } => rt.update(|s| {
            let name: String = name.trim().chars().take(40).collect();
            if name.is_empty() {
                s.fan_names.remove(&id);
            } else {
                s.fan_names.insert(id, name);
            }
        }),
        link::ToMonitor::DeviceName { key, name, original, twin } => rt.update(|s| {
            device_names::set(&mut s.device_names, &key, device_names::DeviceName { name, original, twin });
        }),
        link::ToMonitor::CpuFan { id, on } => rt.update(|s| {
            s.cpu_fans.retain(|f| *f != id);
            if on {
                s.cpu_fans.push(id);
            }
        }),
        link::ToMonitor::Boost { id } => {
            rt.with(|p, _| p.fan_boosts.push(id));
            rt.nudge();
        }
        link::ToMonitor::Pump { id, on } => rt.update(|s| {
            s.pumps.retain(|f| *f != id);
            if on {
                s.pumps.push(id);
            }
        }),
        link::ToMonitor::Check { ids } => {
            rt.with(|p, _| p.fan_checks.extend(ids));
            rt.nudge();
        }
        link::ToMonitor::Geometry { value } => rt.update(|s| s.window = value),
        link::ToMonitor::History { ids } => {
            rt.with(|p, _| p.history_wanted = ids);
            rt.nudge();
        }
        link::ToMonitor::Reset { ids } => {
            rt.with(|p, _| p.resets.push(ids));
            rt.nudge();
        }
    }
}

/// Looks how far the setup is.
fn check_bridge(rt: &Runtime<Monitor>) {
    let steps = bridge::steps().iter().map(|s| (s.name(), setup::done(bridge::ID, s))).collect();
    let present = setup::present(bridge::ID);
    rt.with(|p, _| {
        p.bridge.steps = Some(steps);
        p.bridge.present = present;
    });
    rt.changed();
}

fn work(rt: Runtime<Monitor>) {
    take_over_old_file(&rt);
    // Before anything reads the logs. Not in the window's process: it reads none of them.
    let files = data_files::Files::take_over(&app::data_dir());
    rt.with(|p, _| p.files = files);
    check_bridge(&rt);
    {
        let rt = rt.clone();
        std::thread::spawn(move || window_server(rt));
    }
    loop {
        // While the program only serves its page, the worker looks after the page's orders only.
        while !rt.running() {
            do_orders(&rt, None);
            rt.sleep(Duration::from_secs(3600));
        }
        rt.with(|p, _| p.running = true);
        monitor::run(&rt);
        // A window that connected just now closes too, and what was asked for just before the end is still done.
        rt.with(|p, _| p.running = false);
        close_window(&rt);
        delete_logs_if_asked(&rt);
        publish(&rt, Report::starting());
    }
}

fn main() {
    kit::texts!();
    // What "Set up" needs admin rights for: this same exe, started with them, reads it from here.
    setup::plan(setup::Plan { id: bridge::ID, steps: bridge::steps, description: || t!("bridge.task_description") });
    // The window role: a second process of this exe, for the detail window (`window.rs`).
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == link::ARGUMENT) {
        app::init(&Monitor::META);
        window::run(args.get(2).cloned());
        return;
    }
    app::init(&Monitor::META);
    app::run(Monitor::new(), work);
}

#[cfg(test)]
mod tests {
    use super::*;
    use kit::page::Block;

    fn monitor(running: bool) -> Monitor {
        kit::texts!();
        kit::i18n::set_language("en");
        Monitor { running, ..Monitor::new() }
    }

    /// One whose setup is complete.
    fn set_up(running: bool) -> Monitor {
        let mut m = monitor(running);
        m.bridge.steps = Some(vec![("PawnIO".into(), Done::Yes)]);
        m
    }

    fn page(m: &Monitor, s: &Settings) -> String {
        let v = serde_json::to_value(s).unwrap();
        let mut b = Builder::new(&v);
        m.page(&mut b, s);
        serde_json::to_string(&b.finish()).unwrap()
    }

    /// Every key the page names is a field of the settings (Toolbox\DESIGN.md 13).
    #[test]
    fn page_keys_are_settings() {
        let m = set_up(true);
        // With the plug on, its fields are there too.
        let s = Settings { plug: true, ..Settings::default() };
        kit::page::check_keys_with(&s, |p| m.page(p, &s)).unwrap();
    }

    #[test]
    fn texts_are_complete() {
        kit::i18n::check_ids(env!("CARGO_MANIFEST_DIR")).unwrap();
    }

    /// A settings file of the Python version's time (without fan curves and window) still reads.
    #[test]
    fn python_version_settings_read() {
        let old = r#"{"icon_interval": 5.0, "privacy_mode": true, "rust_version": true, "_toolbox": {"language": "de"}}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!((s.icon_interval, s.privacy_mode, s.fan_control.len(), s.window.as_str()), (5.0, true, 0, ""));
    }

    /// The settings of 2.0.0 have no names of devices, and they come back from the file as they were given.
    #[test]
    fn names_of_devices_are_remembered() {
        let mut s: Settings = serde_json::from_str(r#"{"icon_interval": 5.0, "fan_names": {"a": "Back"}}"#).unwrap();
        assert!(s.device_names.is_empty());
        let name = |name: &str| device_names::DeviceName { name: name.into(), original: "USB device (MSI)".into(), twin: false };
        device_names::set(&mut s.device_names, "usb|0DB0:0076", name(" Lights "));
        let again: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!((&again, &again.device_names["usb|0DB0:0076"]), (&s, &name("Lights")));
        // One entry that lacks a part does not cost the whole file.
        let odd: Settings = serde_json::from_str(r#"{"icon_interval": 5.0, "device_names": {"k": {"name": "X"}}}"#).unwrap();
        assert_eq!((odd.icon_interval, odd.device_names["k"].name.as_str()), (5.0, "X"));
    }

    #[test]
    fn the_page_tells_the_state() {
        let mut m = monitor(false);
        let s = Settings::default();
        assert!(page(&m, &s).contains("Checking the setup"));
        m.bridge.steps = Some(vec![("PawnIO".into(), Done::Yes), ("LibreHardwareMonitor".into(), Done::No)]);
        let text = page(&m, &s);
        assert!(text.contains("PawnIO: there") && text.contains("LibreHardwareMonitor: missing"), "{text}");
        m.running = true;
        m.report = Report { phase: Phase::Running, temps: "CPU 45 °C  ·  GPU –".into(), power_summary: Some("now ≈ 120 W".into()), ..Report::starting() };
        let text = page(&m, &s);
        assert!(text.contains("now ≈ 120 W"));
        assert_eq!(m.status(true).text, "CPU 45 °C  ·  GPU –");
        assert_eq!(m.status(false), Status::default());
    }

    /// Dragging the icons in the taskbar sets the order (`monitor::LIVE`: index 0 = CPU, 1 = GPU); half a picture
    /// (only one icon read) changes nothing.
    #[test]
    fn the_order_follows_the_taskbar() {
        let mut m = monitor(false);
        let mut s = Settings::default();
        m.arranged(&[1, 0], &mut s);
        assert_eq!(s.icon_order, ["gpu", "cpu"]);
        m.arranged(&[0], &mut s);
        assert_eq!(s.icon_order, ["gpu", "cpu"]);
        m.arranged(&[0, 1], &mut s);
        assert_eq!(s.icon_order, ["cpu", "gpu"]);
    }

    /// (id, open) of the page's tabs, in their order.
    fn tabs(m: &Monitor) -> Vec<(String, bool)> {
        let v = serde_json::to_value(Settings::default()).unwrap();
        let mut b = Builder::new(&v);
        m.page(&mut b, &Settings::default());
        b.finish()
            .blocks
            .into_iter()
            .map(|block| match block {
                Block::Section { tab, open, .. } => (tab, open),
                other => panic!("not in a tab: {other:?}"),
            })
            .collect()
    }

    /// The setup comes first while something is missing, afterwards behind what the page is there for.
    #[test]
    fn the_setup_leads_only_while_it_is_needed() {
        let mut m = monitor(true);
        let tab = |id: &str, open| (id.to_string(), open);
        m.bridge.steps = Some(vec![("PawnIO".into(), Done::Yes), ("Task".into(), Done::Outdated)]);
        assert_eq!(tabs(&m), [tab("setup", true), tab("display", true), tab("power", true), tab("fans", true), tab("good", false)]);
        m.bridge.steps = Some(vec![("PawnIO".into(), Done::Yes), ("Task".into(), Done::Yes)]);
        assert_eq!(tabs(&m), [tab("display", true), tab("power", true), tab("fans", true), tab("setup", false), tab("good", false)]);
    }

    /// A stopped pump is said first, in the status and in the tray, and makes the state bad.
    #[test]
    fn a_stopped_pump_leads_the_status() {
        let mut m = set_up(true);
        m.report = Report { phase: Phase::Running, temps: "CPU 45 °C".into(), ..Report::starting() };
        assert_eq!(m.status(true).state, Health::Ok);
        m.pumps_stopped = vec!["AIO".into(), "Loop 2".into()];
        let status = m.status(true);
        assert_eq!(status.state, Health::Bad);
        assert_eq!(status.text, "Pump “AIO” has stopped: 0 RPM!  ·  Pump “Loop 2” has stopped: 0 RPM!  ·  CPU 45 °C");
        assert_eq!(m.tray().line, status.text);
        assert!(page(&m, &Settings::default()).contains("Pump “AIO” has stopped"));
        assert!(!Settings::default().pump_alarm, "the message is off by default");
    }

    #[test]
    fn values_typed_into_the_file_stay_within_limits() {
        assert_eq!(Settings::default().checked(), Settings::default());
        let odd = Settings { icon_interval: 1e300, popup_interval: -1.0, energy_psu_efficiency: 0, cpu_hot_temp: 0, cpu_warn_temp: 300, gpu_hot_temp: 300, gpu_warn_temp: 0, ..Settings::default() }.checked();
        assert_eq!((odd.icon_interval, odd.popup_interval, odd.energy_psu_efficiency), (60.0, 0.5, 50));
        assert_eq!((odd.cpu_warn_temp, odd.cpu_hot_temp, odd.gpu_warn_temp, odd.gpu_hot_temp), (40, 41, 40, 110));
    }

    /// Before "Set up" there is nothing the detail window could show.
    #[test]
    fn no_window_before_the_set_up() {
        kit::texts!();
        kit::i18n::set_language("en");
        let mut m = Monitor::new();
        m.running = true;
        m.report.phase = Phase::NotSetUp;
        for action in ["show_power", "show_fans"] {
            assert_eq!(m.action(action, &mut Settings::default()), Some(t!("message.bridge_not_set_up")));
        }
        assert!(m.window_started.is_none());
    }

    /// What deletes or resets asks through the kit – and then does it at once.
    #[test]
    fn what_deletes_asks_first() {
        let mut m = set_up(true);
        m.bridge.present = true;
        let mut s = Settings { pumps: vec!["a".into()], window: "800x600+0+0".into(), ..Settings::default() };
        s.fan_control.insert("a".into(), Value::Null);
        let text = page(&m, &s);
        for (action, id) in [("delete_power", "page.power.delete_question"), ("reset", "page.reset.question"), ("bridge_remove", "page.bridge.remove_question")] {
            let button = format!(r#""action":"{action}","look":"danger","confirm":{}"#, serde_json::to_string(&kit::i18n::text(id)).unwrap());
            assert!(text.contains(&button), "{button}\n{text}");
        }
        assert!(m.action("delete_power", &mut s).is_some() && m.energy_delete_asked);
        assert!(m.action("reset", &mut s).is_some());
        assert_eq!(s, Settings::default());
    }
}
