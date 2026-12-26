//! Between the monitor and its detail window – two processes of the same exe (Toolbox\DESIGN.md 5, "the roles of
//! an exe"): the monitor runs all day and talks to the bridge; the window is started on a click, gets what it
//! shows from the monitor and ends when it is closed, giving all its memory back.
//!
//! One pipe, `windows-toolbox.hardware_monitor.window`, served by the monitor; one JSON object per line. The window
//! says what it shows (`Want`) – the monitor then reads that each round and sends a `State`. Without a window the
//! monitor reads only what the taskbar needs.


use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::sensors::Hardware;

/// The window's pipe, as `kit::ipc` names it.
pub const PIPE: &str = "hardware_monitor.window";
/// The internal argument the monitor starts the window with: `--window [tab]`.
pub const ARGUMENT: &str = "--window";

/// What the window shows right now – and so what the monitor reads for it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Want {
    /// "list" (values of `devices`), "overview" (the tiles: values of `devices` and the drives' health), "power",
    /// "fans", "health" (the drives' health and their values), "hardware_data" (only the drives' health, for their
    /// fields), "displays" (nothing: the window reads them itself), or "" (nothing: minimized).
    pub view: String,
    /// For "list" and "overview": the devices – `None` = all ("all" tab).
    #[serde(default)]
    pub devices: Option<Vec<String>>,
}

impl Want {
    /// The LHM hardware types the monitor asks the bridge for; `None` = everything.
    pub fn types(&self) -> Option<Vec<&'static str>> {
        let devices: Vec<&str> = match self.view.as_str() {
            "list" | "overview" => self.devices.as_ref()?.iter().map(String::as_str).collect(),
            "fans" => vec!["gpu", "motherboard"],
            "health" => vec!["drive"],
            _ => vec![],
        };
        Some(devices.iter().flat_map(|d| crate::sensors::types(d).iter().copied()).collect())
    }

    pub fn anything(&self) -> bool {
        !self.view.is_empty()
    }
}

/// Window → monitor.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToMonitor {
    Want(Want),
    /// One fan's settings changed in the curve editor (`fan_control` in the monitor's file).
    Fan { id: String, config: Value },
    /// A motherboard header's name ("" = LHM's again).
    FanName { id: String, name: String },
    /// A name for a device of the tab "Hardware data" ("" = the original one again): its key, what Windows calls it, and
    /// whether another device is called the same (`device_names.rs`).
    DeviceName { key: String, name: String, original: String, twin: bool },
    /// A motherboard header marked as CPU fan, or not any more.
    CpuFan { id: String, on: bool },
    /// "Boost": this fan at 100 % for `fans::BOOST`, then as set again.
    Boost { id: String },
    /// A motherboard header marked as pump, or not any more.
    Pump { id: String, on: bool },
    /// "Check" / "Check all": these headers 100 %, then 40 %, their speed measured (`fans::Controller::check`).
    Check { ids: Vec<String> },
    /// The privacy switch in the window's header: on or off (not "toggle" – two quick clicks stay right).
    Privacy { on: bool },
    /// Size and position when the window closes: "WxH+X+Y" in pixels (the format of the Python version).
    Geometry { value: String },
    /// The values whose last hour the window shows (sensor ids, `OWN_*`) – sent each round until it says otherwise.
    History { ids: Vec<String> },
    /// "Reset": the minimum and maximum of these values start again from now – all of them if `ids` is empty.
    Reset { ids: Vec<String> },
}

/// Values of the monitor's own that have a minimum, maximum and history like the sensors: the power at the plug and
/// the estimate.
pub const OWN_PLUG: &str = "own/plug";
pub const OWN_ESTIMATE: &str = "own/estimate";
/// The game's frames per second while the FPS tile is shown.
pub const OWN_FPS: &str = "own/fps";

/// Monitor → window.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToWindow {
    State(Box<State>),
    /// Come to the front – on this tab if given (a second click, or "Show chart" on the page).
    Front { tab: Option<String> },
}

/// The settings the window needs.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Settings {
    pub language: String,
    pub theme: String,
    pub zoom: f32,
    pub cpu_warn_temp: u32,
    pub cpu_hot_temp: u32,
    pub gpu_warn_temp: u32,
    pub gpu_hot_temp: u32,
    /// The temperatures chosen for the taskbar ("auto" or a sensor name) – the overview shows the same.
    #[serde(default)]
    pub cpu_sensor: String,
    #[serde(default)]
    pub gpu_sensor: String,
    pub privacy_mode: bool,
    /// "WxH+X+Y" or "".
    pub window: String,
    pub energy_logging: bool,
    /// For the Power tab's "Now" help: the estimate's two settings.
    pub energy_other_watts: u32,
    pub energy_psu_efficiency: u32,
    pub energy_price: f64,
    pub energy_currency: String,
    pub plug: bool,
    /// The Power tab's chart: "bars" or "line".
    #[serde(default)]
    pub power_chart: String,
    /// The names given to devices, by their key.
    #[serde(default)]
    pub device_names: crate::device_names::DeviceNames,
}

/// One controllable fan and what the control does with it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Fan {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub control_ids: Vec<String>,
    pub fan_ids: Vec<String>,
    pub minimum: f64,
    pub maximum: f64,
    pub software: bool,
    pub pct: Option<f64>,
    pub note: Option<String>,
    /// The name given to it in the tab "Fans" ("" = none; `name` is LHM's).
    #[serde(default)]
    pub label: String,
    /// Marked as CPU fan.
    #[serde(default)]
    pub cpu: bool,
    /// Marked as pump.
    #[serde(default)]
    pub pump: bool,
    /// A pump that stopped (0 rpm after turning – `fans::PumpWatch`).
    #[serde(default)]
    pub stopped: bool,
    /// Its last check (`note` is "check" while one runs).
    #[serde(default)]
    pub check: Option<crate::fans::CheckResult>,
    /// Its entry of `fan_control` (missing = the defaults).
    pub config: Option<Value>,
}

/// The power right now.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Power {
    pub estimate: f64,
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
    pub battery: Option<f64>,
    /// Measured by the smart plug.
    pub plug: Option<f64>,
    pub plug_name: String,
    /// Today so far in Wh: measured at the plug if there is one, else the estimate; `None` while logging is off.
    #[serde(default)]
    pub today: Option<f64>,
}

/// One round of the monitor, for the window.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct State {
    pub settings: Settings,
    /// The taskbar's temperatures, in the taskbar's order; a kind without a temperature is left out.
    pub temps: Vec<(String, Option<f64>)>,
    /// What was read for the window this round; `None` = nothing for it (yet).
    pub hardware: Option<Vec<Hardware>>,
    /// The `Want` this reading answers.
    pub answers: Want,
    /// The rest of the hardware is still being opened (the first seconds after the start).
    pub loading: bool,
    /// The devices this PC has sensors for – known once everything is open.
    pub present: Option<Vec<String>>,
    pub power: Power,
    /// The logs, for the chart – only while it is shown.
    pub hours: Option<crate::energy::Hours>,
    pub plug_hours: Option<crate::energy::Hours>,
    /// The last hour per minute (`energy::MinuteLog`) – only while the Power tab is shown.
    #[serde(default)]
    pub minutes: Option<crate::energy::Hours>,
    #[serde(default)]
    pub plug_minutes: Option<crate::energy::Hours>,
    pub fans: Vec<Fan>,
    /// The last drive health reading (the bridge's `drives` answer) – only while the drives or the overview are shown.
    pub drives: Option<Value>,
    /// The drives' logged days (`drive_log`), for the forecast – with `drives`.
    #[serde(default)]
    pub drive_days: Option<std::collections::BTreeMap<String, Vec<crate::drive_log::Day>>>,
    /// When the monitor started (seconds since 1970): the minimum and maximum count from then until a reset.
    #[serde(default)]
    pub started: u64,
    /// The last hour of the values the window asked for (`ToMonitor::History`).
    #[serde(default)]
    pub history: Vec<crate::history::Series>,
    /// The monitor's own values (`OWN_PLUG`, `OWN_ESTIMATE`) with their minimum and maximum.
    #[serde(default)]
    pub own: Vec<crate::sensors::Sensor>,
    /// The Nvidia card straight from its driver: why the clock is held back, power limit, PCIe link (the GPU tab's
    /// box) – `None` without one.
    #[serde(default)]
    pub gpu: Option<crate::nvml::Facts>,
    /// A Ryzen's PPT, TDC and EDC from its SMU (the CPU tab's box) – only while the CPU tab is shown.
    #[serde(default)]
    pub ryzen: Option<crate::ryzen::Limits>,
    /// The game and its frames per second (the overview's FPS tile) – while the switch is on and one runs.
    #[serde(default)]
    pub game: Option<crate::fps::Game>,
    /// Not sent: the window works it out from `settings.device_names` – the names for the devices of the other tabs.
    #[serde(skip)]
    pub names: crate::device_names::Headings,
}
