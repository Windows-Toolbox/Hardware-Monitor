//! The monitor: it runs on the program's worker thread while the program is started. This exe itself has no admin
//! rights; the bridge (`bridge.rs`) has them and reads LibreHardwareMonitor. Economical in the background: CPU and
//! GPU open first (the taskbar has values within a second), the rest loads meanwhile, and the efficiency mode is on.
//! Each round reads what costs little – CPU, RAM, motherboard, network – and the Nvidia card's main values straight
//! from `nvml.dll`; the whole card through LHM only every `GPU_EVERY`, the drives every `DRIVES_EVERY` (measured
//! 2026-12-20: the card costs the bridge ~25 ms, the drives ~16 ms, the rest together ~8 ms). All of it goes into the
//! minimum, maximum and last hour of each value (`history.rs`), so they are there when the window opens. While the
//! detail window is open, it also reads what the window shows and sends it there (`link.rs`); it controls the fans
//! (`fans.rs`) and logs the power (`energy.rs`, `plug.rs`).

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kit::app::{self, Runtime};
use kit::proto::{Health, Live};
use kit::setup;
use kit::t;
use serde_json::{Map, Value, json};

use crate::bridge::{self, Bridge};
use crate::content;
use crate::energy::{self, EnergyLog, MinuteLog, PlugLog};
use crate::fans::{self, Controller, Fans};
use crate::fps::{self, Picker};
use crate::history::History;
use crate::link::{self, ToWindow};
use crate::nvml::{self, Nvml};
use crate::plug::{self, Plug};
use crate::ryzen;
use crate::sensors::{self, Hardware, Reading, Sensor};
use crate::{Monitor, Phase, Report, Settings};

/// Between two drive health readings while that tab or the overview is shown.
const HEALTH_EVERY: Duration = Duration::from_secs(10);
/// Once a day the drives' wear goes into their log (`drive_log`); a reading that failed is tried again after this.
const DRIVE_LOG_RETRY: Duration = Duration::from_secs(600);
/// The whole graphics card through LHM while nothing shows it – NVML gives its main values every round.
const GPU_EVERY: Duration = Duration::from_secs(30);
/// The drives through LHM (temperatures, rates) while nothing shows them – their temperatures change slowly.
const DRIVES_EVERY: Duration = Duration::from_secs(60);
/// A Ryzen's PM table at most this often while the CPU tab is shown – each reading asks the SMU to copy it to RAM.
const PM_EVERY: Duration = Duration::from_secs(2);
/// After the bridge could not start the FPS session (a game's anti-cheat may refuse it for a while): the next try.
const FPS_RETRY: Duration = Duration::from_secs(10);
/// After the bridge could not be started or has gone: the next try.
const RETRY: Duration = Duration::from_secs(10);
/// While no plug was found: the next look.
const LOOK_AGAIN: Duration = Duration::from_secs(60);
/// How long a round waits for the plug. It answers in a few milliseconds; one that does not (unplugged, no Wi-Fi)
/// takes seconds to fail, and the taskbar and the fans must not wait for that.
const PLUG_WAIT: Duration = Duration::from_millis(100);
/// CPU blue, GPU green – the stripes under the numbers in the taskbar, as the Python version's icons had them.
const STRIPE_CPU: u32 = 0x468cff;
const STRIPE_GPU: u32 = 0x76b900;

/// The fans through the bridge.
struct Through<'a>(&'a Bridge);

impl Fans for Through<'_> {
    fn set(&mut self, ids: &[String], pct: f64) -> Result<(), String> {
        self.0.ask(json!({"cmd": "set_fan", "ids": ids, "pct": pct})).map(|_| ())
    }
    fn release(&mut self, ids: &[String]) -> Result<(), String> {
        self.0.ask(json!({"cmd": "release", "ids": ids})).map(|_| ())
    }
}

/// What the page and the tray see of the plug.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlugView {
    pub line: String,
    pub health: Health,
    pub watts: Option<f64>,
}

/// What a reading of the plug needs of the settings.
#[derive(Debug, Clone, PartialEq, Default)]
struct PlugQuestion {
    /// "" = found by itself.
    address: String,
    /// The user's name for it, "" = its own.
    name: String,
}

impl PlugQuestion {
    fn of(s: &Settings) -> PlugQuestion {
        PlugQuestion { address: s.plug_address.trim().to_string(), name: s.plug_name.trim().to_string() }
    }
}

struct PlugAnswer {
    /// The values and when they were read.
    values: Option<(plug::Values, SystemTime)>,
    view: PlugView,
    /// The plug's own name.
    name: String,
}

/// The plug on a thread of its own: each round asks, waits a moment, and otherwise goes on with what is known – the
/// answer is taken in a later round. The thread ends with the reader.
struct PlugReader {
    questions: Sender<PlugQuestion>,
    answers: Receiver<PlugAnswer>,
    /// The question that has no answer yet.
    open: Option<PlugQuestion>,
    /// The address `view` is about.
    address: String,
    view: PlugView,
    name: String,
}

impl PlugReader {
    fn start() -> PlugReader {
        let mut state = PlugState::new();
        PlugReader::over(move |q| state.read(q))
    }

    fn over(mut read: impl FnMut(&PlugQuestion) -> PlugAnswer + Send + 'static) -> PlugReader {
        let (questions, asked) = channel::<PlugQuestion>();
        let (tell, answers) = channel();
        std::thread::spawn(move || {
            for q in asked {
                if tell.send(read(&q)).is_err() {
                    break;
                }
            }
        });
        PlugReader { questions, answers, open: None, address: String::new(), view: PlugReader::waiting(), name: String::new() }
    }

    fn waiting() -> PlugView {
        PlugView { line: t!("plug.waiting"), health: Health::Unknown, watts: None }
    }

    /// One round. The values only when they are new – each reading is given once; what to show stays in `view`.
    fn read(&mut self, q: PlugQuestion) -> Option<(plug::Values, SystemTime)> {
        if self.address != q.address {
            self.address = q.address.clone();
            self.view = PlugReader::waiting();
            self.name.clear();
        }
        let mut values = None;
        if self.open.is_some()
            && let Ok(answer) = self.answers.try_recv()
        {
            values = self.take(answer);
        }
        if self.open.is_none() && self.questions.send(q.clone()).is_ok() {
            self.open = Some(q);
            if let Ok(answer) = self.answers.recv_timeout(PLUG_WAIT) {
                values = self.take(answer).or(values);
            }
        }
        values
    }

    /// An answer about another address than the one wanted now is dropped.
    fn take(&mut self, answer: PlugAnswer) -> Option<(plug::Values, SystemTime)> {
        let asked = self.open.take()?;
        if asked.address != self.address {
            return None;
        }
        self.view = answer.view;
        self.name = answer.name;
        answer.values
    }
}

/// The plug while the monitor runs: found (or given), connected, read – on the reader's thread.
struct PlugState {
    plug: Option<Plug>,
    name: String,
    next_look: Option<Instant>,
    /// The address it was asked for ("" = found by itself).
    wanted: String,
    /// The plug that was found: after an error only this one is taken again, not another one in the house –
    /// until it was `missed` too often: then it was exchanged.
    serial: String,
    missed: u32,
}

/// Looks for the known plug, one per LOOK_AGAIN, before another one is taken.
const LOOKS_FOR_KNOWN: u32 = 5;

impl PlugState {
    fn new() -> PlugState {
        PlugState { plug: None, name: String::new(), next_look: None, wanted: String::new(), serial: String::new(), missed: 0 }
    }

    /// The serial number to look for ("" = any plug).
    fn whom(&self) -> &str {
        if self.missed < LOOKS_FOR_KNOWN { &self.serial } else { "" }
    }

    /// One reading – finding the plug first if needed.
    fn read(&mut self, q: &PlugQuestion) -> PlugAnswer {
        let (values, view) = self.look(q);
        PlugAnswer { values: values.map(|v| (v, SystemTime::now())), view, name: self.name.clone() }
    }

    fn look(&mut self, q: &PlugQuestion) -> (Option<plug::Values>, PlugView) {
        let wanted = q.address.clone();
        if wanted != self.wanted {
            *self = PlugState { wanted: wanted.clone(), ..PlugState::new() };
        }
        if self.plug.is_none() {
            if self.next_look.is_some_and(|t| Instant::now() < t) {
                return (None, PlugView { line: t!("plug.not_found"), health: Health::Warn, watts: None });
            }
            self.next_look = Some(Instant::now() + LOOK_AGAIN);
            let found = if wanted.is_empty() {
                plug::discover(Duration::from_secs(2), self.whom()).map(|(ip, info)| (ip, Some(info)))
            } else {
                wanted.parse::<Ipv4Addr>().ok().map(|ip| (ip, None))
            };
            let Some((ip, info)) = found else {
                self.missed += 1;
                let line = if wanted.is_empty() { t!("plug.not_found") } else { t!("plug.bad_address", address = wanted) };
                return (None, PlugView { line, health: Health::Warn, watts: None });
            };
            self.missed = 0;
            let mut p = Plug::new(ip);
            let info = info.or_else(|| p.info().ok());
            self.serial = info.as_ref().map(|i| i.serial.clone()).unwrap_or_default();
            self.name = info.map(|i| i.name()).unwrap_or_else(|| t!("plug.default_name"));
            app::log(&format!("smart plug: {} at {ip}", self.name));
            self.plug = Some(p);
        }
        let name = if q.name.is_empty() { self.name.clone() } else { q.name.clone() };
        let p = self.plug.as_mut().expect("there");
        match p.values() {
            Ok(mut v) => {
                // At a typed address it may not have answered this at first (Windows starts, the Wi-Fi is not there yet).
                if self.serial.is_empty() && self.next_look.is_none_or(|t| Instant::now() >= t) {
                    self.next_look = Some(Instant::now() + LOOK_AGAIN);
                    if let Ok(info) = p.info() {
                        self.serial = info.serial.clone();
                        self.name = info.name();
                    }
                }
                v.serial = self.serial.clone();
                let line = t!("plug.reading", name = name, address = p.address, watts = energy::num(v.watts, 0), volts = energy::num(v.volts, 0), kwh = energy::num(v.kwh, 2));
                (Some(v.clone()), PlugView { line, health: if v.on { Health::Ok } else { Health::Warn }, watts: Some(v.watts) })
            }
            Err(e) => {
                let line = t!("plug.no_answer", name = name, address = p.address, why = e);
                // Found by itself: look again soon – its address may have changed.
                if wanted.is_empty() {
                    self.plug = None;
                    self.next_look = Some(Instant::now() + Duration::from_secs(10));
                }
                (None, PlugView { line, health: Health::Bad, watts: None })
            }
        }
    }
}

/// What the bridge could not read, in the log: once per device and connection (`told`).
fn log_errors(errors: Vec<String>, told: &mut HashSet<String>) {
    for e in sensors::untold(errors, told) {
        app::log(&format!("the bridge could not read {e}"));
    }
}

/// The drives' health.
fn ask_drives(b: &Bridge, told: &mut HashSet<String>) -> Option<Value> {
    let answer = b.ask(json!({"cmd": "drives"}));
    log_errors(answer.as_ref().map_or_else(|why| vec![format!("the drives: {why}")], sensors::errors), told);
    answer.ok()
}

fn publish(rt: &Runtime<Monitor>, report: Report) {
    crate::publish(rt, report);
}

fn report(phase: Phase, message: String) -> Report {
    Report { phase, message, ..Report::starting() }
}

/// Whether the monitor should go on: the program is started.
fn wanted(rt: &Runtime<Monitor>) -> bool {
    rt.running()
}

/// Seconds since 1970.
fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Nothing reads the fans any more: what was last known of them is not shown on.
fn forget_fans(rt: &Runtime<Monitor>) {
    rt.with(|p, _| {
        p.fan_info.clear();
        p.pumps_stopped.clear();
    });
}

/// Windows' efficiency mode: "auto" = while the detail window is closed and no fan is controlled. With the lowest
/// priority the fans would react late just when the processor is busy.
fn efficient(mode: &str, window_open: bool, fans: bool) -> bool {
    match mode {
        "off" => false,
        "on" => true,
        _ => !window_open && !fans,
    }
}

/// Runs until the program is stopped.
pub fn run(rt: &Runtime<Monitor>) {
    publish(rt, Report::starting());
    // The minimum and maximum count from here – also over a new connection to the bridge.
    let mut history = History::new(seconds(SystemTime::now()));
    // Likewise: a pump that stands still after a new connection turned before it.
    let mut pump_watch = fans::PumpWatch::default();
    // Likewise: the Nvidia driver, once found, is looked for again when it does not answer.
    let mut driver: nvml::Driver = nvml::Link::new(Nvml::open);
    while wanted(rt) {
        crate::delete_logs_if_asked(rt);
        crate::do_orders(rt, None);
        if !setup::pending(bridge::ID, &bridge::steps()).is_empty() {
            forget_fans(rt);
            // After "Uninstall" an open window would show old values.
            crate::close_window(rt);
            publish(rt, report(Phase::NotSetUp, t!("message.bridge_not_set_up")));
            rt.sleep(Duration::from_secs(5));
            continue;
        }
        match Bridge::start() {
            Ok(b) => {
                if let Err(why) = session(rt, &b, &mut history, &mut pump_watch, &mut driver) {
                    app::log(&format!("the Rust monitor stopped reading: {why}"));
                    if b.hung() {
                        drop(b);
                        bridge::end();
                    }
                    publish(rt, report(Phase::Failed, t!("message.bridge_lost", why = why)));
                    rt.sleep(RETRY);
                }
            }
            Err(why) => {
                publish(rt, report(Phase::Failed, why));
                rt.sleep(RETRY);
            }
        }
    }
    kit::process::efficiency_mode(false);
    forget_fans(rt);
    // A detail window would show old values: it closes with the monitor.
    crate::close_window(rt);
}

/// One connection to the bridge: open, then read round after round. `Err` when the bridge failed. However it ends,
/// every fan is handed back and the logs are saved.
fn session(rt: &Runtime<Monitor>, b: &Bridge, history: &mut History, pump_watch: &mut fans::PumpWatch, driver: &mut nvml::Driver) -> Result<(), String> {
    let opened = b.ask(json!({"cmd": "open", "groups": sensors::FAST_GROUPS}))?;
    if opened["elevated"].as_bool() != Some(true) {
        app::log("the bridge runs without admin rights – CPU and motherboard values are missing");
    }
    driver.look();
    // The conversions of `detail_window.json` for boards LHM does not know – read again when the file changes.
    let mut conversions = Conversions::default();
    let files = rt.with(|p, _| p.files.clone());
    let mut energy = EnergyLog::load(files.estimate);
    let mut plug_log = PlugLog::load(files.plug);
    let mut minutes = MinuteLog::load(files.minutes);
    let mut drive_log = crate::drive_log::DriveLog::load(files.drives);
    // (day, when) of the last time the drives were read for their log.
    let mut drive_log_tried: Option<(String, Instant)> = None;
    let mut plug: Option<PlugReader> = None;
    let mut controller = Controller::default();
    let (mut later, mut complete, mut battery) = (false, false, false);
    // The devices whose error is in the log; whether something the fans depend on could not be read lately.
    let (mut told, mut blind) = (HashSet::new(), fans::Blind::default());
    let mut present: Option<Vec<String>> = None;
    let mut drives: Option<Value> = None;
    let mut drives_read: Option<Instant> = None;
    let mut efficiency = None;
    // When the card and the drives were last read through LHM; the ids of the card's values for NVML's.
    let (mut gpu_read, mut storage_read): (Option<Instant>, Option<Instant>) = (None, None);
    let mut gpu_ids: HashMap<(String, String), String> = HashMap::new();
    // The CPU tab's Ryzen limits: the last reading, when, and whether this PC has none (asked no more).
    let (mut ryzen, mut pm_read, mut pm_none): (Option<ryzen::Limits>, Option<Instant>, bool) = (None, None, false);
    let mut pm_logged = false;
    // The game whose FPS minimum and maximum count now – kept when it is gone for a moment (Alt+Tab).
    let mut fps_pid: Option<u32> = None;
    // The processes' share of the 3D engine – open while the FPS session runs.
    let mut gpu_load: Option<fps::GpuLoad> = None;
    // The FPS tile: whether the bridge's session runs, the game, the last error and when to try again.
    let (mut fps_on, mut picker, mut game) = (false, Picker::default(), None::<fps::Game>);
    let (mut fps_error, mut fps_next): (Option<String>, Option<Instant>) = (None, None);
    let result = loop {
        if !wanted(rt) {
            break Ok(());
        }
        // "Set up" and "Uninstall" end the bridge's task: first the fans back and the logs saved – `run` does the order.
        if rt.with(|p, _| p.orders.iter().any(|o| matches!(o, crate::Order::SetUp | crate::Order::Remove))) {
            break Ok(());
        }
        crate::do_orders(rt, Some((b, &opened)));
        for id in rt.with(|p, _| std::mem::take(&mut p.fan_boosts)) {
            controller.boost(&id, Instant::now());
        }
        controller.pumps = rt.with(|_, s| s.pumps.iter().cloned().collect());
        for id in rt.with(|p, _| std::mem::take(&mut p.fan_checks)) {
            controller.check(&id);
        }
        for ids in rt.with(|p, _| std::mem::take(&mut p.resets)) {
            history.reset(&ids, seconds(SystemTime::now()));
        }
        let s = rt.with(|_, s| s.clone()).checked();
        let fan_config: &Map<String, Value> = &s.fan_control;
        let on = efficient(&s.efficiency_mode, rt.with(|p, _| p.window.is_some()), controller.wanted(fan_config));
        if efficiency != Some(on) {
            kit::process::efficiency_mode(on);
            efficiency = Some(on);
        }

        // The GPU through LHM every round only if NVML cannot give the chosen sensor.
        let (gpu_temp, change) = driver.temperature(Instant::now());
        match change {
            Some(nvml::Change::Lost) => app::log("the Nvidia driver does not answer any more (was it updated?) – no temperature of the graphics card until it does, and fans that follow it are left to the automatic"),
            Some(nvml::Change::Back) => app::log("the Nvidia driver answers again"),
            None => {}
        }
        let nvml = driver.card();
        let gpu_by_nvml = asks_nvml(&s.gpu_sensor, driver.known(), nvml.is_some());
        let mut types: Vec<&str> = sensors::types("cpu").to_vec();
        for device in ["ram", "motherboard", "network"] {
            types.extend(sensors::types(device));
        }
        if !gpu_by_nvml || gpu_read.is_none_or(|t| t.elapsed() >= GPU_EVERY) {
            types.extend(sensors::types("gpu"));
        }
        if storage_read.is_none_or(|t| t.elapsed() >= DRIVES_EVERY) {
            types.extend(sensors::types("drive"));
        }
        if battery {
            types.extend(sensors::types("battery"));
        }
        // What the window shows is read too; "all" reads everything.
        let want = rt.with(|p, _| p.window_want.clone());
        let for_window = matches!(want.view.as_str(), "list" | "overview" | "fans" | "health");
        let command = match (for_window, want.types()) {
            (true, None) => json!({"cmd": "read"}),
            (true, Some(more)) => {
                types.extend(more);
                types.sort();
                types.dedup();
                json!({"cmd": "read", "types": types})
            }
            _ => json!({"cmd": "read", "types": types}),
        };
        // No `?` in this loop: an error ends it with `break`, so that the fans and the logs are seen to below.
        let mut reading = match b.ask(command) {
            Ok(answer) => Reading::parse(&answer),
            Err(why) => break Err(why),
        };
        content::convert(conversions.current(), &mut reading.hardware);
        // It can be read again: its fans may be missing in the list, so that is made anew.
        if blind.see(reading.blind, Instant::now()) {
            complete = false;
        }
        log_errors(std::mem::take(&mut reading.errors), &mut told);
        if !later {
            // The taskbar has its values; now the rest – the bridge goes on answering meanwhile.
            if let Err(why) = b.ask(json!({"cmd": "open", "groups": sensors::LATER_GROUPS})) {
                break Err(why);
            }
            later = true;
        } else if !complete && !reading.opening {
            let all = match b.ask(json!({"cmd": "read"})) {
                Ok(answer) => Reading::parse(&answer),
                Err(why) => break Err(why),
            };
            blind.see(all.blind, Instant::now());
            log_errors(all.errors.clone(), &mut told);
            controller.items = all.fans();
            battery = all.devices().iter().any(|d| d == "battery");
            present = Some(all.devices());
            app::log(&format!("controllable fans: {}", controller.items.iter().map(|i| format!("{} ({})", i.name, i.id)).collect::<Vec<_>>().join(", ")));
            complete = true;
        }

        // Into the minimum, maximum and last hour: everything read – and, between two readings of the whole card,
        // NVML's values under the ids LHM gave the same ones.
        let unix = seconds(SystemTime::now());
        history.record_reading(&reading.hardware, unix);
        let fresh = |device: &str| reading.hardware.iter().any(|h| h.device == device && !h.sensors.is_empty());
        if fresh("gpu") {
            gpu_read = Some(Instant::now());
            gpu_ids = card_ids(&reading.hardware);
        } else if let Some(n) = nvml {
            for (kind, name, value) in n.values() {
                if let Some(id) = gpu_ids.get(&(kind.to_string(), name.to_string())) {
                    history.record(id, value, unix);
                }
            }
        }
        if fresh("drive") {
            storage_read = Some(Instant::now());
        }

        let cpu = reading.temperature("cpu", &sensors::priority(&s.cpu_sensor, &sensors::CPU_SENSORS));
        let gpu = if gpu_by_nvml { gpu_temp } else { reading.temperature("gpu", &sensors::priority(&s.gpu_sensor, &sensors::GPU_SENSORS)) };
        // Also while the driver has no value of it: its icon in the taskbar stays, with "--".
        let has_gpu = driver.known() || reading.has_temperature("gpu");

        // Power: measured CPU and GPU, the rest from the settings – or the battery's discharge rate.
        let now = Instant::now();
        let at = SystemTime::now();
        let gpu_power = if gpu_by_nvml { nvml.and_then(Nvml::power) } else { reading.gpu_power() };
        let estimate = reading.battery_power().unwrap_or_else(|| energy::wall_watts(reading.cpu_power(), gpu_power, s.energy_other_watts as f64, s.energy_psu_efficiency as f64));
        if s.energy_logging {
            energy.add(estimate, reading.cpu_power().unwrap_or(0.0) + gpu_power.unwrap_or(0.0), now, at);
        } else {
            energy.pause();
        }
        if !s.plug {
            plug = None;
        }
        let values = s.plug.then(|| plug.get_or_insert_with(PlugReader::start).read(PlugQuestion::of(&s))).flatten();
        let (plug_view, plug_own_name) = plug.as_ref().map(|p| (p.view.clone(), p.name.clone())).unwrap_or_default();
        if let (Some((v, read_at)), true) = (&values, s.energy_logging) {
            plug_log.add(&v.serial, v.kwh, *read_at);
        }
        if let Some((v, _)) = &values {
            history.record(link::OWN_PLUG, v.watts, unix);
        }
        history.record(link::OWN_ESTIMATE, estimate, unix);
        if s.energy_logging {
            minutes.add(estimate, reading.cpu_power().unwrap_or(0.0) + gpu_power.unwrap_or(0.0), plug_view.watts, now, at);
        } else {
            minutes.pause();
        }

        // The fans' speeds: for the checks under way and to notice a pump that stops.
        let speeds: HashMap<String, f64> = reading.hardware.iter().filter(|h| h.device == "motherboard").flat_map(|h| &h.sensors).filter(|s| s.kind == "Fan").map(|s| (s.id.clone(), s.value)).collect();
        controller.measure(&speeds, now);
        if controller.wanted(fan_config) {
            let hot = (s.cpu_hot_temp as f64, s.gpu_hot_temp as f64);
            // Blind: as without any temperature – every fan goes back to automatic, whichever one it follows.
            controller.apply(&mut Through(b), fan_config, if blind.is() { (None, None) } else { (cpu, gpu) }, hot, now);
        }
        let fan_name = |id: &str| s.fan_names.get(id).cloned().or_else(|| controller.items.iter().find(|i| i.id == id).map(|i| i.name.clone())).unwrap_or_default();
        let (stopped, new) = pump_watch.watch(&controller.items, &controller.pumps, &speeds);
        let new: Vec<String> = new.iter().map(|id| fan_name(id)).collect();
        for name in &new {
            app::log(&format!("the pump {name} stopped (0 rpm)"));
        }
        // Only if wanted: above everything, even a game. One message for all of them, as only one can be open; it waits
        // for a click on a thread of its own.
        if s.pump_alarm && !new.is_empty() {
            let (title, text) = (t!("pump.stopped.title"), t!("pump.stopped.text", name = new.join(", ")));
            std::thread::spawn(move || kit::notify::insist(&title, &text));
        }
        let stopped_names: Vec<String> = stopped.iter().map(|id| fan_name(id)).collect();
        // The status line names them: said even if no temperature changes with it. On a new connection the fans are only
        // known once everything is read; until then what was known stays.
        if complete && rt.with(|p, _| std::mem::replace(&mut p.pumps_stopped, stopped_names.clone()) != stopped_names) {
            rt.changed();
        }

        let cpu_gpu = reading.cpu_power().unwrap_or(0.0) + gpu_power.unwrap_or(0.0);
        let summary = summary(&s, estimate, cpu_gpu, plug_view.watts, &energy, &plug_log);
        let fan_info = controller.items.iter().map(|i| (s.fan_names.get(&i.id).cloned().unwrap_or_else(|| i.name.clone()), controller.state.get(&i.id).cloned().unwrap_or_default())).collect();
        rt.with(|p, _| p.fan_info = fan_info);
        let plug_name = if s.plug_name.trim().is_empty() { plug_own_name } else { s.plug_name.trim().to_string() };
        let plug_watts = plug_view.watts;
        publish(rt, running_report(&s, cpu, has_gpu.then_some(gpu), summary, plug_view));

        // The CPU tab: a Ryzen's PPT, TDC and EDC from its SMU – only while the tab is shown (the user's choice,
        // 2026-12-20: the SMU is asked for its table only then).
        let window_open = rt.with(|p, _| p.window.is_some());
        let cpu_tab = window_open && want.view == "list" && want.devices.as_ref().is_some_and(|d| d.iter().any(|x| x == "cpu"));
        // Left: the last reading stays (sent only while the tab is shown), so that coming back within PM_EVERY shows
        // it at once instead of the box appearing a moment later.
        if cpu_tab && !pm_none && pm_read.is_none_or(|t| t.elapsed() >= PM_EVERY) {
            pm_read = Some(Instant::now());
            match b.ask(json!({"cmd": "pm_table"})) {
                Ok(answer) => {
                    let version = answer["version"].as_u64().unwrap_or(0) as u32;
                    let values: Vec<f32> = answer["values"].as_array().map(|v| v.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect()).unwrap_or_default();
                    ryzen = ryzen::parse(version, &values);
                    if !ryzen::known(version) {
                        // No layout for this version: nothing to show, so the SMU is not asked again.
                        app::log(&format!("Ryzen PM table 0x{version:06X}: no layout known – no box"));
                        pm_none = true;
                    } else if !pm_logged && ryzen.is_some() {
                        pm_logged = true;
                        app::log(&format!("Ryzen PM table 0x{version:06X}: PPT, TDC and EDC read"));
                    }
                }
                Err(why) => {
                    if b.hung() {
                        break Err(why);
                    }
                    ryzen = None;
                    // Busy: asked again in PM_EVERY. Anything else (no Ryzen, no table): not again with this bridge.
                    if !why.starts_with(ryzen::BUSY) {
                        app::log(&format!("no Ryzen PM table: {why}"));
                        pm_none = true;
                    }
                }
            }
        }
        // The FPS tile: the bridge's ETW session only while the switch is on and the overview is shown.
        let mut new_game = false;
        if s.fps && window_open && want.view == "overview" {
            if fps_next.is_none_or(|t| Instant::now() >= t) {
                match b.ask(json!({"cmd": "fps", "on": true})) {
                    Ok(answer) => {
                        fps_error = None;
                        let presenting = fps::parse(&answer);
                        fps_on = true;
                        if gpu_load.is_none() {
                            gpu_load = fps::GpuLoad::open();
                        }
                        let load = gpu_load.as_mut().map(fps::GpuLoad::read).unwrap_or_default();
                        let found = picker.pick(&presenting, &load, fps::front());
                        if let Some(g) = found.as_ref().filter(|g| fps_pid != Some(g.pid)) {
                            new_game = true;
                            fps_pid = Some(g.pid);
                            app::log(&format!("FPS: the game is {} (pid {})", g.name, g.pid));
                        }
                        game = found;
                    }
                    Err(why) => {
                        if b.hung() {
                            break Err(why);
                        }
                        if fps_error.as_ref() != Some(&why) {
                            app::log(&format!("FPS: {why}"));
                        }
                        fps_error = Some(why);
                        // Asked to start: whatever the bridge has of a session is ended when the tile goes.
                        fps_on = true;
                        fps_next = Some(Instant::now() + FPS_RETRY);
                        game = None;
                    }
                }
            }
        } else if fps_on {
            if let Err(why) = b.ask(json!({"cmd": "fps", "on": false})) {
                if b.hung() {
                    break Err(why);
                }
                app::log(&format!("FPS: ending the session: {why}"));
            }
            (fps_on, picker, game, fps_error, fps_next, fps_pid, gpu_load) = (false, Picker::default(), None, None, None, None, None);
        }
        if let Some(g) = &game {
            history.record(link::OWN_FPS, g.fps, unix);
            // Another game: its own minimum and maximum, from its first value.
            if new_game {
                history.reset(&[link::OWN_FPS.to_string()], unix);
            }
        }

        // The window, if one is open: what it shows.
        if let Some(window) = rt.with(|p, _| p.window.clone()) {
            if matches!(want.view.as_str(), "health" | "overview" | "hardware_data") && drives_read.is_none_or(|t| t.elapsed() >= HEALTH_EVERY) {
                drives = ask_drives(b, &mut told);
                drives_read = Some(Instant::now());
            }
            let look = rt.look();
            let price = crate::parse_price(&s.energy_price).unwrap_or(0.0);
            let settings = link::Settings {
                language: look.language,
                theme: look.theme,
                zoom: look.zoom,
                cpu_warn_temp: s.cpu_warn_temp,
                cpu_hot_temp: s.cpu_hot_temp,
                gpu_warn_temp: s.gpu_warn_temp,
                gpu_hot_temp: s.gpu_hot_temp,
                cpu_sensor: s.cpu_sensor.clone(),
                gpu_sensor: s.gpu_sensor.clone(),
                privacy_mode: s.privacy_mode,
                window: s.window.clone(),
                energy_logging: s.energy_logging,
                energy_other_watts: s.energy_other_watts,
                energy_psu_efficiency: s.energy_psu_efficiency,
                energy_price: price,
                energy_currency: s.energy_currency.trim().to_string(),
                plug: s.plug,
                power_chart: s.power_chart.clone(),
                device_names: s.device_names.clone(),
            };
            let temps = s.icon_order.iter().filter(|k| *k == "cpu" || has_gpu).map(|k| (k.clone(), if k == "cpu" { cpu } else { gpu })).collect();
            let fans = controller
                .items
                .iter()
                .map(|i| {
                    let state = controller.state.get(&i.id).cloned().unwrap_or_default();
                    link::Fan {
                        id: i.id.clone(),
                        kind: i.kind.clone(),
                        name: i.name.clone(),
                        control_ids: i.control_ids.clone(),
                        fan_ids: i.fan_ids.clone(),
                        minimum: i.minimum,
                        maximum: i.maximum,
                        software: state.software,
                        pct: state.pct,
                        note: state.note,
                        label: s.fan_names.get(&i.id).cloned().unwrap_or_default(),
                        cpu: i.kind == "case" && s.cpu_fans.contains(&i.id),
                        pump: i.kind == "case" && controller.pumps.contains(&i.id),
                        stopped: stopped.contains(&i.id),
                        check: controller.results.get(&i.id).copied(),
                        config: fan_config.get(&i.id).cloned(),
                    }
                })
                .collect();
            let power_view = want.view == "power";
            let hardware = for_window.then(|| {
                let mut hw: Vec<Hardware> = reading.hardware.iter().filter(|h| shows(&want, &h.device)).cloned().collect();
                history.attach(&mut hw);
                hw
            });
            let wanted = rt.with(|p, _| p.history_wanted.clone());
            let today = s.energy_logging.then(|| energy::totals_of(&energy.hours, s.plug.then_some(&plug_log.hours), &energy::today()).today);
            let state = link::State {
                settings,
                temps,
                hardware,
                answers: want.clone(),
                loading: !complete,
                present: present.clone(),
                power: link::Power { estimate, cpu: reading.cpu_power(), gpu: gpu_power, battery: reading.battery_power(), plug: plug_watts, plug_name, today },
                hours: power_view.then(|| energy.hours.clone()),
                plug_hours: power_view.then(|| plug_log.hours.clone()),
                minutes: power_view.then(|| minutes.estimate.clone()),
                plug_minutes: power_view.then(|| minutes.plug.clone()),
                fans,
                drives: matches!(want.view.as_str(), "health" | "overview" | "hardware_data").then(|| drives.clone()).flatten(),
                drive_days: (want.view == "health").then(|| drive_log.drives.clone()),
                started: history.started,
                history: wanted.iter().filter_map(|id| history.series(id, unix)).collect(),
                own: own_values(history, estimate, plug_watts, game.as_ref().map(|g| g.fps)),
                gpu: nvml.map(Nvml::facts),
                ryzen: if cpu_tab { ryzen } else { None },
                game: game.clone(),
                names: Default::default(),
            };
            let _ = window.send(&ToWindow::State(Box::new(state)));
        }

        // The drives' wear, once a day – after the start's own work, and only if today's entry is missing.
        let today = energy::today();
        if complete && drive_log_tried.as_ref().is_none_or(|(day, t)| if day.is_empty() { t.elapsed() >= DRIVE_LOG_RETRY } else { *day != today }) {
            let fresh = drives.as_ref().filter(|_| drives_read.is_some_and(|t| t.elapsed() < HEALTH_EVERY)).cloned();
            let answer = fresh.or_else(|| ask_drives(b, &mut told));
            let read = answer.as_ref().map(crate::drive_view::parse).unwrap_or_default();
            if !read.is_empty() {
                if drive_log.add(&read, &today) {
                    drive_log.save();
                }
                // Read: done for today. Nothing read: tried again in DRIVE_LOG_RETRY.
                drive_log_tried = Some((if drive_log.has(&read, &today) { today.clone() } else { String::new() }, Instant::now()));
            } else {
                drive_log_tried = Some((String::new(), Instant::now()));
            }
        }

        // A "Delete all saved data" from the page while running: the power logs.
        if rt.with(|p, _| std::mem::take(&mut p.energy_delete_asked)) {
            // Then the files under every name they may have.
            let ok = energy.delete_all() & plug_log.delete_all() & minutes.delete_all() & crate::delete_logs();
            app::log(if ok { "the power logs were deleted" } else { "the power logs could not be deleted" });
        }

        let open = rt.with(|p, _| p.window.is_some() && p.window_want.anything());
        let mut every = Duration::from_secs_f64(if open { s.popup_interval } else { s.icon_interval }.max(0.5));
        if controller.wanted(fan_config) {
            every = every.min(fans::INTERVAL);
        }
        rt.sleep(every);
    };
    // The logs first: when Windows shuts down there are only three seconds, and handing the fans back can take longer.
    energy.save();
    plug_log.save();
    minutes.save();
    // Every fan back before the connection closes (the bridge would do it too – this way the log says so).
    controller.release_all(&mut Through(b));
    result
}

/// The conversions of `detail_window.json`, read again when the file has changed (a look at its time each round).
#[derive(Default)]
struct Conversions {
    read: Option<SystemTime>,
    list: Vec<content::Conversion>,
}

impl Conversions {
    fn current(&mut self) -> &[content::Conversion] {
        let file = content::file();
        let changed = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
        if changed != self.read {
            self.read = changed;
            match std::fs::read_to_string(&file).map_err(|e| e.to_string()).and_then(|t| content::conversions(&t)) {
                Ok(list) => {
                    self.list = list;
                    if !self.list.is_empty() {
                        app::log(&format!("conversions for {} motherboard(s) from {}", self.list.len(), file.display()));
                    }
                }
                // Half saved or a typo: said in the log, the conversions read before stay until the file is right.
                Err(e) => app::log(&format!("conversions in {}: {e}", file.display())),
            }
        }
        &self.list
    }
}

/// Whether the window's view shows a device's values.
fn shows(want: &link::Want, device: &str) -> bool {
    match want.view.as_str() {
        "fans" => device == "gpu" || device == "motherboard",
        "health" => device == "drive",
        _ => want.devices.as_ref().is_none_or(|d| d.iter().any(|x| x == device)),
    }
}

/// Whether the GPU's temperature and power are the driver's alone – with no value from it there is none, and the fans that
/// follow it go back to automatic. LHM is no way round a driver that does not answer: it keeps its last value then, without an
/// error, so a fan would follow a temperature that no longer changes; and beside an AMD GPU it may mean that one.
fn asks_nvml(sensor: &str, known: bool, connected: bool) -> bool {
    known && (!connected || sensor == "auto" || sensor == "GPU Core")
}

/// The ids of the Nvidia card's values by (type, name) – for NVML's values (`Nvml::values`), which have no ids.
fn card_ids(hardware: &[Hardware]) -> HashMap<(String, String), String> {
    let mut ids = HashMap::new();
    if let Some(card) = hardware.iter().find(|h| h.kind == "GpuNvidia" && h.parent.is_none()) {
        for s in &card.sensors {
            ids.entry((s.kind.clone(), s.name.clone())).or_insert_with(|| s.id.clone());
        }
    }
    ids
}

/// The monitor's own values for the window, with their minimum and maximum: the estimate, the plug's power while
/// it is known and the game's frames per second while one runs.
fn own_values(history: &History, estimate: f64, plug: Option<f64>, fps: Option<f64>) -> Vec<Sensor> {
    let one = |id: &str, kind: &str, value: f64| {
        let (min, max) = history.min_max(id).unzip();
        let since = history.since(id).filter(|t| *t > history.started);
        Sensor { id: id.to_string(), kind: kind.into(), name: id.to_string(), value, control: None, min, max, since }
    };
    let mut out = vec![one(link::OWN_ESTIMATE, "Power", estimate)];
    if let Some(w) = plug {
        out.push(one(link::OWN_PLUG, "Power", w));
    }
    if let Some(f) = fps {
        out.push(one(link::OWN_FPS, "Fps", f));
    }
    out
}

/// The traffic light of a temperature.
fn level(value: Option<f64>, warn: u32, hot: u32) -> Health {
    match value {
        None => Health::Unknown,
        Some(v) if v >= hot as f64 => Health::Bad,
        Some(v) if v >= warn as f64 => Health::Warn,
        Some(_) => Health::Ok,
    }
}

/// The live displays, always in this order: the n-th one is always the same tray icon (uid 2 + n), so Windows keeps
/// each where the user dragged it. Which one stands left is `icon_order`, read from the taskbar (`arranged`).
pub const LIVE: [&str; 2] = ["cpu", "gpu"];

/// `gpu`: `None` = this PC has no GPU temperature (no icon, nothing in the line).
fn running_report(s: &Settings, cpu: Option<f64>, gpu: Option<Option<f64>>, summary: String, plug: PlugView) -> Report {
    let shown = |v: Option<f64>| v.map_or("–".to_string(), |v| format!("{v:.0} °C"));
    // value, warn, hot, stripe – `None`: this PC has no such temperature.
    let of = |kind: &str| match kind {
        "cpu" => Some((cpu, s.cpu_warn_temp, s.cpu_hot_temp, STRIPE_CPU)),
        _ => gpu.map(|gpu| (gpu, s.gpu_warn_temp, s.gpu_hot_temp, STRIPE_GPU)),
    };
    let red = |value: Option<f64>, hot: u32| value.is_some_and(|v| v >= hot as f64);
    // The line in the order of the icons in the taskbar.
    let parts: Vec<String> = s.icon_order.iter().filter(|k| LIVE.contains(&k.as_str())).filter_map(|k| of(k).map(|(value, _, hot, _)| {
        let text = format!("{} {}", k.to_uppercase(), shown(value));
        if red(value, hot) { t!("status.too_hot", temperature = text) } else { text }
    })).collect();
    // With or without the numbers in the taskbar.
    let too_hot = LIVE.iter().filter_map(|k| of(k)).any(|(value, _, hot, _)| red(value, hot));
    let live = if s.taskbar_temps {
        let wanted = |kind: &str| !LIVE.contains(&s.taskbar_which.as_str()) || s.taskbar_which == kind;
        // One that is not wanted has no text: it gets no icon, and the other one keeps its own.
        LIVE.iter().filter_map(|k| Some((k, of(k)?))).map(|(kind, (value, warn, hot, stripe))| if !wanted(kind) { Live::default() } else { Live { text: value.map_or("--".to_string(), |v| format!("{v:.0}")), state: level(value, warn, hot), stripe: Some(stripe), ..Live::default() } }).collect()
    } else {
        vec![]
    };
    Report { phase: Phase::Running, message: t!("message.running"), temps: parts.join("  ·  "), too_hot, power_summary: Some(summary), live, plug: (s.plug).then_some(plug) }
}

/// The power line on the page: now, today, this month, in total. With a plug its measured values (the whole desk),
/// beside the PC's estimate.
fn summary(s: &Settings, estimate: f64, cpu_gpu: f64, plug: Option<f64>, energy: &EnergyLog, plug_log: &PlugLog) -> String {
    let mut parts = vec![];
    match plug {
        Some(desk) => {
            parts.push(t!("page.power.desk_now", watts = energy::num(desk, 0)));
            parts.push(t!("page.power.cpu_gpu_now", watts = energy::num(cpu_gpu.min(desk), 0)));
            parts.push(t!("page.power.rest_now", watts = energy::num((desk - cpu_gpu).max(0.0), 0)));
        }
        None => parts.push(t!("page.power.now", watts = energy::num(estimate, 0))),
    }
    let totals = energy::totals_of(&energy.hours, s.plug.then_some(&plug_log.hours), &energy::today());
    let price = crate::parse_price(&s.energy_price).unwrap_or(0.0);
    let cost = |wh: f64| format!("{} {}", energy::num(wh / 1000.0 * price, 2), s.energy_currency.trim()).trim().to_string();
    for (id, wh) in [("page.power.today", totals.today), ("page.power.month", totals.month), ("page.power.all", totals.all)] {
        if wh > 0.0 {
            parts.push(t!(id, energy = energy::fmt_kwh(wh), cost = cost(wh)));
        }
    }
    if let Some(since) = totals.since.filter(|_| totals.all > 0.0) {
        parts.push(t!("page.power.since", since = energy::fmt_date(&since)));
    }
    if totals.all == 0.0 {
        parts.push(if s.energy_logging { t!("page.power.nothing_yet") } else { t!("page.power.off") });
    }
    parts.join("  ·  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frozen or another card's temperature is worse than none: LHM only for a sensor NVML lacks, and only while the driver
    /// answers – or on a PC without an Nvidia card.
    #[test]
    fn no_way_round_a_driver_that_does_not_answer() {
        for sensor in ["auto", "GPU Core"] {
            assert!(asks_nvml(sensor, true, true) && asks_nvml(sensor, true, false) && !asks_nvml(sensor, false, false));
        }
        assert!(!asks_nvml("GPU Hot Spot", true, true) && asks_nvml("GPU Hot Spot", true, false) && !asks_nvml("GPU Hot Spot", false, false));
    }

    /// Found again by its serial number – but an exchanged plug is found too, after a few minutes.
    #[test]
    fn a_new_plug_is_found_after_the_old_one_is_gone() {
        let mut p = PlugState { serial: "A".into(), ..PlugState::new() };
        assert_eq!(p.whom(), "A");
        p.missed = LOOKS_FOR_KNOWN - 1;
        assert_eq!(p.whom(), "A");
        p.missed += 1;
        assert_eq!(p.whom(), "");
    }

    #[test]
    fn efficient_only_while_nobody_waits_for_it() {
        assert_eq!([(false, false), (true, false), (false, true), (true, true)].map(|(window, fans)| efficient("auto", window, fans)), [true, false, false, false]);
        assert!(efficient("on", true, true) && !efficient("off", false, false));
    }


    /// The real thing on a PC that is set up: `cargo test real -- --ignored --nocapture`. Starts the bridge through
    /// its task, reads like the monitor does, looks for the plug – and sets no fan.
    #[test]
    #[ignore]
    fn real_bridge_and_plug() {
        kit::texts!();
        kit::i18n::set_language("en");
        let b = Bridge::start().expect("the bridge – is it set up?");
        let opened = b.ask(json!({"cmd": "open", "groups": sensors::FAST_GROUPS})).unwrap();
        assert_eq!(opened["elevated"].as_bool(), Some(true));
        let r = Reading::parse(&b.ask(json!({"cmd": "read", "types": sensors::types("cpu")})).unwrap());
        let cpu = r.temperature("cpu", &sensors::priority("auto", &sensors::CPU_SENSORS));
        println!("CPU {cpu:?} °C, package {:?} W", r.cpu_power());
        assert!(cpu.is_some_and(|t| t > 15.0), "a real CPU temperature needs admin rights");
        let nvml = Nvml::open();
        println!("GPU (NVML) {:?} °C, {:?} W", nvml.as_ref().and_then(Nvml::temperature), nvml.as_ref().and_then(Nvml::power));
        b.ask(json!({"cmd": "open", "groups": sensors::LATER_GROUPS})).unwrap();
        let started = Instant::now();
        let all = loop {
            let all = Reading::parse(&b.ask(json!({"cmd": "read"})).unwrap());
            if !all.opening || started.elapsed() > Duration::from_secs(30) {
                break all;
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        println!("devices {:?} after {:.1} s", all.devices(), started.elapsed().as_secs_f64());
        for f in all.fans() {
            println!("fan {} {} – {:?} / {:?} – {}..{} %", f.kind, f.name, f.control_ids, f.fan_ids, f.minimum, f.maximum);
        }
        assert!(all.fans().iter().any(|f| f.kind == "gpu"));
        let drives = b.ask(json!({"cmd": "drives"})).unwrap();
        println!("{} drives", drives["drives"].as_array().map_or(0, Vec::len));
        drop(b);
        let found = plug::discover(Duration::from_secs(2), "");
        println!("plug: {found:?}");
        if let Some((ip, info)) = found {
            let mut p = Plug::new(ip);
            println!("{} – {:?} – {:?}", info.name(), p.values(), p.info());
        }
    }

    #[test]
    fn the_line_and_the_taskbar() {
        kit::texts!();
        kit::i18n::set_language("en");
        let s = Settings { taskbar_temps: true, icon_order: vec!["gpu".into(), "cpu".into()], ..Settings::default() };
        let r = running_report(&s, Some(52.4), Some(Some(84.0)), String::new(), PlugView::default());
        // The line follows the order in the taskbar; the icons themselves always come CPU, GPU – each its own uid.
        assert_eq!(r.temps, "GPU 84 °C (too hot)  ·  CPU 52 °C");
        assert_eq!(r.live.iter().map(|l| (l.text.as_str(), l.state, l.stripe)).collect::<Vec<_>>(), vec![("52", Health::Ok, Some(STRIPE_CPU)), ("84", Health::Bad, Some(STRIPE_GPU))]);
        // Only one of them: the other has no text, so the GPU's number stays the second icon. The line has both.
        for (which, texts) in [("both", ["52", "84"]), ("cpu", ["52", ""]), ("gpu", ["", "84"]), ("nonsense", ["52", "84"])] {
            let r = running_report(&Settings { taskbar_which: which.into(), ..s.clone() }, Some(52.4), Some(Some(84.0)), String::new(), PlugView::default());
            assert_eq!(r.live.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), texts, "{which}");
            assert_eq!(r.temps, "GPU 84 °C (too hot)  ·  CPU 52 °C");
        }
        // Without a GPU temperature (Intel onboard graphics): only the CPU; off: no live displays.
        let r = running_report(&Settings::default(), None, None, String::new(), PlugView::default());
        assert_eq!((r.temps.as_str(), r.live.len()), ("CPU –", 0));
    }

    /// From the red limit on the program reports red: the Toolbox's alarm hangs on that. Yellow is no trouble, and neither is a
    /// temperature that is missing.
    #[test]
    fn too_hot_is_red() {
        kit::texts!();
        kit::i18n::set_language("en");
        // Also without the numbers in the taskbar.
        for taskbar_temps in [false, true] {
            let s = Settings { taskbar_temps, cpu_warn_temp: 80, cpu_hot_temp: 90, gpu_warn_temp: 75, gpu_hot_temp: 83, ..Settings::default() };
            let of = |cpu, gpu| {
                let r = running_report(&s, cpu, gpu, String::new(), PlugView::default());
                (r.health(), r.line())
            };
            assert_eq!(of(Some(89.9), Some(Some(82.9))).0, Health::Ok);
            assert_eq!(of(Some(90.0), Some(Some(40.0))), (Health::Bad, "CPU 90 °C (too hot)  ·  GPU 40 °C".into()));
            assert_eq!(of(Some(50.0), Some(Some(83.0))), (Health::Bad, "CPU 50 °C  ·  GPU 83 °C (too hot)".into()));
            assert_eq!(of(Some(97.0), None), (Health::Bad, "CPU 97 °C (too hot)".into()));
            assert_eq!(of(None, Some(None)).0, Health::Ok);
        }
    }

    /// A plug that takes long does not hold up the round; its answer comes in a later one, once.
    #[test]
    fn a_slow_plug_does_not_hold_up_the_monitor() {
        kit::texts!();
        let (go, wait) = channel::<()>();
        let mut kwh = 0.0;
        let mut r = PlugReader::over(move |q| {
            wait.recv().ok();
            kwh += 1.0;
            let values = plug::Values { kwh, ..Default::default() };
            PlugAnswer { values: Some((values, SystemTime::now())), view: PlugView { line: q.address.clone(), health: Health::Ok, watts: Some(5.0) }, name: "its own".into() }
        });
        let at = |address: &str| PlugQuestion { address: address.into(), ..Default::default() };
        let counter = |v: Option<(plug::Values, SystemTime)>| v.map(|v| v.0.kwh);
        // Nothing comes: the first round waits a moment, the next ones not at all.
        let t = Instant::now();
        assert_eq!(counter(r.read(at("a"))), None);
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
        assert_eq!((r.view.watts, r.view.health), (None, Health::Unknown));
        let t = Instant::now();
        for _ in 0..5 {
            assert_eq!(counter(r.read(at("a"))), None);
        }
        assert!(t.elapsed() < PLUG_WAIT, "{:?}", t.elapsed());
        // It answers: taken once, the view stays.
        go.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(counter(r.read(at("a"))), Some(1.0));
        assert_eq!((r.view.line.as_str(), r.name.as_str()), ("a", "its own"));
        assert_eq!(counter(r.read(at("a"))), None);
        assert_eq!(r.view.watts, Some(5.0));
        // Another address meanwhile: the late answer about the old one counts for nothing.
        go.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(counter(r.read(at("b"))), None);
        assert_eq!((r.view.watts, r.name.as_str()), (None, ""));
        go.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(counter(r.read(at("b"))), Some(3.0));
        assert_eq!(r.view.line, "b");
    }
}
