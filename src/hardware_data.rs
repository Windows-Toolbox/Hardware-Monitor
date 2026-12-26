//! The fixed data of the hardware for the window's tab "Hardware data" (as in the Python version):
//! manufacturer, model, vendor and product IDs, serial numbers, drivers. Read once when the tab is first shown, not
//! measured – by `LhmBridge.exe --hardware-data` (WMI and DXCore, no admin rights), which hands over the rows as
//! they are; what they mean is worked out here.
//!
//! Categories and fields are ids (e.g. "graphics_card", "vendor_id"); their names and explanations are texts
//! (`hw.category.…`, `hw.field.…`, `hw.explain.…`), filled in when shown or copied.
//!
//! Besides WMI a few short additions that Windows gives without admin rights (`probe.rs`) and the Nvidia driver
//! (`nvml.rs`): video memory and PCIe link of the card, the link of each drive (NVMe: PCIe, SATA: Gb/s), whether a
//! network adapter is connected, the BIOS's age, the memory in total and whether XMP works. They stand behind the
//! names in the overview and its copy (" · PCIe 4.0 x8") and as fields of their own in the details. The displays come
//! from Windows alone (`displays.rs`), as in the tab "Displays".

use std::collections::{BTreeMap, HashMap};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use kit::t;
use regex::Regex;
use serde_json::{Map, Value};

use crate::content::Level;
use crate::device_names::{DeviceNames, with_original};
use crate::displays::{Display, Rate, exact_hz};
use crate::energy::{fmt_date, num};
use crate::nvml::{Facts, pcie_gen};
use crate::probe::{Connection, Link};

/// One device: its name and its fields (field id, value).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Device {
    /// What Windows calls it – `shown_name` is the text to show.
    pub name: String,
    /// Which device it is, the same at every start and in every place of the list: the name the user gives it belongs to
    /// this (`device_names.rs`). It begins with the category; "" = it cannot be given one. May hold a serial number: never
    /// shown, copied or logged.
    pub key: String,
    /// The user's name for it, or "" (`with_names`).
    pub given: String,
    /// What stands in brackets behind a given name, if not the whole `name`: only the maker of a USB device Windows has no
    /// name for ("USB device (MSI)" → "MSI"), "" if not even that is known.
    pub behind: Option<String>,
    pub fields: Vec<(String, String)>,
    /// The short addition behind the name in the overview and its copy (" · 16 GB · PCIe 4.0 x8"), or "".
    pub extra: String,
    /// Fields whose value has a colour (a link at full speed, an old BIOS).
    pub levels: Vec<(String, Level)>,
    /// Not a device but the whole category ("Total" of the memory): first in the details, in the overview a line of
    /// its own at the end – `extra` is that line.
    pub summary: bool,
}

impl Device {
    fn new(name: String, fields: Vec<(String, String)>) -> Device {
        Device { name, fields, ..Default::default() }
    }

    fn with_key(self, key: String) -> Device {
        Device { key, ..self }
    }

    /// "Backup drive (Samsung SSD 990 PRO)", or what Windows calls it.
    pub fn shown_name(&self) -> String {
        if self.given.is_empty() { self.name.clone() } else { with_original(&self.given, self.behind.as_ref().unwrap_or(&self.name)) }
    }

    /// The colour of a field's value, if it has one.
    pub fn level(&self, field: &str) -> Option<Level> {
        self.levels.iter().find(|(f, _)| f == field).map(|(_, l)| *l)
    }

    /// Puts a field behind the first of `after` that the device has (else at the end) – with a colour if given.
    fn insert(&mut self, after: &[&str], field: &str, value: String, level: Option<Level>) {
        let at = after.iter().find_map(|a| self.fields.iter().position(|(f, _)| f == a)).map_or(self.fields.len(), |i| i + 1);
        self.fields.insert(at, (field.to_string(), value));
        if let Some(l) = level {
            self.levels.push((field.to_string(), l));
        }
    }

    fn field(&self, field: &str) -> Option<&str> {
        self.fields.iter().find(|(f, _)| f == field).map(|(_, v)| v.as_str())
    }
}

/// What the additions come from besides WMI – gathered by `read`, given by the tests.
#[derive(Debug, Clone, Default)]
pub struct Probes {
    /// The Nvidia card, from the driver.
    pub gpu: Option<Facts>,
    /// The PCIe link of each graphics card by its WMI `PNPDeviceID`.
    pub pcie: HashMap<String, Link>,
    /// The PCIe link of each NVMe drive by disk number.
    pub disk_links: HashMap<u32, Link>,
    /// The SATA speed of each SATA drive by disk number: (fastest supported, now) as SATA generations.
    pub sata: HashMap<u32, (u32, u32)>,
    /// Each network adapter's connection by its name.
    pub connections: HashMap<String, Connection>,
    /// The connected displays.
    pub displays: Vec<Display>,
    /// "YYYY-MM-DD" – for the BIOS's age.
    pub today: String,
}

/// All categories that have devices, in the order of `CATEGORIES`.
pub type Data = Vec<(String, Vec<Device>)>;

/// What the bridge read: the data and the computer's name – and the memory's speed for the RAM tab.
#[derive(Debug, Clone, PartialEq)]
pub struct HardwareData {
    pub data: Data,
    pub computer: String,
    pub speed: Option<Speed>,
}

/// Privacy mode: these fields (and the computer name when copying everything) are shown and copied as HIDDEN.
const SENSITIVE_FIELDS: [&str; 3] = ["serial_number", "mac_address", "processor_id"];
pub const HIDDEN: &str = "████████";

/// The value as it is shown and copied.
pub fn shown<'a>(field: &str, value: &'a str, private: bool) -> &'a str {
    if private && SENSITIVE_FIELDS.contains(&field) { HIDDEN } else { value }
}

// PCI vendor IDs (an excerpt: the most common ones in desktop PCs).
const PCI_VENDORS: [(&str, &str); 45] = [
    ("10DE", "Nvidia"), ("1002", "AMD"), ("1022", "AMD"), ("8086", "Intel"), ("10EC", "Realtek"), ("144D", "Samsung"),
    ("1043", "Asus"), ("1462", "MSI"), ("1458", "Gigabyte"), ("1849", "ASRock"), ("15B7", "SanDisk / WD"), ("1B4B", "Marvell"),
    ("14E4", "Broadcom"), ("168C", "Qualcomm Atheros"), ("1969", "Qualcomm Atheros"), ("1E0F", "Kioxia"), ("1179", "Toshiba"),
    ("1987", "Phison"), ("126F", "Silicon Motion"), ("1CC1", "ADATA"), ("2646", "Kingston"), ("C0A9", "Crucial"),
    ("1344", "Micron"), ("3842", "EVGA"), ("1DA2", "Sapphire"), ("174B", "Sapphire"), ("196E", "PNY"), ("19DA", "Zotac"),
    ("1682", "XFX"), ("148C", "PowerColor"), ("1569", "Palit"), ("10B0", "Gainward"), ("1028", "Dell"), ("103C", "HP"),
    ("17AA", "Lenovo"), ("1025", "Acer"), ("1B21", "ASMedia"), ("1D6A", "Aquantia"), ("14F1", "Conexant / Senary"),
    ("152D", "Quanta"), ("1D72", "Xiaomi"), ("19E5", "Huawei"), ("1414", "Microsoft"), ("1AF4", "Red Hat (virtio)"), ("15AD", "VMware"),
];
// USB vendor IDs (an excerpt).
const USB_VENDORS: [(&str, &str); 33] = [
    ("046D", "Logitech"), ("1532", "Razer"), ("1235", "Focusrite"), ("056A", "Wacom"), ("0DB0", "MSI"), ("1462", "MSI"),
    ("2E1A", "Insta360"), ("045E", "Microsoft"), ("1B1C", "Corsair"), ("1038", "SteelSeries"), ("0951", "Kingston"),
    ("03F0", "HP"), ("04F2", "Chicony"), ("05AC", "Apple"), ("054C", "Sony"), ("0781", "SanDisk"), ("0BDA", "Realtek"),
    ("8087", "Intel"), ("046A", "Cherry"), ("0B05", "Asus"), ("26CE", "ASRock"), ("048D", "ITE"), ("1B21", "ASMedia"),
    ("2109", "VIA Labs"), ("05E3", "Genesys Logic"), ("0A12", "Cambridge Silicon Radio"), ("1050", "Yubico"),
    ("0B95", "ASIX"), ("18D1", "Google"), ("04E8", "Samsung"), ("2717", "Xiaomi"), ("1A86", "QinHeng (WCH)"), ("0483", "STMicroelectronics"),
];
/// RAM manufacturer from the start of the part number – Windows often only reports "Unknown".
const RAM_PART_NUMBERS: [(&str, &str); 8] = [
    (r"^F[345]-", "G.Skill"), (r"^CM", "Corsair"), (r"^(KF|KHX|KVR|KCP)", "Kingston"), (r"^(BL|CT)", "Crucial"),
    (r"^M[34][0-9][0-9]", "Samsung"), (r"^HM", "SK Hynix"), (r"^MTA", "Micron"), (r"^A[XD][45]", "ADATA"),
];
const PLACEHOLDERS: [&str; 7] = ["", "unknown", "default string", "to be filled by o.e.m.", "none", "not available", "00000000"];

fn lookup(table: &[(&str, &'static str)], code: &str) -> Option<&'static str> {
    table.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

fn ram_type(code: Option<i64>) -> Option<&'static str> {
    Some(match code? {
        20 => "DDR",
        21 => "DDR2",
        24 => "DDR3",
        26 => "DDR4",
        29 => "LPDDR3",
        30 => "LPDDR4",
        34 => "DDR5",
        35 => "LPDDR5",
        _ => return None,
    })
}

/// A text id is translated, a name stays.
fn display(entry: &str) -> String {
    if kit::i18n::has(entry) { t!(entry) } else { entry.to_string() }
}

fn ram_form_factor(code: Option<i64>) -> Option<String> {
    match code? {
        8 => Some(display("hw.value.dimm")),
        12 => Some(display("hw.value.sodimm")),
        _ => None,
    }
}

fn net_kind(code: Option<i64>) -> Option<String> {
    Some(match code? {
        14 => display("hw.value.lan"),
        9 | 1 => "WLAN".into(),
        8 => display("hw.value.mobile"),
        10 => "Bluetooth".into(),
        _ => return None,
    })
}

fn bus_type(code: Option<i64>) -> Option<String> {
    Some(match code? {
        1 => "SCSI".into(),
        3 => "ATA".into(),
        7 => "USB".into(),
        8 => "RAID".into(),
        9 => "iSCSI".into(),
        10 => "SAS".into(),
        11 => "SATA".into(),
        12 => display("hw.value.sd_card"),
        17 => "NVMe".into(),
        _ => return None,
    })
}

fn media_type(code: Option<i64>) -> Option<String> {
    match code? {
        3 => Some(display("hw.value.hdd")),
        4 => Some("SSD".into()),
        _ => None,
    }
}

// ---------- Helpers ----------

type Row = Map<String, Value>;

fn get<'a>(row: &'a Row, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Cleaned-up text – or None for empty values and placeholders like "To Be Filled By O.E.M.".
fn clean(text: &str) -> Option<String> {
    let text = text.trim();
    (!PLACEHOLDERS.contains(&text.to_lowercase().as_str())).then(|| text.to_string())
}

fn int(text: &str) -> Option<i64> {
    text.trim().parse().ok()
}

/// "10DE" → "10DE (Nvidia)"; unknown codes stay as they are.
fn with_name(code: &str, table: &[(&str, &'static str)]) -> String {
    match lookup(table, code) {
        Some(name) => format!("{code} ({name})"),
        None => code.to_string(),
    }
}

/// WMI date "20210303000000.000000+000" → "2021-03-03" (German: "03.03.2021").
fn wmi_date(text: &str) -> Option<String> {
    let digits = text.get(..8).filter(|d| d.bytes().all(|b| b.is_ascii_digit()))?;
    Some(fmt_date(&format!("{}-{}-{}", &digits[..4], &digits[4..6], &digits[6..8])))
}

/// "PCI\VEN_10DE&DEV_2805&…\4&1FC9…" → "PCI\VEN_10DE&DEV_2805&…" (without the part that only names the slot).
fn hardware_id(pnp: &str) -> String {
    if pnp.matches('\\').count() >= 2 { pnp.rsplit_once('\\').map_or(pnp, |(a, _)| a).to_string() } else { pnp.to_string() }
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

/// Vendor, product and subsystem ID from a PCI or HD audio ID.
fn pci_fields(pnp: &str) -> Vec<(String, String)> {
    let upper = pnp.to_uppercase();
    let re = regex(r"VEN_([0-9A-F]{4})&DEV_([0-9A-F]{4})(?:&SUBSYS_([0-9A-F]{8}))?(?:&REV_([0-9A-F]+))?");
    let Some(m) = re.captures(&upper) else { return vec![] };
    let (ven, dev) = (&m[1], &m[2]);
    let mut fields = vec![("vendor_id".to_string(), with_name(ven, &PCI_VENDORS)), ("product_id".into(), dev.to_string())];
    if let Some(subsys) = m.get(3).map(|s| s.as_str()).filter(|s| *s != "00000000") {
        // PCI: SUBSYS_<model><vendor>, audio codecs the other way round: SUBSYS_<vendor><model>.
        let codec = upper.starts_with("HDAUDIO\\") || upper.starts_with("INTELAUDIO\\FUNC_");
        let (sub_dev, sub_ven) = if codec { (&subsys[4..], &subsys[..4]) } else { (&subsys[..4], &subsys[4..]) };
        fields.push(("board_vendor".into(), with_name(sub_ven, &PCI_VENDORS)));
        fields.push(("subsystem_id".into(), sub_dev.to_string()));
    }
    if let Some(rev) = m.get(4) {
        fields.push(("revision".into(), rev.as_str().to_string()));
    }
    fields.push(("hardware_id".into(), hardware_id(pnp)));
    fields
}

fn usb_ids(pnp: &str) -> Option<(String, String)> {
    let m = regex(r"VID_([0-9A-F]{4})&PID_([0-9A-F]{4})").captures(&pnp.to_uppercase()).map(|m| (m[1].to_string(), m[2].to_string()))?;
    Some(m)
}

/// IDs from a PCI or USB ID (network adapters can be either).
fn id_fields(pnp: &str) -> Vec<(String, String)> {
    match usb_ids(pnp) {
        Some((vid, pid)) => vec![("vendor_id".into(), with_name(&vid, &USB_VENDORS)), ("product_id".into(), pid), ("hardware_id".into(), hardware_id(pnp))],
        None => pci_fields(pnp),
    }
}

/// The fields that have a value.
fn fields(list: Vec<(&str, Option<String>)>) -> Vec<(String, String)> {
    list.into_iter().filter_map(|(k, v)| v.filter(|v| !v.is_empty()).map(|v| (k.to_string(), v))).collect()
}

fn prepend(first: Vec<(&str, Option<String>)>, more: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut f = fields(first);
    f.extend(more);
    f
}

fn gb(bytes: i64) -> Option<String> {
    (bytes > 0).then(|| format!("{} GB", bytes / 1024 / 1024 / 1024))
}

// ---------- The categories ----------

fn processors(rows: &[Row]) -> Vec<Device> {
    rows.iter()
        .map(|p| {
            let vendor = clean(get(p, "Manufacturer")).map(|v| match v.as_str() {
                "AuthenticAMD" => "AMD".into(),
                "GenuineIntel" => "Intel".into(),
                _ => v,
            });
            let l3 = int(get(p, "L3CacheSize")).filter(|v| *v > 0);
            let clock = int(get(p, "MaxClockSpeed")).filter(|v| *v > 0);
            let name = clean(get(p, "Name"));
            let key = format!("processor|{}", name.as_deref().unwrap_or_default());
            Device::new(
                name.unwrap_or_else(|| t!("hw.name.processor")),
                fields(vec![
                    ("manufacturer", vendor),
                    ("cores_threads", Some(format!("{} / {}", get(p, "NumberOfCores"), get(p, "NumberOfLogicalProcessors")))),
                    ("base_clock", clock.map(|c| format!("{c} MHz"))),
                    ("l3_cache", l3.map(|l| format!("{} MB", l / 1024))),
                    ("socket", clean(get(p, "SocketDesignation"))),
                    ("processor_id", clean(get(p, "ProcessorId"))),
                ]),
            )
            .with_key(key)
        })
        .collect()
}

/// DXCore's word per GPU: (vendor, device, subsystem) → integrated / external / dedicated.
fn gpu_kinds(gpus: &[Value]) -> HashMap<(String, String, String), String> {
    gpus.iter()
        .filter_map(|g| {
            let id = |k: &str| g[k].as_str().map(str::to_string);
            let kind = if g["integrated"].as_bool() == Some(true) {
                t!("hw.value.integrated")
            } else if g["detachable"].as_bool() == Some(true) {
                t!("hw.value.external")
            } else {
                t!("hw.value.dedicated")
            };
            Some(((id("vendor")?, id("device")?, id("subsys")?), kind))
        })
        .collect()
}

fn graphics_cards(rows: &[Row], gpus: &[Value], probes: &Probes) -> Vec<Device> {
    let kinds = gpu_kinds(gpus);
    let re = regex(r"VEN_(\w{4})&DEV_(\w{4})(?:&SUBSYS_(\w{8}))?");
    rows.iter()
        .filter_map(|g| {
            let pnp = get(g, "PNPDeviceID");
            let upper = pnp.to_uppercase();
            // Virtual displays (remote access, streaming) are left out.
            if !upper.starts_with("PCI\\") {
                return None;
            }
            let kind = re.captures(&upper).and_then(|m| {
                let (ven, dev, sub) = (m[1].to_string(), m[2].to_string(), m.get(3).map_or(String::new(), |s| s.as_str().to_string()));
                kinds.get(&(ven.clone(), dev.clone(), sub)).or_else(|| kinds.iter().find(|((v, d, _), _)| *v == ven && *d == dev).map(|(_, k)| k)).cloned()
            });
            let mut f = prepend(vec![("kind", kind)], pci_fields(pnp));
            f.extend(fields(vec![("driver_version", clean(get(g, "DriverVersion"))), ("driver_date", wmi_date(get(g, "DriverDate")))]));
            let mut d = Device::new(clean(get(g, "Name")).unwrap_or_else(|| t!("hw.name.graphics_card")), f).with_key(format!("graphics_card|{upper}"));
            // The Nvidia driver for its card (it knows the link now and what card and slot can do together; how many
            // lanes the card itself has, Windows knows), Windows for the others: it knows only what the card can do,
            // not the slot – a slower slot is then not noticed. Its "now" is left out: it may drop when the card idles.
            let ids = re.captures(&upper).map(|m| (m[1].to_string(), m[2].to_string()));
            let facts = probes.gpu.as_ref().filter(|f| ids.as_ref().is_some_and(|(v, dv)| *v == f.vendor && *dv == f.device));
            let mut extra = vec![];
            if let Some(mib) = facts.and_then(|f| f.memory_total).filter(|m| *m > 0.0) {
                let gb = format!("{} GB", (mib / 1024.0).round());
                d.insert(&["kind"], "video_memory", gb.clone(), None);
                extra.push(gb);
            }
            let link = match facts {
                Some(f) => f.link_max.zip(f.link).map(|((g, max_w), (_, w))| card_link(g, w, f.card_gen.unwrap_or(g), f.card_width.unwrap_or(max_w).max(max_w))),
                None => probes.pcie.get(pnp).map(|l| card_link(l.max_generation, l.width, l.max_generation, l.max_width)),
            };
            if let Some((value, short, level)) = link {
                d.insert(&["video_memory", "kind"], "pcie_link", value, Some(level));
                extra.push(short);
            }
            d.extra = extra.iter().map(|e| format!(" · {e}")).collect();
            Some(d)
        })
        .collect()
}

/// The connected displays, one device each and in the same order – also what the tab "Displays" shows.
pub fn displays(list: &[Display]) -> Vec<Device> {
    // With one display its place says nothing.
    let several = list.iter().filter(|d| d.picture.is_some()).count() > 1;
    let devices = list
        .iter()
        .map(|d| {
            let p = d.picture.as_ref();
            let hdr = p.and_then(|p| p.hdr).map(|(supported, on)| t!(if on { "hw.value.hdr_on" } else if supported { "hw.value.hdr_off" } else { "hw.value.hdr_none" }));
            let place = p.filter(|_| several).map(|p| if p.main() { t!("hw.value.main_display") } else { format!("{}, {}", p.x, p.y) });
            let mut device = Device::new(
                d.name(),
                fields(vec![
                    ("manufacturer", d.maker().map(str::to_string)),
                    ("model", d.model()),
                    ("display_state", p.is_none().then(|| t!("hw.value.display_off"))),
                    ("screen_size", d.size()),
                    ("resolution", d.resolution()),
                    ("display_scaling", p.and_then(|p| p.scaling).map(|s| format!("{s} %"))),
                    ("interface", d.connector()),
                    ("hdr", hdr),
                    ("bit_depth", p.and_then(|p| p.bits).map(|b| t!("hw.value.bits_per_colour", bits = b))),
                    ("desktop_place", place),
                    ("same_picture", Some(d.same_picture(list).join(", "))),
                    ("made", d.made()),
                    ("serial_number", d.serial().map(str::to_string)),
                ]),
            );
            if let Some(p) = p.filter(|p| p.hz > 0.0) {
                let now = exact_hz(p.hz);
                let (text, level) = match p.rate() {
                    Some(Rate::Highest) => (t!("hw.value.rate_highest", now = now), Some(Level::Good)),
                    Some(Rate::Lower(best)) => (t!("hw.value.rate_lower", now = now, best = best), Some(Level::Warn)),
                    None if p.interlaced => (t!("hw.value.interlaced", now = now), None),
                    None => (now, None),
                };
                device.insert(&["resolution"], "refresh_rate", text, level);
            }
            let short = [d.inches(), d.resolution(), p.filter(|p| p.hz > 0.0).map(|p| format!("{:.0} Hz", p.hz)), p.is_none().then(|| t!("hw.value.display_off_short"))];
            device.extra = short.into_iter().flatten().map(|s| format!(" · {s}")).collect();
            device.with_key(format!("displays|{}", d.id()))
        })
        .collect();
    // Here too, not only in `parse_with`: the tab "Displays" takes them from here.
    only_own_keys(devices)
}

fn motherboards(boards: &[Row], bios: &[Row], today: &str) -> Vec<Device> {
    boards
        .iter()
        .map(|b| {
            let (vendor, model) = (clean(get(b, "Manufacturer")), clean(get(b, "Product")));
            let mut list = vec![("manufacturer", vendor.clone()), ("model", model.clone()), ("version", clean(get(b, "Version"))), ("serial_number", clean(get(b, "SerialNumber")))];
            for x in bios {
                list.push(("bios_vendor", clean(get(x, "Manufacturer"))));
                list.push(("bios_version", clean(get(x, "SMBIOSBIOSVersion"))));
                list.push(("bios_date", wmi_date(get(x, "ReleaseDate"))));
            }
            let name = [vendor, model].into_iter().flatten().collect::<Vec<_>>().join(" ");
            let key = format!("motherboard|{name}");
            let mut d = Device::new(if name.is_empty() { t!("hw.name.motherboard") } else { name }, fields(list)).with_key(key);
            if let Some(x) = bios.first() {
                if let Some(months) = months_since(get(x, "ReleaseDate"), today) {
                    let level = if months >= 12 { Level::Warn } else { Level::Good };
                    let text = t!(if months >= 12 { "hw.value.bios_old" } else { "hw.value.bios_new" }, age = age(months));
                    d.insert(&["bios_date"], "bios_age", text, Some(level));
                }
                if let Some(version) = clean(get(x, "SMBIOSBIOSVersion")) {
                    d.extra = match wmi_date(get(x, "ReleaseDate")) {
                        Some(date) => format!(" · BIOS {version} ({date})"),
                        None => format!(" · BIOS {version}"),
                    };
                }
            }
            d
        })
        .collect()
}

fn memory_modules(rows: &[Row]) -> Vec<Device> {
    let mut devices = vec![];
    // LPDDR is always soldered and comes per memory channel → combined: name → (vendor, part, bytes, type, speed, channels).
    let mut soldered: Vec<(String, Option<String>, Option<String>, i64, String, Option<String>, u32)> = vec![];
    for r in rows {
        let part = clean(get(r, "PartNumber"));
        let mut vendor = clean(get(r, "Manufacturer"));
        let mut vendor_name = vendor.clone();
        if vendor.is_none()
            && let Some(p) = &part
        {
            vendor_name = RAM_PART_NUMBERS.iter().find(|(pattern, _)| regex(pattern).is_match(p)).map(|(_, n)| n.to_string());
            vendor = vendor_name.as_ref().map(|v| t!("hw.value.from_part_number", vendor = v));
        }
        let size = int(get(r, "Capacity")).unwrap_or(0);
        let kind = ram_type(int(get(r, "SMBIOSMemoryType")));
        let (configured, rated) = (int(get(r, "ConfiguredClockSpeed")).filter(|v| *v > 0), int(get(r, "Speed")).filter(|v| *v > 0));
        let name = [vendor_name.clone(), part.clone()].into_iter().flatten().collect::<Vec<_>>().join(" ");
        if let Some(k) = kind.filter(|k| k.starts_with("LP")) {
            let key = if name.is_empty() { t!("hw.name.memory") } else { name };
            match soldered.iter_mut().find(|g| g.0 == key) {
                Some(g) => {
                    g.3 += size;
                    g.6 += 1;
                }
                None => soldered.push((key, vendor, part, size, k.to_string(), configured.map(|c| format!("{c} MT/s")), 1)),
            }
            continue;
        }
        let slot = [clean(get(r, "BankLabel")), clean(get(r, "DeviceLocator"))].into_iter().flatten().collect::<Vec<_>>().join(" / ");
        let key = format!("memory|{slot}|{}|{}", part.as_deref().unwrap_or_default(), clean(get(r, "SerialNumber")).unwrap_or_default());
        let module = Device::new(
            if name.is_empty() { t!("hw.name.memory_module") } else { name },
            fields(vec![
                ("manufacturer", vendor),
                ("part_number", part),
                ("size", gb(size)),
                ("type", kind.map(str::to_string)),
                ("form_factor", ram_form_factor(int(get(r, "FormFactor")))),
                ("speed", configured.map(|c| format!("{c} MT/s"))),
                ("rated_speed", rated.filter(|r| Some(*r) != configured).map(|r| format!("{r} MT/s"))),
                ("slot", Some(slot)),
                ("serial_number", clean(get(r, "SerialNumber"))),
            ]),
        );
        devices.push(module.with_key(key));
    }
    for (name, vendor, part, size, kind, speed, channels) in soldered.into_iter().rev() {
        let key = format!("memory|soldered|{name}");
        devices.insert(
            0,
            Device::new(
                name,
                fields(vec![
                    ("manufacturer", vendor),
                    ("part_number", part),
                    ("size", gb(size)),
                    ("type", Some(kind)),
                    ("speed", speed),
                    ("form_factor", Some(t!("hw.value.soldered"))),
                    ("channels", Some(channels.to_string())),
                ]),
            )
            .with_key(key),
        );
    }
    // The whole memory first: its size, and the speed against what the modules are made for.
    let size: i64 = rows.iter().map(|r| int(get(r, "Capacity")).unwrap_or(0)).sum();
    if let (false, Some(gb)) = (rows.is_empty(), gb(size)) {
        let kind = rows.iter().find_map(|r| ram_type(int(get(r, "SMBIOSMemoryType"))));
        let speed = memory_speed(rows);
        let mut f = vec![("size".to_string(), gb.clone())];
        let mut levels = vec![];
        let mut line = [Some(gb), kind.map(str::to_string)].into_iter().flatten().collect::<Vec<_>>().join(" ");
        if let Some(sp) = &speed {
            f.push(("speed_now".into(), sp.field()));
            levels.push(("speed_now".to_string(), sp.level()));
            line += &format!(" · {}", sp.line());
        }
        devices.insert(0, Device { name: t!("hw.name.memory_total"), fields: f, extra: line, levels, summary: true, ..Default::default() });
    }
    devices
}

/// The speed of the memory now against what its modules are made for.
#[derive(Debug, Clone, PartialEq)]
pub struct Speed {
    /// MT/s now (the slowest module).
    pub now: u32,
    /// MT/s the modules are made for, if known: from the part number (the XMP speed – Windows often only knows the
    /// speed without XMP) or what Windows reports.
    pub rated: Option<u32>,
    /// The rated speed is an XMP speed (from the part number) – then it is said whether XMP works.
    pub xmp: bool,
}

impl Speed {
    /// Runs at what the modules are made for.
    pub fn ok(&self) -> bool {
        self.rated.is_none_or(|r| self.now >= r)
    }

    pub fn level(&self) -> Level {
        if self.ok() { Level::Good } else { Level::Warn }
    }

    /// The field "Speed now": "3200 MT/s – as rated, XMP on".
    fn field(&self) -> String {
        let id = match (self.ok(), self.xmp, self.rated.is_some()) {
            (true, true, _) => "hw.value.speed_xmp_on",
            (false, true, _) => "hw.value.speed_xmp_off",
            (false, false, _) => "hw.value.speed_below",
            (true, false, true) => "hw.value.speed_as_rated",
            (true, false, false) => return format!("{} MT/s", self.now),
        };
        t!(id, now = self.now, rated = self.rated.unwrap_or(0))
    }

    /// The overview's line: "running at 3200 MT/s (XMP on)".
    fn line(&self) -> String {
        let id = match (self.xmp, self.ok()) {
            (true, true) => "hw.value.line_xmp_on",
            (true, false) => "hw.value.line_xmp_off",
            (false, _) => "hw.value.line",
        };
        t!(id, now = self.now)
    }
}

/// The speed of the memory from the WMI rows of its modules – `None` without a configured speed.
pub fn memory_speed(rows: &[Row]) -> Option<Speed> {
    let now = rows.iter().filter_map(|r| int(get(r, "ConfiguredClockSpeed")).filter(|v| *v > 0)).min()? as u32;
    // Each module's rating: its XMP speed from the part number, else what Windows reports. Mixed modules run only as
    // fast as the slowest is made for – that one's rating counts, and XMP only if it is its XMP speed.
    let slowest = rows
        .iter()
        .filter_map(|r| {
            let part = rated_speed(get(r, "PartNumber"));
            let reported = int(get(r, "Speed")).filter(|v| *v > 0).map(|v| v as u32);
            reported.max(part).map(|v| (v, part.is_some_and(|p| p >= v)))
        })
        .min_by_key(|(v, _)| *v);
    Some(Speed { now, rated: slowest.map(|(v, _)| v), xmp: slowest.is_some_and(|(_, xmp)| xmp) })
}

/// The speed a module is made for (its XMP speed), from its part number – Windows reports only the speed without
/// XMP when XMP is off. The patterns of the common makers; `None` for others.
pub fn rated_speed(part: &str) -> Option<u32> {
    let p = part.trim().to_uppercase();
    // (pattern, multiplier of what the brackets caught)
    let patterns: [(&str, u32); 6] = [
        (r"^F[345]-(\d{4})", 1),           // G.Skill: F4-3200C16D-16GTZRX
        (r"^KF\d(\d{2})C", 100),           // Kingston Fury: KF432C16BB/8 → 3200, KF560C40 → 6000
        (r"^KHX(\d{4})C", 1),              // Kingston HyperX: KHX3200C16D4/8GX
        (r"^BL\d*K?\d*G(\d{2})C", 100),     // Crucial Ballistix: BL8G32C16U4B, BL2K16G36C16U4B
        (r"(\d{4})H?C\d{2}", 1),            // Corsair (CMK16GX4M2B3200C16), TeamGroup (TF3D416G3200HC16F01), …
        (r"^AX[45]U(\d{4})", 1),            // ADATA XPG: AX4U320016G16A
    ];
    patterns.iter().find_map(|(pattern, times)| {
        let caps = regex(pattern).captures(&p)?;
        let speed = caps[1].parse::<u32>().ok()? * times;
        (1333..=10000).contains(&speed).then_some(speed)
    })
}

/// A card's PCIe link: (the value of the field, the short one for the overview, its colour). `generation`, `width`:
/// what card and slot have together; `card`, `max_width`: what the card alone could.
fn card_link(generation: u32, width: u32, card: u32, max_width: u32) -> (String, String, Level) {
    let short = format!("{} x{width}", pcie_gen(generation));
    let (text, level) = if width < max_width {
        (t!("hw.value.link_narrow", link = short, width = max_width), Level::Warn)
    } else if card > generation {
        (t!("hw.value.link_slot", link = short, card = pcie_gen(card)), Level::Warn)
    } else {
        (t!("hw.value.link_full_card", link = short), Level::Good)
    };
    (text, format!("PCIe {short}"), level)
}

/// A drive's PCIe link: full, or slower than the drive can.
fn drive_link(l: &Link) -> (String, Level) {
    let now = format!("{} x{}", pcie_gen(l.generation), l.width);
    if l.generation >= l.max_generation && l.width >= l.max_width {
        (t!("hw.value.link_full", link = now), Level::Good)
    } else {
        (t!("hw.value.link_slower", link = now, max = format!("{} x{}", pcie_gen(l.max_generation), l.max_width)), Level::Warn)
    }
}

fn gbit(generation: u32) -> String {
    format!("{} Gb/s", num(crate::probe::sata_gbit(generation), if generation == 1 { 1 } else { 0 }))
}

/// Months from a WMI date ("20260814000000.000000+000") to `today` ("2026-12-20").
fn months_since(wmi: &str, today: &str) -> Option<i64> {
    let digits = wmi.get(..8).filter(|d| d.bytes().all(|b| b.is_ascii_digit()))?;
    let (y, m, d): (i64, i64, i64) = (digits[..4].parse().ok()?, digits[4..6].parse().ok()?, digits[6..8].parse().ok()?);
    let part = |a: usize, b: usize| today.get(a..b).and_then(|t| t.parse::<i64>().ok());
    let (ty, tm, td) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    let months = (ty * 12 + tm) - (y * 12 + m) - i64::from(td < d);
    (months >= 0).then_some(months)
}

/// "4 months", "1 year and 2 months".
fn age(months: i64) -> String {
    let (years, rest) = (months / 12, months % 12);
    let m = match rest {
        1 => t!("hw.age.month"),
        n => t!("hw.age.months", n = n),
    };
    match years {
        0 if rest == 0 => t!("hw.age.new"),
        0 => m,
        y => {
            let y = if y == 1 { t!("hw.age.year") } else { t!("hw.age.years", n = y) };
            if rest == 0 { y } else { t!("hw.age.and", a = y, b = m) }
        }
    }
}

/// A link speed in bits per second: "2.5 Gbit/s", "866 Mbit/s".
fn bits(speed: u64) -> String {
    let (v, unit) = if speed >= 1_000_000_000 { (speed as f64 / 1e9, "Gbit/s") } else { (speed as f64 / 1e6, "Mbit/s") };
    format!("{} {unit}", num(v, if (v * 10.0).round() % 10.0 == 0.0 { 0 } else { 1 }))
}

fn drives(rows: &[Row], probes: &Probes) -> Vec<Device> {
    let mut rows: Vec<&Row> = rows.iter().collect();
    rows.sort_by_key(|d| int(get(d, "DeviceId")).unwrap_or(0));
    // By serial number – else by the disk's number: without one, or with one that several share (cheap USB cases).
    let by_serial = |d: &Row| clean(get(d, "SerialNumber")).map(|s| format!("drives|{}|{s}", get(d, "FriendlyName").trim()));
    let serials: Vec<Option<String>> = rows.iter().map(|d| by_serial(d)).collect();
    rows.into_iter()
        .map(|d| {
            let key = by_serial(d).filter(|k| serials.iter().flatten().filter(|s| *s == k).count() == 1).unwrap_or_else(|| format!("drives|{}|number {}", get(d, "FriendlyName").trim(), get(d, "DeviceId")));
            let size = get(d, "Size").parse::<f64>().ok().filter(|s| *s > 0.0);
            let mut device = Device::new(
                clean(get(d, "FriendlyName")).unwrap_or_else(|| t!("hw.name.drive")),
                fields(vec![
                    ("kind", media_type(int(get(d, "MediaType")))),
                    ("interface", bus_type(int(get(d, "BusType")))),
                    ("size", size.map(|s| if s >= 1e12 { format!("{} TB", num(s / 1e12, 1)) } else { format!("{:.0} GB", s / 1e9) })),
                    ("serial_number", clean(get(d, "SerialNumber")).map(|s| s.trim_end_matches('.').to_string())),
                    ("firmware", clean(get(d, "FirmwareVersion"))),
                    ("disk_number", Some(get(d, "DeviceId").to_string())),
                ]),
            )
            .with_key(key);
            // The link: NVMe through PCIe, SATA in Gb/s.
            let number = int(get(d, "DeviceId")).and_then(|n| u32::try_from(n).ok());
            match int(get(d, "BusType")) {
                Some(17) => {
                    if let Some(l) = number.and_then(|n| probes.disk_links.get(&n)) {
                        let (text, level) = drive_link(l);
                        device.insert(&["interface"], "pcie_link", text, Some(level));
                        device.extra = format!(" · NVMe PCIe {} x{}", pcie_gen(l.generation), l.width);
                    }
                }
                Some(11) => {
                    if let Some((most, now)) = number.and_then(|n| probes.sata.get(&n)).copied() {
                        let (text, level) = match now {
                            0 => (t!("hw.value.sata_up_to", speed = gbit(most)), None),
                            n if n >= most => (t!("hw.value.sata_full", speed = gbit(n)), Some(Level::Good)),
                            n => (t!("hw.value.sata_slower", speed = gbit(n), max = gbit(most)), Some(Level::Warn)),
                        };
                        device.insert(&["interface"], "link_speed", text, level);
                        device.extra = format!(" · SATA {}", gbit(if now > 0 { now } else { most }));
                    }
                }
                _ => {}
            }
            device
        })
        .collect()
}

fn network_adapters(rows: &[Row], kinds: &[Row], connections: &HashMap<String, Connection>) -> Vec<Device> {
    // The kind (LAN, WLAN, …) is only in the newer class MSFT_NetAdapter – Win32_NetworkAdapter also reports WLAN as
    // "Ethernet". They are matched by the device ID.
    let kinds: HashMap<String, Option<String>> = kinds.iter().map(|a| (get(a, "PnPDeviceID").to_uppercase(), net_kind(int(get(a, "NdisPhysicalMedium"))))).collect();
    rows.iter()
        .filter_map(|n| {
            let pnp = get(n, "PNPDeviceID");
            let upper = pnp.to_uppercase();
            // Virtual adapters (VPN, Hyper-V, …) are left out.
            if !(upper.starts_with("PCI\\") || upper.starts_with("USB\\")) {
                return None;
            }
            let mut f = prepend(vec![("kind", kinds.get(&upper).cloned().flatten())], id_fields(pnp));
            f.extend(fields(vec![("mac_address", clean(get(n, "MACAddress")))]));
            let mut d = Device::new(clean(get(n, "Name")).unwrap_or_else(|| t!("hw.name.network_adapter")), f).with_key(format!("network|{upper}"));
            if let Some(c) = connections.get(get(n, "Name").trim()) {
                let text = if c.connected && c.speed > 0 {
                    t!("hw.value.connected_at", speed = bits(c.speed))
                } else if c.connected {
                    t!("hw.value.connected")
                } else {
                    t!("hw.value.not_connected")
                };
                d.insert(&["kind"], "connection", text.clone(), c.connected.then_some(Level::Good));
                d.extra = format!(" · {text}");
            }
            Some(d)
        })
        .collect()
}

fn audio_devices(rows: &[Row]) -> Vec<Device> {
    let realtek = regex(r"VEN_10EC&DEV_0([0-9A-F]{3})");
    rows.iter()
        .filter_map(|s| {
            let pnp = get(s, "PNPDeviceID");
            let upper = pnp.to_uppercase();
            // INTELAUDIO\FUNC_: the codec behind Intel Smart Sound (laptops) – the other INTELAUDIO entries are only
            // endpoints of it. USB audio is listed under USB devices, virtual ones are left out.
            if !(upper.starts_with("PCI") || upper.starts_with("HDAUDIO") || upper.starts_with("INTELAUDIO\\FUNC_")) {
                return None;
            }
            let mut name = clean(get(s, "Name")).unwrap_or_else(|| t!("hw.name.audio_device"));
            // Realtek codecs are named after their product ID, e.g. 0892 → ALC892.
            if let Some(m) = realtek.captures(&upper)
                && name.starts_with("High Definition Audio")
            {
                name = format!("Realtek ALC{}", &m[1]);
            }
            Some(Device::new(name, pci_fields(pnp)).with_key(format!("audio|{upper}")))
        })
        .collect()
}

/// Windows names that say nothing about the device (also in German, as Windows reports them in its language).
fn generic(name: &str) -> bool {
    let l = name.to_lowercase();
    let word = |w: &str| l.strip_prefix(w).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric()));
    word("usb") || word("hid") || ["verbundgerät", "composite", "eingabegerät", "input device", "audiogerät"].iter().any(|g| l.contains(g))
}

/// Connected USB devices, one per vendor/product ID (a device often registers several times).
fn usb_devices(rows: &[Row]) -> Vec<Device> {
    let mut groups: BTreeMap<(String, String), Vec<&Row>> = BTreeMap::new();
    for e in rows {
        if let Some(ids) = usb_ids(get(e, "PNPDeviceID")) {
            groups.entry(ids).or_default().push(e);
        }
    }
    let mut devices: Vec<Device> = groups
        .into_iter()
        .map(|((vid, pid), entries)| {
            let names: Vec<String> = entries.iter().filter_map(|e| clean(get(e, "Name"))).filter(|n| !generic(n)).collect();
            let vendor = lookup(&USB_VENDORS, &vid)
                .map(str::to_string)
                .or_else(|| entries.iter().filter_map(|e| clean(get(e, "Manufacturer"))).find(|v| !v.starts_with('(') && !v.starts_with("Microsoft")));
            // Serial number: many devices have it as the last part of the ID (without "&" – that would be a Windows number).
            let serial = entries.iter().find_map(|e| {
                let pnp = get(e, "PNPDeviceID");
                let last = pnp.rsplit_once('\\')?.1;
                (!pnp.to_uppercase().contains("&MI_") && !last.contains('&')).then(|| last.to_string())
            });
            let name = match (names.first(), &vendor) {
                (Some(n), _) => n.clone(),
                (None, Some(v)) => format!("{} ({v})", t!("hw.name.usb_device")),
                (None, None) => t!("hw.name.usb_device"),
            };
            let behind = names.is_empty().then(|| vendor.clone().unwrap_or_default());
            let key = format!("usb|{vid}:{pid}");
            let vendor_id = if lookup(&USB_VENDORS, &vid).is_some() {
                with_name(&vid, &USB_VENDORS)
            } else if let Some(v) = &vendor {
                format!("{vid} ({v})")
            } else {
                vid.clone()
            };
            let device = Device::new(name, fields(vec![("vendor_id", Some(vendor_id)), ("product_id", Some(pid.clone())), ("serial_number", serial), ("hardware_id", Some(format!("USB\\VID_{vid}&PID_{pid}")))]));
            Device { behind, ..device }.with_key(key)
        })
        .collect();
    devices.sort_by_key(|d| d.name.to_lowercase());
    devices
}

fn rows_of(v: &Value, name: &str) -> Vec<Row> {
    v["wmi"][name].as_array().map(|a| a.iter().filter_map(|r| r.as_object().cloned()).collect()).unwrap_or_default()
}

/// The bridge's answer → the categories that have devices (without the additions of `Probes`).
#[cfg(test)]
pub fn parse(v: &Value) -> Data {
    parse_with(v, &Probes::default())
}

/// The bridge's answer and what else was found → the categories that have devices.
pub fn parse_with(v: &Value, probes: &Probes) -> Data {
    let rows = |name: &str| rows_of(v, name);
    let gpus = v["gpus"].as_array().cloned().unwrap_or_default();
    let categories: Vec<(&str, Vec<Device>)> = vec![
        ("processor", processors(&rows("processor"))),
        ("graphics_card", graphics_cards(&rows("video"), &gpus, probes)),
        ("displays", displays(&probes.displays)),
        ("motherboard", motherboards(&rows("board"), &rows("bios"), &probes.today)),
        ("memory", memory_modules(&rows("memory"))),
        ("drives", drives(&rows("disks"), probes)),
        ("network", network_adapters(&rows("network"), &rows("net_kinds"), &probes.connections)),
        ("audio", audio_devices(&rows("sound"))),
        ("usb_devices", usb_devices(&rows("usb"))),
    ];
    categories.into_iter().filter(|(_, d)| !d.is_empty()).map(|(c, d)| (c.to_string(), only_own_keys(d))).collect()
}

/// A key two devices share (two equal processors, modules without a serial number in slots of the same name) would give
/// both the name meant for one: neither can be given one.
fn only_own_keys(mut devices: Vec<Device>) -> Vec<Device> {
    let keys: Vec<String> = devices.iter().map(|d| d.key.clone()).collect();
    for d in devices.iter_mut().filter(|d| keys.iter().filter(|k| **k == d.key).count() > 1) {
        d.key.clear();
    }
    devices
}

/// The names the user gave, and what Windows calls such a device as its first field. Like the health they can change, so they
/// are added each time the tab is drawn.
pub fn with_names(mut data: Data, names: &DeviceNames) -> Data {
    for d in data.iter_mut().flat_map(|(_, devices)| devices) {
        if let Some(n) = names.get(&d.key).filter(|_| !d.key.is_empty()) {
            d.given = n.name.clone();
            d.fields.insert(0, ("original_name".into(), d.name.clone()));
        }
    }
    data
}

/// Windows answers in a second or two; this long means that it hangs.
const READ_WAIT: Duration = Duration::from_secs(30);

/// What a program prints – it is ended if that takes longer than `wait`.
fn output_within(command: &mut Command, wait: Duration) -> std::io::Result<Vec<u8>> {
    let mut child = command.stdout(Stdio::piped()).spawn()?;
    let mut stdout = child.stdout.take().expect("piped");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = vec![];
        let _ = tx.send(std::io::Read::read_to_end(&mut stdout, &mut out).map(|_| out));
    });
    let out = rx.recv_timeout(wait);
    if out.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    out.unwrap_or_else(|_| Err(std::io::Error::other(format!("no answer within {} s", wait.as_secs()))))
}

/// Runs `LhmBridge.exe --hardware-data` next to this exe (no admin rights needed) – a second or two.
pub fn read() -> Result<HardwareData, String> {
    let exe = kit::app::program_dir().join("LhmBridge.exe");
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new(&exe);
    command.arg("--hardware-data").creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).stderr(Stdio::null());
    let out = output_within(&mut command, READ_WAIT).map_err(|e| format!("{}: {e}", exe.display()))?;
    let v: Value = serde_json::from_slice(&out).map_err(|e| format!("{}: {e}", exe.display()))?;
    for e in v["errors"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        kit::app::log(&format!("hardware data: {e}"));
    }
    let probes = probe(&v);
    let memory = rows_of(&v, "memory");
    Ok(HardwareData { data: parse_with(&v, &probes), computer: v["computer"].as_str().unwrap_or_default().to_string(), speed: memory_speed(&memory) })
}

/// What Windows and the Nvidia driver add for these WMI rows – all without admin rights, a few milliseconds.
fn probe(v: &Value) -> Probes {
    let video: Vec<String> = rows_of(v, "video").iter().map(|r| get(r, "PNPDeviceID").to_string()).filter(|p| p.to_uppercase().starts_with("PCI\\")).collect();
    let disks = rows_of(v, "disks");
    let numbered = |bus: i64| -> Vec<u32> { disks.iter().filter(|d| int(get(d, "BusType")) == Some(bus)).filter_map(|d| int(get(d, "DeviceId")).and_then(|n| u32::try_from(n).ok())).collect() };
    let nvme = numbered(17);
    Probes {
        gpu: crate::nvml::Nvml::open().map(|n| n.facts()),
        pcie: video.into_iter().filter_map(|p| crate::probe::pcie_link(&p).map(|l| (p, l))).collect(),
        disk_links: if nvme.is_empty() { HashMap::new() } else { crate::probe::disk_links().into_iter().filter(|(n, _)| nvme.contains(n)).collect() },
        sata: numbered(11).into_iter().filter_map(|n| crate::probe::sata_speed(n).map(|s| (n, s))).collect(),
        connections: crate::probe::connections(),
        displays: crate::displays::read().unwrap_or_else(|e| {
            kit::app::log(&format!("hardware data: {e}"));
            vec![]
        }),
        today: crate::energy::today(),
    }
}

/// The drives' health from the monitor (`drive_view::parse` of the bridge's answer) as a field of each drive – it
/// changes, so it is added each time the tab is drawn, not read once with the rest.
pub fn with_health(data: &Data, drives: &[crate::drive_view::Drive]) -> Data {
    let mut data = data.clone();
    for (category, devices) in &mut data {
        if category != "drives" {
            continue;
        }
        for d in devices.iter_mut() {
            let Some(drive) = d.field("disk_number").and_then(|n| n.parse::<i64>().ok()).and_then(|n| drives.iter().find(|x| x.number == n)) else { continue };
            let status = crate::drive_view::status_word(&drive.status);
            let text = match drive.life {
                Some(life) => t!("hw.value.health_life", status = status, life = num(life, 0)),
                None => status,
            };
            let level = match drive.status.as_str() {
                "good" => Some(Level::Good),
                "caution" => Some(Level::Warn),
                "bad" => Some(Level::Bad),
                _ => None,
            };
            d.insert(&["pcie_link", "link_speed", "interface"], "health", text, level);
        }
    }
    data
}

// ---------- As text ----------

pub fn category_name(category: &str) -> String {
    t!(&format!("hw.category.{category}"))
}

pub fn field_name(field: &str) -> String {
    t!(&format!("hw.field.{field}"))
}

/// What a field means – for the footer.
pub fn explanation(field: &str) -> Option<String> {
    let id = format!("hw.explain.{field}");
    kit::i18n::has(&id).then(|| t!(&id))
}

/// One category with all devices and fields – for a forum, a chat, notes.
pub fn as_text(category: &str, devices: &[Device], private: bool) -> String {
    let blocks: Vec<String> = devices
        .iter()
        .map(|d| {
            let mut lines = vec![d.shown_name()];
            lines.extend(d.fields.iter().map(|(f, v)| format!("  {}: {}", field_name(f), shown(f, v, private))));
            lines.join("\n")
        })
        .collect();
    format!("=== {} ===\n{}", category_name(category), blocks.join("\n\n"))
}

/// All categories, with the computer's name (hidden in privacy mode) and the date on top.
pub fn all_as_text(hw: &HardwareData, private: bool) -> String {
    let header = t!("hw.text.header", pc = if private { HIDDEN } else { hw.computer.as_str() }, date = fmt_date(&crate::energy::today()));
    let body: Vec<String> = hw.data.iter().map(|(c, d)| as_text(c, d, private)).collect();
    format!("{header}\n\n{}\n", body.join("\n\n\n"))
}

/// The device names of a category with their short additions – identical devices combined ("2× G.Skill …"); the
/// line of the whole category ("48 GB DDR4 · running at 3200 MT/s") at the end.
pub fn model_names(devices: &[Device]) -> Vec<String> {
    model_lines(devices).into_iter().map(|(line, _)| line).collect()
}

/// `model_names`, each with the devices it stands for (none for the line of the whole category). One the user gave a name
/// has a line of its own.
pub fn model_lines(devices: &[Device]) -> Vec<(String, Vec<&Device>)> {
    let mut names: Vec<(String, Vec<&Device>)> = vec![];
    for d in devices.iter().filter(|d| !d.summary) {
        let name = format!("{}{}", d.shown_name(), d.extra);
        match names.iter_mut().find(|(n, same)| *n == name && d.given.is_empty() && same[0].given.is_empty()) {
            Some(e) => e.1.push(d),
            None => names.push((name, vec![d])),
        }
    }
    let mut out: Vec<(String, Vec<&Device>)> = names.into_iter().map(|(n, same)| (if same.len() > 1 { format!("{}× {n}", same.len()) } else { n }, same)).collect();
    out.extend(devices.iter().filter(|d| d.summary && !d.extra.is_empty()).map(|d| (d.extra.clone(), vec![])));
    out
}

/// Only the model names: the category, below it one line per device with a tab in front.
pub fn model_names_as_text(data: &[(String, Vec<Device>)]) -> String {
    let mut lines = vec![];
    for (category, devices) in data {
        lines.push(category_name(category));
        lines.extend(model_names(devices).into_iter().map(|n| format!("\t{n}")));
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_hangs_is_ended() {
        let quick = output_within(Command::new("cmd").args(["/c", "echo hello"]), Duration::from_secs(20)).unwrap();
        assert_eq!(String::from_utf8_lossy(&quick).trim(), "hello");
        let started = std::time::Instant::now();
        assert!(output_within(Command::new("ping").args(["-n", "30", "127.0.0.1"]), Duration::from_millis(300)).is_err());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    use serde_json::json;

    #[test]
    fn ids_and_names() {
        kit::texts!();
        kit::i18n::set_language("en");
        let f = pci_fields(r"PCI\VEN_10DE&DEV_2805&SUBSYS_89211043&REV_A1\4&1FC9D7B&0&0019");
        let get = |k: &str| f.iter().find(|(f, _)| f == k).map(|(_, v)| v.as_str());
        assert_eq!(get("vendor_id"), Some("10DE (Nvidia)"));
        assert_eq!((get("product_id"), get("board_vendor"), get("subsystem_id"), get("revision")), (Some("2805"), Some("1043 (Asus)"), Some("8921"), Some("A1")));
        assert_eq!(get("hardware_id"), Some(r"PCI\VEN_10DE&DEV_2805&SUBSYS_89211043&REV_A1"));
        // Audio codecs: vendor first in SUBSYS.
        let codec = pci_fields(r"HDAUDIO\FUNC_01&VEN_10EC&DEV_0897&SUBSYS_14627D78&REV_1003\5&2");
        assert!(codec.contains(&("board_vendor".into(), "1462 (MSI)".into())) && codec.contains(&("subsystem_id".into(), "7D78".into())));
        assert_eq!(usb_ids(r"USB\VID_046d&PID_C539\5&1"), Some(("046D".into(), "C539".into())));
        assert_eq!((clean(" To Be Filled By O.E.M. "), clean(" X ")), (None, Some("X".into())));
        assert_eq!(wmi_date("20210303000000.000000+000").as_deref(), Some("2021-03-03"));
        assert!(generic("USB-Verbundgerät") && generic("HID-konforme Maus") && !generic("USBasp") && !generic("Logitech G Pro"));
        let d = vec![Device::new("A".into(), vec![]), Device::new("A".into(), vec![]), Device::new("B".into(), vec![])];
        assert_eq!(model_names(&d), ["2× A", "B"]);
        assert_eq!(shown("serial_number", "123", true), HIDDEN);
        assert_eq!(shown("model", "X", true), "X");
    }

    #[test]
    fn a_bridge_answer() {
        kit::texts!();
        kit::i18n::set_language("en");
        let v = json!({
            "wmi": {
                "processor": [{"Name": "AMD Ryzen 5 5600X 6-Core Processor", "Manufacturer": "AuthenticAMD", "NumberOfCores": "6", "NumberOfLogicalProcessors": "12", "MaxClockSpeed": "3701", "L3CacheSize": "32768", "SocketDesignation": "AM4", "ProcessorId": "X"}],
                "video": [{"Name": "NVIDIA GeForce RTX 4060 Ti", "PNPDeviceID": r"PCI\VEN_10DE&DEV_2805&SUBSYS_89211043&REV_A1\4&1", "DriverVersion": "32.0.15.8180", "DriverDate": "20251020000000.000000-000"},
                          {"Name": "Remote Display", "PNPDeviceID": r"SWD\REMOTEDISPLAY\1"}],
                "memory": [{"Manufacturer": "Unknown", "PartNumber": "F4-3200C16-8GVKB ", "Capacity": "8589934592", "SMBIOSMemoryType": "26", "FormFactor": "8", "ConfiguredClockSpeed": "3200", "Speed": "3200", "BankLabel": "P0 CHANNEL A", "DeviceLocator": "DIMM 0"}],
                "usb": [{"Name": "USB-Verbundgerät", "PNPDeviceID": r"USB\VID_046D&PID_C539\5&1&0&1"}, {"Name": "Lightspeed Receiver", "PNPDeviceID": r"USB\VID_046D&PID_C539&MI_00\6&2"}],
            },
            "gpus": [{"vendor": "10DE", "device": "2805", "subsys": "89211043", "integrated": false, "detachable": false}],
        });
        let data = parse(&v);
        assert_eq!(data.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(), ["processor", "graphics_card", "memory", "usb_devices"]);
        let cpu = &data[0].1[0];
        assert!(cpu.fields.contains(&("manufacturer".into(), "AMD".into())) && cpu.fields.contains(&("l3_cache".into(), "32 MB".into())));
        let gpu = &data[1].1;
        assert_eq!(gpu.len(), 1);
        assert_eq!(gpu[0].fields[0], ("kind".into(), t!("hw.value.dedicated")));
        // The whole memory first, then the module.
        assert!(data[2].1[0].summary);
        let ram = &data[2].1[1];
        assert_eq!(ram.name, "G.Skill F4-3200C16-8GVKB");
        assert!(ram.fields.contains(&("size".into(), "8 GB".into())) && ram.fields.contains(&("type".into(), "DDR4".into())) && !ram.fields.iter().any(|(f, _)| f == "rated_speed"));
        let usb = &data[3].1[0];
        assert_eq!(usb.name, "Lightspeed Receiver");
        assert!(usb.fields.contains(&("vendor_id".into(), "046D (Logitech)".into())));
    }

    /// The developer's PC as it was on 2026-12-20 (XMP off): what the overview's copy says – the format he uses, with
    /// the short additions behind the names.
    #[test]
    fn the_overview_copy_with_additions() {
        kit::texts!();
        kit::i18n::set_language("en");
        let module = |part: &str, gb: u64, slot: &str| json!({"Manufacturer": "Unknown", "PartNumber": part, "Capacity": (gb << 30).to_string(), "SMBIOSMemoryType": "26", "FormFactor": "8", "ConfiguredClockSpeed": "2133", "Speed": "2133", "BankLabel": "P0 CHANNEL A", "DeviceLocator": slot});
        let v = json!({
            "wmi": {
                "video": [{"Name": "NVIDIA GeForce RTX 4060 Ti", "PNPDeviceID": r"PCI\VEN_10DE&DEV_2805&SUBSYS_89211043&REV_A1\4&1", "DriverVersion": "32.0.16.2147"}],
                "board": [{"Manufacturer": "Micro-Star International Co., Ltd.", "Product": "MAG X570S TOMAHAWK MAX WIFI (MS-7D54)"}],
                "bios": [{"Manufacturer": "American Megatrends International, LLC.", "SMBIOSBIOSVersion": "1.D3", "ReleaseDate": "20260814000000.000000+000"}],
                "memory": [module("F4-3200C16-8GTZRX", 8, "DIMM 0"), module("F4-3200C16-8GTZRX", 8, "DIMM 1"), module("F4-3200C16-16GIS", 16, "DIMM 0"), module("F4-3200C16-16GIS", 16, "DIMM 1")],
                "disks": [{"DeviceId": "0", "FriendlyName": "SanDisk SSD PLUS 240GB", "BusType": "11", "MediaType": "4", "Size": "240057409536"},
                          {"DeviceId": "2", "FriendlyName": "Samsung SSD 990 PRO with Heatsink 2TB", "BusType": "17", "MediaType": "4", "Size": "2000398934016"}],
                "network": [{"Name": "Intel(R) Wi-Fi 6E AX210 160MHz", "PNPDeviceID": r"PCI\VEN_8086&DEV_2725&SUBSYS_00248086&REV_1A\6&2"},
                            {"Name": "Realtek Gaming 2.5GbE Family Controller", "PNPDeviceID": r"PCI\VEN_10EC&DEV_8125&SUBSYS_7D541462&REV_05\01"}],
            },
            "gpus": [{"vendor": "10DE", "device": "2805", "subsys": "89211043", "integrated": false, "detachable": false}],
        });
        let probes = Probes {
            gpu: Some(Facts { link: Some((4, 8)), link_max: Some((4, 8)), card_gen: Some(4), memory_total: Some(16380.0), vendor: "10DE".into(), device: "2805".into(), ..Default::default() }),
            disk_links: HashMap::from([(2, Link { generation: 4, width: 4, max_generation: 4, max_width: 4 })]),
            sata: HashMap::from([(0, (3, 3))]),
            connections: HashMap::from([
                ("Intel(R) Wi-Fi 6E AX210 160MHz".to_string(), Connection { connected: false, speed: 0 }),
                ("Realtek Gaming 2.5GbE Family Controller".to_string(), Connection { connected: true, speed: 2_500_000_000 }),
            ]),
            today: "2026-12-20".into(),
            ..Default::default()
        };
        let data = parse_with(&v, &probes);
        assert_eq!(
            model_names_as_text(&data),
            "Graphics card\n\tNVIDIA GeForce RTX 4060 Ti · 16 GB · PCIe 4.0 x8\n\
             Motherboard\n\tMicro-Star International Co., Ltd. MAG X570S TOMAHAWK MAX WIFI (MS-7D54) · BIOS 1.D3 (2026-08-14)\n\
             Memory\n\t2× G.Skill F4-3200C16-8GTZRX\n\t2× G.Skill F4-3200C16-16GIS\n\t48 GB DDR4 · running at 2133 MT/s (XMP off)\n\
             Drives\n\tSanDisk SSD PLUS 240GB · SATA 6 Gb/s\n\tSamsung SSD 990 PRO with Heatsink 2TB · NVMe PCIe 4.0 x4\n\
             Network\n\tIntel(R) Wi-Fi 6E AX210 160MHz · not connected\n\tRealtek Gaming 2.5GbE Family Controller · connected, 2.5 Gbit/s\n"
        );
        // The details: the new fields in their places, coloured where it tells something.
        let card = &data[0].1[0];
        assert_eq!(card.fields[..3].iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>(), ["kind", "video_memory", "pcie_link"]);
        assert_eq!((card.field("pcie_link"), card.level("pcie_link")), (Some("4.0 x8 – full (the card can do 4.0 x8)"), Some(Level::Good)));
        let board = &data[1].1[0];
        assert_eq!((board.field("bios_age"), board.level("bios_age")), (Some("4 months – up to date"), Some(Level::Good)));
        let total = &data[2].1[0];
        assert_eq!((total.name.as_str(), total.field("size"), total.field("speed_now")), ("Total", Some("48 GB"), Some("2133 MT/s – rated 3200 MT/s, XMP off")));
        assert_eq!(total.level("speed_now"), Some(Level::Warn));
        let nvme = &data[3].1[1];
        assert_eq!((nvme.field("pcie_link"), nvme.level("pcie_link")), (Some("4.0 x4 – full"), Some(Level::Good)));
        assert_eq!(data[3].1[0].field("link_speed"), Some("6 Gb/s – full speed"));
        // The full copy has the new fields as lines of their own, in the same format as before.
        let all = all_as_text(&HardwareData { data: data.clone(), computer: "PC".into(), speed: None }, false);
        assert!(all.contains("=== Memory ===\nTotal\n  Size: 48 GB\n  Speed now: 2133 MT/s – rated 3200 MT/s, XMP off\n\n"), "{all}");
        // The health from the monitor: behind the link.
        let drives = crate::drive_view::parse(&json!({"drives": [{"number": 2, "model": "Samsung SSD 990 PRO with Heatsink 2TB", "nvme": true, "ssd": true, "status": "Good", "life": 99.0}]}));
        let with = with_health(&data, &drives);
        let nvme = &with[3].1[1];
        assert_eq!(nvme.fields.iter().position(|(f, _)| f == "health"), nvme.fields.iter().position(|(f, _)| f == "pcie_link").map(|i| i + 1));
        assert_eq!((nvme.field("health"), nvme.level("health")), (Some("Good · 99 % life left"), Some(Level::Good)));
        // An x16 card in an x4 slot: the driver says x4 is all there is, Windows that the card has 16 lanes.
        let link = |probes: &Probes| parse_with(&v, probes)[0].1[0].clone();
        let x4 = Probes { gpu: probes.gpu.clone().map(|f| Facts { link: Some((4, 4)), link_max: Some((4, 4)), card_width: Some(16), ..f }), ..probes.clone() };
        assert_eq!((link(&x4).field("pcie_link"), link(&x4).level("pcie_link")), (Some("4.0 x4 – the card can do x16"), Some(Level::Warn)));
        // Without the Nvidia driver: Windows – the card's own lanes against those it runs with.
        let pnp = r"PCI\VEN_10DE&DEV_2805&SUBSYS_89211043&REV_A1\4&1";
        let windows = |width: u32| Probes { gpu: None, pcie: HashMap::from([(pnp.to_string(), Link { generation: 1, width, max_generation: 4, max_width: 16 })]), ..probes.clone() };
        assert_eq!((link(&windows(16)).field("pcie_link"), link(&windows(16)).level("pcie_link")), (Some("4.0 x16 – full (the card can do 4.0 x16)"), Some(Level::Good)));
        assert_eq!((link(&windows(8)).field("pcie_link"), link(&windows(8)).level("pcie_link")), (Some("4.0 x8 – the card can do x16"), Some(Level::Warn)));
        // An old BIOS gets a hint, with XMP on the memory is fine.
        assert_eq!(months_since("20251001000000.000000+000", "2026-12-20"), Some(14));
        assert_eq!(age(14), "1 year and 2 months");
        assert_eq!((age(0), age(1), age(12), age(25)), ("less than a month".into(), "1 month".into(), "1 year".into(), "2 years and 1 month".into()));
    }

    /// The keys: each device its own, the same wherever it stands in the list, and made of what does not change.
    #[test]
    fn a_device_is_known_again() {
        kit::texts!();
        kit::i18n::set_language("en");
        let v = |disks: Value, usb: Value| {
            json!({"wmi": {
                "processor": [{"Name": "CPU X"}],
                "video": [{"Name": "Card", "PNPDeviceID": r"PCI\VEN_10DE&DEV_2805\4&1"}, {"Name": "Card", "PNPDeviceID": r"PCI\VEN_10DE&DEV_2805\4&2"}],
                "board": [{"Manufacturer": "Maker", "Product": "Board"}],
                "memory": [{"PartNumber": "P", "BankLabel": "A", "DeviceLocator": "0", "SerialNumber": "S1"}, {"PartNumber": "P", "BankLabel": "A", "DeviceLocator": "1", "SerialNumber": "S2"}, {"PartNumber": "Q", "BankLabel": "B"}, {"PartNumber": "Q", "BankLabel": "B"}],
                "disks": disks, "usb": usb,
                "network": [{"Name": "Net", "PNPDeviceID": r"PCI\ven_8086&dev_2725\6&2"}],
                "sound": [{"Name": "Sound", "PNPDeviceID": r"HDAUDIO\FUNC_01&VEN_10EC&DEV_0897\5&2"}],
            }})
        };
        let disk = |number: &str, serial: &str| json!({"DeviceId": number, "FriendlyName": "SSD", "SerialNumber": serial});
        let (a, b) = (json!({"Name": "USB Composite Device", "PNPDeviceID": r"USB\VID_0DB0&PID_0076\1"}), json!({"Name": "Receiver", "PNPDeviceID": r"USB\VID_046D&PID_C539\2"}));
        let keys = |v: &Value| -> BTreeMap<String, Vec<String>> { parse(v).into_iter().map(|(c, d)| (c, d.into_iter().filter(|d| !d.summary).map(|d| d.key).collect())).collect() };
        let one = keys(&v(json!([disk("0", "S1"), disk("1", "S2")]), json!([a, b])));
        assert_eq!(one["processor"], ["processor|CPU X"]);
        assert_eq!(one["graphics_card"], [r"graphics_card|PCI\VEN_10DE&DEV_2805\4&1", r"graphics_card|PCI\VEN_10DE&DEV_2805\4&2"]);
        assert_eq!(one["motherboard"], ["motherboard|Maker Board"]);
        assert_eq!(one["memory"], ["memory|A / 0|P|S1", "memory|A / 1|P|S2", "", ""], "two that cannot be told apart have none");
        assert_eq!(one["drives"], ["drives|SSD|S1", "drives|SSD|S2"]);
        assert_eq!(one["network"], [r"network|PCI\VEN_8086&DEV_2725\6&2"]);
        assert_eq!(one["audio"], [r"audio|HDAUDIO\FUNC_01&VEN_10EC&DEV_0897\5&2"]);
        assert_eq!(one["usb_devices"], ["usb|046D:C539", "usb|0DB0:0076"]);
        // The disks have other numbers and Windows another order: the same keys.
        let other = keys(&v(json!([disk("1", "S1"), disk("0", "S2")]), json!([b, a])));
        assert_eq!((&other["drives"], &other["usb_devices"]), (&vec!["drives|SSD|S2".to_string(), "drives|SSD|S1".to_string()], &one["usb_devices"]));
        // No serial number, or the same one twice: the disk's number.
        assert_eq!(keys(&v(json!([disk("0", ""), disk("1", "X"), disk("2", "X")]), json!([])))["drives"], ["drives|SSD|number 0", "drives|SSD|number 1", "drives|SSD|number 2"]);
    }

    /// A given name stands before the original one, in the overview, the details and both copies; without names all is as before.
    #[test]
    fn given_names_are_shown_and_copied() {
        kit::texts!();
        kit::i18n::set_language("en");
        let usb = |id: &str, name: &str| json!({"Name": name, "PNPDeviceID": format!(r"USB\VID_{id}\1&2")});
        let v = json!({"wmi": {
            "disks": [{"DeviceId": "0", "FriendlyName": "SSD", "SerialNumber": "SECRET1"}, {"DeviceId": "1", "FriendlyName": "SSD", "SerialNumber": "SECRET2"}, {"DeviceId": "2", "FriendlyName": "SSD", "SerialNumber": "SECRET3"}],
            "usb": [usb("0DB0&PID_0076", "USB Input Device"), usb("FFFE&PID_0001", "USB Input Device"), usb("046D&PID_C539", "Lightspeed Receiver")],
        }});
        let data = parse(&v);
        assert_eq!(model_names_as_text(&data), "Drives\n\t3× SSD\nUSB devices\n\tLightspeed Receiver\n\tUSB device\n\tUSB device (MSI)\n");
        assert_eq!(with_names(data.clone(), &DeviceNames::new()), data);
        let mut names = DeviceNames::new();
        for (key, name) in [("drives|SSD|SECRET2", "Games"), ("usb|0DB0:0076", "Lights"), ("usb|FFFE:0001", "Stick"), ("usb|046D:C539", "Mouse"), ("gone", "Gone")] {
            crate::device_names::set(&mut names, key, crate::device_names::DeviceName { name: name.into(), ..Default::default() });
        }
        let named = with_names(data, &names);
        assert_eq!(model_names_as_text(&named), "Drives\n\t2× SSD\n\tGames (SSD)\nUSB devices\n\tMouse (Lightspeed Receiver)\n\tStick\n\tLights (MSI)\n");
        let all = all_as_text(&HardwareData { data: named.clone(), computer: "PC".into(), speed: None }, true);
        assert!(all.contains("Games (SSD)\n  Original name: SSD\n") && all.contains("Lights (MSI)\n  Original name: USB device (MSI)\n"), "{all}");
        assert!(!all.contains("SECRET") && !all.contains("usb|"), "{all}");
        // Two with the same name are still two devices.
        crate::device_names::set(&mut names, "drives|SSD|SECRET1", crate::device_names::DeviceName { name: "Games".into(), ..Default::default() });
        assert_eq!(model_names(&with_names(parse(&v), &names)[0].1), ["Games (SSD)", "Games (SSD)", "SSD"]);
    }

    #[test]
    fn the_displays() {
        kit::texts!();
        kit::i18n::set_language("en");
        let v = json!({"wmi": {
            "video": [{"Name": "NVIDIA GeForce RTX 4060 Ti", "PNPDeviceID": r"PCI\VEN_10DE&DEV_2805&SUBSYS_89211043&REV_A1\4&1"}],
            "board": [{"Manufacturer": "MSI", "Product": "X"}],
        }});
        let data = parse_with(&v, &Probes { displays: crate::displays::testing::examples(), ..Default::default() });
        assert_eq!(
            model_names_as_text(&data),
            "Graphics card\n\tNVIDIA GeForce RTX 4060 Ti\n\
             Displays\n\tSamsung TEST27 · 27″ · 2560 × 1440 · 120 Hz\n\tDELL TWO · 27″ · 2560 × 1440 · 60 Hz\n\tInternal display · 15.5″ · switched off in Windows\n\
             Motherboard\n\tMSI X\n"
        );
        let shown = &data[1].1;
        assert_eq!(
            as_text("displays", &shown[..2], true),
            "=== Displays ===\nSamsung TEST27\n  Manufacturer: Samsung\n  Model: TEST27\n  Screen size: 27″ (60 × 34 cm)\n  Resolution: 2560 × 1440\n  \
             Refresh rate: 119.88 Hz – the highest Windows offers at this resolution\n  Scaling: 125 %\n  Interface: HDMI\n  HDR: supported, but off\n  Colour depth: 10 bits per colour\n  \
             Position: main display (0, 0)\n  Manufactured: 2021, week 14\n  Serial number: ████████\n\n\
             DELL TWO\n  Manufacturer: Dell\n  Model: DELL TWO\n  Screen size: 27″ (60 × 34 cm)\n  Resolution: 2560 × 1440\n  \
             Refresh rate: 59.95 Hz – 144 Hz is possible\n  Scaling: 125 %\n  Interface: HDMI\n  HDR: supported, but off\n  Colour depth: 10 bits per colour\n  \
             Position: 2560, 0\n  Manufactured: model year 2020"
        );
        assert_eq!((shown[0].level("refresh_rate"), shown[1].level("refresh_rate")), (Some(Level::Good), Some(Level::Warn)));
        assert_eq!(shown[2].field("display_state"), Some("connected, but switched off in Windows"));
        // Each can be given a name, and the same one twice (no serial number of its own) cannot.
        assert!(shown.iter().all(|d| d.key.starts_with("displays|")));
        let mut names = DeviceNames::new();
        crate::device_names::set(&mut names, &shown[0].key, crate::device_names::DeviceName { name: "Left".into(), ..Default::default() });
        assert!(model_names_as_text(&with_names(data.clone(), &names)).contains("\n\tLeft (Samsung TEST27) · 27″ · 2560 × 1440 · 120 Hz\n"));
        let one = crate::displays::testing::examples().remove(0);
        assert!(displays(&[one.clone(), one]).iter().all(|d| d.key.is_empty()));
        // One display alone: its place says nothing. None at all: no category.
        let alone = displays(&crate::displays::testing::examples()[..1]);
        assert_eq!((alone[0].field("desktop_place"), alone[0].field("serial_number")), (None, Some("SERIAL42")));
        assert_eq!(parse(&v).iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(), ["graphics_card", "motherboard"]);
    }

    #[test]
    fn the_speed_the_modules_are_made_for() {
        kit::texts!();
        kit::i18n::set_language("en");
        for (part, speed) in [
            ("F4-3200C16-8GTZRX", Some(3200)),
            ("F5-6000J3038F16GX2-TZ5RK", Some(6000)),
            ("CMK16GX4M2B3200C16", Some(3200)),
            ("CMH32GX5M2B5600C36", Some(5600)),
            ("KF432C16BB/8", Some(3200)),
            ("KF560C40BBK2-32", Some(6000)),
            ("KHX3200C16D4/8GX", Some(3200)),
            ("BL8G32C16U4B.M8FE1", Some(3200)),
            ("BL2K16G36C16U4B", Some(3600)),
            ("TF3D416G3200HC16F01", Some(3200)),
            ("AX4U320016G16A-SB10", Some(3200)),
            ("CT8G4DFS832A.C8FBR2", None),
            ("M378A1K43CB2-CTD", None),
            ("", None),
        ] {
            assert_eq!(rated_speed(part), speed, "{part}");
        }
        let row = |part: &str, now: &str, reported: &str| json!({"PartNumber": part, "ConfiguredClockSpeed": now, "Speed": reported}).as_object().cloned().unwrap();
        // XMP off: Windows says 2133 for both, the part number 3200.
        let off = memory_speed(&[row("F4-3200C16-8GTZRX", "2133", "2133")]).unwrap();
        assert_eq!((off.now, off.rated, off.xmp, off.ok()), (2133, Some(3200), true, false));
        let on = memory_speed(&[row("F4-3200C16-8GTZRX", "3200", "3200")]).unwrap();
        assert!(on.ok() && on.xmp);
        assert_eq!(on.field(), "3200 MT/s – as rated, XMP on");
        // A module without XMP: as Windows reports it; slower than that is said too.
        let plain = memory_speed(&[row("CT8G4DFS832A", "3200", "3200")]).unwrap();
        assert_eq!((plain.ok(), plain.xmp, plain.field()), (true, false, "3200 MT/s – as rated".to_string()));
        assert!(!memory_speed(&[row("CT8G4DFS832A", "2666", "3200")]).unwrap().ok());
        assert_eq!(memory_speed(&[row("X", "", "")]), None);
        // Mixed kits run as fast as the slowest is made for: 3200 with XMP on is right for 3200 + 3600 modules.
        let mixed = memory_speed(&[row("F4-3200C16-8GTZRX", "3200", "2133"), row("F4-3600C18-16GTZN", "3200", "2133")]).unwrap();
        assert_eq!((mixed.rated, mixed.ok()), (Some(3200), true));
        // One module the patterns do not know (JEDEC 3200) next to a 3600 kit: 3200 is all the mix can.
        let unknown = memory_speed(&[row("F4-3600C18-16GTZN", "3200", "2133"), row("CT16G4DFRA32A", "3200", "3200")]).unwrap();
        assert_eq!((unknown.rated, unknown.xmp, unknown.ok()), (Some(3200), false, true));
        assert_eq!((bits(2_500_000_000), bits(1_000_000_000), bits(866_700_000)), ("2.5 Gbit/s".to_string(), "1 Gbit/s".to_string(), "866.7 Mbit/s".to_string()));
    }
}
