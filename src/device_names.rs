//! Names the user gives to devices in the tab "Hardware data" – many USB devices are only "USB device (MSI)" for Windows.
//!
//! A name belongs to a device's key (`hardware_data::Device::key`), never to its place in a list. It is stored in
//! `settings.json` (`device_names`); the window sends it (`ToMonitor::DeviceName`) and gets all of them with its settings.
//! A key may hold a serial number: it is never shown, copied or written to the log.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hardware_data::HardwareData;
use crate::sensors::Hardware;

/// Characters of a name at most – as for the fans' names.
pub const LONGEST: usize = 40;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct DeviceName {
    /// What the user calls it.
    pub name: String,
    /// What Windows called it then – the other tabs find it by that (`Headings`).
    pub original: String,
    /// Another device had the same name then: the other tabs cannot tell which of them is meant.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub twin: bool,
}

/// By key.
pub type DeviceNames = BTreeMap<String, DeviceName>;

/// A name as it is stored: without spaces around it, not too long.
pub fn clean(name: &str) -> String {
    let short: String = name.trim().chars().filter(|c| !c.is_control()).take(LONGEST).collect();
    short.trim_end().to_string()
}

/// Gives a device a name; an empty one takes it away.
pub fn set(names: &mut DeviceNames, key: &str, given: DeviceName) {
    let name = clean(&given.name);
    if name.is_empty() || key.is_empty() {
        names.remove(key);
    } else {
        names.insert(key.to_string(), DeviceName { name, ..given });
    }
}

/// "Backup drive (Samsung SSD 990 PRO)" – like the fans' names. `behind` = "": only the name.
pub fn with_original(name: &str, behind: &str) -> String {
    if behind.is_empty() { name.to_string() } else { format!("{name} ({behind})") }
}

/// The given names for the tabs whose devices come from LibreHardwareMonitor or the drives' health: those know no key, only
/// names. A name is given only where it is certain which device it is. What matches by name goes on with the original.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Headings(BTreeMap<String, String>);

impl Headings {
    /// `hw`: the hardware data, if this window has read it – then a device of the same name that was plugged in since is noticed
    /// too. `drives`: the bridge's `drives` answer.
    pub fn new(names: &DeviceNames, hw: Option<&HardwareData>, hardware: &[Hardware], drives: Option<&Value>) -> Headings {
        let mut out = BTreeMap::new();
        // Empty: it could not be read, and says nothing.
        let hw = hw.filter(|hw| !hw.data.is_empty());
        for (key, n) in names {
            let same = |other: &str| other == n.original;
            let models = || drives.and_then(|d| d["drives"].as_array()).into_iter().flatten().filter_map(|d| d["model"].as_str());
            let unsure = n.twin
                || n.original.is_empty()
                || names.values().filter(|o| same(&o.original)).count() > 1
                || hardware.iter().filter(|h| h.parent.is_none() && same(&h.name)).count() > 1
                || models().filter(|m| same(m.trim())).count() > 1
                || hw.is_some_and(|hw| {
                    let known: Vec<&str> = hw.data.iter().flat_map(|(_, d)| d).filter(|d| same(&d.name)).map(|d| d.key.as_str()).collect();
                    known != [key.as_str()]
                });
            if !unsure {
                out.insert(n.original.clone(), with_original(&n.name, &n.original));
            }
        }
        Headings(out)
    }

    /// The text to show for a device of this name.
    pub fn of(&self, name: &str) -> String {
        self.0.get(name).cloned().unwrap_or_else(|| name.to_string())
    }

    /// The same for a heading, which may go on behind the device's name ("<board> – <chip>").
    pub fn heading(&self, text: &str) -> String {
        let found = self.0.iter().find_map(|(name, shown)| text.strip_prefix(name.as_str()).filter(|rest| rest.is_empty() || rest.starts_with(" – ")).map(|rest| format!("{shown}{rest}")));
        found.unwrap_or_else(|| text.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware_data::Device;
    use serde_json::json;

    fn given(name: &str, original: &str) -> DeviceName {
        DeviceName { name: name.into(), original: original.into(), twin: false }
    }

    fn lhm(names: &[&str]) -> Vec<Hardware> {
        names.iter().enumerate().map(|(i, n)| serde_json::from_value(json!({"id": format!("/x/{i}"), "type": "Storage", "name": n})).unwrap()).collect()
    }

    #[test]
    fn names_are_kept_short_and_taken_away() {
        let mut names = DeviceNames::new();
        set(&mut names, "k", given("  Desk\tlamp  ", "X"));
        assert_eq!(names["k"].name, "Desklamp");
        set(&mut names, "k", given(&"ä".repeat(60), "X"));
        assert_eq!(names["k"].name.chars().count(), LONGEST);
        set(&mut names, "k", given("  ", "X"));
        set(&mut names, "", given("no key", "X"));
        assert!(names.is_empty());
        assert_eq!((with_original("Lamp", "X"), with_original("Lamp", "")), ("Lamp (X)".into(), "Lamp".into()));
    }

    #[test]
    fn a_heading_gets_a_name_only_when_it_is_certain() {
        let mut names = DeviceNames::from([("drives|1".to_string(), given("Backup", "SSD A"))]);
        let of = |names: &DeviceNames, hw: Option<&HardwareData>, there: &[&str], models: &[&str]| {
            let drives = json!({"drives": models.iter().map(|m| json!({"model": m})).collect::<Vec<_>>()});
            Headings::new(names, hw, &lhm(there), Some(&drives)).of("SSD A")
        };
        assert_eq!(of(&names, None, &["SSD A", "SSD B"], &["SSD A"]), "Backup (SSD A)");
        assert_eq!(Headings::new(&names, None, &[], None).of("SSD B"), "SSD B");
        // Two of them: which one is it?
        assert_eq!(of(&names, None, &["SSD A", "SSD A"], &[]), "SSD A");
        assert_eq!(of(&names, None, &["SSD A"], &["SSD A", "SSD A"]), "SSD A");
        // The hardware data knows: another device, or one more of the name.
        let device = |key: &str| Device { name: "SSD A".into(), key: key.into(), ..Default::default() };
        let hw = |keys: &[&str]| HardwareData { data: vec![("drives".into(), keys.iter().map(|k| device(k)).collect())], computer: String::new(), speed: None };
        assert_eq!(of(&names, Some(&hw(&["drives|1"])), &["SSD A"], &[]), "Backup (SSD A)");
        assert_eq!(of(&names, Some(&hw(&["drives|2"])), &["SSD A"], &[]), "SSD A");
        assert_eq!(of(&names, Some(&hw(&["drives|1", "drives|2"])), &["SSD A"], &[]), "SSD A");
        // There were two when it was named, or both have names: the one that is left could be either.
        names.get_mut("drives|1").unwrap().twin = true;
        assert_eq!(of(&names, None, &["SSD A"], &[]), "SSD A");
        names.get_mut("drives|1").unwrap().twin = false;
        names.insert("drives|2".into(), given("Games", "SSD A"));
        assert_eq!(of(&names, None, &["SSD A"], &[]), "SSD A");
    }

    #[test]
    fn a_heading_goes_on_behind_the_name() {
        let names = DeviceNames::from([("motherboard|B".to_string(), given("Big one", "Board"))]);
        let h = Headings::new(&names, None, &lhm(&["Board"]), None);
        assert_eq!((h.heading("Board"), h.heading("Board – Chip"), h.heading("Board 2"), h.heading("Voltage")), ("Big one (Board)".into(), "Big one (Board) – Chip".into(), "Board 2".into(), "Voltage".into()));
    }

    #[test]
    fn stored_as_agreed() {
        let names = DeviceNames::from([("usb|0DB0:0076".to_string(), given("Mouse", "USB device (MSI)"))]);
        let text = serde_json::to_string(&names).unwrap();
        assert_eq!(text, r#"{"usb|0DB0:0076":{"name":"Mouse","original":"USB device (MSI)"}}"#);
        assert_eq!(serde_json::from_str::<DeviceNames>(&text).unwrap(), names);
    }
}
