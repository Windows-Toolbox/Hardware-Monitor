//! The drives' wear, one entry a day: how much was written and how much life is left. From it the Drives tab
//! forecasts how long an SSD lasts at the rate it is written now. A few bytes a day, written once a day
//! (`hardware_monitor_drives.json` in `data\`) – the drive itself is read anyway (its SMART data, ~16 ms).
//!
//! The forecast: the wear so far per GB written (life used ÷ GB written, from the drive's whole life) times the GB
//! written a day lately (the log's last `RATE_DAYS` days). It needs entries over `MIN_DAYS` days, and some wear:
//! a drive at 100 % life left has none to measure yet.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::drive_view::Drive;
use crate::energy::LogFile;

pub const FILE: &str = "hardware_monitor_drives.json";
const VERSION: u64 = 1;
/// Days kept per drive – more than a year.
const KEEP: usize = 400;
/// The forecast needs entries over this many days.
pub const MIN_DAYS: i64 = 3;
/// The write rate from the last this many days.
const RATE_DAYS: i64 = 30;
/// Further out than this the forecast only says "more than …".
pub const MAX_YEARS: f64 = 30.0;

/// One drive on one day.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Day {
    /// "YYYY-MM-DD".
    pub day: String,
    /// GB the computer has written to it in its whole life (SMART "host writes").
    pub written: f64,
    /// % of its life left, if the drive says.
    pub life: Option<f64>,
}

/// A drive in the log: its model and serial number.
pub fn key(d: &Drive) -> String {
    format!("{} {}", d.model.trim(), d.serial.trim()).trim().to_string()
}

pub struct DriveLog {
    pub drives: BTreeMap<String, Vec<Day>>,
    file: Option<LogFile>,
}

impl DriveLog {
    pub fn load(path: PathBuf) -> DriveLog {
        let (file, v, _) = LogFile::read_as(path, VERSION);
        let drives = serde_json::from_value(v["drives"].clone()).unwrap_or_default();
        DriveLog { drives, file: Some(file) }
    }

    /// Whether every drive of this answer has its entry of `today` – then there is nothing to read today.
    pub fn has(&self, drives: &[Drive], today: &str) -> bool {
        drives.iter().filter(|d| d.writes.is_some()).all(|d| self.drives.get(&key(d)).and_then(|days| days.last()).is_some_and(|l| l.day == today))
    }

    /// The day's entry of each drive that reports what was written – the first reading of a day only. True if
    /// anything was added (then it is to be saved).
    pub fn add(&mut self, drives: &[Drive], today: &str) -> bool {
        let mut added = false;
        for d in drives {
            let Some(written) = d.writes else { continue };
            let days = self.drives.entry(key(d)).or_default();
            if days.last().is_some_and(|l| l.day.as_str() >= today) {
                continue;
            }
            days.push(Day { day: today.to_string(), written, life: d.life });
            if days.len() > KEEP {
                days.drain(..days.len() - KEEP);
            }
            added = true;
        }
        added
    }

    pub fn save(&mut self) {
        if let Some(file) = &mut self.file {
            file.write(&json!({"version": VERSION, "drives": self.drives}));
        }
    }
}

/// What the forecast says about a drive.
#[derive(Debug, Clone, PartialEq)]
pub enum Outlook {
    /// Not enough days logged yet: in this many days there is a forecast.
    Waiting(i64),
    /// No wear to measure yet (100 % life left).
    NoWear,
    /// Hardly written lately (under 0.1 GB a day).
    Idle,
    /// Years left at `gb_per_day` (`years` > MAX_YEARS: "more than").
    Years { years: f64, gb_per_day: f64 },
}

/// The forecast for a drive now (`d`, its current SMART data) from its logged days. `None`: the drive does not say
/// how much life it has left or how much was written (hard disks, some USB adapters).
pub fn outlook(d: &Drive, days: &[Day]) -> Option<Outlook> {
    let (life, written) = (d.life?, d.writes?);
    let Some(last) = days.last() else { return Some(Outlook::Waiting(MIN_DAYS)) };
    let end = day_number(&last.day)?;
    let first = days.iter().find(|x| day_number(&x.day).is_some_and(|n| end - n <= RATE_DAYS))?;
    let span = end - day_number(&first.day)?;
    if span < MIN_DAYS {
        return Some(Outlook::Waiting(MIN_DAYS - span));
    }
    let used = 100.0 - life;
    if used < 1.0 || written <= 0.0 {
        return Some(Outlook::NoWear);
    }
    let gb_per_day = ((last.written - first.written) / span as f64).max(0.0);
    if gb_per_day < 0.1 {
        return Some(Outlook::Idle);
    }
    let gb_left = life * written / used;
    Some(Outlook::Years { years: gb_left / gb_per_day / 365.0, gb_per_day })
}

/// "YYYY-MM-DD" → days since 1970-01-01 (the civil calendar).
fn day_number(day: &str) -> Option<i64> {
    let mut parts = day.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(life: Option<f64>, writes: Option<f64>) -> Drive {
        Drive {
            number: 0,
            model: "SanDisk SSD PLUS 240GB".into(),
            firmware: String::new(),
            serial: "1234".into(),
            size: 240e9,
            bus: String::new(),
            nvme: false,
            ssd: true,
            status: "good".into(),
            temp: None,
            temp_warning: None,
            temp_critical: None,
            life,
            hours: 0.0,
            count: 0.0,
            reads: None,
            writes,
            attributes: vec![],
        }
    }

    #[test]
    fn days_are_counted_across_months_and_years() {
        assert_eq!(day_number("1970-01-01"), Some(0));
        assert_eq!(day_number("2026-12-20").zip(day_number("2026-11-20")).map(|(a, b)| a - b), Some(30));
        assert_eq!(day_number("2027-01-02").zip(day_number("2026-12-31")).map(|(a, b)| a - b), Some(2));
        assert_eq!(day_number("2028-03-01").zip(day_number("2028-02-28")).map(|(a, b)| a - b), Some(2), "a leap year");
        assert_eq!(day_number("not a day"), None);
    }

    #[test]
    fn one_entry_a_day_and_the_forecast() {
        let mut log = DriveLog { drives: BTreeMap::new(), file: None };
        // The developer's SanDisk: 46 % left after 43,827 GB (42.8 TB).
        let d = drive(Some(46.0), Some(43_827.0));
        assert!(!log.has(&[d.clone()], "2026-12-20"));
        assert!(log.add(&[d.clone()], "2026-12-20"));
        assert!(!log.add(&[drive(Some(46.0), Some(43_830.0))], "2026-12-20"), "the first reading of a day only");
        assert!(log.has(&[d.clone()], "2026-12-20"));
        let days = &log.drives[&key(&d)];
        assert_eq!(days.len(), 1);
        assert_eq!(outlook(&d, days), Some(Outlook::Waiting(MIN_DAYS)));
        // Four days later 80 GB more: 20 GB a day. 46 % left at 43,907 / 54 GB per % → about 5 years.
        for (day, gb) in [("2026-12-21", 43_847.0), ("2026-12-22", 43_867.0), ("2026-12-24", 43_907.0)] {
            log.add(&[drive(Some(46.0), Some(gb))], day);
        }
        let now = drive(Some(46.0), Some(43_907.0));
        let Some(Outlook::Years { years, gb_per_day }) = outlook(&now, &log.drives[&key(&now)]) else { panic!() };
        assert!((gb_per_day - 20.0).abs() < 1e-9);
        assert!((years - 46.0 * 43_907.0 / 54.0 / 20.0 / 365.0).abs() < 1e-9 && (5.0..5.2).contains(&years), "{years}");
        // A new drive: no wear yet; one only read: idle; a hard disk: nothing to say.
        let new = |life: f64, gb: f64| drive(Some(life), Some(gb));
        let span = vec![Day { day: "2026-12-01".into(), written: 100.0, life: Some(100.0) }, Day { day: "2026-12-10".into(), written: 100.5, life: Some(100.0) }];
        assert_eq!(outlook(&new(100.0, 100.5), &span), Some(Outlook::NoWear));
        assert_eq!(outlook(&new(90.0, 100.5), &span), Some(Outlook::Idle));
        assert_eq!(outlook(&drive(None, Some(5.0)), &span), None);
        // The rate comes from the last 30 days only.
        let old = vec![
            Day { day: "2026-01-01".into(), written: 0.0, life: None },
            Day { day: "2026-12-01".into(), written: 1000.0, life: None },
            Day { day: "2026-12-11".into(), written: 1100.0, life: None },
        ];
        assert!(matches!(outlook(&new(90.0, 1100.0), &old), Some(Outlook::Years { gb_per_day, .. }) if (gb_per_day - 10.0).abs() < 1e-9));
    }

    #[test]
    fn at_most_a_year_and_a_bit_is_kept() {
        let mut log = DriveLog { drives: BTreeMap::new(), file: None };
        for n in 0..(KEEP + 5) {
            let day = format!("{:04}-{:02}-{:02}", 2026 + n / 336, n / 28 % 12 + 1, n % 28 + 1);
            log.add(&[drive(Some(90.0), Some(n as f64))], &day);
        }
        assert_eq!(log.drives.values().next().unwrap().len(), KEEP);
    }
}
