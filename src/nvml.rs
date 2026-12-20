//! The GPU's main values straight from the Nvidia driver (`nvml.dll`, in System32 with every driver).
//!
//! Much cheaper than LibreHardwareMonitor: LHM updates every value of the card (~25 ms of the bridge's time per
//! round, measured 2026-12-20), NVML gives one value in a fraction of a millisecond. The taskbar's temperature comes
//! from here, and while the window is closed so do the GPU values the minimum, maximum and history keep (`values`) –
//! LHM reads the whole card only every half minute then. Needs no admin rights. Without an Nvidia card there is no
//! `Nvml` and everything goes through the bridge.

use std::ffi::c_void;

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

type Init = unsafe extern "C" fn() -> i32;
type Handle = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type Temperature = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type Power = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type Utilization = unsafe extern "C" fn(*mut c_void, *mut Rates) -> i32;
type Clock = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type Memory = unsafe extern "C" fn(*mut c_void, *mut MemoryInfo) -> i32;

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

pub struct Nvml {
    device: *mut c_void,
    temperature: Temperature,
    power: Power,
    utilization: Option<Utilization>,
    clock: Option<Clock>,
    memory: Option<Memory>,
    shutdown: Init,
}

// The handle is only a number the driver gave out; NVML may be called from any thread.
unsafe impl Send for Nvml {}

impl Nvml {
    /// The first Nvidia card – `None` without one.
    pub fn open() -> Option<Nvml> {
        unsafe {
            let name: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
            // Only from System32: a nvml.dll next to the exe is not taken.
            let lib = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if lib.is_null() {
                return None;
            }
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
            if init() != 0 {
                return None;
            }
            let mut device = std::ptr::null_mut();
            if handle(0, &mut device) != 0 {
                shutdown();
                return None;
            }
            Some(Nvml { device, temperature, power, utilization, clock, memory, shutdown })
        }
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
        }
    }
}
