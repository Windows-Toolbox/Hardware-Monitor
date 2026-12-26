//! The bridge to LibreHardwareMonitor (Toolbox\DESIGN.md 10): `LhmBridge.exe` is the only part with admin rights.
//! "Set up" puts it with LHM into the protected folder and registers the task that starts it without a prompt
//! (`kit::setup`); this module starts it, connects and asks it things – one JSON object per line.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use kit::ipc::{self, Conn};
use kit::setup::{self, Step};
use serde_json::{Value, json};

use crate::sensors;

/// The program's id – the protected folder and the task are named after it.
pub const ID: &str = "hardware_monitor";
/// The bridge's pipe (`Pipe` in `bridge\LhmBridge.cs`), as `kit::ipc` names it: `windows-toolbox.<this>`.
const PIPE: &str = "hardware_monitor.bridge";
pub const EXE: &str = "LhmBridge.exe";
/// From the task's start to an open pipe: .NET and the bridge itself (M0: 0.7–1 s).
const CONNECT_WAIT: Duration = Duration::from_secs(15);
/// The longest wait for one answer. The bridge answers in well under a second; the first `open` and `drives` take a
/// few. Longer means it hangs (in LHM or a driver): the taskbar and the fan control would freeze with it.
const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// The SHA-256 of the `LhmBridge.exe` this program was built with. `build.ps1` compiles the bridge first and hands it over,
/// so that "Set up" gives admin rights to exactly that file and to no other one lying beside this exe. "" without
/// `build.ps1` (`cargo test`, `cargo build`): then only a debug build can set up.
const EXE_SHA256: &str = match option_env!("HARDWARE_MONITOR_BRIDGE_SHA256") {
    Some(sum) => sum,
    None => "",
};

/// The pinned versions of LibreHardwareMonitor and PawnIO – `lhm.json`, which `build.ps1` reads too.
fn lhm() -> Value {
    serde_json::from_str(include_str!("../lhm.json")).unwrap_or_default()
}

/// What "Set up" does, in this order: the driver, LHM, the bridge, the task.
pub fn steps() -> Vec<Step> {
    let lhm = lhm();
    let s = |key: &str| lhm[key].as_str().unwrap_or_default().to_string();
    vec![
        Step::Winget { id: "namazso.PawnIO".into(), name: "PawnIO".into(), version: s("pawnio"), service: "PawnIO".into() },
        Step::Download { name: "LibreHardwareMonitor".into(), version: s("version"), url: s("url"), sha256: s("sha256"), into: "lhm".into() },
        Step::Copy { file: EXE.into(), into: String::new(), sha256: EXE_SHA256.into() },
        Step::Task { run: EXE.into() },
    ]
}

/// A connection to the running bridge. It ends when this is dropped.
pub struct Bridge {
    conn: Arc<Conn>,
    watch: Arc<Watch>,
    wait: Duration,
}

/// The watchdog's side of a `Bridge`: by when the answer must be there. A thread of its own cancels the waiting
/// when that time has passed – from then on the connection is `hung` and every `ask` fails at once.
#[derive(Default)]
struct Watch {
    state: Mutex<Watched>,
    wake: Condvar,
}

#[derive(Default)]
struct Watched {
    deadline: Option<Instant>,
    hung: bool,
    ended: bool,
}

impl Watch {
    fn lock(&self) -> MutexGuard<'_, Watched> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sets (or clears) the deadline; `true` if the connection hangs.
    fn set(&self, deadline: Option<Instant>) -> bool {
        let mut w = self.lock();
        w.deadline = deadline;
        self.wake.notify_all();
        w.hung
    }

    /// The watchdog thread, until the `Bridge` is dropped.
    fn run(&self, conn: &Conn) {
        let mut w = self.lock();
        while !w.ended {
            w = match w.deadline {
                None => self.wake.wait(w).unwrap_or_else(|e| e.into_inner()),
                Some(d) if Instant::now() < d => self.wake.wait_timeout(w, d - Instant::now()).unwrap_or_else(|e| e.into_inner()).0,
                // Past it: cancel the waiting – again each second, in case the read had not begun yet.
                Some(_) => {
                    w.hung = true;
                    conn.close();
                    self.wake.wait_timeout(w, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0
                }
            };
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.conn.close();
        self.watch.lock().ended = true;
        self.watch.wake.notify_all();
    }
}

impl Bridge {
    /// Starts the bridge through the task and connects.
    pub fn start() -> Result<Bridge, String> {
        if !kit::process::run_task(&setup::task_name(ID)) {
            return Err(kit::t!("bridge.no_task"));
        }
        let conn = ipc::connect_wait(PIPE, CONNECT_WAIT).map_err(|_| kit::t!("bridge.no_answer"))?;
        Ok(Bridge::over(conn, ANSWER_WAIT))
    }

    /// A bridge on a connection that is open, waiting at most `wait` for each answer.
    fn over(conn: Arc<Conn>, wait: Duration) -> Bridge {
        let watch = Arc::new(Watch::default());
        let (c, w) = (conn.clone(), watch.clone());
        std::thread::spawn(move || w.run(&c));
        Bridge { conn, watch, wait }
    }

    /// The bridge did not answer in time: it hangs, and only ending it (`end`) gives a working one again.
    pub fn hung(&self) -> bool {
        self.watch.lock().hung
    }

    /// One command, its answer. An answer of type "error" is an `Err` with its message; no answer within
    /// `ANSWER_WAIT` is one too, and the connection is of no use any more (`hung`).
    pub fn ask(&self, command: Value) -> Result<Value, String> {
        let hung = || kit::t!("bridge.hung", seconds = self.wait.as_secs());
        if self.watch.set(Some(Instant::now() + self.wait)) {
            return Err(hung());
        }
        let line = self.conn.send_line(&command.to_string()).map_err(|e| e.to_string()).and_then(|()| self.conn.read_line().ok_or_else(|| kit::t!("bridge.gone")));
        if self.watch.set(None) {
            return Err(hung());
        }
        let answer: Value = serde_json::from_str(&line?).map_err(|e| e.to_string())?;
        match answer["type"].as_str() {
            Some("error") => Err(answer["message"].as_str().unwrap_or("?").to_string()),
            _ => Ok(answer),
        }
    }
}

/// Ends a bridge that hangs, so that the next `start` gets a new one – the task starts no second copy while one runs. By
/// then it has handed the fans back by itself (`HangsAfter` in `LhmBridge.cs`).
pub fn end() {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = Command::new(schtasks()).args(["/end", "/tn", &setup::task_name(ID)]).creation_flags(CREATE_NO_WINDOW).stdout(Stdio::null()).stderr(Stdio::null()).status();
    kit::app::log(&format!("the bridge hung and was ended: {status:?}"));
}

/// Windows' own schtasks.exe by its full path: the name alone would first be looked for beside this exe.
fn schtasks() -> PathBuf {
    let mut buffer = [0u16; 300];
    let len = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    let dir = if len == 0 || len > buffer.len() { "C:\\Windows\\System32".to_string() } else { String::from_utf16_lossy(&buffer[..len]) };
    PathBuf::from(dir).join("schtasks.exe")
}

/// The test on the page: read CPU and GPU once; a line about what came back. While the monitor runs it goes over its
/// connection (`running`: the bridge and its answer to the first `open`) – the bridge takes only one, so a second
/// would wait in vain and hold up the taskbar and the fans. Else: start, open, read, close.
pub fn test(running: Option<(&Bridge, &Value)>) -> Result<String, String> {
    let started = Instant::now();
    let types: Vec<&str> = ["cpu", "gpu"].iter().flat_map(|d| sensors::types(d)).copied().collect();
    let read = json!({"cmd": "read", "types": types});
    let (opened, values) = match running {
        Some((bridge, opened)) => (opened.clone(), bridge.ask(read)?),
        None => {
            let bridge = Bridge::start()?;
            (bridge.ask(json!({"cmd": "open", "groups": sensors::FAST_GROUPS}))?, bridge.ask(read)?)
        }
    };
    // The processor or a graphics card cannot be read or opened – the other groups are not asked for here.
    let failed: Vec<String> = sensors::errors(&values).into_iter().filter(|e| !e.starts_with("Is") || sensors::FAST_GROUPS.iter().any(|g| e.starts_with(g))).collect();
    if !failed.is_empty() {
        return Err(failed.join("; "));
    }
    let hardware = values["hardware"].as_array().cloned().unwrap_or_default();
    let count: usize = hardware.iter().map(|h| h["sensors"].as_array().map_or(0, Vec::len)).sum();
    let temp = |kind: &str, names: &[&str]| -> Option<f64> {
        names.iter().find_map(|name| {
            hardware.iter().filter(|h| h["type"].as_str().is_some_and(|t| t.starts_with(kind))).find_map(|h| {
                h["sensors"].as_array()?.iter().find(|s| s["type"] == "Temperature" && s["name"] == *name).and_then(|s| s["value"].as_f64())
            })
        })
    };
    let cpu = temp("Cpu", &["Core (Tctl/Tdie)", "CPU Package", "Core Average"]);
    let gpu = temp("Gpu", &["GPU Core"]);
    let shown = |v: Option<f64>| v.map_or("–".to_string(), |v| format!("{v:.0} °C"));
    Ok(kit::t!(
        "bridge.test.ok",
        seconds = format!("{:.1}", started.elapsed().as_secs_f64()),
        count = count,
        cpu = shown(cpu),
        gpu = shown(gpu),
        admin = if opened["elevated"].as_bool() == Some(true) { kit::t!("bridge.test.admin") } else { kit::t!("bridge.test.no_admin") },
        version = opened["version"].as_str().unwrap_or("?"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kit::ipc::Server;
    use std::process::Child;

    /// The csc.exe of Windows, as `build.ps1` uses it: compiles these sources of `bridge\` into `exe`.
    fn csc(exe: &std::path::Path, options: &[&str], sources: &[&str]) {
        let windows = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from);
        let made = Command::new(windows.join("Microsoft.NET\\Framework64\\v4.0.30319\\csc.exe"))
            .arg("/nologo")
            .args(options)
            .arg(format!("/out:{}", exe.display()))
            .args(sources)
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "\\bridge"))
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
    }

    /// The real bridge with a pretend LibreHardwareMonitor (`bridge\FakeLhm.cs`), running and connected on a pipe of its own.
    struct FakeBridge {
        dir: PathBuf,
        child: Child,
        bridge: Option<Bridge>,
    }

    impl FakeBridge {
        fn start(name: &str) -> FakeBridge {
            kit::texts!();
            let id = format!("hm_test_{name}_{}", std::process::id());
            let dir = std::env::temp_dir().join(&id);
            std::fs::create_dir_all(&dir).unwrap();
            let exe = dir.join("FakeBridge.exe");
            // /define:FAKE keeps it apart from the bridge in use (`Shared` in LhmBridge.cs).
            let options = ["/target:winexe", "/define:FAKE", "/r:System.Web.Extensions.dll", "/r:Microsoft.CSharp.dll", "/r:System.Core.dll", "/r:System.Management.dll"];
            csc(&exe, &options, &["LhmBridge.cs", "Emergency.cs", "FakeLhm.cs"]);
            let pipe = ipc::pipe_name(&id);
            let child = Command::new(&exe).args(["--pipe", pipe.trim_start_matches(r"\\.\pipe\")]).env("HM_FAKE", &dir).spawn().unwrap();
            // From here on `drop` ends the process, whatever fails.
            let mut fake = FakeBridge { dir, child, bridge: None };
            fake.bridge = Some(Bridge::over(ipc::connect_wait(&id, Duration::from_secs(20)).unwrap(), Duration::from_secs(10)));
            fake
        }

        fn ask(&self, command: Value) -> Result<Value, String> {
            self.bridge.as_ref().unwrap().ask(command)
        }

        /// Opens these groups, the first call like the monitor's first `open`.
        fn open(&self, groups: &[&str]) {
            self.ask(json!({"cmd": "open", "groups": groups})).unwrap();
        }

        /// Everything, once all groups are open.
        fn read(&self) -> Value {
            let started = Instant::now();
            loop {
                let values = self.ask(json!({"cmd": "read"})).unwrap();
                if values["opening"] == false {
                    return values;
                }
                assert!(started.elapsed() < Duration::from_secs(10), "still opening: {values}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn set(&self, id: &str, pct: Value) -> Result<Value, String> {
            self.ask(json!({"cmd": "set_fan", "ids": [id], "pct": pct}))
        }

        /// Whether the device with this id can be read from now on.
        fn readable(&self, id: &str, yes: bool) {
            let file = self.dir.join(id.replace('/', "_"));
            if yes { std::fs::remove_file(file).unwrap() } else { std::fs::write(file, "").unwrap() }
        }

        /// Another program holds the fan chip's bus from now on, or lets go of it.
        fn busy(&self, yes: bool) {
            let started = Instant::now();
            self.readable("busy", !yes);
            while self.dir.join("held").exists() != yes {
                assert!(started.elapsed() < Duration::from_secs(5), "the bus is {}", if yes { "never free" } else { "still held" });
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// Waits until this many lines were added to the log after the first `before`: these.
        fn logged(&self, before: usize, count: usize) -> Vec<String> {
            let started = Instant::now();
            while self.log().len() < before + count {
                assert!(started.elapsed() < Duration::from_secs(20), "{:?}", self.log());
                std::thread::sleep(Duration::from_millis(50));
            }
            self.log()[before..].to_vec()
        }

        /// What was done to the fans, and the closing.
        fn log(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.join("log.txt")).unwrap_or_default().lines().map(String::from).collect()
        }

        /// Closes the connection: how the bridge ended, and after how long.
        fn end(&mut self) -> (Option<i32>, Duration) {
            let started = Instant::now();
            self.bridge = None;
            while started.elapsed() < Duration::from_secs(15) {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return (status.code(), started.elapsed());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("the bridge still runs without a connection");
        }
    }

    impl Drop for FakeBridge {
        fn drop(&mut self) {
            self.bridge = None;
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const FAN: &str = "/lpc/0/control/0";

    fn device<'a>(values: &'a Value, id: &str) -> &'a Value {
        values["hardware"].as_array().unwrap().iter().find(|h| h["id"] == id).unwrap_or_else(|| panic!("{id} is missing: {values}"))
    }

    /// A device that cannot be read, a group that cannot be opened, a name that is missing, a limit that is not a number: each
    /// costs only itself.
    #[test]
    fn what_the_bridge_cannot_read_does_not_hide_the_rest() {
        let mut fake = FakeBridge::start("errors");
        fake.open(&["IsCpuEnabled"]);
        fake.open(&["IsBatteryEnabled", "IsPsuEnabled", "IsNetworkEnabled", "IsMotherboardEnabled"]);
        let values = fake.read();
        assert_eq!(device(&values, "/amdcpu/0")["sensors"][0]["value"], 52.0);
        // Throws in Update.
        assert_eq!(device(&values, "/psu/0")["sensors"], json!([]));
        // No names.
        let card = device(&values, "/nic/0");
        assert_eq!((&card["name"], &card["sensors"][0]["name"], card["sensors"][0]["value"].as_f64()), (&json!(""), &json!(""), Some(7.0)));
        // A limit that is not a number: shown, but not as a fan that can be controlled.
        let fans = &device(&values, "/lpc/0")["sensors"];
        assert_eq!((fans[0]["control"]["max"].as_f64(), fans[2]["value"].as_f64(), &fans[2]["control"]), (Some(100.0), Some(30.0), &Value::Null));

        let reading = sensors::Reading::parse(&values);
        assert_eq!(reading.hardware.len(), 5, "the monitor takes all of them");
        assert_eq!(reading.fans().len(), 2);
        assert_eq!(reading.errors, ["IsBatteryEnabled: NullReferenceException: no name", "/psu/0: IOException: the device does not answer"]);
        assert!(test(Some((fake.bridge.as_ref().unwrap(), &json!({})))).is_ok(), "neither the processor nor a graphics card");
        // None of it has to do with the fans.
        assert!(!reading.blind);
        fake.set(FAN, json!(40)).unwrap();
        fake.read();
        assert_eq!(fake.log(), ["/lpc/0/control/0 40"]);
        assert_eq!(fake.end().0, Some(0));
    }

    /// The connection ends: the fan goes back, before anything else. What is not a speed never gets to a fan.
    #[test]
    fn the_bridge_hands_a_fan_back_when_the_connection_ends() {
        let mut fake = FakeBridge::start("back");
        fake.open(&["IsCpuEnabled"]);
        fake.open(&["IsMotherboardEnabled"]);
        fake.read();
        assert!(fake.set(FAN, json!("NaN")).is_err());
        assert!(fake.set("/lpc/0/control/2", json!(40)).is_err(), "its limit is not a number");
        assert_eq!(fake.log(), [""; 0]);
        fake.set(FAN, json!(40)).unwrap();
        assert_eq!(fake.end().0, Some(0));
        assert_eq!(fake.log(), ["/lpc/0/control/0 40", "/lpc/0/control/0 default", "closed"]);
    }

    /// Whoever talks to the bridge cannot stop a fan through it, or nearly: 30 % is the least for every fan that is not a graphics
    /// card's. The way back is not touched by it.
    #[test]
    fn no_fan_but_a_graphics_cards_goes_below_30_percent() {
        let mut fake = FakeBridge::start("slowest");
        std::fs::write(fake.dir.join("card"), "").unwrap();
        fake.open(&["IsCpuEnabled", "IsGpuEnabled"]);
        fake.open(&["IsMotherboardEnabled", "IsControllerEnabled"]);
        let values = fake.read();
        // The limits it tells are the ones it keeps.
        let limits = |hardware: &str, i: usize| {
            let control = &device(&values, hardware)["sensors"][i]["control"];
            (control["min"].as_f64().unwrap(), control["max"].as_f64().unwrap())
        };
        assert_eq!((limits("/lpc/0", 0), limits("/lpc/0", 1), limits("/gpu-nvidia/0", 1)), ((30.0, 100.0), (30.0, 100.0), (20.0, 100.0)));
        assert_eq!([0, 1, 2].map(|i| limits("/cooler/0", i)), [(30.0, 100.0), (25.0, 25.0), (45.0, 100.0)], "never above what it can do");
        let items = sensors::Reading::parse(&values).fans();
        assert_eq!(items.iter().map(|i| (i.kind.as_str(), i.minimum)).collect::<Vec<_>>(), [("gpu", 20.0), ("case", 30.0), ("case", 30.0)], "and the window gets them");

        let card = "/gpu-nvidia/0/control/0";
        let (cooler, weak, strong) = ("/cooler/0/control/0", "/cooler/0/control/1", "/cooler/0/control/2");
        for (id, asked, set) in [
            (FAN, 0.0, "30"),
            (FAN, 10.0, "30"),
            (FAN, 29.0, "30"),
            (FAN, -5.0, "30"),
            (FAN, 30.0, "30"),
            (FAN, 31.0, "31"),
            (FAN, 100.0, "100"),
            (FAN, 250.0, "100"),
            (cooler, 0.0, "30"),
            (weak, 0.0, "25"),
            (weak, 100.0, "25"),
            (strong, 0.0, "45"),
            (card, 0.0, "20"),
            (card, 25.0, "25"),
        ] {
            let before = fake.log().len();
            fake.set(id, json!(asked)).unwrap();
            fake.ask(json!({"cmd": "release", "ids": [id]})).unwrap();
            assert_eq!(fake.log()[before..], [format!("{id} {set}"), format!("{id} default")], "{asked} %");
        }
        let before = fake.log().len();
        assert!(fake.set(FAN, json!("NaN")).is_err() && fake.set(FAN, json!("-Infinity")).is_err());
        assert_eq!(fake.log().len(), before);
        // Several at once, each with its own limit; and back when the connection ends.
        fake.ask(json!({"cmd": "set_fan", "ids": [FAN, card], "pct": 0})).unwrap();
        assert_eq!(fake.end().0, Some(0));
        let mut log = fake.log()[before..].to_vec();
        log[..2].sort();
        assert_eq!(log, ["/gpu-nvidia/0/control/0 20", "/lpc/0/control/0 30", "/lpc/0/control/0 default", "/gpu-nvidia/0/control/0 default", "closed"]);
    }

    /// Quit, Stop or "Set up" right after the start: the bridge does not wait for the groups, and does not close LHM under them.
    #[test]
    fn the_bridge_ends_at_once_while_groups_are_still_added() {
        let mut fake = FakeBridge::start("closing");
        fake.open(&["IsCpuEnabled"]);
        fake.open(&["IsMotherboardEnabled"]);
        fake.read();
        fake.open(&["IsStorageEnabled", "IsNetworkEnabled"]);
        assert_eq!(fake.ask(json!({"cmd": "read"})).unwrap()["opening"], true);
        fake.set(FAN, json!(40)).unwrap();
        let (code, after) = fake.end();
        assert_eq!(code, Some(0));
        assert!(after < Duration::from_secs(5), "{after:?}");
        assert_eq!(fake.log(), ["/lpc/0/control/0 40", "/lpc/0/control/0 default"]);
    }

    /// Nobody knows how hot it is: no fan stays at a speed somebody set, and none can be set until it is known again.
    #[test]
    fn the_fans_go_back_when_the_processor_cannot_be_read() {
        let fake = FakeBridge::start("blind");
        fake.open(&["IsCpuEnabled"]);
        fake.open(&["IsMotherboardEnabled"]);
        fake.read();
        let blind = || sensors::Reading::parse(&fake.read()).blind;
        for id in ["/amdcpu/0", "/lpc/0"] {
            let before = fake.log().len();
            fake.set(FAN, json!(40)).unwrap();
            fake.readable(id, false);
            assert!(blind(), "{id}");
            assert_eq!(fake.log()[before..], ["/lpc/0/control/0 40", "/lpc/0/control/0 default"], "{id}");
            assert!(fake.set(FAN, json!(40)).is_err(), "{id}");
            // Still so if the next reading leaves it out.
            assert_eq!(fake.ask(json!({"cmd": "read", "types": ["Network"]})).unwrap()["blind"], true);
            fake.readable(id, true);
            assert!(!blind(), "{id}");
        }
        // Nobody reads: the bridge's own look notices (every 5 s).
        let before = fake.log().len();
        fake.set(FAN, json!(50)).unwrap();
        fake.readable("/amdcpu/0", false);
        assert_eq!(fake.logged(before, 2), ["/lpc/0/control/0 50", "/lpc/0/control/0 default"]);
    }

    /// Another program holds the fan chip's bus, and LHM does nothing then without a word: a speed that does not get there is an
    /// error, and a fan that should go back is tried again until it is back – with or without readings, and at the end.
    #[test]
    fn a_busy_fan_chip_does_not_keep_a_fan() {
        let mut fake = FakeBridge::start("busy");
        fake.open(&["IsCpuEnabled"]);
        fake.open(&["IsMotherboardEnabled"]);
        fake.read();
        fake.set(FAN, json!(40)).unwrap();

        fake.busy(true);
        assert!(fake.set(FAN, json!(100)).is_err(), "it never got to the fan");
        fake.busy(false);
        fake.set(FAN, json!(100)).unwrap();
        assert_eq!(fake.log(), ["/lpc/0/control/0 40", "/lpc/0/control/0 100"]);

        // Handed back while it is busy. The next reading does it.
        fake.busy(true);
        let release = || fake.ask(json!({"cmd": "release", "ids": [FAN]}));
        assert!(release().is_err());
        fake.busy(false);
        fake.read();
        assert_eq!(fake.log()[2..], ["/lpc/0/control/0 100", "/lpc/0/control/0 default"]);

        // The same without any reading: the guard's look.
        fake.set(FAN, json!(50)).unwrap();
        fake.busy(true);
        assert!(release().is_err());
        fake.busy(false);
        assert_eq!(fake.logged(4, 3), ["/lpc/0/control/0 50", "/lpc/0/control/0 100", "/lpc/0/control/0 default"]);
        // Back: left alone from now on.
        fake.read();
        release().unwrap();
        assert_eq!(fake.log().len(), 7);

        // LHM fails while it hands the fan back, and the connection ends then.
        fake.set(FAN, json!(60)).unwrap();
        std::fs::write(fake.dir.join("stuck"), "").unwrap();
        assert!(release().is_err());
        std::fs::remove_file(fake.dir.join("stuck")).unwrap();
        assert_eq!(fake.end().0, Some(0));
        assert_eq!(fake.log()[7..], ["/lpc/0/control/0 60", "/lpc/0/control/0 100", "/lpc/0/control/0 default", "closed"]);
    }

    /// The connection ends while another program holds the bus for longer than one try waits.
    #[test]
    fn a_busy_fan_chip_does_not_keep_a_fan_at_the_end() {
        let mut fake = FakeBridge::start("busy_end");
        fake.open(&["IsCpuEnabled"]);
        fake.open(&["IsMotherboardEnabled"]);
        fake.read();
        fake.set(FAN, json!(40)).unwrap();
        fake.busy(true);
        let file = fake.dir.join("busy");
        let other = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2700));
            std::fs::remove_file(file).unwrap();
        });
        assert_eq!(fake.end().0, Some(0));
        other.join().unwrap();
        assert_eq!(fake.log(), ["/lpc/0/control/0 40", "/lpc/0/control/0 100", "/lpc/0/control/0 default", "closed"]);
    }

    /// LHM keeps the shared bus when a device throws under it. The bridge lives on, so it has to let go: other programs and its
    /// own guard need it.
    #[test]
    fn a_device_that_throws_does_not_keep_the_bus() {
        let fake = FakeBridge::start("bus");
        fake.open(&["IsCpuEnabled"]);
        fake.open(&["IsPsuEnabled", "IsMotherboardEnabled"]);
        assert_eq!(sensors::errors(&fake.read()).len(), 1);
        // Fails after 5 s if the other program never gets it.
        fake.busy(true);
    }

    /// A group with the temperatures fails after a fan was set: it goes back too.
    #[test]
    fn a_late_group_that_fails_hands_the_fans_back() {
        let fake = FakeBridge::start("late");
        fake.open(&["IsCpuEnabled"]);
        fake.open(&["IsMotherboardEnabled"]);
        fake.read();
        fake.set(FAN, json!(40)).unwrap();
        fake.open(&["IsGpuEnabled"]);
        assert_eq!(fake.read()["blind"], true);
        assert_eq!(fake.log(), ["/lpc/0/control/0 40", "/lpc/0/control/0 default"]);
    }

    /// The graphics cards cannot be opened: the processor is shown all the same, but no fan can be set.
    #[test]
    fn a_first_group_that_fails_leaves_the_other_one() {
        let fake = FakeBridge::start("first");
        fake.open(&["IsGpuEnabled", "IsCpuEnabled"]);
        fake.open(&["IsMotherboardEnabled"]);
        let reading = sensors::Reading::parse(&fake.read());
        assert_eq!(reading.temperature("cpu", &["Core (Tctl/Tdie)".to_string()]), Some(52.0));
        assert_eq!((reading.errors, reading.blind), (vec!["IsGpuEnabled: DllNotFoundException: no driver".to_string()], true));
        assert!(fake.set(FAN, json!(40)).is_err());
        assert_eq!(fake.log(), [""; 0]);
        // "Test" on the page says it too, instead of "everything works" with a dash.
        assert_eq!(test(Some((fake.bridge.as_ref().unwrap(), &json!({})))), Err("IsGpuEnabled: DllNotFoundException: no driver".to_string()));
    }

    /// A drive that fails, one without a name and one with an odd temperature: the others are there.
    #[test]
    fn a_drive_that_fails_does_not_hide_the_others() {
        let fake = FakeBridge::start("drives");
        fake.open(&["IsCpuEnabled"]);
        let answer = fake.ask(json!({"cmd": "drives"})).unwrap();
        let drives: Vec<_> = crate::drive_view::parse(&answer).into_iter().map(|d| (d.model, d.temp)).collect();
        assert_eq!(drives, [("Good".to_string(), Some(35.0)), ("Odd".to_string(), None)]);
        assert_eq!(sensors::errors(&answer), ["Broken: no answer", "?: no answer"]);
    }

    /// A pretend bridge on a pipe of its own: answers the first command, then reads and keeps quiet.
    fn quiet_after_one(id: &'static str) -> Bridge {
        let server = Server::bind(id).unwrap();
        std::thread::spawn(move || {
            let conn = server.accept().unwrap();
            conn.read_line();
            conn.send_line(r#"{"type":"ok"}"#).unwrap();
            while conn.read_line().is_some() {}
        });
        Bridge::over(ipc::connect_wait(id, Duration::from_secs(5)).unwrap(), Duration::from_millis(300))
    }

    /// "Test" while the monitor runs: one question over the connection that is there.
    #[test]
    fn the_test_uses_the_connection_of_the_running_monitor() {
        kit::texts!();
        let server = Server::bind("hm_test_bridge_test").unwrap();
        let asked = std::thread::spawn(move || {
            let conn = server.accept().unwrap();
            let line = conn.read_line().unwrap();
            conn.send_line(r#"{"type":"values","opening":false,"hardware":[{"type":"Cpu","sensors":[{"type":"Temperature","name":"Core (Tctl/Tdie)","value":51.6}]},{"type":"GpuNvidia","sensors":[{"type":"Temperature","name":"GPU Core","value":40.0},{"type":"Load","name":"GPU Core","value":3.0}]}]}"#).unwrap();
            line
        });
        let b = Bridge::over(ipc::connect_wait("hm_test_bridge_test", Duration::from_secs(5)).unwrap(), Duration::from_secs(5));
        let line = test(Some((&b, &json!({"type": "ok", "elevated": true, "version": "0.9.6.0"})))).unwrap();
        for part in ["52 °C", "40 °C", "0.9.6.0", "3 "] {
            assert!(line.contains(part), "{part}: {line}");
        }
        let asked: Value = serde_json::from_str(&asked.join().unwrap()).unwrap();
        assert_eq!(asked, json!({"cmd": "read", "types": ["Cpu", "GpuNvidia", "GpuAmd", "GpuIntel"]}));
    }

    #[test]
    fn what_set_up_installs_is_pinned() {
        let steps = steps();
        assert!(matches!(&steps[0], Step::Winget { version, .. } if version == "2.2.0"), "{:?}", steps[0]);
        assert!(matches!(&steps[1], Step::Download { sha256, .. } if sha256.len() == 64), "{:?}", steps[1]);
        // "" without build.ps1; anything else is a whole checksum.
        assert!(matches!(&steps[2], Step::Copy { sha256, .. } if sha256.is_empty() || sha256.len() == 64), "{:?}", steps[2]);
        assert!(schtasks().is_file() && schtasks().is_absolute());
    }

    /// The bridge's decision to take the fans away from this program (`bridge\Emergency.cs`), with its own test in C#:
    /// compiled with the csc.exe of Windows, as `build.ps1` does with the bridge.
    #[test]
    fn the_bridge_hands_the_fans_back_when_it_gets_too_hot() {
        let dir = std::env::temp_dir().join(format!("hm-emergency-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("EmergencyTest.exe");
        csc(&exe, &["/target:exe"], &["Emergency.cs", "EmergencyTest.cs"]);
        let run = Command::new(&exe).output().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
    }

    #[test]
    fn a_bridge_that_hangs_does_not_hang_the_monitor() {
        kit::texts!();
        let b = quiet_after_one("hm_test_bridge_hangs");
        assert_eq!(b.ask(json!({"cmd": "read"})).unwrap()["type"], "ok");
        assert!(!b.hung());
        let asked = Instant::now();
        assert!(b.ask(json!({"cmd": "read"})).is_err(), "no answer is an error");
        assert!(asked.elapsed() < Duration::from_secs(3), "after the wait, not forever: {:?}", asked.elapsed());
        assert!(b.hung());
        // From then on at once – the fans are handed back without waiting again for each.
        let asked = Instant::now();
        assert!(b.ask(json!({"cmd": "release", "ids": []})).is_err());
        assert!(asked.elapsed() < Duration::from_millis(100));
    }
}
