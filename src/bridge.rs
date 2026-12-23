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
        let windows = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from);
        let dir = std::env::temp_dir().join(format!("hm-emergency-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("EmergencyTest.exe");
        let made = Command::new(windows.join("Microsoft.NET\\Framework64\\v4.0.30319\\csc.exe"))
            .args(["/nologo", "/target:exe"])
            .arg(format!("/out:{}", exe.display()))
            .args(["bridge\\Emergency.cs", "bridge\\EmergencyTest.cs"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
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
