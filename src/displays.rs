//! The connected displays, straight from Windows and without admin rights – for the tab "Displays" and the hardware
//! data. What a display says about itself (maker, model, size, year, serial number) stands in its EDID, which Windows
//! keeps in the registry; how it runs now (resolution, refresh rate, scaling, HDR) comes from the display
//! configuration. Only reading: nothing here changes a setting or talks to the display.
//!
//! `read` gathers one `Seen` per connected output, `displays` makes the list from it – virtual displays (remote access,
//! streaming) left out like virtual network adapters. Nothing Windows leaves out is guessed: such a value is `None`.

use std::collections::{BTreeSet, HashMap, HashSet};

use kit::t;
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, LUID, POINT};
use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, DM_INTERLACED, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsExW, MONITOR_DEFAULTTONULL, MonitorFromPoint};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RegGetValueW};
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext};

use crate::energy::num;

/// The makers behind the three letters of an EDID (an excerpt: monitors and the panels of laptops).
const MAKERS: [(&str, &str); 66] = [
    ("SAM", "Samsung"), ("SEC", "Samsung"), ("SDC", "Samsung"), ("GSM", "LG"), ("LGD", "LG Display"), ("LPL", "LG Display"), ("DEL", "Dell"),
    ("AUS", "Asus"), ("ACI", "Asus"), ("ACR", "Acer"), ("AOC", "AOC"), ("BNQ", "BenQ"), ("HWP", "HP"), ("HPN", "HP"), ("HPC", "HP"), ("LEN", "Lenovo"),
    ("MSI", "MSI"), ("GBT", "Gigabyte"), ("PHL", "Philips"), ("VSC", "ViewSonic"), ("IVM", "Iiyama"), ("ENC", "Eizo"), ("NEC", "NEC"), ("SNY", "Sony"),
    ("MEI", "Panasonic"), ("TSB", "Toshiba"), ("SHP", "Sharp"), ("HSD", "HannStar"), ("HSP", "HannSpree"), ("AUO", "AU Optronics"), ("BOE", "BOE"),
    ("CMN", "Innolux"), ("CMO", "Chi Mei"), ("INL", "Innolux"), ("IVO", "InfoVision"), ("CSO", "CSOT"), ("CSW", "CSOT"), ("TMX", "Tianma"), ("APP", "Apple"),
    ("HWV", "Huawei"), ("XMI", "Xiaomi"), ("MED", "Medion"), ("FUS", "Fujitsu"), ("FUJ", "Fujitsu"), ("GWY", "Gateway"), ("HIT", "Hitachi"), ("VIZ", "Vizio"),
    ("TCL", "TCL"), ("PIO", "Pioneer"), ("ONK", "Onkyo"), ("DON", "Denon"), ("YMH", "Yamaha"), ("WAC", "Wacom"), ("RZR", "Razer"), ("GGL", "Google"), ("VLV", "Valve"),
    ("VES", "Vestel"), ("GRU", "Grundig"), ("LOE", "Loewe"), ("MEL", "Mitsubishi"), ("SPT", "Sceptre"), ("WDE", "Westinghouse"), ("TPV", "TPV"), ("PKB", "Packard Bell"),
    ("KTC", "KTC"), ("HKC", "HKC"),
];

/// When a display was built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Year {
    /// The year of manufacture, and the week if it is given.
    Made(i32, Option<u8>),
    /// Only the model's year, not when this one was built.
    Model(i32),
}

/// What a display says about itself – each value only if it is possible.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Edid {
    /// The maker's three letters ("SAM") and its number for the model.
    pub maker: Option<String>,
    pub product: u16,
    pub model: Option<String>,
    pub serial: Option<String>,
    /// Width and height of the picture in millimetres.
    pub size: Option<(u32, u32)>,
    pub year: Option<Year>,
}

/// The first block of an EDID (128 bytes); the extensions behind it hold nothing that is shown here. `None` for one
/// that is damaged: too short, without its header, with a wrong checksum.
pub fn parse_edid(data: &[u8], this_year: i32) -> Option<Edid> {
    let b = data.get(..128)?;
    if b[..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] || b.iter().fold(0u8, |sum, x| sum.wrapping_add(*x)) != 0 {
        return None;
    }
    // Four descriptors: a detailed timing, or (its first bytes 0) a text with a tag.
    let descriptors = || b[54..126].chunks(18);
    let text = |tag: u8| descriptors().find(|d| d[..3] == [0, 0, 0] && d[3] == tag).and_then(|d| edid_text(&d[5..]));
    let number = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
    let made = 1990 + b[17] as i32;
    Some(Edid {
        maker: maker_letters(u16::from_be_bytes([b[8], b[9]])),
        product: u16::from_le_bytes([b[10], b[11]]),
        model: text(0xFC),
        serial: text(0xFF).filter(|s| !placeholder(s)).or_else(|| (number > 1 && number.to_le_bytes().iter().any(|x| *x != b[12])).then(|| number.to_string())),
        size: picture_size(b[21], b[22], descriptors().next().filter(|d| d[0] != 0 || d[1] != 0)),
        // 0 is 1990, before there was an EDID: the byte was never filled in.
        year: (b[17] > 0 && made <= this_year).then(|| if b[16] == 0xFF { Year::Model(made) } else { Year::Made(made, (1..=53).contains(&b[16]).then_some(b[16])) }),
    })
}

/// A text of an EDID: up to a line feed, padded with spaces.
fn edid_text(bytes: &[u8]) -> Option<String> {
    let text: String = bytes.iter().take_while(|c| **c != 0x0A && **c != 0).filter(|c| (0x20..0x7F).contains(*c)).map(|c| *c as char).collect();
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

/// Serial numbers nobody gave: "0", "1", "00000000", and 0x01010101 written as a number.
fn placeholder(serial: &str) -> bool {
    let first = serial.chars().next();
    serial.chars().all(|c| Some(c) == first) || serial == "16843009"
}

/// Three letters of five bits each, A = 1.
fn maker_letters(id: u16) -> Option<String> {
    [10, 5, 0].iter().map(|shift| ((id >> shift) & 0x1F) as u8).map(|l| (1..=26).contains(&l).then(|| (b'A' + l - 1) as char)).collect()
}

/// The size in millimetres: from the detailed timing if it agrees with the centimetres (some displays give centimetres
/// there, or the size of another model), else the centimetres.
fn picture_size(w_cm: u8, h_cm: u8, timing: Option<&[u8]>) -> Option<(u32, u32)> {
    // With one of the two 0 the other one is an aspect ratio, with both it is a projector.
    let cm = (w_cm > 0 && h_cm > 0).then_some((w_cm as u32 * 10, h_cm as u32 * 10));
    let mm = timing.map(|d| (d[12] as u32 | (d[14] as u32 >> 4) << 8, d[13] as u32 | (d[14] as u32 & 0xF) << 8));
    let possible = |s: &(u32, u32)| {
        let inches = diagonal(*s);
        // 16 × 9 cm, 160 × 90 cm and the like are the aspect ratio of a TV that does not say its size.
        s.0 > 0 && s.1 > 0 && (3.0..=200.0).contains(&inches) && ![(160, 90), (160, 100), (1600, 900), (1600, 1000)].contains(s)
    };
    let agrees = |s: &(u32, u32)| cm.is_none_or(|c| s.0.abs_diff(c.0) <= 10 && s.1.abs_diff(c.1) <= 10);
    mm.filter(|s| possible(s) && agrees(s)).or(cm.filter(possible))
}

/// In inches.
fn diagonal((w, h): (u32, u32)) -> f64 {
    (w as f64).hypot(h as f64) / 25.4
}

/// How a display is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connector {
    Named(&'static str),
    /// Built into the device: a laptop's own.
    Internal,
    /// A USB adapter or dock with graphics of its own (DisplayLink).
    Usb,
    Wireless,
    Unknown,
}

fn connector(technology: i32) -> Connector {
    match technology {
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL => Connector::Named("DisplayPort"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_USB_TUNNEL => Connector::Named("DisplayPort (USB4 / Thunderbolt)"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI => Connector::Named("HDMI"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI => Connector::Named("DVI"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15 => Connector::Named("VGA"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EXTERNAL => Connector::Named("UDI"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_SDI => Connector::Named("SDI"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_SVIDEO => Connector::Named("S-Video"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_COMPOSITE_VIDEO => Connector::Named("Composite"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_COMPONENT_VIDEO => Connector::Named("Component"),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED => Connector::Internal,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED => Connector::Usb,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST => Connector::Wireless,
        _ => Connector::Unknown,
    }
}

/// A display that only exists in software: Windows says so, or its "graphics card" (`adapter`, a device path) is no
/// device on a bus – drivers for streaming and remote access often claim HDMI. A wireless display is a real one.
fn is_virtual(technology: i32, adapter: &str) -> bool {
    let a = adapter.to_uppercase();
    let software = ["ROOT#", "SWD#", "VMBUS#"].iter().any(|bus| a.trim_start_matches(r"\\?\").starts_with(bus)) && !a.contains("BASICDISPLAY");
    technology == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL || (software && technology != DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST)
}

/// How a display runs now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Picture {
    /// Real pixels, as Windows' settings show it (a display turned upright is higher than wide).
    pub width: u32,
    pub height: u32,
    /// The top left corner on the desktop; the main display's is 0, 0.
    pub x: i32,
    pub y: i32,
    pub hz: f64,
    pub interlaced: bool,
    /// The refresh rates Windows offers at this resolution and colour depth, without the interlaced ones.
    pub rates: BTreeSet<u32>,
    /// In percent.
    pub scaling: Option<u32>,
    /// HDR: (supported, on).
    pub hdr: Option<(bool, bool)>,
    /// Bits per colour.
    pub bits: Option<u32>,
    /// Which picture of the graphics card it shows (card, number) – displays with the same one show the same.
    source: Output,
    shared: bool,
}

/// The refresh rate against what Windows offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rate {
    Highest,
    /// This many Hz are possible.
    Lower(u32),
}

impl Picture {
    pub fn main(&self) -> bool {
        (self.x, self.y) == (0, 0)
    }

    /// `None` where it cannot be said: interlaced, or a picture for several displays – what Windows offers then is not
    /// what each of them can do.
    pub fn rate(&self) -> Option<Rate> {
        if self.interlaced || self.shared {
            return None;
        }
        // 59 and 60, 119 and 120 are the same rate, named in two ways (59.94 Hz).
        self.rates.last().map(|best| if *best as f64 > self.hz + 1.5 { Rate::Lower(*best) } else { Rate::Highest })
    }
}

/// One connected display.
#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    edid: Edid,
    connector: Connector,
    /// How it runs – `None`: connected, but switched off in Windows.
    pub picture: Option<Picture>,
    /// Windows' path of the device; it changes with the port the display is plugged into.
    path: String,
}

impl Display {
    /// Stays the same as long as it is this display: maker, product and serial number – or, without a serial number, its
    /// device path, which stays while it is plugged into the same port. Holds the serial number: not to be shown.
    pub fn id(&self) -> String {
        match (&self.edid.maker, &self.edid.serial) {
            (Some(maker), Some(serial)) => format!("{maker}-{:04X}-{serial}", self.edid.product),
            _ => self.path.to_lowercase(),
        }
    }

    /// "Samsung" – or the three letters of a maker that is not in the list.
    pub fn maker(&self) -> Option<&str> {
        let letters = self.edid.maker.as_deref()?;
        Some(MAKERS.iter().find(|(l, _)| *l == letters).map_or(letters, |(_, name)| *name))
    }

    pub fn model(&self) -> Option<String> {
        self.edid.model.clone().or_else(|| self.edid.maker.as_ref().map(|_| format!("{:04X}", self.edid.product)))
    }

    /// "Samsung LC49G95T"; a laptop's own panel mostly has no name.
    pub fn name(&self) -> String {
        if self.connector == Connector::Internal && self.edid.model.is_none() {
            return t!("hw.name.internal_display");
        }
        match (self.maker(), self.model()) {
            // "DELL U2720Q" names its maker already.
            (Some(maker), Some(model)) if !model.to_lowercase().starts_with(&maker.to_lowercase()) => format!("{maker} {model}"),
            (_, Some(model)) => model,
            _ => t!("hw.name.display"),
        }
    }

    pub fn serial(&self) -> Option<&str> {
        self.edid.serial.as_deref()
    }

    /// "49″"; a small one (a laptop's) with its decimal: "15.6″".
    pub fn inches(&self) -> Option<String> {
        let d = diagonal(self.edid.size?);
        Some(format!("{}″", num(d, if d >= 20.0 || (d - d.round()).abs() < 0.05 { 0 } else { 1 })))
    }

    /// "49″ (119 × 34 cm)".
    pub fn size(&self) -> Option<String> {
        let (w, h) = self.edid.size?;
        Some(format!("{} ({} × {} cm)", self.inches()?, num(w as f64 / 10.0, 0), num(h as f64 / 10.0, 0)))
    }

    /// "2021, week 14", "model year 2021".
    pub fn made(&self) -> Option<String> {
        Some(match self.edid.year? {
            Year::Made(year, Some(week)) => t!("hw.value.made_week", year = year, week = week),
            Year::Made(year, None) => year.to_string(),
            Year::Model(year) => t!("hw.value.model_year", year = year),
        })
    }

    pub fn connector(&self) -> Option<String> {
        Some(match self.connector {
            Connector::Named(name) => name.to_string(),
            Connector::Internal => t!("hw.value.connector_internal"),
            Connector::Usb => t!("hw.value.connector_usb"),
            Connector::Wireless => t!("hw.value.connector_wireless"),
            Connector::Unknown => return None,
        })
    }

    pub fn resolution(&self) -> Option<String> {
        self.picture.as_ref().map(|p| format!("{} × {}", p.width, p.height))
    }

    /// The names of the others of `all` that show the same picture.
    pub fn same_picture(&self, all: &[Display]) -> Vec<String> {
        let source = |d: &Display| d.picture.as_ref().map(|p| p.source);
        all.iter().filter(|d| !std::ptr::eq(*d, self) && source(d).is_some() && source(d) == source(self)).map(Display::name).collect()
    }
}

/// A refresh rate as exactly as it is worth: "120 Hz", "59.94 Hz".
pub fn exact_hz(hz: f64) -> String {
    let hundredths = (hz * 100.0).round() as i64;
    let decimals = if hundredths % 100 == 0 { 0 } else if hundredths % 10 == 0 { 1 } else { 2 };
    format!("{} Hz", num(hundredths as f64 / 100.0, decimals))
}

// ---------- From Windows ----------

/// A graphics card (its number until the next start) and one of its outputs or pictures.
type Output = (i64, u32);

/// One connected output as Windows describes it.
#[derive(Debug, Clone, Default)]
struct Seen {
    target: Output,
    technology: i32,
    /// The graphics card's device path.
    adapter: String,
    /// The display's device path, "" if Windows knows no display there.
    path: String,
    /// The name Windows gives it, "" without one.
    friendly: String,
    /// Maker and product as Windows read them from the EDID.
    ids: Option<(u16, u16)>,
    edid: Vec<u8>,
    picture: Option<Picture>,
}

/// The displays from what was seen: the main one first, then as they stand on the desktop, those switched off last.
fn displays(seen: Vec<Seen>, this_year: i32) -> Vec<Display> {
    let mut pictures: HashMap<Output, usize> = HashMap::new();
    for p in seen.iter().filter_map(|s| s.picture.as_ref()) {
        *pictures.entry(p.source).or_default() += 1;
    }
    let mut paths = HashSet::new();
    // Those in use first: a laptop's panel can hang on two graphics cards, one of which has it switched off.
    let (on, off): (Vec<Seen>, Vec<Seen>) = seen.into_iter().filter(|s| !is_virtual(s.technology, &s.adapter)).partition(|s| s.picture.is_some());
    let mut out: Vec<Display> = on
        .into_iter()
        .chain(off.into_iter().filter(|s| !s.path.is_empty()))
        .filter(|s| s.path.is_empty() || paths.insert(s.path.to_lowercase()))
        .map(|s| {
            let mut edid = parse_edid(&s.edid, this_year).unwrap_or_else(|| {
                let (maker, product) = s.ids.unwrap_or_default();
                Edid { maker: maker_letters(maker), product, ..Default::default() }
            });
            edid.model = edid.model.or(Some(s.friendly.trim().to_string()).filter(|f| !f.is_empty()));
            let path = if s.path.is_empty() { format!("output {}", s.target.1) } else { s.path };
            let picture = s.picture.map(|p| Picture { shared: pictures.get(&p.source).is_some_and(|n| *n > 1), ..p });
            Display { edid, connector: connector(s.technology), picture, path }
        })
        .collect();
    out.sort_by_key(|d| d.picture.as_ref().map_or((true, false, 0, 0), |p| (false, !p.main(), p.x, p.y)));
    out
}

/// The connected displays now. An error where Windows gives none, e.g. in a remote session.
pub fn read() -> Result<Vec<Display>, String> {
    let (year, ..) = crate::energy::local(std::time::SystemTime::now());
    Ok(displays(seen()?, year as i32))
}

/// Makes this thread see real pixels while it lives. The program's manifest says so for all of it already, but not for
/// the tests' exe.
struct RealPixels(DPI_AWARENESS_CONTEXT);

impl RealPixels {
    fn new() -> RealPixels {
        RealPixels(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for RealPixels {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

fn from_wide(text: &[u16]) -> String {
    String::from_utf16_lossy(text.split(|c| *c == 0).next().unwrap_or_default())
}

fn output(adapter: LUID, id: u32) -> Output {
    ((adapter.HighPart as i64) << 32 | adapter.LowPart as i64, id)
}

/// The paths from the graphics cards' pictures to their outputs, and the modes they refer to.
fn paths(flags: u32) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>), String> {
    let mut error = 0;
    // A display can come between the question for the size and the one for the data: then once more.
    for _ in 0..5 {
        let (mut n_paths, mut n_modes) = (0, 0);
        error = unsafe { GetDisplayConfigBufferSizes(flags, &mut n_paths, &mut n_modes) };
        if error != 0 {
            break;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n_paths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); n_modes as usize];
        error = unsafe { QueryDisplayConfig(flags, &mut n_paths, paths.as_mut_ptr(), &mut n_modes, modes.as_mut_ptr(), std::ptr::null_mut()) };
        if error == 0 {
            paths.truncate(n_paths as usize);
            modes.truncate(n_modes as usize);
            return Ok((paths, modes));
        }
        if error != ERROR_INSUFFICIENT_BUFFER {
            break;
        }
    }
    Err(format!("the display configuration cannot be read (error {error})"))
}

/// Asks for one of the `DISPLAYCONFIG_…` structures, which all begin with the header.
///
/// # Safety
/// `T` must be the structure that belongs to `kind`.
unsafe fn info<T: Copy>(kind: i32, adapter: LUID, id: u32) -> Option<T> {
    unsafe {
        let mut packet: T = std::mem::zeroed();
        let header = (&raw mut packet).cast::<DISPLAYCONFIG_DEVICE_INFO_HEADER>();
        header.write(DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size_of::<T>() as u32, adapterId: adapter, id });
        (DisplayConfigGetDeviceInfo(header) == 0).then_some(packet)
    }
}

fn seen() -> Result<Vec<Seen>, String> {
    let _pixels = RealPixels::new();
    // All paths, for the displays that are connected but switched off – where that fails, those in use.
    let (paths, modes) = paths(QDC_ALL_PATHS).or_else(|_| paths(QDC_ONLY_ACTIVE_PATHS))?;
    const ACTIVE: u32 = 1; // DISPLAYCONFIG_PATH_ACTIVE
    let mut known = HashSet::new();
    let mut out = vec![];
    // Those in use first: an output that is in use also has paths that are not.
    for active in [true, false] {
        for p in paths.iter().filter(|p| (p.flags & ACTIVE != 0) == active && (active || p.targetInfo.targetAvailable != 0)) {
            let (adapter, id) = (p.targetInfo.adapterId, p.targetInfo.id);
            if !known.insert(output(adapter, id)) {
                continue;
            }
            let name = unsafe { info::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, adapter, id) };
            let card = unsafe { info::<DISPLAYCONFIG_ADAPTER_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME, adapter, id) };
            let path = name.map(|n| from_wide(&n.monitorDevicePath)).unwrap_or_default();
            out.push(Seen {
                target: output(adapter, id),
                technology: p.targetInfo.outputTechnology,
                adapter: card.map(|c| from_wide(&c.adapterDevicePath)).unwrap_or_default(),
                friendly: name.map(|n| from_wide(&n.monitorFriendlyDeviceName)).unwrap_or_default(),
                // Bit 2: the two ids are from an EDID. The maker's letters stand there as in the EDID, high byte first.
                ids: name.filter(|n| unsafe { n.flags.Anonymous.value } & 4 != 0).map(|n| (n.edidManufactureId.swap_bytes(), n.edidProductCodeId)),
                edid: edid_of(&path),
                path,
                picture: active.then(|| picture(p, &modes)).flatten(),
            });
        }
    }
    Ok(out)
}

/// The EDID Windows keeps for a display by its device path; empty without one.
fn edid_of(path: &str) -> Vec<u8> {
    let Some(instance) = (!path.is_empty()).then(|| crate::probe::interface_instance(&crate::probe::wide(path))).flatten() else { return vec![] };
    let key = crate::probe::wide(&format!(r"SYSTEM\CurrentControlSet\Enum\{instance}\Device Parameters"));
    // The most an EDID can have: 256 blocks.
    let mut data = vec![0u8; 128 * 256];
    let mut size = data.len() as u32;
    let error = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), crate::probe::wide("EDID").as_ptr(), RRF_RT_REG_BINARY, std::ptr::null_mut(), data.as_mut_ptr().cast(), &mut size) };
    data.truncate(if error == 0 { size as usize } else { 0 });
    data
}

/// How an output that is in use runs.
fn picture(p: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> Option<Picture> {
    let source = modes.get(unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize).filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE).map(|m| unsafe { m.Anonymous.sourceMode })?;
    let mut out = Picture { width: source.width, height: source.height, x: source.position.x, y: source.position.y, source: output(p.sourceInfo.adapterId, p.sourceInfo.id), ..Default::default() };
    let rate = p.targetInfo.refreshRate;
    if rate.Denominator > 0 {
        out.hz = rate.Numerator as f64 / rate.Denominator as f64;
    }
    out.interlaced = [DISPLAYCONFIG_SCANLINE_ORDERING_INTERLACED_UPPERFIELDFIRST, DISPLAYCONFIG_SCANLINE_ORDERING_INTERLACED_LOWERFIELDFIRST].contains(&p.targetInfo.scanLineOrdering);
    if let Some(name) = unsafe { info::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, p.sourceInfo.adapterId, p.sourceInfo.id) } {
        if let Some(now) = mode(&name.viewGdiDeviceName, ENUM_CURRENT_SETTINGS) {
            (out.width, out.height) = (now.dmPelsWidth, now.dmPelsHeight);
            // Without an exact rate – and where Windows varies the rate by itself, the one that is set.
            if now.dmDisplayFrequency as f64 > out.hz + 1.5 && !out.interlaced {
                out.hz = now.dmDisplayFrequency as f64;
            }
            out.rates = (0..)
                .map_while(|i| mode(&name.viewGdiDeviceName, i))
                .filter(|m| (m.dmPelsWidth, m.dmPelsHeight, m.dmBitsPerPel) == (now.dmPelsWidth, now.dmPelsHeight, now.dmBitsPerPel))
                // 0 and 1 stand for "whatever the hardware does".
                .filter(|m| unsafe { m.Anonymous2.dmDisplayFlags } & DM_INTERLACED == 0 && m.dmDisplayFrequency > 1)
                .map(|m| m.dmDisplayFrequency)
                .collect();
        }
    }
    let monitor = unsafe { MonitorFromPoint(POINT { x: out.x + 1, y: out.y + 1 }, MONITOR_DEFAULTTONULL) };
    if !monitor.is_null() {
        let (mut dpi, mut dpi_y) = (0, 0);
        let known = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) } >= 0 && dpi > 0;
        out.scaling = known.then(|| (dpi as f64 / 0.96).round() as u32);
    }
    (out.hdr, out.bits) = color(p.targetInfo.adapterId, p.targetInfo.id);
    Some(out)
}

/// One of the modes of a display by Windows' name for it ("\\.\DISPLAY1"), or the one it runs in.
fn mode(display: &[u16; 32], number: u32) -> Option<DEVMODEW> {
    let mut m = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    (unsafe { EnumDisplaySettingsExW(display.as_ptr(), number, &mut m, 0) } != 0).then_some(m)
}

/// DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2 (Windows 11 24H2), not in windows-sys yet: tells HDR from the wide colours
/// of a display without HDR, which the older question mixes.
#[repr(C)]
#[derive(Clone, Copy)]
struct ColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
    encoding: i32,
    bits: u32,
    /// 0 = SDR, 1 = wide colours, 2 = HDR.
    mode: i32,
}
const GET_ADVANCED_COLOR_INFO_2: i32 = 15;

/// HDR (supported, on) and bits per colour.
fn color(adapter: LUID, id: u32) -> (Option<(bool, bool)>, Option<u32>) {
    let (hdr, bits) = if let Some(c) = unsafe { info::<ColorInfo2>(GET_ADVANCED_COLOR_INFO_2, adapter, id) } {
        ((c.value & 0x10 != 0, c.mode == 2), c.bits)
    } else if let Some(c) = unsafe { info::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, adapter, id) } {
        // Bit 0: supported, 1: on, 2: on, but only for wide colours.
        let v = unsafe { c.Anonymous.value };
        ((v & 1 != 0, v & 0b110 == 0b010), c.bitsPerColorChannel)
    } else {
        return (None, None);
    };
    (Some(hdr), (1..=16).contains(&bits).then_some(bits))
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A made-up EDID: maker, product 0x1234, the 32-bit serial number, week and year bytes, centimetres, millimetres
    /// of the detailed timing, texts with their tags – with a right checksum and `extensions` empty blocks behind it.
    pub struct Fake {
        pub maker: [u8; 3],
        pub number: u32,
        pub made: (u8, u8),
        pub cm: (u8, u8),
        pub mm: (u32, u32),
        pub texts: Vec<(u8, &'static str)>,
        pub extensions: u8,
    }

    impl Default for Fake {
        fn default() -> Fake {
            Fake { maker: *b"SAM", number: 0, made: (14, 31), cm: (60, 34), mm: (597, 336), texts: vec![(0xFC, "TEST27"), (0xFF, "SERIAL42")], extensions: 0 }
        }
    }

    impl Fake {
        pub fn bytes(&self) -> Vec<u8> {
            let mut b = vec![0u8; 128];
            b[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
            let letters = self.maker.iter().fold(0u16, |id, l| id << 5 | (l - b'A' + 1) as u16);
            b[8..10].copy_from_slice(&letters.to_be_bytes());
            b[10..12].copy_from_slice(&0x1234u16.to_le_bytes());
            b[12..16].copy_from_slice(&self.number.to_le_bytes());
            (b[16], b[17], b[18], b[19]) = (self.made.0, self.made.1, 1, 4);
            (b[21], b[22]) = self.cm;
            (b[54], b[66], b[67], b[68]) = (1, self.mm.0 as u8, self.mm.1 as u8, (self.mm.0 >> 8 << 4 | self.mm.1 >> 8) as u8);
            for (i, (tag, text)) in self.texts.iter().enumerate() {
                let d = &mut b[72 + 18 * i..90 + 18 * i];
                d[3] = *tag;
                d[5..].fill(b' ');
                d[5..5 + text.len()].copy_from_slice(text.as_bytes());
                if text.len() < 13 {
                    d[5 + text.len()] = 0x0A;
                }
            }
            b[126] = self.extensions;
            sum(&mut b);
            b.extend(std::iter::repeat_n(0u8, 128 * self.extensions as usize));
            b
        }
    }

    /// Makes the first block's checksum right.
    pub fn sum(b: &mut [u8]) {
        b[127] = 0;
        b[127] = b[..128].iter().fold(0u8, |s, x| s.wrapping_sub(*x));
    }

    /// A display with this EDID, on output `n`, showing picture `n` at `x` with `hz` of the `rates`.
    pub(super) fn seen(n: u32, edid: &Fake, x: i32, hz: f64, rates: &[u32]) -> Seen {
        let picture = Picture { width: 2560, height: 1440, x, hz, rates: rates.iter().copied().collect(), scaling: Some(125), hdr: Some((true, false)), bits: Some(10), source: (1, n), ..Default::default() };
        Seen { target: (1, n), technology: DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI, adapter: r"\\?\PCI#VEN_10DE&DEV_2805#4&1#{x}".into(), path: format!(r"\\?\DISPLAY#TST1234#5&1&0&UID{n}#{{x}}"), edid: edid.bytes(), picture: Some(picture), ..Default::default() }
    }

    pub(super) fn list(seen: Vec<Seen>) -> Vec<Display> {
        displays(seen, 2026)
    }

    /// Three displays for the tests of the tab and the hardware data: the main one at its highest rate, one to its right
    /// that could do 144 Hz, and a laptop's own that is switched off.
    pub fn examples() -> Vec<Display> {
        let second = Fake { maker: *b"DEL", made: (0xFF, 30), texts: vec![(0xFC, "DELL TWO")], ..Default::default() };
        let panel = Fake { maker: *b"AUO", made: (0, 32), cm: (34, 19), mm: (344, 194), texts: vec![], ..Default::default() };
        list(vec![
            seen(1, &Fake::default(), 0, 119.88, &[60, 120]),
            seen(2, &second, 2560, 59.951, &[59, 60, 144]),
            Seen { technology: DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, picture: None, ..seen(3, &panel, 0, 0.0, &[]) },
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{Fake, list, seen, sum};
    use super::*;

    fn edid(fake: Fake) -> Edid {
        parse_edid(&fake.bytes(), 2026).unwrap()
    }

    #[test]
    fn an_edid() {
        let e = edid(Fake { extensions: 2, ..Default::default() });
        assert_eq!(e, Edid { maker: Some("SAM".into()), product: 0x1234, model: Some("TEST27".into()), serial: Some("SERIAL42".into()), size: Some((597, 336)), year: Some(Year::Made(2021, Some(14))) });
        // A text as long as it can be has no line feed at its end.
        assert_eq!(edid(Fake { texts: vec![(0xFC, "THIRTEENCHARS")], ..Default::default() }).model.as_deref(), Some("THIRTEENCHARS"));
        assert_eq!(edid(Fake { texts: vec![(0xFC, "  \u{1}\u{7f} ")], ..Default::default() }).model, None);
    }

    /// Whatever stands in the registry: no panic, and nothing from a block that is not whole.
    #[test]
    fn a_damaged_edid() {
        let good = Fake { extensions: 1, ..Default::default() }.bytes();
        for n in 0..good.len() {
            assert_eq!(parse_edid(&good[..n], 2026).is_some(), n >= 128, "{n} bytes");
        }
        for i in 0..128 {
            let mut b = good.clone();
            b[i] ^= 0x10;
            assert_eq!(parse_edid(&b, 2026), None, "byte {i}");
        }
        // Any bytes at all behind a right header and with a right checksum.
        let mut x = 12345u32;
        for _ in 0..5000 {
            let mut b = good.clone();
            for v in &mut b[8..127] {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v = (x >> 24) as u8;
            }
            sum(&mut b);
            let e = parse_edid(&b, 2026).unwrap();
            assert!(e.size.is_none_or(|s| (3.0..=200.0).contains(&diagonal(s))));
            assert!(e.year.is_none_or(|y| matches!(y, Year::Made(y, _) | Year::Model(y) if (1991..=2026).contains(&y))));
        }
    }

    #[test]
    fn values_nobody_filled_in() {
        let year = |made| edid(Fake { made, ..Default::default() }).year;
        assert_eq!((year((0, 31)), year((60, 31))), (Some(Year::Made(2021, None)), Some(Year::Made(2021, None))));
        assert_eq!(year((0xFF, 31)), Some(Year::Model(2021)));
        // 1990, next year, and 255 as on the developer's display.
        assert_eq!((year((1, 0)), year((1, 37)), year((0xFF, 0xFF))), (None, None, None));

        let serial = |number, text: &'static str| edid(Fake { number, texts: vec![(0xFF, text)], ..Default::default() }).serial;
        for number in [0, 1, 0x0101_0101, 0xFFFF_FFFF, 0x2020_2020] {
            assert_eq!(serial(number, "0000000000"), None, "{number}");
        }
        assert_eq!((serial(0, "1"), serial(0, "16843009"), serial(0, "")), (None, None, None));
        assert_eq!((serial(4711, "0").as_deref(), serial(4711, "AB12").as_deref()), (Some("4711"), Some("AB12")));

        let size = |cm, mm| edid(Fake { cm, mm, ..Default::default() }).size;
        assert_eq!(size((60, 34), (597, 336)), Some((597, 336)));
        // Centimetres in the timing, another model's size there, nothing there.
        assert_eq!((size((60, 34), (60, 34)), size((60, 34), (1100, 620)), size((60, 34), (0, 0))), (Some((600, 340)), Some((600, 340)), Some((600, 340))));
        assert_eq!(size((0, 0), (344, 194)), Some((344, 194)));
        // A projector, an aspect ratio in its place (two kinds), a TV that gives its aspect ratio, a stamp.
        for (cm, mm) in [((0, 0), (0, 0)), ((79, 0), (0, 0)), ((16, 9), (160, 90)), ((160, 90), (1600, 900)), ((2, 1), (20, 10))] {
            assert_eq!(size(cm, mm), None, "{cm:?} {mm:?}");
        }
    }

    #[test]
    fn names_and_sizes() {
        kit::texts!();
        kit::i18n::set_language("en");
        let one = |fake: &Fake| list(vec![seen(1, fake, 0, 60.0, &[60])]).remove(0);
        let named = |maker: &[u8; 3], name: &'static str| one(&Fake { maker: *maker, texts: vec![(0xFC, name)], ..Default::default() }).name();
        assert_eq!((named(b"SAM", "LC49G95T"), named(b"DEL", "DELL U2720Q"), named(b"QQQ", "X1")), ("Samsung LC49G95T".into(), "DELL U2720Q".into(), "QQQ X1".into()));
        let nameless = Fake { texts: vec![], mm: (344, 194), cm: (34, 19), ..Default::default() };
        assert_eq!(one(&nameless).name(), "Samsung 1234");
        assert_eq!((one(&nameless).inches(), one(&nameless).size()), (Some("15.5″".into()), Some("15.5″ (34 × 19 cm)".into())));
        assert_eq!(one(&Fake { cm: (119, 34), mm: (1193, 336), ..Default::default() }).inches().as_deref(), Some("49″"));
        // A laptop's own panel.
        let panel = |fake: &Fake| list(vec![Seen { technology: DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, ..seen(1, fake, 0, 60.0, &[60]) }]).remove(0);
        assert_eq!((panel(&nameless).name(), panel(&nameless).connector()), ("Internal display".into(), Some("built in".into())));
        // Without an EDID: what Windows knows, or nothing at all.
        let bare = Seen { edid: vec![], friendly: "TV".into(), ids: Some((0x4C2D, 0x1234)), ..seen(1, &nameless, 0, 60.0, &[]) };
        assert_eq!(list(vec![bare.clone()])[0].name(), "Samsung TV");
        assert_eq!(list(vec![Seen { friendly: String::new(), ids: None, ..bare }])[0].name(), "Display");
        assert_eq!((exact_hz(119.999), exact_hz(59.94), exact_hz(143.856), exact_hz(74.9)), ("120 Hz".into(), "59.94 Hz".into(), "143.86 Hz".into(), "74.9 Hz".into()));
    }

    #[test]
    fn an_id_that_stays() {
        let whole = Fake::default();
        let id = |s: Seen| list(vec![s])[0].id();
        assert_eq!(id(seen(1, &whole, 0, 60.0, &[])), "SAM-1234-SERIAL42");
        // Another port, resolution or switched off: the same display.
        assert_eq!(id(Seen { picture: None, ..seen(7, &whole, 0, 60.0, &[]) }), "SAM-1234-SERIAL42");
        // Without a serial number: by its port.
        let without = Fake { texts: vec![], ..Default::default() };
        assert_eq!(id(seen(1, &without, 0, 60.0, &[])), r"\\?\display#tst1234#5&1&0&uid1#{x}");
        assert_ne!(id(seen(1, &without, 0, 60.0, &[])), id(seen(2, &without, 0, 60.0, &[])));
    }

    #[test]
    fn a_higher_refresh_rate() {
        let rate = |hz, rates: &[u32]| list(vec![seen(1, &Fake::default(), 0, hz, rates)])[0].picture.as_ref().unwrap().rate();
        assert_eq!((rate(60.0, &[24, 60, 120]), rate(120.0, &[60, 120])), (Some(Rate::Lower(120)), Some(Rate::Highest)));
        // 59 and 60, 119 and 120, 143 and 144 are the same.
        for (hz, rates) in [(59.94, &[59, 60][..]), (59.0, &[59, 60]), (119.88, &[60, 119, 120]), (143.86, &[144]), (164.96, &[165])] {
            assert_eq!(rate(hz, rates), Some(Rate::Highest), "{hz}");
        }
        assert_eq!((rate(60.0, &[75]), rate(60.0, &[])), (Some(Rate::Lower(75)), None));
        let mut interlaced = seen(1, &Fake::default(), 0, 30.0, &[60]);
        interlaced.picture.as_mut().unwrap().interlaced = true;
        assert_eq!(list(vec![interlaced])[0].picture.as_ref().unwrap().rate(), None);
    }

    #[test]
    fn which_displays_there_are() {
        kit::texts!();
        kit::i18n::set_language("en");
        let named = |name: &'static str| Fake { texts: vec![(0xFC, name)], ..Default::default() };
        let names = |l: &[Display]| l.iter().map(Display::name).collect::<Vec<_>>();
        assert_eq!(list(vec![]), []);
        // The main one first, then from left to right; one switched off at the end; an output without a display not at all.
        let l = list(vec![
            Seen { picture: None, ..seen(9, &named("OFF"), 0, 0.0, &[]) },
            seen(1, &named("RIGHT"), 2560, 60.0, &[60]),
            seen(2, &named("MAIN"), 0, 60.0, &[60]),
            seen(3, &named("LEFT"), -2560, 60.0, &[60]),
            Seen { picture: None, path: String::new(), ..seen(4, &named("NOTHING"), 0, 0.0, &[]) },
        ]);
        assert_eq!(names(&l), ["Samsung MAIN", "Samsung LEFT", "Samsung RIGHT", "Samsung OFF"]);
        assert!(l[0].picture.as_ref().unwrap().main() && !l[1].picture.as_ref().unwrap().main() && l[3].picture.is_none());
        // The same picture on two of them: said so, and no verdict on the refresh rate.
        let mut second = seen(2, &named("B"), 0, 60.0, &[60, 144]);
        second.picture.as_mut().unwrap().source = (1, 1);
        let l = list(vec![seen(1, &named("A"), 0, 60.0, &[60, 144]), second]);
        assert_eq!((l[0].same_picture(&l), l[1].same_picture(&l)), (vec!["Samsung B".to_string()], vec!["Samsung A".to_string()]));
        assert_eq!(l[0].picture.as_ref().unwrap().rate(), None);
        // The same numbers on another graphics card are another output and another picture.
        let mut other = seen(1, &named("B"), 2560, 60.0, &[60]);
        (other.target.0, other.path) = (2, "other".into());
        other.picture.as_mut().unwrap().source.0 = 2;
        let l = list(vec![seen(1, &named("A"), 0, 60.0, &[60]), other]);
        assert_eq!((names(&l), l[0].same_picture(&l).len()), (vec!["Samsung A".to_string(), "Samsung B".to_string()], 0));
        // One display on two cards, switched off on one of them: once.
        assert_eq!(list(vec![Seen { target: (2, 1), picture: None, ..seen(1, &named("A"), 0, 0.0, &[]) }, seen(1, &named("A"), 0, 60.0, &[60])]).iter().filter(|d| d.picture.is_some()).count(), 1);
    }

    #[test]
    fn virtual_displays_are_left_out() {
        const HDMI: i32 = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
        assert!(is_virtual(DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL, ""));
        for card in [r"\\?\ROOT#DISPLAY#0000#{x}", r"\\?\SWD#REMOTEDISPLAYENUM#RdpIdd_IndirectDisplay&SessionId_0002#{x}", r"\\?\VMBUS#{y}#5&1#{x}"] {
            assert!(is_virtual(HDMI, card), "{card}");
        }
        // A card, a DisplayLink dock, Windows' own driver for a card without one, an ARM laptop, a wireless display.
        for (technology, card) in [
            (HDMI, r"\\?\PCI#VEN_10DE&DEV_2805#4&1#{x}"),
            (DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED, r"\\?\USB#VID_17E9&PID_6006#1#{x}"),
            (DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER, r"\\?\ROOT#BasicDisplay#0000#{x}"),
            (DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, r"\\?\ACPI#QCOM0C36#0#{x}"),
            (DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST, r"\\?\SWD#MIRACAST#0#{x}"),
            (HDMI, ""),
        ] {
            assert!(!is_virtual(technology, card), "{card}");
        }
        assert_eq!(list(vec![Seen { adapter: r"\\?\ROOT#DISPLAY#0000#{x}".into(), ..seen(1, &Fake::default(), 0, 60.0, &[60]) }]), []);
    }

    /// On the developer's PC: a Samsung LC49G95T on DisplayPort, 5120 × 1440 at 120 Hz, where Windows offers 60 and 120;
    /// its EDID has no usable year. Elsewhere it only shows what it finds, also nothing.
    #[test]
    fn reads_the_displays_windows_has() {
        kit::texts!();
        kit::i18n::set_language("en");
        let started = std::time::Instant::now();
        let found = read();
        println!("read in {:?}", started.elapsed());
        let found = match found {
            Ok(found) => found,
            Err(e) => return println!("none: {e}"),
        };
        for (d, device) in found.iter().zip(crate::hardware_data::displays(&found)) {
            println!("{}", crate::hardware_data::as_text("displays", &[device], true));
            println!("  offered: {:?}", d.picture.as_ref().map(|p| &p.rates));
            assert!(!d.id().is_empty() && !d.name().is_empty());
            if let Some(p) = &d.picture {
                assert!(p.width > 0 && p.height > 0 && (0.0..2000.0).contains(&p.hz), "{p:?}");
                assert!(p.scaling.is_none_or(|s| (50..=1000).contains(&s)), "{p:?}");
            }
        }
    }
}
