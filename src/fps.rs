//! The FPS tile of the overview: which process is the game, and how many frames it presents per second.
//!
//! The bridge counts the frames of every process that presents (an ETW session like PresentMon's, `bridge\LhmBridge.cs`
//! – nothing goes into the games). A game is a process that presents and keeps the graphics card's 3D engine busy
//! (`GAME_GPU`, from Windows' counters "GPU Engine", as Intel's PresentMon picks its target) – in a window, borderless
//! or in fullscreen. Editors, chat programs and the desktop draw little (measured 2026-12-21: dwm 9 %, an Edge
//! WebView 4 %, Zed 1 %); browsers, video players and Windows' own are left out by name. The one in the foreground
//! wins; otherwise the game stays while it presents, also when another window comes to the front (the detail window
//! beside it). The session runs only while the switch on the page is on and the overview is shown (`monitor.rs`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Processes that present but are no game, lower case.
const NOT_GAMES: [&str; 25] = [
    "dwm.exe",
    "msedgewebview2.exe",
    "explorer.exe",
    "hardwaremonitor.exe",
    "applicationframehost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "lockapp.exe",
    "firefox.exe",
    "chrome.exe",
    "msedge.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "thorium.exe",
    "vlc.exe",
    "mpv.exe",
    "mpc-hc64.exe",
    "mpc-be64.exe",
    "potplayermini64.exe",
    "wallpaper32.exe",
    "wallpaper64.exe",
    "obs64.exe",
    "zoomit64.exe",
];

/// What the overview shows of the game.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Game {
    /// The exe's name without ".exe" ("" if the bridge could not see it).
    pub name: String,
    pub pid: u32,
    pub fps: f64,
}

/// One process of the bridge's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Presenting {
    pub pid: u32,
    pub fps: f64,
    pub name: Option<String>,
}

/// The bridge's answer to `fps`.
pub fn parse(answer: &Value) -> Vec<Presenting> {
    answer["processes"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|p| Some(Presenting { pid: u32::try_from(p["pid"].as_u64()?).ok()?, fps: p["fps"].as_f64()?, name: p["name"].as_str().map(str::to_string) }))
                .collect()
        })
        .unwrap_or_default()
}

fn no_game(name: Option<&str>) -> bool {
    name.is_some_and(|n| NOT_GAMES.contains(&n.to_lowercase().as_str()))
}

/// From this share of the graphics card's 3D engine (%) on, a process that presents counts as a game.
pub const GAME_GPU: f64 = 10.0;

/// Which process is the game, from round to round.
#[derive(Default)]
pub struct Picker {
    game: Option<u32>,
}

impl Picker {
    /// `load`: each process's share of the 3D engine in %; `front`: the foreground window's process.
    pub fn pick(&mut self, presenting: &[Presenting], load: &HashMap<u32, f64>, front: Option<u32>) -> Option<Game> {
        let busy = |p: &Presenting| load.get(&p.pid).copied().unwrap_or(0.0);
        let games: Vec<&Presenting> = presenting.iter().filter(|p| p.fps >= 1.0 && !no_game(p.name.as_deref()) && busy(p) >= GAME_GPU).collect();
        let still = self.game.filter(|pid| presenting.iter().any(|p| p.pid == *pid));
        self.game = match games.iter().find(|p| Some(p.pid) == front) {
            Some(p) => Some(p.pid),
            None => still.or_else(|| games.iter().max_by(|a, b| busy(a).total_cmp(&busy(b))).map(|p| p.pid)),
        };
        let game = self.game.and_then(|pid| presenting.iter().find(|p| p.pid == pid))?;
        Some(Game { name: game.name.as_deref().map(|n| n.strip_suffix(".exe").unwrap_or(n).to_string()).unwrap_or_default(), pid: game.pid, fps: game.fps })
    }
}

/// The foreground window's process.
pub fn front() -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, &mut pid);
        (pid != 0).then_some(pid)
    }
}

/// Each process's share of the graphics card's 3D engine, through Windows' performance counters (PDH, no admin
/// rights). Open only while the FPS session runs; the first reading has nothing yet (the counter is a rate).
pub struct GpuLoad {
    query: windows_sys::Win32::System::Performance::PDH_HQUERY,
    counter: windows_sys::Win32::System::Performance::PDH_HCOUNTER,
}

impl GpuLoad {
    pub fn open() -> Option<GpuLoad> {
        use windows_sys::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCloseQuery, PdhOpenQueryW};
        let path: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage\0".encode_utf16().collect();
        unsafe {
            let mut query = std::ptr::null_mut();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut counter = std::ptr::null_mut();
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            let mut load = GpuLoad { query, counter };
            load.read();
            Some(load)
        }
    }

    /// The 3D share per process id, in % – summed over its engines of type 3D.
    pub fn read(&mut self) -> HashMap<u32, f64> {
        use windows_sys::Win32::System::Performance::{PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA, PdhCollectQueryData, PdhGetFormattedCounterArrayW};
        let mut out = HashMap::new();
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return out;
            }
            let (mut size, mut count) = (0u32, 0u32);
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut()) != PDH_MORE_DATA || size == 0 {
                return out;
            }
            // u64 for the alignment of the items (they hold a double).
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            let items = buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
                return out;
            }
            for item in std::slice::from_raw_parts(items, count as usize) {
                // 0 = valid, 1 = new data
                if item.FmtValue.CStatus > 1 || item.szName.is_null() {
                    continue;
                }
                let len = (0..).take_while(|&i| *item.szName.add(i) != 0).count();
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len));
                if let Some((pid, value)) = engine(&name, item.FmtValue.Anonymous.doubleValue) {
                    *out.entry(pid).or_insert(0.0) += value;
                }
            }
        }
        out
    }
}

/// One instance of "GPU Engine" ("pid_1234_luid_0x…_phys_0_eng_0_engtype_3D"): its process and value, if it is a
/// 3D engine.
fn engine(name: &str, value: f64) -> Option<(u32, f64)> {
    if !name.ends_with("engtype_3D") || !value.is_finite() {
        return None;
    }
    let pid = name.strip_prefix("pid_")?.split('_').next()?.parse().ok()?;
    Some((pid, value))
}

impl Drop for GpuLoad {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::System::Performance::PdhCloseQuery(self.query) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(pid: u32, fps: f64, name: &str) -> Presenting {
        Presenting { pid, fps, name: Some(name.into()) }
    }

    #[test]
    fn the_answer_of_the_bridge() {
        let answer = json!({"type": "fps", "processes": [{"pid": 4242, "fps": 143.5, "name": "Game.exe"}, {"pid": 7, "fps": 60.0, "name": null}]});
        assert_eq!(parse(&answer), vec![p(4242, 143.5, "Game.exe"), Presenting { pid: 7, fps: 60.0, name: None }]);
        assert_eq!(parse(&json!({"type": "ok"})), vec![]);
    }

    #[test]
    fn the_engines_of_a_process() {
        assert_eq!(engine("pid_4242_luid_0x00000000_0x0000F3A1_phys_0_eng_0_engtype_3D", 55.5), Some((4242, 55.5)));
        assert_eq!(engine("pid_4242_luid_0x00000000_0x0000F3A1_phys_0_eng_3_engtype_Copy", 3.0), None);
        assert_eq!(engine("garbage_engtype_3D", 1.0), None);
    }

    #[test]
    fn the_game_is_what_keeps_the_card_busy() {
        let mut picker = Picker::default();
        let list = vec![p(1, 60.0, "dwm.exe"), p(2, 143.0, "Game.exe"), p(3, 60.0, "firefox.exe"), p(4, 18.0, "Zed.exe")];
        let mut load: HashMap<u32, f64> = [(1, 40.0), (2, 85.0), (3, 30.0), (4, 1.0)].into();
        // An editor in front that draws little: no game – but the busy one beside it is, without being in front.
        assert_eq!(picker.pick(&list, &load, Some(4)), Some(Game { name: "Game".into(), pid: 2, fps: 143.0 }));
        // It stays while it presents, also with little load (a menu) and something else in front.
        load.insert(2, 3.0);
        assert_eq!(picker.pick(&list, &load, Some(99)).map(|g| g.pid), Some(2));
        // Another game in front takes over; browsers and Windows' own never count.
        let list2 = vec![p(2, 143.0, "Game.exe"), p(5, 90.0, "Other.exe"), p(3, 60.0, "firefox.exe")];
        load.insert(5, 50.0);
        assert_eq!(picker.pick(&list2, &load, Some(3)).map(|g| g.pid), Some(2));
        assert_eq!(picker.pick(&list2, &load, Some(5)).map(|g| g.pid), Some(5));
        // The game ends: gone; nothing busy left – no tile.
        assert_eq!(picker.pick(&[p(4, 18.0, "Zed.exe"), p(1, 60.0, "dwm.exe")], &load, Some(4)), None);
    }

    /// The real counters: `cargo test real_gpu -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_gpu_load() {
        let mut g = GpuLoad::open().expect("PDH");
        std::thread::sleep(std::time::Duration::from_secs(1));
        let t = std::time::Instant::now();
        for _ in 0..10 {
            g.read();
        }
        println!("one reading: {:?}", t.elapsed() / 10);
        let mut v: Vec<(u32, f64)> = g.read().into_iter().collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        println!("{:?}", &v[..v.len().min(8)]);
        assert!(!v.is_empty());
    }
}
