//! Fan control: curves (temperature → %) for the graphics card's fans and the motherboard's fan headers – like the
//! fan curve in MSI Afterburner. Ported from the Python version, with the same rules and the same
//! settings (`fan_control`, now in `data\settings.json`), so its curves carried over.
//!
//! One item per graphics card (all its fans follow one curve) and one per motherboard fan header. Per item: mode
//! "auto" (not controlled – the default), "curve" or "fixed", the source temperature ("gpu", "cpu" or "max") and
//! the curve points [[°C, %], …] or the fixed %.
//!
//! Safety:
//!   - Only items switched to "curve" or "fixed" are touched; everything else stays as without this program.
//!   - At or above the red limit of the traffic light (gpu_hot_temp / cpu_hot_temp) a controlled fan runs at 100 %.
//!   - No temperature (sensor gone) or an error → the fan is handed back to the card or the BIOS.
//!   - When the monitor ends – or crashes – the bridge loses its connection and hands every fan back itself.
//!   - The last resort is the bridge's own: far above the red limits it hands every fan back by itself and refuses to set
//!     any (`TOO_HOT`, bridge\Emergency.cs) – in case this program hangs or its curve is far too low. The controller then
//!     leaves the fans alone and asks again every TRY_AGAIN.
//!   - Hysteresis: a fan only slows down again once the temperature has dropped HYSTERESIS °C below the value at
//!     which it was last sped up – otherwise it would hum up and down with every degree. Only on a curve, and only
//!     while its settings stay the same: a value the user sets (fixed, or a changed curve) counts at once.
//!   - No fan runs slower than the minimum the bridge tells (`FanItem::minimum`): 30 % for the motherboard's headers, which the
//!     bridge itself keeps to whatever it is asked (`Least` in LhmBridge.cs), its driver's for a graphics card. Saved settings below
//!     it stay as they are and are raised when they are applied. A fan stands still only in Auto, if the BIOS or the card wants it.
//!   - A header marked as pump never runs below PUMP_MIN while the monitor drives it, is left out of "Check", and
//!     `PumpWatch` notices when it stops.
//!
//! "Check": a header 5 s at 100 %, then 5 s at 40 %, its speed measured in both – does it follow the control? A
//! 3-pin fan on a header set to PWM, for one, keeps its speed (the BIOS can switch such a header to DC).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

/// Between two adjustments while a fan is controlled (the icons are measured that often too).
pub const INTERVAL: Duration = Duration::from_secs(2);
const HYSTERESIS: f64 = 3.0;
/// Set the speed again anyway – after sleep the driver may have taken over again.
const REAPPLY: Duration = Duration::from_secs(30);
/// The start of the bridge's answer while it has handed the fans back because of the heat (`TooHot` in LhmBridge.cs).
pub const TOO_HOT: &str = "too hot: ";
/// After such an answer: the next try. The bridge itself waits until it has cooled down for a minute.
const TRY_AGAIN: Duration = Duration::from_secs(30);
pub const MAX_POINTS: usize = 8;
/// "Boost": a fan at 100 % this long – to hear which one it is.
pub const BOOST: Duration = Duration::from_secs(5);
/// A pump: never slower than this while the monitor drives it (pumps should not run slowly).
pub const PUMP_MIN: f64 = 60.0;
/// "Check": each of its two steps (100 %, then CHECK_LOW) lasts this long.
pub const CHECK_STEP: Duration = Duration::from_secs(5);
pub const CHECK_LOW: f64 = 40.0;
/// From this long into a step on, the speed counts – a fan needs a moment to get there.
const CHECK_SETTLE: Duration = Duration::from_secs(3);
/// A pump counts as stopped after this many readings in a row at 0 rpm (one can be a glitch).
const STILL_READINGS: u32 = 3;

/// A fan (or all fans of a graphics card) that can be controlled.
#[derive(Debug, Clone, PartialEq)]
pub struct FanItem {
    /// LHM identifier: of the graphics card or of the motherboard's control sensor.
    pub id: String,
    /// "gpu" or "case".
    pub kind: String,
    pub name: String,
    /// The Control sensors the bridge sets.
    pub control_ids: Vec<String>,
    /// The speed sensors (RPM, for the window).
    pub fan_ids: Vec<String>,
    /// The slowest speed the bridge sets.
    pub minimum: f64,
    pub maximum: f64,
}

/// One item's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub mode: String,
    pub source: String,
    pub curve: Vec<[i64; 2]>,
    pub fixed: i64,
}

impl Config {
    /// Quieter than most factory curves, 100 % before it gets critical.
    pub fn default_for(kind: &str) -> Config {
        let curve = if kind == "gpu" { vec![[40, 30], [60, 40], [70, 55], [78, 75], [83, 100]] } else { vec![[40, 30], [60, 35], [70, 50], [80, 75], [88, 100]] };
        Config { mode: "auto".into(), source: if kind == "gpu" { "gpu" } else { "cpu" }.into(), curve, fixed: 50 }
    }

    /// The item's entry of `fan_control` over its defaults; what is invalid keeps the default (`clean_config`).
    pub fn from_settings(kind: &str, entry: Option<&Value>) -> Config {
        let mut c = Config::default_for(kind);
        let Some(e) = entry.and_then(Value::as_object) else { return c };
        if let Some(m) = e.get("mode").and_then(Value::as_str).filter(|m| ["auto", "curve", "fixed"].contains(m)) {
            c.mode = m.into();
        }
        if let Some(s) = e.get("source").and_then(Value::as_str).filter(|s| ["gpu", "cpu", "max"].contains(s)) {
            c.source = s.into();
        }
        if let Some(points) = e.get("curve").and_then(Value::as_array) {
            let parsed: Option<Vec<[i64; 2]>> = points
                .iter()
                .map(|p| {
                    let p = p.as_array()?;
                    let (t, pct) = (p.first()?.as_i64()?, p.get(1)?.as_i64()?);
                    (p.len() == 2 && (0..=110).contains(&t) && (0..=100).contains(&pct)).then_some([t, pct])
                })
                .collect();
            if let Some(mut points) = parsed.filter(|p| (2..=MAX_POINTS).contains(&p.len())) {
                points.sort();
                c.curve = points;
            }
        }
        if let Some(f) = e.get("fixed").and_then(Value::as_i64).filter(|f| (0..=100).contains(f)) {
            c.fixed = f;
        }
        c
    }
}

/// % of the curve at `temp`: linear between the points, flat before the first and after the last one.
pub fn curve_value(points: &[[i64; 2]], temp: f64) -> f64 {
    let mut p = points.to_vec();
    p.sort();
    let Some(first) = p.first() else { return 100.0 };
    if temp <= first[0] as f64 {
        return first[1] as f64;
    }
    for w in p.windows(2) {
        let ([t0, p0], [t1, p1]) = (w[0], w[1]);
        if temp <= t1 as f64 {
            return if t1 == t0 { p1 as f64 } else { p0 as f64 + (p1 - p0) as f64 * (temp - t0 as f64) / (t1 - t0) as f64 };
        }
    }
    p[p.len() - 1][1] as f64
}

/// What one item is doing – for the window and the page.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    /// We drive it right now.
    pub software: bool,
    pub pct: Option<f64>,
    /// The temperature at which `pct` was chosen – the reference of the hysteresis.
    temp: Option<f64>,
    time: Option<Instant>,
    /// "hot", "no_temperature", "error", "boost", "check", "too_hot" (the bridge has taken the fans back).
    pub note: Option<String>,
    /// The settings `pct` was chosen with – changed ones are no case for the hysteresis.
    config: Option<Config>,
}

/// What the controller asks the bridge to do.
pub trait Fans {
    fn set(&mut self, ids: &[String], pct: f64) -> Result<(), String>;
    fn release(&mut self, ids: &[String]) -> Result<(), String>;
}

/// Thresholds of the traffic light: (cpu_hot_temp, gpu_hot_temp).
pub type Hot = (f64, f64);

/// What a check measured: the speed at 100 % and at CHECK_LOW (rpm; `None` = no speed sensor gave one).
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct CheckResult {
    pub high: Option<f64>,
    pub low: Option<f64>,
}

impl CheckResult {
    /// "follows" (slower at 40 %), "fixed" (turns, but the same either way), "still" (does not turn) or "unknown".
    pub fn verdict(&self) -> &'static str {
        match (self.high, self.low) {
            (Some(h), Some(l)) if h < 100.0 && l < 100.0 => "still",
            (Some(h), Some(l)) if l <= h * 0.85 => "follows",
            (Some(_), Some(_)) => "fixed",
            _ => "unknown",
        }
    }
}

/// A check under way.
#[derive(Debug, Clone, Default)]
struct Check {
    /// 0 = 100 %, 1 = CHECK_LOW.
    step: u8,
    /// Since when the step's speed is set (`None` = not yet).
    since: Option<Instant>,
    high: Option<f64>,
    low: Option<f64>,
}

/// Whether the bridge cannot read something the fans depend on (`Reading::blind`): they are back with the board then. It counts for
/// TRY_AGAIN after the last such reading – a device that fails every other time must not make the fans go to and fro.
#[derive(Default)]
pub struct Blind(Option<Instant>);

impl Blind {
    /// One reading. True: it is just over.
    pub fn see(&mut self, blind: bool, now: Instant) -> bool {
        if blind {
            self.0 = Some(now);
        }
        let over = self.0.is_some_and(|last| now.duration_since(last) >= TRY_AGAIN);
        if over {
            self.0 = None;
        }
        over
    }

    pub fn is(&self) -> bool {
        self.0.is_some()
    }
}

#[derive(Default)]
pub struct Controller {
    pub items: Vec<FanItem>,
    pub state: HashMap<String, State>,
    /// Boosted fans: until when.
    boosts: HashMap<String, Instant>,
    /// Headers marked as pumps (from the settings, each round).
    pub pumps: HashSet<String>,
    checks: HashMap<String, Check>,
    /// The last check of each header.
    pub results: HashMap<String, CheckResult>,
    /// The bridge has handed every fan back because of the heat: not asked again before this.
    refused: Option<Instant>,
    /// Fans that could not be set: when, and with which settings. Left alone for TRY_AGAIN – unless those change.
    failed: HashMap<String, (Instant, Config)>,
}

impl Controller {
    /// Whether any fan should be controlled (or still is) – then the monitor adjusts every INTERVAL.
    pub fn wanted(&self, config: &Map<String, Value>) -> bool {
        !self.boosts.is_empty() || !self.checks.is_empty() || self.state.values().any(|s| s.software) || self.items.iter().any(|i| Config::from_settings(&i.kind, config.get(&i.id)).mode != "auto")
    }

    /// "Boost": the fan at 100 % until `now + BOOST`, then as set again – Auto hands it back.
    pub fn boost(&mut self, id: &str, now: Instant) {
        if self.items.iter().any(|i| i.id == id) {
            self.boosts.insert(id.to_string(), now + BOOST);
        }
    }

    /// "Check": a motherboard header 100 %, then CHECK_LOW, each for CHECK_STEP – not a pump, not the graphics card.
    pub fn check(&mut self, id: &str) {
        if self.items.iter().any(|i| i.id == id && i.kind == "case") && !self.pumps.contains(id) {
            self.boosts.remove(id);
            self.results.remove(id);
            self.checks.insert(id.to_string(), Check::default());
        }
    }

    /// Whether a check of this header is under way.
    #[cfg(test)]
    pub fn checking(&self, id: &str) -> bool {
        self.checks.contains_key(id)
    }

    /// The speeds of this reading (sensor id → rpm) for the checks under way: what a header does once its step has
    /// had CHECK_SETTLE to get there. The reading reflects the speed set the round before.
    pub fn measure(&mut self, speeds: &HashMap<String, f64>, now: Instant) {
        for (id, check) in self.checks.iter_mut() {
            if check.since.is_none_or(|s| now.duration_since(s) < CHECK_SETTLE) {
                continue;
            }
            let Some(item) = self.items.iter().find(|i| &i.id == id) else { continue };
            let Some(rpm) = item.fan_ids.iter().filter_map(|f| speeds.get(f).copied()).reduce(f64::max) else { continue };
            if check.step == 0 {
                check.high = Some(rpm);
            } else {
                check.low = Some(rpm);
            }
        }
    }

    /// The lowest a fan may get: what the bridge allows, for a pump at least PUMP_MIN.
    fn floor(&self, item: &FanItem) -> f64 {
        if self.pumps.contains(&item.id) { item.minimum.max(PUMP_MIN) } else { item.minimum }
    }

    /// One round of a check: sets its step, goes on to the next, ends it. True while it runs.
    fn run_check(&mut self, fans: &mut dyn Fans, item: &FanItem, now: Instant) -> bool {
        let Some(check) = self.checks.get_mut(&item.id) else { return false };
        let state = self.state.entry(item.id.clone()).or_default();
        if check.since.is_some_and(|s| now.duration_since(s) >= CHECK_STEP) {
            if check.step == 0 {
                check.step = 1;
                check.since = None;
            } else {
                let result = CheckResult { high: check.high, low: check.low };
                kit::app::log(&format!("fan check: {} – {:?} rpm at 100 %, {:?} rpm at {CHECK_LOW} %: {}", item.name, result.high, result.low, result.verdict()));
                self.results.insert(item.id.clone(), result);
                self.checks.remove(&item.id);
                // Over: as set again – from scratch, like after a boost.
                state.pct = None;
                state.temp = None;
                state.note = None;
                return false;
            }
        }
        if check.since.is_none() {
            let pct = if check.step == 0 { 100.0 } else { CHECK_LOW }.clamp(item.minimum, item.maximum.max(item.minimum));
            match fans.set(&item.control_ids, pct) {
                Ok(()) => {
                    check.since = Some(now);
                    *state = State { software: true, pct: Some(pct), temp: None, time: Some(now), note: Some("check".into()), config: None };
                }
                Err(e) if e.starts_with(TOO_HOT) => {
                    self.handed_back(&e, now);
                    return false;
                }
                Err(e) => {
                    kit::app::log(&format!("fan {} could not be checked: {e}", item.name));
                    self.checks.remove(&item.id);
                    release(fans, item, state);
                    state.note = Some("error".into());
                    return false;
                }
            }
        }
        true
    }

    /// The bridge has handed every fan back, not only the one just asked for: nothing is ours any more, and a boost or a
    /// check is over.
    fn handed_back(&mut self, why: &str, now: Instant) {
        if self.refused.is_none() {
            kit::app::log(&format!("fan control: the bridge has handed every fan back – {why}"));
        }
        self.refused = Some(now + TRY_AGAIN);
        self.boosts.clear();
        self.checks.clear();
        self.state.clear();
    }

    /// Until the next try: what the page and the window say of each fan.
    fn wait_for_the_bridge(&mut self, config: &Map<String, Value>) {
        self.boosts.clear();
        self.checks.clear();
        for item in &self.items {
            let auto = Config::from_settings(&item.kind, config.get(&item.id)).mode == "auto";
            let note = (!auto).then(|| "too_hot".to_string());
            self.state.insert(item.id.clone(), State { note, ..State::default() });
        }
    }

    /// Adjusts all fans. `temps`: (cpu, gpu) – `None` = unknown.
    pub fn apply(&mut self, fans: &mut dyn Fans, config: &Map<String, Value>, temps: (Option<f64>, Option<f64>), hot: Hot, now: Instant) {
        if self.refused.is_some_and(|until| now < until) {
            return self.wait_for_the_bridge(config);
        }
        self.adjust(fans, config, temps, hot, now);
        match self.refused {
            Some(until) if now < until => self.wait_for_the_bridge(config),
            // Asked again, and not refused.
            Some(_) => {
                kit::app::log("fan control: the bridge lets the fans be set again");
                self.refused = None;
            }
            None => {}
        }
    }

    fn adjust(&mut self, fans: &mut dyn Fans, config: &Map<String, Value>, temps: (Option<f64>, Option<f64>), hot: Hot, now: Instant) {
        // At a red limit each round: the bridge may have taken the fans back in the meantime, and only its answer says so.
        let reapply = if source_temp("max", temps, hot).1 { INTERVAL } else { REAPPLY };
        for item in self.items.clone() {
            if self.run_check(fans, &item, now) {
                continue;
            }
            if self.refused.is_some_and(|until| now < until) {
                return;
            }
            let floor = self.floor(&item);
            let c = Config::from_settings(&item.kind, config.get(&item.id));
            let state = self.state.entry(item.id.clone()).or_default();
            let boosted = self.boosts.get(&item.id).is_some_and(|until| now < *until);
            if boosted {
                if !state.software || state.note.as_deref() != Some("boost") {
                    let pct = 100f64.clamp(floor, item.maximum.max(floor));
                    match fans.set(&item.control_ids, pct) {
                        Ok(()) => {
                            kit::app::log(&format!("fan control: {} boosted ({pct} %)", item.name));
                            *state = State { software: true, pct: Some(pct), temp: None, time: Some(now), note: Some("boost".into()), config: None };
                        }
                        Err(e) if e.starts_with(TOO_HOT) => return self.handed_back(&e, now),
                        Err(e) => {
                            kit::app::log(&format!("fan {} could not be boosted: {e}", item.name));
                            self.boosts.remove(&item.id);
                            release(fans, &item, state);
                            state.note = Some("error".into());
                        }
                    }
                }
                continue;
            }
            if self.boosts.remove(&item.id).is_some() {
                // Over: as set again – from scratch, so the hysteresis does not keep it at 100 %.
                state.pct = None;
                state.temp = None;
                state.note = None;
            }
            if c.mode == "auto" {
                if state.software {
                    release(fans, &item, state);
                }
                state.note = None;
                self.failed.remove(&item.id);
                continue;
            }
            let (temp, is_hot) = source_temp(&c.source, temps, hot);
            let Some(temp) = temp else {
                if state.software {
                    release(fans, &item, state);
                }
                state.note = Some("no_temperature".into());
                continue;
            };
            // Not one that "Check" or "Boost" could set in the meantime: that one goes on as set.
            // Nor while it is hot: then every round counts.
            if !state.software
                && !is_hot
                && self.failed.get(&item.id).is_some_and(|(at, with)| *with == c && now.duration_since(*at) < TRY_AGAIN)
            {
                state.note = Some("error".into());
                continue;
            }
            let target = if is_hot {
                state.note = Some("hot".into());
                100.0
            } else {
                state.note = None;
                if c.mode == "curve" { curve_value(&c.curve, temp) } else { c.fixed as f64 }
            };
            let mut target = target.clamp(floor, item.maximum.max(floor)).round();
            let last = state.pct;
            let settled = c.mode == "curve" && state.config.as_ref() == Some(&c);
            if settled
                && let (Some(last), Some(reference)) = (last, state.temp)
                && target < last
                && temp > reference - HYSTERESIS
            {
                target = last; // not slower yet
            }
            let changed = Some(target) != last;
            let due = state.time.is_none_or(|t| now.duration_since(t) >= reapply);
            if changed || !state.software || due {
                let reference = if changed || state.temp.is_none() { temp } else { state.temp.unwrap_or(temp) };
                match fans.set(&item.control_ids, target) {
                    Ok(()) => {
                        if !state.software {
                            kit::app::log(&format!("fan control: {} taken over ({target} % at {temp:.0} °C)", item.name));
                        }
                        self.failed.remove(&item.id);
                        *state = State { software: true, pct: Some(target), temp: Some(reference), time: Some(now), note: state.note.clone(), config: Some(c.clone()) };
                    }
                    Err(e) if e.starts_with(TOO_HOT) => return self.handed_back(&e, now),
                    Err(e) => {
                        // Said once: a fan that never can would fill the log.
                        if self.failed.insert(item.id.clone(), (now, c.clone())).is_none_or(|(_, with)| with != c) {
                            kit::app::log(&format!("fan {} could not be set to {target} %: {e}", item.name));
                            release(fans, &item, state);
                        } else {
                            let _ = fans.release(&item.control_ids);
                            *state = State::default();
                        }
                        state.note = Some("error".into());
                    }
                }
            }
        }
    }

    /// Every controlled fan back – when the control is switched off or the monitor stops.
    pub fn release_all(&mut self, fans: &mut dyn Fans) {
        for item in self.items.clone() {
            if let Some(state) = self.state.get_mut(&item.id).filter(|s| s.software) {
                release(fans, &item, state);
            }
        }
    }
}

/// Notices a pump that stops: one that was seen turning and then reads 0 rpm STILL_READINGS times in a row. A header
/// that never turned (nothing to measure there) is no alarm.
#[derive(Default)]
pub struct PumpWatch {
    turned: HashSet<String>,
    still: HashMap<String, u32>,
    warned: HashSet<String>,
}

impl PumpWatch {
    /// One reading: the pumps and the speeds (sensor id → rpm). Returns the pumps stopped now and those that stopped
    /// just with this reading (to be told once).
    pub fn watch(&mut self, items: &[FanItem], pumps: &HashSet<String>, speeds: &HashMap<String, f64>) -> (Vec<String>, Vec<String>) {
        let (mut stopped, mut new) = (vec![], vec![]);
        for item in items.iter().filter(|i| pumps.contains(&i.id)) {
            let Some(rpm) = item.fan_ids.iter().filter_map(|f| speeds.get(f).copied()).reduce(f64::max) else { continue };
            if rpm > 0.0 {
                self.turned.insert(item.id.clone());
                self.still.remove(&item.id);
                self.warned.remove(&item.id);
                continue;
            }
            if !self.turned.contains(&item.id) {
                continue;
            }
            let n = self.still.entry(item.id.clone()).or_default();
            *n += 1;
            if *n >= STILL_READINGS {
                stopped.push(item.id.clone());
                if self.warned.insert(item.id.clone()) {
                    new.push(item.id.clone());
                }
            }
        }
        (stopped, new)
    }
}

fn release(fans: &mut dyn Fans, item: &FanItem, state: &mut State) {
    match fans.release(&item.control_ids) {
        Ok(()) => kit::app::log(&format!("fan control: {} handed back", item.name)),
        Err(e) => kit::app::log(&format!("fan {} could not be handed back: {e}", item.name)),
    }
    *state = State { note: state.note.clone(), ..State::default() };
}

/// (temperature, at or above the red limit?) for "gpu", "cpu" or "max".
fn source_temp(source: &str, (cpu, gpu): (Option<f64>, Option<f64>), (cpu_hot, gpu_hot): Hot) -> (Option<f64>, bool) {
    let hot_cpu = cpu.is_some_and(|t| t >= cpu_hot);
    let hot_gpu = gpu.is_some_and(|t| t >= gpu_hot);
    match source {
        "max" => (cpu.into_iter().chain(gpu).reduce(f64::max), hot_cpu || hot_gpu),
        "cpu" => (cpu, hot_cpu),
        _ => (gpu, hot_gpu),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Default)]
    struct Fake {
        set: Vec<(Vec<String>, f64)>,
        released: Vec<Vec<String>>,
        fail: bool,
        too_hot: bool,
        asked: u32,
    }

    impl Fans for Fake {
        fn set(&mut self, ids: &[String], pct: f64) -> Result<(), String> {
            self.asked += 1;
            if self.fail {
                return Err("no".into());
            }
            if self.too_hot {
                return Err(format!("{TOO_HOT}processor 101 °C"));
            }
            self.set.push((ids.to_vec(), pct));
            Ok(())
        }
        fn release(&mut self, ids: &[String]) -> Result<(), String> {
            self.released.push(ids.to_vec());
            Ok(())
        }
    }

    fn gpu() -> FanItem {
        FanItem { id: "/gpu-nvidia/0".into(), kind: "gpu".into(), name: "RTX".into(), control_ids: vec!["c1".into(), "c2".into()], fan_ids: vec![], minimum: 30.0, maximum: 100.0 }
    }

    fn config(entry: Value) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("/gpu-nvidia/0".into(), entry);
        m
    }

    #[test]
    fn the_curve() {
        let c = Config::default_for("gpu").curve;
        assert_eq!(curve_value(&c, 20.0), 30.0);
        assert_eq!(curve_value(&c, 65.0), 47.5);
        assert_eq!(curve_value(&c, 95.0), 100.0);
        assert_eq!(curve_value(&[[50, 20], [50, 80]], 50.0), 20.0);
    }

    #[test]
    fn invalid_settings_keep_the_defaults() {
        let c = Config::from_settings("gpu", Some(&json!({"mode": "loud", "source": "cpu", "curve": [[30, 200], [60, 50]], "fixed": 101})));
        assert_eq!((c.mode.as_str(), c.source.as_str(), c.curve.clone(), c.fixed), ("auto", "cpu", Config::default_for("gpu").curve, 50));
        let c = Config::from_settings("case", Some(&json!({"mode": "curve", "curve": [[70, 60], [30, 20]]})));
        assert_eq!((c.source.as_str(), c.curve.clone()), ("cpu", vec![[30, 20], [70, 60]]), "sorted, the kind's default source");
    }

    #[test]
    fn a_device_that_fails_now_and_then_keeps_the_fans_back() {
        let (mut b, t0) = (Blind::default(), Instant::now());
        let at = |s: u64| t0 + Duration::from_secs(s);
        assert!(!b.see(false, at(0)) && !b.is());
        for s in [2, 6, 10] {
            assert!(!b.see(true, at(s)) && b.is());
            assert!(!b.see(false, at(s + 2)) && b.is());
        }
        assert!(!b.see(false, at(39)) && b.is());
        assert!(b.see(false, at(40)) && !b.is(), "30 s after the last time");
        assert!(!b.see(false, at(42)), "told once");
    }

    #[test]
    fn follows_the_curve_with_hysteresis() {
        let mut c = Controller { items: vec![gpu()], ..Default::default() };
        let mut fake = Fake::default();
        let cfg = config(json!({"mode": "curve", "source": "gpu", "curve": [[40, 30], [80, 70]]}));
        let t0 = Instant::now();
        let hot = (90.0, 83.0);
        assert!(c.wanted(&cfg));
        c.apply(&mut fake, &cfg, (None, Some(60.0)), hot, t0);
        assert_eq!(fake.set.last().unwrap().1, 50.0);
        // 2 °C cooler: not slower yet.
        c.apply(&mut fake, &cfg, (None, Some(58.0)), hot, t0 + INTERVAL);
        assert_eq!(fake.set.len(), 1, "nothing sent – the same speed");
        // 4 °C cooler: slower.
        c.apply(&mut fake, &cfg, (None, Some(56.0)), hot, t0 + INTERVAL * 2);
        assert_eq!(fake.set.last().unwrap().1, 46.0);
        // At the red limit: 100 %.
        c.apply(&mut fake, &cfg, (None, Some(83.0)), hot, t0 + INTERVAL * 3);
        assert_eq!((fake.set.last().unwrap().1, c.state["/gpu-nvidia/0"].note.as_deref()), (100.0, Some("hot")));
        // The sensor is gone: handed back.
        c.apply(&mut fake, &cfg, (None, None), hot, t0 + INTERVAL * 4);
        assert_eq!(fake.released.len(), 1);
        assert!(!c.state["/gpu-nvidia/0"].software);
        // Back to auto: nothing more to do.
        c.apply(&mut fake, &config(json!({"mode": "auto"})), (None, Some(60.0)), hot, t0 + INTERVAL * 5);
        assert!(!c.wanted(&config(json!({"mode": "auto"}))));
    }

    #[test]
    fn a_value_the_user_sets_counts_at_once() {
        let mut c = Controller { items: vec![gpu()], ..Default::default() };
        let mut fake = Fake::default();
        let (t0, hot) = (Instant::now(), (90.0, 83.0));
        // Fixed at 100 %, then back to 34 % at the same temperature: 34 %, not held at 100 by the hysteresis.
        c.apply(&mut fake, &config(json!({"mode": "fixed", "fixed": 100})), (None, Some(43.0)), hot, t0);
        assert_eq!(fake.set.last().unwrap().1, 100.0);
        c.apply(&mut fake, &config(json!({"mode": "fixed", "fixed": 34})), (None, Some(43.0)), hot, t0 + INTERVAL);
        assert_eq!(fake.set.last().unwrap().1, 34.0);
        // A curve made lower: at once too.
        let high = config(json!({"mode": "curve", "source": "gpu", "curve": [[40, 80], [80, 100]]}));
        c.apply(&mut fake, &high, (None, Some(60.0)), hot, t0 + INTERVAL * 2);
        assert_eq!(fake.set.last().unwrap().1, 90.0);
        let low = config(json!({"mode": "curve", "source": "gpu", "curve": [[40, 30], [80, 70]]}));
        c.apply(&mut fake, &low, (None, Some(60.0)), hot, t0 + INTERVAL * 3);
        assert_eq!(fake.set.last().unwrap().1, 50.0);
    }

    #[test]
    fn boost_and_back() {
        let mut c = Controller { items: vec![gpu()], ..Default::default() };
        let mut fake = Fake::default();
        let t0 = Instant::now();
        let hot = (90.0, 83.0);
        // Auto: boosted, then handed back.
        let auto = config(json!({"mode": "auto"}));
        assert!(!c.wanted(&auto));
        c.boost("/gpu-nvidia/0", t0);
        c.boost("nothing", t0);
        assert!(c.wanted(&auto));
        c.apply(&mut fake, &auto, (None, Some(50.0)), hot, t0);
        assert_eq!((fake.set.last().unwrap().1, c.state["/gpu-nvidia/0"].note.as_deref()), (100.0, Some("boost")));
        c.apply(&mut fake, &auto, (None, Some(50.0)), hot, t0 + INTERVAL);
        assert_eq!(fake.set.len(), 1, "set once");
        c.apply(&mut fake, &auto, (None, Some(50.0)), hot, t0 + BOOST);
        assert_eq!(fake.released.len(), 1, "back to the card");
        assert!(!c.wanted(&auto));
        // A curve: back on the curve at once, not held at 100 % by the hysteresis.
        let curve = config(json!({"mode": "curve", "source": "gpu", "curve": [[40, 30], [80, 70]]}));
        c.apply(&mut fake, &curve, (None, Some(60.0)), hot, t0);
        c.boost("/gpu-nvidia/0", t0);
        c.apply(&mut fake, &curve, (None, Some(60.0)), hot, t0 + INTERVAL);
        assert_eq!(fake.set.last().unwrap().1, 100.0);
        c.apply(&mut fake, &curve, (None, Some(60.0)), hot, t0 + BOOST + INTERVAL);
        assert_eq!((fake.set.last().unwrap().1, c.state["/gpu-nvidia/0"].note.as_deref()), (50.0, None));
    }

    fn header(n: u32) -> FanItem {
        FanItem { id: format!("/lpc/c/{n}"), kind: "case".into(), name: format!("Fan #{n}"), control_ids: vec![format!("/lpc/c/{n}")], fan_ids: vec![format!("/lpc/f/{n}")], minimum: 30.0, maximum: 100.0 }
    }

    #[test]
    fn a_check_measures_at_100_and_40_percent_and_hands_back() {
        let mut c = Controller { items: vec![header(2), header(3), gpu()], ..Default::default() };
        let mut fake = Fake::default();
        let auto = Map::new();
        let t0 = Instant::now();
        c.check("/lpc/c/2");
        c.check("/gpu-nvidia/0");
        assert!(c.wanted(&auto) && c.checking("/lpc/c/2") && !c.checking("/gpu-nvidia/0"), "only motherboard headers");
        // The rounds every 2 s; Fan #2 follows the control: 2600 rpm at 100 %, 1200 at 40 %.
        let speeds = |rpm: f64| HashMap::from([("/lpc/f/2".to_string(), rpm)]);
        let mut t = t0;
        let mut round = |c: &mut Controller, fake: &mut Fake, rpm: f64| {
            c.measure(&speeds(rpm), t);
            c.apply(fake, &auto, (Some(50.0), None), (90.0, 83.0), t);
            t += INTERVAL;
        };
        round(&mut c, &mut fake, 900.0);
        assert_eq!((fake.set.last().unwrap().1, c.state["/lpc/c/2"].note.as_deref()), (100.0, Some("check")));
        round(&mut c, &mut fake, 1500.0); // 2 s: still getting there – not counted
        round(&mut c, &mut fake, 2600.0);
        round(&mut c, &mut fake, 2600.0); // 6 s: on to 40 %
        assert_eq!(fake.set.last().unwrap().1, 40.0);
        round(&mut c, &mut fake, 1800.0);
        round(&mut c, &mut fake, 1250.0);
        round(&mut c, &mut fake, 1200.0); // 6 s at 40 %: done, handed back (auto)
        assert!(!c.checking("/lpc/c/2"));
        assert_eq!(c.results["/lpc/c/2"], CheckResult { high: Some(2600.0), low: Some(1200.0) });
        assert_eq!(c.results["/lpc/c/2"].verdict(), "follows");
        assert_eq!(fake.released.last().unwrap(), &vec!["/lpc/c/2".to_string()]);
        assert!(!c.wanted(&auto));
        // The verdicts.
        let r = |high: f64, low: f64| CheckResult { high: Some(high), low: Some(low) }.verdict();
        assert_eq!((r(1100.0, 1090.0), r(0.0, 0.0), r(2600.0, 1200.0)), ("fixed", "still", "follows"));
        assert_eq!(CheckResult { high: None, low: None }.verdict(), "unknown");
    }

    #[test]
    fn a_header_never_below_30_percent_and_its_settings_stay() {
        assert!(include_str!("../bridge/LhmBridge.cs").contains("const float Slowest = 30;"), "the default curve below fits the bridge");
        assert!(Config::default_for("case").curve.iter().all(|p| p[1] >= 30));
        let mut c = Controller { items: vec![header(1), header(2)], ..Default::default() };
        let (mut fake, mut cfg) = (Fake::default(), Map::new());
        cfg.insert("/lpc/c/1".into(), json!({"mode": "fixed", "fixed": 0}));
        cfg.insert("/lpc/c/2".into(), json!({"mode": "curve", "source": "cpu", "curve": [[40, 10], [60, 50]]}));
        assert_eq!(Config::from_settings("case", cfg.get("/lpc/c/2")).curve, [[40, 10], [60, 50]]);
        let t0 = Instant::now();
        c.apply(&mut fake, &cfg, (Some(40.0), None), (90.0, 83.0), t0);
        assert_eq!(fake.set.iter().map(|s| s.1).collect::<Vec<_>>(), [30.0, 30.0]);
        // The curve is raised to the limit, not moved: 40 % at 55 °C, as saved.
        c.apply(&mut fake, &cfg, (Some(55.0), None), (90.0, 83.0), t0 + INTERVAL);
        assert_eq!((fake.set.len(), fake.set[2].1), (3, 40.0));
    }

    #[test]
    fn a_pump_never_below_60_percent_and_never_checked() {
        let mut c = Controller { items: vec![header(1)], ..Default::default() };
        c.pumps.insert("/lpc/c/1".into());
        let mut fake = Fake::default();
        let mut cfg = Map::new();
        cfg.insert("/lpc/c/1".into(), json!({"mode": "fixed", "fixed": 20}));
        c.apply(&mut fake, &cfg, (Some(50.0), None), (90.0, 83.0), Instant::now());
        assert_eq!(fake.set.last().unwrap().1, PUMP_MIN);
        c.check("/lpc/c/1");
        assert!(!c.checking("/lpc/c/1"));
    }

    #[test]
    fn a_pump_that_stops_is_told_once() {
        let items = vec![header(1), header(2)];
        let pumps = HashSet::from(["/lpc/c/1".to_string(), "/lpc/c/2".to_string()]);
        let mut w = PumpWatch::default();
        let speeds = |a: f64, b: f64| HashMap::from([("/lpc/f/1".to_string(), a), ("/lpc/f/2".to_string(), b)]);
        // Pump 2 never turns (nothing to measure there): no alarm. Pump 1 turns, then stops.
        assert_eq!(w.watch(&items, &pumps, &speeds(3000.0, 0.0)), (vec![], vec![]));
        assert_eq!(w.watch(&items, &pumps, &speeds(0.0, 0.0)), (vec![], vec![]), "one reading can be a glitch");
        assert_eq!(w.watch(&items, &pumps, &speeds(0.0, 0.0)), (vec![], vec![]));
        let one = vec!["/lpc/c/1".to_string()];
        assert_eq!(w.watch(&items, &pumps, &speeds(0.0, 0.0)), (one.clone(), one.clone()), "the third: stopped – tell it");
        assert_eq!(w.watch(&items, &pumps, &speeds(0.0, 0.0)), (one.clone(), vec![]), "told once only");
        // Turning again: fine, and told again should it stop once more.
        assert_eq!(w.watch(&items, &pumps, &speeds(2900.0, 0.0)), (vec![], vec![]));
        assert!(w.warned.is_empty());
    }

    #[test]
    fn the_bridge_takes_the_fans_back_and_is_not_fought() {
        assert!(include_str!("../bridge/LhmBridge.cs").contains(&format!("TooHot = \"{TOO_HOT}\"")), "the same words on both sides");
        let mut c = Controller { items: vec![gpu(), header(2), header(3)], ..Default::default() };
        let mut fake = Fake::default();
        let mut cfg = config(json!({"mode": "fixed", "fixed": 40}));
        cfg.insert("/lpc/c/2".into(), json!({"mode": "fixed", "fixed": 40}));
        let (t0, hot, warm, much) = (Instant::now(), (90.0, 83.0), (Some(60.0), Some(60.0)), (Some(101.0), Some(60.0)));
        c.apply(&mut fake, &cfg, warm, hot, t0);
        assert_eq!(fake.asked, 2);
        // Too hot: the bridge has taken them back. The next round finds out, although no speed changes for the card's.
        fake.too_hot = true;
        c.boost("/lpc/c/3", t0);
        c.apply(&mut fake, &cfg, much, hot, t0 + INTERVAL);
        assert_eq!(fake.asked, 3, "one refusal is enough for all");
        let note = |c: &Controller, id: &str| c.state[id].note.clone();
        assert_eq!((note(&c, "/gpu-nvidia/0").as_deref(), note(&c, "/lpc/c/2").as_deref(), note(&c, "/lpc/c/3")), (Some("too_hot"), Some("too_hot"), None));
        assert!(c.state.values().all(|s| !s.software) && fake.released.is_empty(), "nothing is ours, nothing to hand back");
        // Left alone, then asked once.
        for n in 2..16 {
            c.apply(&mut fake, &cfg, much, hot, t0 + INTERVAL * n);
        }
        assert_eq!(fake.asked, 3);
        c.apply(&mut fake, &cfg, much, hot, t0 + INTERVAL + TRY_AGAIN);
        assert_eq!((fake.asked, note(&c, "/lpc/c/2").as_deref()), (4, Some("too_hot")));
        // Cooled down: the bridge takes them again, and the fans run as set.
        fake.too_hot = false;
        c.apply(&mut fake, &cfg, warm, hot, t0 + INTERVAL + TRY_AGAIN * 2);
        assert_eq!((fake.asked, note(&c, "/lpc/c/2"), c.state["/lpc/c/2"].pct), (6, None, Some(40.0)));
        assert!(c.refused.is_none());
        // A check is refused in the same way, and is over.
        fake.too_hot = true;
        c.check("/lpc/c/3");
        c.apply(&mut fake, &cfg, warm, hot, t0 + INTERVAL * 2 + TRY_AGAIN * 2);
        assert!(!c.checking("/lpc/c/3") && c.state.values().all(|s| !s.software));
    }

    #[test]
    fn minimum_reapply_and_errors() {
        let mut c = Controller { items: vec![gpu()], ..Default::default() };
        let mut fake = Fake::default();
        let cfg = config(json!({"mode": "fixed", "fixed": 10}));
        let t0 = Instant::now();
        c.apply(&mut fake, &cfg, (None, Some(50.0)), (90.0, 83.0), t0);
        assert_eq!(fake.set[0].1, 30.0, "never below what the card allows");
        c.apply(&mut fake, &cfg, (None, Some(50.0)), (90.0, 83.0), t0 + REAPPLY);
        assert_eq!(fake.set.len(), 2, "set again after a while");
        c.release_all(&mut fake);
        assert_eq!(fake.released.len(), 1);
        let mut broken = Fake { fail: true, ..Default::default() };
        c.apply(&mut broken, &cfg, (None, Some(50.0)), (90.0, 83.0), t0);
        assert_eq!(c.state["/gpu-nvidia/0"].note.as_deref(), Some("error"));
        assert_eq!(broken.released.len(), 1, "an error hands the fan back");
        c.apply(&mut broken, &cfg, (None, Some(50.0)), (90.0, 83.0), t0 + INTERVAL);
        assert_eq!((broken.released.len(), c.state["/gpu-nvidia/0"].note.as_deref()), (1, Some("error")), "left alone for a while");
        c.apply(&mut broken, &cfg, (None, Some(50.0)), (90.0, 83.0), t0 + TRY_AGAIN);
        assert_eq!(broken.released.len(), 2, "then tried again");
        c.apply(&mut broken, &cfg, (None, Some(91.0)), (90.0, 83.0), t0 + TRY_AGAIN + INTERVAL / 2);
        assert_eq!(broken.released.len(), 3, "no waiting while it is hot");
        // "Boost" could set it: afterwards it does not stay at 100 % for the rest of the pause.
        let t1 = t0 + TRY_AGAIN + INTERVAL;
        broken.fail = false;
        c.boosts.insert("/gpu-nvidia/0".into(), t1 + INTERVAL);
        c.apply(&mut broken, &cfg, (None, Some(50.0)), (90.0, 83.0), t1);
        assert_eq!(c.state["/gpu-nvidia/0"].pct, Some(100.0));
        c.apply(&mut broken, &cfg, (None, Some(50.0)), (90.0, 83.0), t1 + INTERVAL);
        assert_ne!(c.state["/gpu-nvidia/0"].pct, Some(100.0));
        assert_eq!((c.state["/gpu-nvidia/0"].software, c.state["/gpu-nvidia/0"].note.as_deref()), (true, None));
        c.release_all(&mut broken);
        broken.fail = true;
        broken.released.truncate(2);
        let other = config(json!({"mode": "fixed", "fixed": 60}));
        c.apply(&mut broken, &other, (None, Some(50.0)), (90.0, 83.0), t0 + TRY_AGAIN + INTERVAL);
        assert_eq!(broken.released.len(), 3, "changed settings are tried at once");
        broken.fail = false;
        c.apply(&mut broken, &other, (None, Some(50.0)), (90.0, 83.0), t0 + TRY_AGAIN * 2 + INTERVAL);
        assert_eq!((c.state["/gpu-nvidia/0"].software, c.state["/gpu-nvidia/0"].note.as_deref()), (true, None), "and it works again");
    }
}
