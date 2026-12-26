//! What the detail window shows: `detail_window.json`, read each time the window opens – edit it, close the
//! window, open it again, and the change is there. Its `help` at the top describes the format.
//!
//! From it and a reading come the rows of a tab: device headings, sections that fold shut, values.

use std::path::PathBuf;

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use crate::link::Want;
use crate::sensors::{Hardware, Sensor};

const FILE: &str = "detail_window.json";

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Tab {
    pub title: String,
    #[serde(default)]
    pub groups: Vec<Group>,
    /// A tab of its own instead of values: "overview", "power", "fans", "health", "displays", "hardware_data", "all".
    #[serde(default)]
    pub view: Option<String>,
    /// A line under the values (a text id) – with `hint_tab` a link to that tab.
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub hint_tab: Option<String>,
    /// A box above the values: "ryzen" (a Ryzen's PPT, TDC and EDC against their limits), "gpu" (why the clock is
    /// held back, power limit, PCIe link), "ram" (the speed and whether XMP works), "voltages" (what the colours of
    /// the voltages mean).
    #[serde(default, rename = "box")]
    pub panel: Option<String>,
}

/// How serious a state is – the colour it is shown in (green, yellow, red).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Good,
    Warn,
    Bad,
}

/// The devices the overview's tiles show.
pub const OVERVIEW_DEVICES: [&str; 5] = ["cpu", "gpu", "motherboard", "ram", "drive"];

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Group {
    pub device: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    pub values: Vec<Entry>,
    /// Folded when the window opens.
    #[serde(default)]
    pub shut: bool,
    /// The values of all matching devices under one heading (its `title`) – the temperatures of the memory modules,
    /// each module being a device of its own.
    #[serde(default)]
    pub together: bool,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(untagged)]
pub enum Entry {
    Section {
        section: String,
        values: Vec<Entry>,
        #[serde(default)]
        one_row: bool,
        /// Folded when the window opens.
        #[serde(default)]
        shut: bool,
    },
    Value {
        sensor: String,
        #[serde(default, rename = "type")]
        kind: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        exclude: Option<String>,
    },
}

#[derive(Debug)]
pub struct Content {
    pub tabs: Vec<Tab>,
    explanations: Vec<(String, Regex, String)>,
    type_explanations: std::collections::HashMap<String, String>,
}

/// A conversion of raw values for motherboards LibreHardwareMonitor does not know (`conversions` in the file): on a
/// board whose name matches `board`, the sensor `sensor` times `factor` becomes a value of its own called `name`
/// ("Voltage #5" × 12 = "+12V") – unless LHM already has a value of that name.
#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Conversion {
    pub board: String,
    pub values: Vec<Converted>,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Converted {
    pub sensor: String,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    pub name: String,
    pub factor: f64,
}

/// The conversions of the file – read by the monitor, which applies them before anything is recorded, so that the
/// minimum, maximum and history are those of the converted value. A mistake in the file is an error (for the log),
/// a file without conversions an empty list.
pub fn conversions(text: &str) -> Result<Vec<Conversion>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if v["conversions"].is_null() {
        return Ok(vec![]);
    }
    serde_json::from_value(v["conversions"].clone()).map_err(|e| format!("\"conversions\": {e}"))
}

/// Applies the conversions to a reading: the motherboard's name decides, a converted value goes into the same
/// sub-device as its raw value, with an id of its own ("<raw id>/as/+12V").
pub fn convert(conversions: &[Conversion], hardware: &mut [Hardware]) {
    let boards: Vec<String> = hardware.iter().filter(|h| h.device == "motherboard" && h.parent.is_none()).map(|h| h.name.clone()).collect();
    for c in conversions.iter().filter(|c| boards.iter().any(|b| glob(&c.board, b))) {
        for hw in hardware.iter_mut().filter(|h| h.device == "motherboard") {
            for v in &c.values {
                if hw.sensors.iter().any(|s| s.name == v.name && v.kind.as_ref().is_none_or(|k| *k == s.kind)) {
                    continue;
                }
                let Some(raw) = hw.sensors.iter().find(|s| s.name == v.sensor && v.kind.as_ref().is_none_or(|k| *k == s.kind)) else { continue };
                let scale = |x: Option<f64>| x.map(|x| x * v.factor);
                let made = Sensor { id: format!("{}/as/{}", raw.id, v.name), name: v.name.clone(), value: raw.value * v.factor, min: scale(raw.min), max: scale(raw.max), ..raw.clone() };
                hw.sensors.push(made);
            }
        }
    }
}

/// A PSU voltage of the ATX standard by its name ("+12V", "+5V", "+3.3V", and the board's 3.3 V standby voltage,
/// "+3V Standby" / "3VSB") and how far it is off: within ±5 % green,
/// up to ±20 % yellow; further off it is rather a wrong conversion than a real voltage – no colour then. `None` for
/// every other value.
pub fn voltage_level(sensor: &Sensor) -> Option<Level> {
    if sensor.kind != "Voltage" {
        return None;
    }
    let name: String = sensor.name.chars().filter(|c| !c.is_whitespace()).collect::<String>().replace(',', ".");
    let nominal = match name.trim_start_matches('+') {
        "12V" => 12.0,
        "5V" => 5.0,
        "3.3V" | "3VStandby" | "3.3VStandby" | "3VSB" | "3.3VSB" => 3.3,
        _ => return None,
    };
    let off = (sensor.value - nominal).abs() / nominal;
    if off <= 0.05 {
        Some(Level::Good)
    } else if off <= 0.20 {
        Some(Level::Warn)
    } else {
        None
    }
}

/// Where the file lies: next to the exe (a release) – or in the repo above `dist\`.
pub fn file() -> PathBuf {
    let home = kit::app::program_dir();
    let here = home.join(FILE);
    if here.exists() { here } else { home.parent().map(|p| p.join(FILE)).filter(|p| p.exists()).unwrap_or(here) }
}

impl Content {
    /// Reads the file. A mistake in it is an `Err` with the reason – the window then shows only "all values".
    pub fn load() -> Result<Content, String> {
        let text = std::fs::read_to_string(file()).map_err(|e| format!("{}: {e}", file().display()))?;
        Content::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Content, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let tabs: Vec<Tab> = serde_json::from_value(v["tabs"].clone()).map_err(|e| format!("tabs: {e}"))?;
        let mut explanations = vec![];
        for e in v["explanations"].as_array().into_iter().flatten() {
            let part = |i: usize| e.get(i).and_then(Value::as_str).unwrap_or_default().to_string();
            let pattern = part(1);
            let regex = Regex::new(&format!("^(?:{pattern})$")).map_err(|err| format!("explanations: {pattern}: {err}"))?;
            explanations.push((part(0), regex, part(2)));
        }
        let type_explanations = serde_json::from_value(v["type_explanations"].clone()).unwrap_or_default();
        Ok(Content { tabs, explanations, type_explanations })
    }

    /// When the file cannot be read: everything LHM finds, so the window still works.
    pub fn fallback() -> Content {
        Content { tabs: vec![Tab { title: "tab.all".into(), groups: vec![], view: Some("all".into()), hint: None, hint_tab: None, panel: None }], explanations: vec![], type_explanations: Default::default() }
    }

    /// The footer's explanation of a value: the first entry whose pattern matches the whole name.
    pub fn explain(&self, sensor: &Sensor) -> String {
        for (kind, regex, text) in &self.explanations {
            if *kind != sensor.kind {
                continue;
            }
            if let Some(caps) = regex.captures(&sensor.name) {
                let mut out = label(text);
                for i in 1..caps.len() {
                    out = out.replace(&format!("{{{}}}", i - 1), caps.get(i).map_or("", |m| m.as_str()));
                }
                // Python's "{}" – the first group.
                return out.replace("{}", caps.get(1).map_or("", |m| m.as_str()));
            }
        }
        match self.type_explanations.get(&sensor.kind) {
            Some(id) => label(id),
            None => kit::t!("explain.default"),
        }
    }
}

/// A title from the file: an id of the texts in the chosen language – or own text, which stays as it is.
pub fn label(text: &str) -> String {
    if kit::i18n::has(text) { kit::i18n::text(text) } else { text.to_string() }
}

/// `*` stands for any text; upper and lower case do not matter (Python's `fnmatchcase` on lower-case names).
pub fn glob(pattern: &str, name: &str) -> bool {
    glob_parts(pattern, name).is_some()
}

/// Like `glob` – and what each `*` stood for ("Temperature #*" and "Temperature #5" → ["5"]).
pub fn glob_parts(pattern: &str, name: &str) -> Option<Vec<String>> {
    fn go(p: &[char], n: &[char], at: usize, parts: &mut Vec<(usize, usize)>) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|i| {
                parts.push((at, at + i));
                go(rest, &n[i..], at + i, parts) || {
                    parts.pop();
                    false
                }
            }),
            Some((c, rest)) => n.first().is_some_and(|m| m == c) && go(rest, &n[1..], at + 1, parts),
        }
    }
    let lower = |s: &str| -> Vec<char> { s.chars().flat_map(char::to_lowercase).collect() };
    let (p, n) = (lower(pattern), lower(name));
    let mut parts = vec![];
    if !go(&p, &n, 0, &mut parts) {
        return None;
    }
    // From the name as it is written – if lower case changed its length (rare letters), from the lower-case one.
    let original: Vec<char> = name.chars().collect();
    let source = if original.len() == n.len() { &original } else { &n };
    Some(parts.into_iter().map(|(a, b)| source[a..b].iter().collect()).collect())
}

/// An own label for a value: `{0}`, `{1}` … stand for what the `*` of its pattern stood for ("Temperatur #{0}").
fn value_label(text: &str, pattern: &str, sensor: &Sensor) -> String {
    let mut out = label(text);
    if out.contains('{') {
        for (i, part) in glob_parts(pattern, &sensor.name).unwrap_or_default().iter().enumerate() {
            out = out.replace(&format!("{{{i}}}"), part);
        }
    }
    out
}

fn matches(sensor: &Sensor, pattern: &str, kind: &Option<String>, exclude: &Option<String>) -> bool {
    kind.as_ref().is_none_or(|k| *k == sensor.kind) && glob(pattern, &sensor.name) && !exclude.as_ref().is_some_and(|x| glob(x, &sensor.name))
}

/// What a tab needs read.
pub fn want(tab: &Tab) -> Want {
    match tab.view.as_deref() {
        Some("all") => Want { view: "list".into(), devices: None },
        Some("overview") => Want { view: "overview".into(), devices: Some(OVERVIEW_DEVICES.iter().map(|d| d.to_string()).collect()) },
        Some(view) => Want { view: view.into(), devices: None },
        None => {
            let mut d: Vec<String> = tab.groups.iter().map(|g| g.device.clone()).collect();
            d.sort();
            d.dedup();
            Want { view: "list".into(), devices: Some(d) }
        }
    }
}

/// Whether a tab stays visible on a PC with these devices (sensors of at least one of its devices; tabs of their
/// own always).
pub fn shown(tab: &Tab, present: &[String]) -> bool {
    tab.view.is_some() || tab.groups.iter().any(|g| present.contains(&g.device))
}

/// One row of a tab.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// Stays the same while the structure does – folded rows stay folded.
    pub key: String,
    /// 0 = a device, 1 = a value or section of it, 2 = a value in a section.
    pub depth: usize,
    pub text: String,
    pub kind: RowKind,
    /// A heading that is folded when the window opens (a click unfolds it).
    pub shut: bool,
    /// Hardware data: the device of this row, if it can be given a name.
    pub naming: Option<Naming>,
}

/// What renaming a row needs to know.
#[derive(Debug, Clone, PartialEq)]
pub enum Naming {
    /// Its key, its name as given (or ""), what Windows calls it, and whether another device is called the same.
    One { key: String, given: String, original: String, twin: bool },
    /// Several equal devices in one row of the overview: which one is meant only the details can tell.
    Several(usize),
}

impl Row {
    fn new(key: String, depth: usize, text: String, kind: RowKind) -> Row {
        Row { key, depth, text, kind, shut: false, naming: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RowKind {
    /// A device's name – a heading that folds; its device for the traffic light of its temperatures. `count`: how
    /// many values it holds, shown for a heading of its own (`title`), which stands for a section.
    Device { device: String, count: Option<usize> },
    /// A heading in a device (a section, or a sensor type in the "all" tab) and how many rows it holds.
    Section { count: usize },
    /// A value; `second`: a second one in the same row (the fan's control beside its speed); `device` decides
    /// which limits colour a temperature (the GPU's, else the CPU's).
    Value { sensor: Box<Sensor>, second: Option<Box<Sensor>>, device: String },
    /// Hardware data: a category ("Graphics card") – a heading with "Copy"; `index` in the data.
    Category { index: usize },
    /// Hardware data: a device's name; `leaf`: nothing below it (the overview).
    Name { leaf: bool },
    /// Hardware data: a field of a device and its value (already hidden in privacy mode); `level`: a value with a
    /// colour (a PCIe link at full speed, an old BIOS).
    Info { field: String, value: String, level: Option<Level> },
}

impl RowKind {
    /// A heading that folds what is below it.
    pub fn folds(&self) -> bool {
        matches!(self, RowKind::Device { .. } | RowKind::Section { .. } | RowKind::Category { .. } | RowKind::Name { leaf: false })
    }
}

/// The rows of the tab "Hardware data": category → device → fields, or in the overview category → model names
/// with their short additions (identical devices combined). `private`: privacy mode – sensitive values hidden.
pub fn hardware_rows(data: &crate::hardware_data::Data, overview: bool, private: bool) -> Vec<Row> {
    use crate::hardware_data as hd;
    let mut out = vec![];
    let naming = |d: &hd::Device| {
        let twin = data.iter().flat_map(|(_, devices)| devices).filter(|o| !o.summary && o.name == d.name).count() > 1;
        (!d.key.is_empty()).then(|| Naming::One { key: d.key.clone(), given: d.given.clone(), original: d.name.clone(), twin })
    };
    for (c, (category, devices)) in data.iter().enumerate() {
        out.push(Row::new(format!("hw{c}"), 0, hd::category_name(category), RowKind::Category { index: c }));
        if overview {
            for (d, (name, same)) in hd::model_lines(devices).into_iter().enumerate() {
                let naming = match same[..] {
                    [one] => naming(one),
                    _ => same.iter().any(|d| !d.key.is_empty()).then_some(Naming::Several(same.len())),
                };
                out.push(Row { naming, ..Row::new(format!("hw{c}|o{d}"), 1, name, RowKind::Name { leaf: true }) });
            }
            continue;
        }
        for (d, device) in devices.iter().enumerate() {
            let head = format!("hw{c}|d{d}");
            out.push(Row { naming: naming(device), ..Row::new(head.clone(), 1, device.shown_name(), RowKind::Name { leaf: false }) });
            for (i, (field, value)) in device.fields.iter().enumerate() {
                let value = hd::shown(field, value, private).to_string();
                out.push(Row::new(format!("{head}|{i}"), 2, hd::field_name(field), RowKind::Info { field: field.clone(), value, level: device.level(field) }));
            }
        }
    }
    out
}

/// The sensor types in the order the "all" tab lists them (and `type.<type>` in the texts).
pub const SENSOR_TYPES: [&str; 21] = [
    "Temperature", "Load", "Clock", "Frequency", "Power", "Voltage", "Current", "Energy", "Fan", "Control", "Flow",
    "Data", "SmallData", "Throughput", "Level", "Factor", "TimeSpan", "Timing", "Noise", "Conductivity", "Humidity",
];

fn device_name(hw: &Hardware) -> String {
    if hw.top_name.is_empty() { hw.name.clone() } else { format!("{} – {}", hw.top_name, hw.name) }
}

/// The rows of a tab from a reading.
pub fn rows(tab: &Tab, hardware: &[Hardware]) -> Vec<Row> {
    let mut out = vec![];
    if tab.view.as_deref() == Some("all") {
        for hw in hardware.iter().filter(|h| !h.sensors.is_empty()) {
            let head = hw.id.clone();
            out.push(Row::new(head.clone(), 0, device_name(hw), RowKind::Device { device: hw.device.clone(), count: None }));
            for kind in SENSOR_TYPES {
                let sensors: Vec<&Sensor> = hw.sensors.iter().filter(|s| s.kind == kind).collect();
                if sensors.is_empty() {
                    continue;
                }
                let key = format!("{head}|{kind}");
                out.push(Row::new(key.clone(), 1, kit::i18n::text(&format!("type.{kind}")), RowKind::Section { count: sensors.len() }));
                for s in sensors {
                    out.push(Row::new(format!("{key}|{}", s.id), 2, s.name.clone(), RowKind::Value { sensor: Box::new(s.clone()), second: None, device: hw.device.clone() }));
                }
            }
        }
        return out;
    }
    for (nr, group) in tab.groups.iter().enumerate() {
        let matching: Vec<&Hardware> = hardware.iter().filter(|hw| hw.device == group.device && glob(group.name.as_deref().unwrap_or("*"), &hw.name)).collect();
        // Each device under its own heading – or all of them under one.
        let parts: Vec<(String, Vec<&Hardware>)> = if group.together {
            vec![(format!("{nr}|together"), matching)]
        } else {
            matching.into_iter().map(|hw| (format!("{nr}|{}", hw.id), vec![hw])).collect()
        };
        for (head, devices) in parts {
            let mut group_rows = vec![];
            for hw in &devices {
                // Keys stay unique when several devices share a heading.
                let base = if group.together { format!("{head}|{}", hw.id) } else { head.clone() };
                group_rows.extend(entry_rows(&group.values, &base, hw));
            }
            let Some(first) = devices.first() else { continue };
            if !group_rows.is_empty() {
                let title = group.title.as_deref().map(label).unwrap_or_else(|| device_name(first));
                let count = group.title.is_some().then(|| group_rows.iter().filter(|r| matches!(r.kind, RowKind::Value { .. })).count());
                out.push(Row { shut: group.shut, ..Row::new(head, 0, title, RowKind::Device { device: first.device.clone(), count }) });
                out.extend(group_rows);
            }
        }
    }
    out
}

/// The rows of a group's entries for one device.
fn entry_rows(values: &[Entry], head: &str, hw: &Hardware) -> Vec<Row> {
    let mut group_rows = vec![];
    for (i, entry) in values.iter().enumerate() {
        match entry {
            Entry::Section { section, values, one_row, shut } => {
                let sub = section_rows(values, *one_row, &hw.sensors);
                if sub.is_empty() {
                    continue;
                }
                // The section's id in the key: folded stays folded, also after a language switch.
                let key = format!("{head}|{section}");
                group_rows.push(Row { shut: *shut, ..Row::new(key.clone(), 1, label(section), RowKind::Section { count: sub.len() }) });
                for (j, (text, sensor, second)) in sub.into_iter().enumerate() {
                    group_rows.push(Row::new(format!("{key}|{j}"), 2, text, RowKind::Value { sensor: Box::new(sensor), second: second.map(Box::new), device: hw.device.clone() }));
                }
            }
            Entry::Value { sensor: pattern, kind, text, exclude } => {
                for (j, s) in hw.sensors.iter().filter(|s| matches(s, pattern, kind, exclude)).enumerate() {
                    let shown = text.as_deref().map(|t| value_label(t, pattern, s)).unwrap_or_else(|| s.name.clone());
                    group_rows.push(Row::new(format!("{head}|{i}|{j}"), 1, shown, RowKind::Value { sensor: Box::new(s.clone()), second: None, device: hw.device.clone() }));
                }
            }
        }
    }
    group_rows
}

/// The rows of a section: each sensor once (it may match two patterns); with `one_row` values of the same name in
/// one row – "Fan Control #2" belongs to "Fan #2", the control becomes the bar of the speed.
fn section_rows(values: &[Entry], one_row: bool, sensors: &[Sensor]) -> Vec<(String, Sensor, Option<Sensor>)> {
    let mut rows: Vec<(String, Sensor)> = vec![];
    for v in values {
        let Entry::Value { sensor: pattern, kind, text, exclude } = v else { continue };
        for s in sensors.iter().filter(|s| matches(s, pattern, kind, exclude)) {
            if !rows.iter().any(|(_, r)| r.id == s.id) {
                rows.push((text.as_deref().map(|t| value_label(t, pattern, s)).unwrap_or_else(|| s.name.clone()), s.clone()));
            }
        }
    }
    if !one_row {
        return rows.into_iter().map(|(t, s)| (t, s, None)).collect();
    }
    let mut combined: Vec<(String, String, Sensor, Option<Sensor>)> = vec![];
    for (text, s) in rows {
        let name = s.name.replace(" Control", "").replace("Control ", "");
        match combined.iter_mut().find(|c| c.0 == name) {
            Some(c) if c.3.is_none() => c.3 = Some(s),
            Some(_) => {}
            None => combined.push((name, text, s, None)),
        }
    }
    combined.into_iter().map(|(_, t, s, second)| (t, s, second)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Reading;
    use serde_json::json;

    #[test]
    fn the_file_in_the_repo_is_valid() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/detail_window.json")).unwrap();
        let c = Content::parse(&text).unwrap();
        assert!(c.tabs.len() >= 10);
        assert!(c.tabs.iter().any(|t| t.view.as_deref() == Some("fans")));
        assert_eq!(c.tabs[0].view.as_deref(), Some("overview"), "the overview comes first");
        // The displays stand behind the drives and need nothing from the bridge, but the monitor goes on sending.
        let displays = c.tabs.iter().position(|t| t.title == "tab.displays").unwrap();
        assert_eq!(c.tabs[displays - 1].title, "tab.drives");
        let want = want(&c.tabs[displays]);
        assert_eq!((want.view.as_str(), want.types(), want.anything()), ("displays", Some(vec![]), true));
        // Every link points at a tab that is there.
        for t in c.tabs.iter().filter_map(|t| t.hint_tab.as_ref()) {
            assert!(c.tabs.iter().any(|x| x.title == *t), "{t}");
        }
    }

    #[test]
    fn wildcards() {
        assert!(glob("CCD* (Tdie)", "CCD1 (Tdie)"));
        assert!(glob("*fan*", "GPU Fan 1"));
        assert!(!glob("GPU Fan*", "Fan #1"));
        assert!(glob("*", ""));
    }

    #[test]
    fn rows_of_a_tab() {
        kit::texts!();
        kit::i18n::set_language("en");
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/detail_window.json")).unwrap();
        let c = Content::parse(&text).unwrap();
        let reading = Reading::parse(&json!({"hardware": [
            {"id": "/amdcpu/0", "type": "Cpu", "name": "AMD Ryzen 5 5600X", "parent": null, "sensors": [
                {"id": "t2", "type": "Temperature", "name": "Core (Tctl/Tdie)", "value": 52.5},
                {"id": "t3", "type": "Temperature", "name": "CCD1 (Tdie)", "value": 50.0}]},
            {"id": "/motherboard", "type": "Motherboard", "name": "MSI", "parent": null, "sensors": []},
            {"id": "/lpc/0", "type": "SuperIO", "name": "Nuvoton", "parent": "/motherboard", "sensors": [
                {"id": "f1", "type": "Fan", "name": "Fan #2", "value": 900.0},
                {"id": "c1", "type": "Control", "name": "Fan #2", "value": 40.0, "control": {"min": 0, "max": 100}}]}
        ]}));
        let cpu = c.tabs.iter().find(|t| t.title == "tab.cpu").unwrap();
        let rows = rows(cpu, &reading.hardware);
        let texts: Vec<&str> = rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, vec!["AMD Ryzen 5 5600X", "Temperature", "Core (Tctl/Tdie)", "CCD1 (Tdie)"]);
        assert_eq!(rows[1].kind, RowKind::Section { count: 2 });
        assert_eq!(c.explain(&reading.hardware[0].sensors[1]), kit::i18n::text("explain.temp.ccd").replace("{0}", "1").replace("{}", "1"));
        assert_eq!(want(cpu).devices, Some(vec!["cpu".to_string()]));
        assert!(shown(cpu, &["cpu".into()]) && !shown(c.tabs.iter().find(|t| t.title == "tab.battery").unwrap(), &["cpu".into()]));
        // A section with one_row: the fan's control becomes the bar of its speed.
        let tab = Content::parse(r#"{"tabs": [{"title": "x", "groups": [{"device": "motherboard", "values": [
            {"section": "section.fans", "one_row": true, "values": [{"sensor": "*Fan*", "type": "Fan"}, {"sensor": "*Fan*", "type": "Control"}]}]}]}]}"#).unwrap().tabs.remove(0);
        let rows = super::rows(&tab, &reading.hardware);
        assert_eq!(rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), vec!["MSI – Nuvoton", "Fans", "Fan #2"]);
        let RowKind::Value { second, .. } = &rows[2].kind else { panic!() };
        assert_eq!(second.as_ref().map(|s| s.value), Some(40.0), "the control is the bar of the speed");
        // The overview reads the devices of its tiles; the fans stand only in the tab "Fans" now.
        let overview = c.tabs.iter().find(|t| t.view.as_deref() == Some("overview")).unwrap();
        assert_eq!(want(overview).devices.unwrap().len(), OVERVIEW_DEVICES.len());
        let gpu = c.tabs.iter().find(|t| t.title == "tab.gpu").unwrap();
        assert_eq!((gpu.panel.as_deref(), gpu.hint_tab.as_deref()), (Some("gpu"), Some("tab.fans")));
    }

    /// The board's tabs on the developer's PC (Ryzen 7 5800X3D, two kinds of modules, MSI X570S with a NCT6797D that
    /// LHM does not convert): sections, their labels, what starts folded, the modules' temperatures under one
    /// heading and the conversion of +12 V and +5 V.
    #[test]
    fn the_tabs_of_the_board() {
        kit::texts!();
        kit::i18n::set_language("en");
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/detail_window.json")).unwrap();
        let c = Content::parse(&text).unwrap();
        let mut reading = Reading::parse(&json!({"hardware": [
            {"id": "/amdcpu/0", "type": "Cpu", "name": "AMD Ryzen 7 5800X3D", "parent": null, "sensors": [
                {"id": "c1", "type": "Clock", "name": "Core #1", "value": 4450.0},
                {"id": "c1e", "type": "Clock", "name": "Core #1 (Effective)", "value": 300.0},
                {"id": "c2", "type": "Clock", "name": "Core #2", "value": 4400.0},
                {"id": "l", "type": "Load", "name": "CPU Total", "value": 12.0}]},
            {"id": "/ram/dimm/0", "type": "Memory", "name": "F4-3200C16-8GTZRX", "parent": null, "sensors": [
                {"id": "d0", "type": "Temperature", "name": "DIMM #0", "value": 38.0},
                {"id": "x", "type": "Temperature", "name": "Temperature Sensor Resolution", "value": 0.25}]},
            {"id": "/ram/dimm/1", "type": "Memory", "name": "F4-3200C16-8GTZRX", "parent": null, "sensors": [
                {"id": "d1", "type": "Temperature", "name": "DIMM #1", "value": 37.0}]},
            {"id": "/ram", "type": "Memory", "name": "Total Memory", "parent": null, "sensors": [
                {"id": "u", "type": "Data", "name": "Memory Used", "value": 20.0}]},
            {"id": "/motherboard", "type": "Motherboard", "name": "MSI MAG X570S TOMAHAWK MAX WIFI (MS-7D54)", "parent": null, "sensors": []},
            {"id": "/lpc/nct6797d/0", "type": "SuperIO", "name": "Nuvoton NCT6797D", "parent": "/motherboard", "sensors": [
                {"id": "v2", "type": "Voltage", "name": "Voltage #2", "value": 1.008, "min": 1.0, "max": 1.016},
                {"id": "v5", "type": "Voltage", "name": "Voltage #5", "value": 1.008},
                {"id": "v33", "type": "Voltage", "name": "+3.3V", "value": 3.376},
                {"id": "t3", "type": "Temperature", "name": "Temperature #3", "value": 41.0}]}
        ]}));
        convert(&conversions(&text).unwrap(), &mut reading.hardware);
        let texts = |title: &str| -> Vec<(String, bool)> {
            let tab = c.tabs.iter().find(|t| t.title == title).unwrap();
            rows(tab, &reading.hardware).into_iter().map(|r| (r.text, r.shut)).collect()
        };
        let plain = |v: Vec<(String, bool)>| v.into_iter().map(|(t, _)| t).collect::<Vec<_>>();
        // The cores: "Core #N" without the effective clock, folded.
        let cpu = texts("tab.cpu");
        assert_eq!(plain(cpu.clone()), ["AMD Ryzen 7 5800X3D", "Load & clock", "CPU total", "Per core", "Core #1 clock", "Core #2 clock"]);
        assert!(cpu[3].1, "per core starts folded");
        // Only the modules' DIMM temperatures, all under one heading with their count.
        let ram_tab = c.tabs.iter().find(|t| t.title == "tab.ram").unwrap();
        let ram = rows(ram_tab, &reading.hardware);
        assert_eq!(ram.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["Memory", "Used", "Module temperatures", "DIMM #0", "DIMM #1"]);
        assert!(matches!(ram[2].kind, RowKind::Device { count: Some(2), .. }));
        assert!(matches!(ram[0].kind, RowKind::Device { count: Some(1), .. }));
        // The motherboard: +12 V and +5 V converted, "Temperatur #3", the raw values not shown.
        let board = plain(texts("tab.motherboard"));
        assert_eq!(board, ["MSI MAG X570S TOMAHAWK MAX WIFI (MS-7D54) – Nuvoton NCT6797D", "Temperature", "Temperature #3", "Voltage", "+12 V", "+5 V", "+3.3 V"]);
        let lpc = &reading.hardware.iter().find(|h| h.id == "/lpc/nct6797d/0").unwrap().sensors;
        let five = lpc.iter().find(|s| s.name == "+5V").unwrap();
        assert_eq!((five.id.as_str(), five.value, five.min, five.max), ("v2/as/+5V", 5.04, Some(5.0), Some(5.08)));
        assert!((lpc.iter().find(|s| s.name == "+12V").unwrap().value - 12.096).abs() < 1e-9);
        // Converting twice adds nothing; another board gets nothing.
        let before = lpc.len();
        convert(&conversions(&text).unwrap(), &mut reading.hardware);
        assert_eq!(reading.hardware.iter().find(|h| h.id == "/lpc/nct6797d/0").unwrap().sensors.len(), before);
        let mut other = Reading::parse(&json!({"hardware": [
            {"id": "/motherboard", "type": "Motherboard", "name": "ASUS PRIME B550", "parent": null, "sensors": []},
            {"id": "/lpc/0", "type": "SuperIO", "name": "Nuvoton", "parent": "/motherboard", "sensors": [{"id": "v5", "type": "Voltage", "name": "Voltage #5", "value": 1.0}]}]}));
        convert(&conversions(&text).unwrap(), &mut other.hardware);
        assert_eq!(other.hardware[1].sensors.len(), 1);
        // A mistake is an error for the log, no conversions at all is none.
        assert!(conversions(r#"{"tabs": [], "conversions": [{"board": "X", "values": [{"sensor": "Voltage #5", "name": "+12V"}]}]}"#).unwrap_err().contains("factor"));
        assert!(conversions("{\"tabs\": [").is_err());
        assert_eq!(conversions(r#"{"tabs": []}"#), Ok(vec![]));
    }

    #[test]
    fn the_traffic_light_of_the_voltages() {
        let v = |name: &str, value: f64| voltage_level(&Sensor { name: name.into(), kind: "Voltage".into(), value, ..Default::default() });
        assert_eq!(v("+12V", 12.096), Some(Level::Good));
        assert_eq!(v("+12V", 11.5), Some(Level::Good));
        assert_eq!(v("+12V", 11.3), Some(Level::Warn));
        assert_eq!(v("+12V", 1.008), None, "a raw value is not coloured");
        assert_eq!(v("+5V", 5.3), Some(Level::Warn));
        assert_eq!(v("+3.3V", 3.376), Some(Level::Good));
        assert_eq!(v("3,3 V", 3.3), Some(Level::Good));
        assert_eq!(v("+3V Standby", 3.344), Some(Level::Good));
        assert_eq!(v("3VSB", 3.0), Some(Level::Warn));
        assert_eq!(v("Vcore", 1.2), None);
        let t = Sensor { name: "+12V".into(), kind: "Temperature".into(), value: 12.0, ..Default::default() };
        assert_eq!(voltage_level(&t), None);
        assert_eq!(glob_parts("Temperature #*", "Temperature #3"), Some(vec!["3".to_string()]));
        assert_eq!(value_label("Temperatur #{0}", "Temperature #*", &Sensor { name: "Temperature #12".into(), ..Default::default() }), "Temperatur #12");
    }
}
