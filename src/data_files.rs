//! The logs in `data\`: their names, and the names they had until version 2.0.0 – those did not say what is in them. At
//! the program's start old files get the new names (`Files::take_over`); their content stays the same.
//!
//! An old name can come back: the Toolbox's *Import* puts the files of an export made by 2.0.0 into `data\` (it ends the
//! program for that and starts it again), or somebody runs 2.0.0 once more. So this is done at every start.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kit::app;
use kit::file;

/// A log's name now and until 2.0.0.
type Names = (&'static str, &'static str);

/// The estimated power per hour (`energy::EnergyLog`).
const ESTIMATE: Names = ("power_per_hour_estimated.json", "hardware_monitor_energy.json");
/// The power the smart plug measured per hour (`energy::PlugLog`).
const PLUG: Names = ("power_per_hour_smart_plug.json", "hardware_monitor_plug.json");
/// The last hour per minute (`energy::MinuteLog`).
const MINUTES: Names = ("power_last_60_minutes.json", "hardware_monitor_minutes.json");
/// The drives' wear per day (`drive_log::DriveLog`).
const DRIVES: Names = ("drive_wear_per_day.json", "hardware_monitor_drives.json");

/// How long a file another program has locked is tried again – as `kit::file` does.
const LOCKED_WAIT: Duration = Duration::from_secs(2);

/// Where the logs lie while this process runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Files {
    pub estimate: PathBuf,
    pub plug: PathBuf,
    pub minutes: PathBuf,
    pub drives: PathBuf,
}

impl Files {
    /// The new names, whatever is there – before `take_over`.
    pub fn new(dir: &Path) -> Files {
        let at = |names: Names| dir.join(names.0);
        Files { estimate: at(ESTIMATE), plug: at(PLUG), minutes: at(MINUTES), drives: at(DRIVES) }
    }

    /// Gives old files the new names. One that stays locked keeps its old name for this run and is used under it: a new log
    /// started beside it would hide what is in it. The next start tries again.
    pub fn take_over(dir: &Path) -> Files {
        let one = |names: Names| take_over(dir, names, LOCKED_WAIT);
        Files { estimate: one(ESTIMATE), plug: one(PLUG), minutes: one(MINUTES), drives: one(DRIVES) }
    }
}

/// Whether a file is there. One nobody can ask about counts as there: then nothing is written over it.
fn there(path: &Path) -> bool {
    path.try_exists().unwrap_or(true)
}

/// Renames a file, never over another one. Locked for a moment (a virus scanner, a backup): a few more tries.
fn rename(from: &Path, to: &Path, wait: Duration) -> std::io::Result<()> {
    let until = Instant::now() + wait;
    loop {
        // Windows would replace a file that is there.
        if there(to) {
            return Err(std::io::Error::new(ErrorKind::AlreadyExists, format!("{} is there already", to.display())));
        }
        match std::fs::rename(from, to) {
            Err(e) if e.kind() != ErrorKind::NotFound && Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            done => return done,
        }
    }
}

/// "power_per_hour_estimated.replaced-2026-12-26T14-05.json" – a name that is still free.
fn replaced_name(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let at = file::local_time().replace(' ', "T").replace(':', "-");
    let mut name = path.with_file_name(format!("{stem}.replaced-{at}.json"));
    let mut n = 2;
    while there(&name) {
        name = path.with_file_name(format!("{stem}.replaced-{at}-{n}.json"));
        n += 1;
    }
    name
}

/// One log: where it lies from now on.
///
/// Both names there: the old one was put there after the program last gave it the new name, so it is the later wish –
/// nearly always an import, which is meant to replace what is here, as it did in 2.0.0. It becomes the log. The one it
/// replaces is put aside as `<name>.replaced-<time>.json`, not deleted: after a while with 2.0.0 the longer history is in
/// that one. (The two are not added up: an import would then count hours twice.) An old one that is damaged
/// replaces nothing.
fn take_over(dir: &Path, (name, old_name): Names, wait: Duration) -> PathBuf {
    let (new, old) = (dir.join(name), dir.join(old_name));
    if !there(&old) {
        return new;
    }
    if there(&new) {
        if let Some(why) = damage(&old) {
            if let Err(e) = file::put_aside(&old, &why) {
                app::log(&e.to_string());
            }
            return new;
        }
        let aside = replaced_name(&new);
        match rename(&new, &aside, wait) {
            Ok(()) => app::log(&format!("{old_name} (an import, or version 2.0.0) takes the place of {name}; what was in that is now in {}", aside.display())),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => {
                app::log(&format!("{name} could not be put aside ({e}) – {old_name} is used under its old name until the next start"));
                return old;
            }
        }
    }
    match rename(&old, &new, wait) {
        Ok(()) => {
            app::log(&format!("{old_name} is now called {name}"));
            new
        }
        // Gone meanwhile ("Delete all saved data").
        Err(e) if e.kind() == ErrorKind::NotFound => new,
        Err(e) => {
            app::log(&format!("{old_name} could not be renamed to {name} ({e}) – it is used under its old name until the next start"));
            old
        }
    }
}

/// Why this file is no log at all. A file that cannot be read right now (locked) is not damaged.
fn damage(path: &Path) -> Option<String> {
    match file::read(path) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) if v.is_object() => None,
            Ok(_) => Some("not an object".into()),
            Err(e) => Some(e.to_string()),
        },
        Err(e) if e.kind() == ErrorKind::InvalidData => Some(e.to_string()),
        Err(_) => None,
    }
}

/// "Delete all saved data": the power logs, whichever name they have – also one that was put aside for an import. `false`: one
/// is still there. The old names come first: should `take_over` run right now, the file is then found under its new one.
pub fn delete_power_logs(dir: &Path) -> bool {
    let gone = |path: PathBuf| match std::fs::remove_file(&path) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            app::log(&format!("{} could not be deleted: {e}", path.display()));
            false
        }
        _ => true,
    };
    let logs = [ESTIMATE, PLUG, MINUTES];
    let mut ok = true;
    for path in logs.iter().map(|n| dir.join(n.1)).chain(logs.iter().map(|n| dir.join(n.0))) {
        ok &= gone(path);
    }
    let prefixes = logs.map(|(name, _)| format!("{}.replaced-", name.trim_end_matches(".json")));
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if prefixes.iter().any(|p| file.file_name().to_string_lossy().starts_with(p)) {
            ok &= gone(file.path());
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::energy::EnergyLog;
    use std::os::windows::fs::OpenOptionsExt;

    const SHORT: Duration = Duration::from_millis(250);

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hm-files-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A log with this many Wh in one hour.
    fn log(wh: u32) -> String {
        format!(r#"{{"version":2,"hours":{{"2026-11-06T14":[{wh}.0,3600.0,5.0]}}}}"#)
    }

    fn put(dir: &Path, name: &str, text: &str) {
        std::fs::write(dir.join(name), text).unwrap();
    }

    fn text(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    /// The files there, a time in their names as "<time>".
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names.into_iter().map(|n| if let Some((a, _)) = n.split_once("-20") { format!("{a}-<time>") } else { n }).collect()
    }

    fn aside(dir: &Path) -> PathBuf {
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).find(|p| p.to_string_lossy().contains(".replaced-")).expect("put aside")
    }

    /// Held the way a backup holds a file: others may read it, but not rename it.
    fn hold(path: PathBuf) -> std::fs::File {
        std::fs::OpenOptions::new().read(true).share_mode(1).open(path).unwrap()
    }

    #[test]
    fn old_logs_get_the_new_names() {
        let dir = temp("old");
        let (new, old) = ESTIMATE;
        for (i, (_, old)) in [ESTIMATE, PLUG, MINUTES, DRIVES].iter().enumerate() {
            put(&dir, old, &log(i as u32));
        }
        // Not ours to touch: a damaged one put aside earlier, the kit's files.
        for other in ["hardware_monitor_energy.broken-2026-11-24T10-00-00.json", "settings.json"] {
            put(&dir, other, "{}");
        }
        let files = Files::take_over(&dir);
        assert_eq!(files, Files::new(&dir));
        assert_eq!(names(&dir), ["drive_wear_per_day.json", "hardware_monitor_energy.broken-<time>", "power_last_60_minutes.json", "power_per_hour_estimated.json", "power_per_hour_smart_plug.json", "settings.json"]);
        for (i, (new, _)) in [ESTIMATE, PLUG, MINUTES, DRIVES].iter().enumerate() {
            assert_eq!(text(&dir, new), log(i as u32), "{new}");
        }
        assert_eq!(EnergyLog::load(files.estimate.clone()).hours.len(), 1);
        // The next start finds only new ones: nothing happens.
        let before = names(&dir);
        assert_eq!((Files::take_over(&dir), names(&dir)), (files, before));
        assert!(!dir.join(old).exists() && dir.join(new).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn nothing_there_makes_nothing() {
        let dir = temp("nothing");
        assert_eq!(Files::take_over(&dir), Files::new(&dir));
        assert!(names(&dir).is_empty());
        // Not even the folder is needed (the very first start).
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(Files::take_over(&dir), Files::new(&dir));
        assert!(!dir.exists());
    }

    /// An import of an export made by 2.0.0: what was imported counts, what was here is still there.
    #[test]
    fn an_import_takes_effect_and_nothing_is_lost() {
        let dir = temp("import");
        let (new, old) = ESTIMATE;
        put(&dir, new, &log(1));
        put(&dir, old, &log(2));
        assert_eq!(take_over(&dir, ESTIMATE, SHORT), dir.join(new));
        assert_eq!((text(&dir, new), std::fs::read_to_string(aside(&dir)).unwrap()), (log(2), log(1)));
        assert_eq!(names(&dir), ["power_per_hour_estimated.json", "power_per_hour_estimated.replaced-<time>"]);
        // Again within the same minute: a second one is put beside the first, not over it.
        put(&dir, old, &log(3));
        take_over(&dir, ESTIMATE, SHORT);
        assert_eq!((text(&dir, new), names(&dir).len()), (log(3), 3));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_damaged_old_log_replaces_nothing() {
        let dir = temp("damaged");
        let (new, old) = ESTIMATE;
        for bad in ["", "{\"version\":2,", "[1]"] {
            put(&dir, new, &log(1));
            put(&dir, old, bad);
            assert_eq!(take_over(&dir, ESTIMATE, SHORT), dir.join(new));
            assert_eq!(text(&dir, new), log(1), "{bad:?}");
            assert_eq!(names(&dir), ["hardware_monitor_energy.broken-<time>", "power_per_hour_estimated.json"]);
            std::fs::remove_dir_all(&dir).unwrap();
            std::fs::create_dir_all(&dir).unwrap();
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_log_locked_for_a_moment_is_taken_over() {
        let dir = temp("moment");
        let (new, old) = ESTIMATE;
        put(&dir, old, &log(1));
        let held = hold(dir.join(old));
        assert!(std::fs::rename(dir.join(old), dir.join("x")).is_err(), "it is really held");
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(held);
        });
        assert_eq!(Files::take_over(&dir).estimate, dir.join(new));
        release.join().unwrap();
        assert_eq!((text(&dir, new), names(&dir).len()), (log(1), 1));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Locked for good: this run reads and writes the old file, the next start takes it over with what came to it.
    #[test]
    fn a_log_that_stays_locked_is_used_under_its_old_name() {
        let dir = temp("locked");
        let (new, old) = ESTIMATE;
        put(&dir, old, &log(1));
        let held = hold(dir.join(old));
        let path = take_over(&dir, ESTIMATE, SHORT);
        assert_eq!((path.clone(), names(&dir)), (dir.join(old), vec![old.to_string()]));
        let mut power = EnergyLog::load(path);
        assert_eq!(power.hours.len(), 1, "the history is there");
        drop(held);
        let (t, at) = (Instant::now(), std::time::SystemTime::now());
        power.add(100.0, 40.0, t, at);
        power.add(100.0, 40.0, t + Duration::from_secs(18), at);
        power.save();
        assert_eq!(take_over(&dir, ESTIMATE, SHORT), dir.join(new));
        assert_eq!((EnergyLog::load(dir.join(new)).hours.len(), names(&dir)), (2, vec![new.to_string()]));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Both there and one of them locked: the imported one is used, neither is touched, and the next start does it.
    #[test]
    fn both_there_and_one_locked() {
        for locked in [ESTIMATE.0, ESTIMATE.1] {
            let dir = temp("both");
            let (new, old) = ESTIMATE;
            put(&dir, new, &log(1));
            put(&dir, old, &log(2));
            let held = hold(dir.join(locked));
            assert_eq!(take_over(&dir, ESTIMATE, SHORT), dir.join(old), "{locked}");
            assert_eq!(text(&dir, old), log(2));
            let kept = if locked == new { dir.join(new) } else { aside(&dir) };
            assert_eq!(std::fs::read_to_string(kept).unwrap(), log(1));
            drop(held);
            assert_eq!(take_over(&dir, ESTIMATE, SHORT), dir.join(new));
            assert_eq!((text(&dir, new), std::fs::read_to_string(aside(&dir)).unwrap(), names(&dir).len()), (log(2), log(1), 2));
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    #[test]
    fn deleting_takes_the_logs_under_every_name() {
        let dir = temp("delete");
        for (new, old) in [ESTIMATE, PLUG, MINUTES, DRIVES] {
            put(&dir, new, &log(1));
            put(&dir, old, &log(2));
        }
        take_over(&dir, ESTIMATE, SHORT);
        put(&dir, "settings.json", "{}");
        assert!(delete_power_logs(&dir));
        // The drives' wear is no power log: it stays, as before.
        assert_eq!(names(&dir), ["drive_wear_per_day.json", "hardware_monitor_drives.json", "settings.json"]);
        assert!(delete_power_logs(&dir), "nothing there is fine");
        put(&dir, PLUG.1, &log(1));
        let held = hold(dir.join(PLUG.1));
        assert!(!delete_power_logs(&dir), "locked: said so");
        drop(held);
        assert!(delete_power_logs(&dir));
        std::fs::remove_dir_all(&dir).ok();
    }
}
