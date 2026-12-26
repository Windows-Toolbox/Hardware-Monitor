//! The GPU's main values straight from the Nvidia driver (`nvml.dll`, in System32 with every driver).
//!
//! Much cheaper than LibreHardwareMonitor: LHM updates every value of the card (~25 ms of the bridge's time per
//! round, measured 2026-12-20), NVML gives one value in a fraction of a millisecond. The taskbar's temperature comes
//! from here, and while the window is closed so do the GPU values the minimum, maximum and history keep (`values`) –
//! LHM reads the whole card only every half minute then. Needs no admin rights. Without an Nvidia card there is no
//! `Nvml` and everything goes through the bridge. While the driver does not answer, e.g. after an update of it, there is no
//! temperature until it is opened again (`Link`).

use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::Storage::FileSystem::{FindClose, FindFirstFileNameW, FindNextFileNameW};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

type Init = unsafe extern "C" fn() -> i32;
type Handle = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type Temperature = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type Power = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type Utilization = unsafe extern "C" fn(*mut c_void, *mut Rates) -> i32;
type Clock = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type Memory = unsafe extern "C" fn(*mut c_void, *mut MemoryInfo) -> i32;
/// One number of the card: the clock event reasons (u64), a power limit or a PCIe link (u32).
type Reasons = unsafe extern "C" fn(*mut c_void, *mut u64) -> i32;
type Number = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type Pci = unsafe extern "C" fn(*mut c_void, *mut PciInfo) -> i32;

/// `nvmlUtilization_t`: percent of the time the GPU and its memory controller were busy.
#[repr(C)]
#[derive(Default)]
struct Rates {
    gpu: u32,
    memory: u32,
}

/// `nvmlMemory_t`: bytes.
#[repr(C)]
#[derive(Default)]
struct MemoryInfo {
    total: u64,
    free: u64,
    used: u64,
}

/// `nvmlPciInfo_t` (v3): where the card sits and which one it is.
#[repr(C)]
struct PciInfo {
    bus_id_legacy: [u8; 16],
    domain: u32,
    bus: u32,
    device: u32,
    /// Device ID in the upper 16 bits, vendor ID in the lower.
    pci_device_id: u32,
    pci_sub_system_id: u32,
    bus_id: [u8; 32],
}

/// What the GPU tab shows above its values and the hardware data next to the card: why the clock is held back, the
/// power limit, the PCIe link. Each part only if the driver gives it.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Facts {
    /// `nvmlClocksEventReasons`: a bit per reason (see `Limit::of`).
    pub reasons: Option<u64>,
    /// Watts drawn and the limit the driver enforces.
    pub power: Option<f64>,
    pub limit: Option<f64>,
    /// The PCIe link now: (generation, lanes).
    pub link: Option<(u32, u32)>,
    /// The fastest link card and slot can have together: (generation, lanes).
    pub link_max: Option<(u32, u32)>,
    /// The card's own fastest generation (a slot can only make it less).
    pub card_gen: Option<u32>,
    /// The card's own lanes, from Windows (`probe::card_by_ids`): `link_max` has only as many as the slot gives too,
    /// so an x16 card in an x4 slot shows up only against this.
    #[serde(default)]
    pub card_width: Option<u32>,
    /// Percent busy – telling "idle" from "under load".
    pub load: Option<f64>,
    /// MiB of video memory.
    pub memory_total: Option<f64>,
    /// The card's vendor and device ID ("10DE", "2803") – which row of the hardware data it is.
    pub vendor: String,
    pub device: String,
}

pub struct Nvml {
    device: *mut c_void,
    temperature: Temperature,
    power: Power,
    utilization: Option<Utilization>,
    clock: Option<Clock>,
    memory: Option<Memory>,
    reasons: Option<Reasons>,
    limit: Option<Number>,
    link_gen: Option<Number>,
    link_width: Option<Number>,
    max_gen: Option<Number>,
    max_width: Option<Number>,
    card_gen: Option<Number>,
    pci: Option<Pci>,
    /// The card's own lanes (Windows), looked up once.
    card_width: Option<u32>,
    shutdown: Init,
    /// Let go after `shutdown`: Rust drops the fields after `Nvml::drop`.
    _library: Library,
}

/// The loaded `nvml.dll`. Windows counts how often it was loaded, so each time is given back.
///
/// That alone does not get rid of it: `nvmlInit` pins the library in the process (measured 2026-12-26, driver of
/// 2026-11: loaded and freed it goes, after `nvmlInit` it stays however often it is freed). After an update of the driver
/// Windows would hand out the old one again for the same path, and that answers "version mismatch" for ever. So once one is
/// loaded, the file is taken by its other name (`in_the_driver_store`).
struct Library(HMODULE);

impl Library {
    /// Only from System32: a nvml.dll next to the exe is not taken.
    fn load() -> Option<Library> {
        let name = wide("nvml.dll");
        let again = !unsafe { GetModuleHandleW(name.as_ptr()) }.is_null();
        let path = again.then(in_the_driver_store).flatten().map_or(name, |p| wide(&p));
        let lib = unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        (!lib.is_null()).then_some(Library(lib))
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// `System32\nvml.dll` is a hard link to a file in the driver store (`System32\DriverStore\FileRepository\nv…_<hash>\`), in
/// a folder of its own for every version of the driver. By that path an updated one is another file for Windows and is
/// loaded beside the old one; without an update it is the one that is loaded already. `None`: no such link – then only a
/// new start of the program gets the new one, and until then the card is read through LibreHardwareMonitor.
fn in_the_driver_store() -> Option<String> {
    let mut buffer = [0u16; 1024];
    let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    let system = String::from_utf16(buffer.get(..n).filter(|s| !s.is_empty())?).ok()?;
    let (drive, folder) = system.split_at_checked(2)?;
    let store = format!("{folder}\\DriverStore\\FileRepository\\").to_lowercase();
    let file = wide(&format!("{system}\\nvml.dll"));
    let mut length = buffer.len() as u32;
    let find = unsafe { FindFirstFileNameW(file.as_ptr(), 0, &mut length, buffer.as_mut_ptr()) };
    if find.is_null() || find as isize == -1 {
        return None;
    }
    let mut found = None;
    loop {
        // The links come without the drive.
        let link = String::from_utf16_lossy(&buffer[..buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len())]);
        if link.to_lowercase().starts_with(&store) {
            found = Some(format!("{drive}{link}"));
            break;
        }
        length = buffer.len() as u32;
        if unsafe { FindNextFileNameW(find, &mut length, buffer.as_mut_ptr()) } == 0 {
            break;
        }
    }
    unsafe { FindClose(find) };
    found
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

// The handle is only a number the driver gave out; NVML may be called from any thread.
unsafe impl Send for Nvml {}

impl Nvml {
    /// The first Nvidia card – `None` without one.
    pub fn open() -> Option<Nvml> {
        unsafe {
            // Given back by itself on every way out of here.
            let library = Library::load()?;
            let lib = library.0;
            let get = |name: &[u8]| GetProcAddress(lib, name.as_ptr());
            let init: Init = std::mem::transmute(get(b"nvmlInit_v2\0")?);
            let handle: Handle = std::mem::transmute(get(b"nvmlDeviceGetHandleByIndex_v2\0")?);
            let temperature: Temperature = std::mem::transmute(get(b"nvmlDeviceGetTemperature\0")?);
            let power: Power = std::mem::transmute(get(b"nvmlDeviceGetPowerUsage\0")?);
            let shutdown: Init = std::mem::transmute(get(b"nvmlShutdown\0")?);
            // The rest is optional – an old driver without one of them still gives the temperature.
            let utilization = get(b"nvmlDeviceGetUtilizationRates\0").map(|f| std::mem::transmute::<_, Utilization>(f));
            let clock = get(b"nvmlDeviceGetClockInfo\0").map(|f| std::mem::transmute::<_, Clock>(f));
            let memory = get(b"nvmlDeviceGetMemoryInfo\0").map(|f| std::mem::transmute::<_, Memory>(f));
            // The reasons have a new name since driver 535; the old one still works in all drivers.
            let reasons = get(b"nvmlDeviceGetCurrentClocksEventReasons\0").or_else(|| get(b"nvmlDeviceGetCurrentClocksThrottleReasons\0")).map(|f| std::mem::transmute::<_, Reasons>(f));
            let number = |name: &[u8]| get(name).map(|f| std::mem::transmute::<_, Number>(f));
            let limit = number(b"nvmlDeviceGetEnforcedPowerLimit\0");
            let link_gen = number(b"nvmlDeviceGetCurrPcieLinkGeneration\0");
            let link_width = number(b"nvmlDeviceGetCurrPcieLinkWidth\0");
            let max_gen = number(b"nvmlDeviceGetMaxPcieLinkGeneration\0");
            let max_width = number(b"nvmlDeviceGetMaxPcieLinkWidth\0");
            let card_gen = number(b"nvmlDeviceGetGpuMaxPcieLinkGeneration\0");
            let pci = get(b"nvmlDeviceGetPciInfo_v3\0").map(|f| std::mem::transmute::<_, Pci>(f));
            if init() != 0 {
                return None;
            }
            let mut device = std::ptr::null_mut();
            if handle(0, &mut device) != 0 {
                shutdown();
                return None;
            }
            let mut nvml = Nvml { device, temperature, power, utilization, clock, memory, reasons, limit, link_gen, link_width, max_gen, max_width, card_gen, pci, card_width: None, shutdown, _library: library };
            nvml.card_width = nvml.pci_info().and_then(|(vendor, dev, bus)| crate::probe::card_by_ids(&vendor, &dev, Some(bus))).map(|l| l.max_width);
            Some(nvml)
        }
    }

    /// The card's vendor and device ID ("10DE", "2803") and its PCI bus.
    fn pci_info(&self) -> Option<(String, String, u32)> {
        let f = self.pci?;
        let mut p = PciInfo { bus_id_legacy: [0; 16], domain: 0, bus: 0, device: 0, pci_device_id: 0, pci_sub_system_id: 0, bus_id: [0; 32] };
        (unsafe { f(self.device, &mut p) } == 0).then(|| (format!("{:04X}", p.pci_device_id & 0xFFFF), format!("{:04X}", p.pci_device_id >> 16), p.bus))
    }

    /// °C of the GPU core.
    pub fn temperature(&self) -> Option<f64> {
        let mut t = 0u32;
        // 0 = NVML_TEMPERATURE_GPU; 0 = NVML_SUCCESS
        (unsafe { (self.temperature)(self.device, 0, &mut t) } == 0).then_some(t as f64)
    }

    /// Watts of the whole card (NVML reports milliwatts).
    pub fn power(&self) -> Option<f64> {
        let mut mw = 0u32;
        (unsafe { (self.power)(self.device, &mut mw) } == 0).then_some(mw as f64 / 1000.0)
    }

    /// Percent busy: (GPU, memory controller).
    fn utilization(&self) -> Option<(f64, f64)> {
        let f = self.utilization?;
        let mut r = Rates::default();
        (unsafe { f(self.device, &mut r) } == 0).then_some((r.gpu as f64, r.memory as f64))
    }

    /// MHz of a clock: 0 = graphics, 2 = memory.
    fn clock(&self, kind: u32) -> Option<f64> {
        let f = self.clock?;
        let mut mhz = 0u32;
        (unsafe { f(self.device, kind, &mut mhz) } == 0).then_some(mhz as f64)
    }

    /// MiB: (used, free, total).
    fn memory(&self) -> Option<(f64, f64, f64)> {
        let f = self.memory?;
        let mut m = MemoryInfo::default();
        const MIB: f64 = 1024.0 * 1024.0;
        (unsafe { f(self.device, &mut m) } == 0).then_some((m.used as f64 / MIB, m.free as f64 / MIB, m.total as f64 / MIB))
    }

    fn number(&self, f: Option<Number>) -> Option<u32> {
        let f = f?;
        let mut n = 0u32;
        (unsafe { f(self.device, &mut n) } == 0).then_some(n)
    }

    /// Why the clock is held back, the power limit, the PCIe link, the video memory – ~0.01 ms together (measured
    /// 2026-12-20 on the developer's RTX 4060 Ti).
    pub fn facts(&self) -> Facts {
        let reasons = self.reasons.and_then(|f| {
            let mut r = 0u64;
            (unsafe { f(self.device, &mut r) } == 0).then_some(r)
        });
        let pair = |a: Option<u32>, b: Option<u32>| a.zip(b).filter(|(g, w)| *g > 0 && *w > 0);
        let (vendor, device) = self.pci_info().map(|(v, d, _)| (v, d)).unwrap_or_default();
        Facts {
            reasons,
            power: self.power(),
            limit: self.number(self.limit).filter(|mw| *mw > 0).map(|mw| mw as f64 / 1000.0),
            link: pair(self.number(self.link_gen), self.number(self.link_width)),
            link_max: pair(self.number(self.max_gen), self.number(self.max_width)),
            card_gen: self.number(self.card_gen).filter(|g| *g > 0),
            card_width: self.card_width,
            load: self.utilization().map(|(gpu, _)| gpu),
            memory_total: self.memory().map(|(_, _, total)| total),
            vendor,
            device,
        }
    }

    /// The card's main values under the names and types LibreHardwareMonitor gives the same ones – so they belong to
    /// the same rows (compared on the developer's RTX 4060 Ti, 2026-12-20). What the driver does not give is left out.
    pub fn values(&self) -> Vec<(&'static str, &'static str, f64)> {
        let mut out = vec![];
        if let Some(t) = self.temperature() {
            out.push(("Temperature", "GPU Core", t));
        }
        if let Some(w) = self.power() {
            out.push(("Power", "GPU Package", w));
        }
        if let Some((gpu, memory)) = self.utilization() {
            out.push(("Load", "GPU Core", gpu));
            out.push(("Load", "GPU Memory Controller", memory));
        }
        if let Some(mhz) = self.clock(0) {
            out.push(("Clock", "GPU Core", mhz));
        }
        if let Some(mhz) = self.clock(2) {
            out.push(("Clock", "GPU Memory", mhz));
        }
        // Whole MiB, as LHM shows them.
        if let Some((used, free, total)) = self.memory() {
            out.push(("SmallData", "GPU Memory Used", used.round()));
            out.push(("SmallData", "GPU Memory Free", free.round()));
            out.push(("SmallData", "GPU Memory Total", total.round()));
        }
        out
    }
}

/// Readings of the temperature in a row that fail before the connection is dropped – one alone can always happen.
const FAILURES: u32 = 3;
/// While the driver does not answer: between two tries to open it again.
const OPEN_AGAIN: Duration = Duration::from_secs(30);

/// What `Link` asks of a card – of a pretend one in the tests.
pub trait Card {
    fn temperature(&self) -> Option<f64>;
}

impl Card for Nvml {
    fn temperature(&self) -> Option<f64> {
        Nvml::temperature(self)
    }
}

/// What became of the connection to the driver – said once, for the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Lost,
    Back,
}

/// The connection to the driver over the monitor's whole life: dropped when it fails (`FAILURES`), and opened again every
/// `OPEN_AGAIN` until the card answers. An update of the driver breaks it for good, only a new one helps. On a PC
/// without such a card nothing is asked again and again.
pub struct Link<C, F> {
    open: F,
    card: Option<C>,
    /// There was a card once: it is worth trying again.
    known: bool,
    failed: u32,
    /// While it is lost: when it is tried again.
    next: Option<Instant>,
}

/// The one the monitor has.
pub type Driver = Link<Nvml, fn() -> Option<Nvml>>;

impl<C: Card, F: FnMut() -> Option<C>> Link<C, F> {
    pub fn new(open: F) -> Link<C, F> {
        Link { open, card: None, known: false, failed: 0, next: None }
    }

    /// At each new connection to the bridge: looks for a card once if none was ever there (the driver may have come later than
    /// the program).
    pub fn look(&mut self) {
        if !self.known {
            self.card = (self.open)();
            self.known = self.card.is_some();
        }
    }

    /// This PC has a card for the driver – also while it does not answer.
    pub fn known(&self) -> bool {
        self.known
    }

    /// The card, while the connection stands.
    pub fn card(&self) -> Option<&C> {
        self.card.as_ref()
    }

    /// Once a round: the card's temperature, or `None` – then it has none this round (`monitor::asks_nvml`).
    pub fn temperature(&mut self, now: Instant) -> (Option<f64>, Option<Change>) {
        if let Some(card) = &self.card {
            let value = card.temperature();
            self.failed = if value.is_some() { 0 } else { self.failed + 1 };
            if self.failed < FAILURES {
                return (value, None);
            }
            self.card = None;
            self.failed = 0;
            self.next = Some(now + OPEN_AGAIN);
            return (None, Some(Change::Lost));
        }
        if self.next.is_none_or(|t| now < t) {
            return (None, None);
        }
        // Back only with a temperature: a driver just being installed may open and still not answer.
        let found = (self.open)().and_then(|card| card.temperature().map(|value| (card, value)));
        let Some((card, value)) = found else {
            self.next = Some(now + OPEN_AGAIN);
            return (None, None);
        };
        self.card = Some(card);
        self.next = None;
        (Some(value), Some(Change::Back))
    }
}

/// Why the card's clock is held back, from the reason bits – the most serious one when several are set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// Too hot (the driver's or the chip's own thermal slowdown).
    Temperature,
    /// The power supply signals too little power (power brake).
    PowerBrake,
    /// The card slows itself down (too hot or too little power – it does not say which).
    Slowdown,
    /// It draws as much as it may.
    PowerLimit,
    /// A fixed clock (driver, application, display).
    Setting,
    /// Several cards clock together (SLI).
    SyncBoost,
    /// Nothing to do.
    Idle,
    /// Nothing holds it back.
    Nothing,
}

pub use crate::content::Level;

impl Limit {
    pub fn of(reasons: u64) -> Limit {
        const IDLE: u64 = 0x1;
        const APPLICATION: u64 = 0x2;
        const POWER_CAP: u64 = 0x4;
        const HW_SLOWDOWN: u64 = 0x8;
        const SYNC_BOOST: u64 = 0x10;
        const SW_THERMAL: u64 = 0x20;
        const HW_THERMAL: u64 = 0x40;
        const POWER_BRAKE: u64 = 0x80;
        const DISPLAY: u64 = 0x100;
        let any = |bits: u64| reasons & bits != 0;
        if any(SW_THERMAL | HW_THERMAL) {
            Limit::Temperature
        } else if any(POWER_BRAKE) {
            Limit::PowerBrake
        } else if any(HW_SLOWDOWN) {
            Limit::Slowdown
        } else if any(POWER_CAP) {
            Limit::PowerLimit
        } else if any(APPLICATION | DISPLAY) {
            Limit::Setting
        } else if any(SYNC_BOOST) {
            Limit::SyncBoost
        } else if any(IDLE) {
            Limit::Idle
        } else {
            Limit::Nothing
        }
    }

    /// The text ids `gpu.limit.<id>` (the word) and `gpu.limit.<id>.hint` (what it means).
    pub fn id(self) -> &'static str {
        match self {
            Limit::Temperature => "temperature",
            Limit::PowerBrake => "power_brake",
            Limit::Slowdown => "slowdown",
            Limit::PowerLimit => "power_limit",
            Limit::Setting => "setting",
            Limit::SyncBoost => "sync_boost",
            Limit::Idle => "idle",
            Limit::Nothing => "nothing",
        }
    }

    pub fn level(self) -> Level {
        match self {
            Limit::Temperature | Limit::PowerBrake | Limit::Slowdown => Level::Bad,
            Limit::PowerLimit => Level::Warn,
            _ => Level::Good,
        }
    }
}

/// A PCIe generation as it is written: 1 → "1.1", 4 → "4.0".
pub fn pcie_gen(generation: u32) -> String {
    if generation == 1 { "1.1".into() } else { format!("{generation}.0") }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe { (self.shutdown)() };
    }
}

#[cfg(test)]
mod tests {
    /// On a PC with an Nvidia card (the developer's) it reads; elsewhere it is simply not there.
    #[test]
    fn reads_if_there() {
        if let Some(n) = super::Nvml::open() {
            let t = n.temperature().expect("a temperature");
            assert!((10.0..110.0).contains(&t), "{t}");
            assert!(n.power().is_some_and(|w| (0.0..1000.0).contains(&w)));
            let values = n.values();
            println!("{values:?}");
            assert!(values.len() >= 8, "{values:?}");
            assert!(values.iter().all(|(_, _, v)| v.is_finite() && *v >= 0.0));
            let f = n.facts();
            println!("{f:?}");
            assert!(f.reasons.is_some() && f.limit.is_some_and(|w| w > 10.0), "{f:?}");
            assert!(f.link.is_some() && f.link_max.is_some() && f.vendor == "10DE", "{f:?}");
        }
    }

    use super::{Card, Change, FAILURES, Link, OPEN_AGAIN};
    use std::cell::{Cell, RefCell};
    use std::time::{Duration, Instant};

    /// A pretend driver: whether it can be opened, what the card answers, how often it was opened, how many are open.
    #[derive(Default)]
    struct Driver {
        opens: Cell<bool>,
        answers: Cell<Option<f64>>,
        opened: Cell<u32>,
        open: Cell<u32>,
        events: RefCell<Vec<Change>>,
    }

    struct Pretend<'a>(&'a Driver);

    impl Card for Pretend<'_> {
        fn temperature(&self) -> Option<f64> {
            self.0.answers.get()
        }
    }

    impl Drop for Pretend<'_> {
        fn drop(&mut self) {
            self.0.open.set(self.0.open.get() - 1);
        }
    }

    impl Driver {
        fn there(answers: f64) -> Driver {
            Driver { opens: Cell::new(true), answers: Cell::new(Some(answers)), ..Default::default() }
        }

        fn link<'a>(&'a self) -> Link<Pretend<'a>, impl FnMut() -> Option<Pretend<'a>>> {
            let mut link = Link::new(|| {
                self.opened.set(self.opened.get() + 1);
                self.opens.get().then(|| {
                    // The old one must be gone before: the library is counted, and only the last one unloads it.
                    assert_eq!(self.open.replace(1), 0);
                    Pretend(self)
                })
            });
            link.look();
            link
        }

        fn round<'a>(&self, link: &mut Link<Pretend<'a>, impl FnMut() -> Option<Pretend<'a>>>, now: Instant) -> Option<f64> {
            let (value, change) = link.temperature(now);
            self.events.borrow_mut().extend(change);
            value
        }
    }

    #[test]
    fn a_single_failure_keeps_the_connection() {
        let (d, t) = (Driver::there(50.0), Instant::now());
        let mut link = d.link();
        for _ in 0..5 {
            assert_eq!(d.round(&mut link, t), Some(50.0));
            // Not in a row: never enough of them.
            for _ in 1..FAILURES {
                d.answers.set(None);
                assert_eq!(d.round(&mut link, t), None);
                assert!(link.card().is_some());
            }
            d.answers.set(Some(50.0));
        }
        assert_eq!((d.opened.get(), d.events.borrow().len()), (1, 0));
    }

    #[test]
    fn a_driver_that_was_updated_is_opened_again() {
        let (d, t) = (Driver::there(50.0), Instant::now());
        let mut link = d.link();
        d.answers.set(None);
        d.opens.set(false);
        for _ in 0..FAILURES {
            assert_eq!(d.round(&mut link, t), None);
        }
        assert!(link.card().is_none() && link.known(), "gone, but the PC still has the card");
        assert_eq!(d.open.get(), 0, "closed, so that the new library can be loaded");
        // A round every two seconds for five minutes: tried every OPEN_AGAIN, said once.
        for s in (0..300).step_by(2) {
            assert_eq!(d.round(&mut link, t + Duration::from_secs(s)), None);
        }
        assert_eq!(d.opened.get() as u64, 1 + 298 / OPEN_AGAIN.as_secs());
        assert_eq!(*d.events.borrow(), [Change::Lost]);
        // It opens again, but does not answer yet: not back.
        d.opens.set(true);
        assert_eq!(d.round(&mut link, t + Duration::from_secs(400)), None);
        assert!(link.card().is_none() && d.open.get() == 0);
        d.answers.set(Some(42.0));
        assert_eq!(d.round(&mut link, t + Duration::from_secs(402)), None, "not before the next try");
        assert_eq!(d.round(&mut link, t + Duration::from_secs(431)), Some(42.0));
        assert_eq!(d.round(&mut link, t + Duration::from_secs(433)), Some(42.0));
        assert!(link.card().is_some());
        assert_eq!(*d.events.borrow(), [Change::Lost, Change::Back]);
        // And the same once more.
        d.answers.set(None);
        for _ in 0..FAILURES {
            d.round(&mut link, t + Duration::from_secs(500));
        }
        assert_eq!(d.events.borrow().last(), Some(&Change::Lost));
    }

    #[test]
    fn a_pc_without_a_card_is_asked_once() {
        let (d, t) = (Driver::default(), Instant::now());
        let mut link = d.link();
        for s in 0..1000 {
            assert_eq!(d.round(&mut link, t + Duration::from_secs(s)), None);
        }
        assert_eq!((d.opened.get(), link.known(), d.events.borrow().len()), (1, false, 0));
        // A new connection to the bridge looks once more; one that is known is left alone.
        d.opens.set(true);
        d.answers.set(Some(50.0));
        link.look();
        link.look();
        assert_eq!((d.opened.get(), d.round(&mut link, t)), (2, Some(50.0)));
    }

    /// On a PC with an Nvidia card: dropped and opened again it answers again – then by its path in the driver store, where
    /// an updated driver is another file. (The update itself cannot be tried in a test.)
    #[test]
    fn opened_a_second_time() {
        if super::Nvml::open().is_none() {
            return;
        }
        if let Some(path) = super::in_the_driver_store() {
            println!("{path}");
            assert!(std::path::Path::new(&path).is_file() && path.to_lowercase().contains("\\driverstore\\filerepository\\"));
        }
        for _ in 0..3 {
            assert!(super::Nvml::open().and_then(|n| n.temperature()).is_some());
        }
    }

    #[test]
    fn the_reasons_in_words() {
        use super::{Level, Limit};
        assert_eq!(Limit::of(0), Limit::Nothing);
        assert_eq!(Limit::of(0x1), Limit::Idle);
        assert_eq!(Limit::of(0x4), Limit::PowerLimit);
        // The most serious one wins.
        assert_eq!(Limit::of(0x4 | 0x40), Limit::Temperature);
        assert_eq!(Limit::of(0x1 | 0x4), Limit::PowerLimit);
        assert_eq!(Limit::of(0x80 | 0x8), Limit::PowerBrake);
        assert_eq!(Limit::of(0x100), Limit::Setting);
        assert_eq!((Limit::Temperature.level(), Limit::PowerLimit.level(), Limit::Idle.level()), (Level::Bad, Level::Warn, Level::Good));
        assert_eq!((super::pcie_gen(1), super::pcie_gen(4)), ("1.1".to_string(), "4.0".to_string()));
    }
}
