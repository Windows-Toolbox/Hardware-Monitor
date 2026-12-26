//! What today and this month are expected to use in the end, from what days like them usually used: weekdays and weekends (Saturday,
//! Sunday) apart, and hour by hour – at noon the evening is still to come.
//!
//! - Today = so far + what is left of the running hour + what such days usually used after this hour.
//! - The month = so far + the rest of today + for every day left the usual whole day of its kind.
//!
//! "Usual" is the average of the last USUAL_DAYS without the highest and the lowest tenth, at least one each (`usual`): one extreme
//! day changes nothing. Not the median: a month adds up its days, and where a PC is on every other day the median says all or nothing.
//! For the same reason the rest of a day is added up per day first and averaged then – the usual evening is not the sum of its usual hours.
//!
//! Which days count:
//! - Finished ones, not the first logged one: it is incomplete. After more than BREAK days without anything the log counts as new.
//! - For the days left of the month those on which the PC was off too, with 0 Wh (or its standby at the plug) – as in the pace.
//! - For the rest of today only days on which the PC ran, because it does now: those on which it ran in this very hour, if there are enough.
//! - With a smart plug only days it measured from beginning to end: they hold the whole desk, a day without it only the estimated PC.
//!
//! With fewer than ENOUGH days of a kind there is no answer, and the Power tab goes on as before: the average of the finished days,
//! the month at the same pace (`energy::forecast`).

use std::collections::BTreeMap;

use crate::energy::{self, Hours, LocalTime, Totals};

/// What is usual is looked up in this many days: enough weekends, and a new habit counts soon.
const USUAL_DAYS: i64 = 56;
const ENOUGH: usize = 3;
/// More empty days in a row than this are no days with the PC off, but a log that begins again.
const BREAK: i64 = 14;
/// So many seconds measured: the PC ran in this hour.
const RAN: f64 = 600.0;
/// The hours the plug's log has of a whole day – one fewer when the clock is put forward.
const WHOLE_DAY: usize = 23;

/// In Wh, the whole day and the whole month. `None`: too few days to say.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Expected {
    pub day: Option<f64>,
    pub month: Option<f64>,
}

/// One day of the logs.
#[derive(Default)]
struct Day {
    wh: [f64; 24],
    /// Measured by the monitor – none all day long: the PC was off.
    seconds: [f64; 24],
    /// Hours in the plug's log.
    plugged: usize,
    /// Something in it is only estimated.
    guessed: bool,
}

impl Day {
    fn ran(&self) -> bool {
        self.seconds.iter().any(|s| *s > 0.0)
    }

    fn after(&self, hour: usize) -> f64 {
        self.wh[hour + 1..].iter().sum()
    }
}

fn weekend(day: i64) -> bool {
    let (y, m, d) = energy::civil_from_days(day);
    energy::weekday(y, m, d) >= 5
}

/// The average without the highest and the lowest tenth, at least one each.
fn usual(mut values: Vec<f64>) -> Option<f64> {
    if values.len() < ENOUGH {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let cut = (values.len() / 10).max(1);
    let kept = &values[cut..values.len() - cut];
    Some(kept.iter().sum::<f64>() / kept.len() as f64)
}

/// The finished days that count, by their number since 1970 (`Hours` keys, "YYYY-MM-DDTHH").
fn finished(estimate: &Hours, plug: Option<&Hours>, today: i64) -> BTreeMap<i64, Day> {
    let first = today - USUAL_DAYS;
    let key = |day: i64| {
        let (y, m, d) = energy::civil_from_days(day);
        format!("{y:04}-{m:02}-{d:02}")
    };
    // Earlier than the days that count, to see whether the log begins with one of them.
    let range = key(first - BREAK - 1)..key(today);
    let place = |k: &str| {
        let num = |a: usize, b: usize| k.get(a..b)?.parse::<u32>().ok();
        Some((energy::days_from_civil(num(0, 4)? as i32, num(5, 7)?, num(8, 10)?), num(11, 13).filter(|h| *h < 24)? as usize))
    };
    let mut days: BTreeMap<i64, Day> = BTreeMap::new();
    for (k, [wh, seconds, _]) in estimate.range(range.clone()) {
        let Some((day, hour)) = place(k) else { continue };
        let e = days.entry(day).or_default();
        e.seconds[hour] += seconds;
        // As in `energy::split`: the plug's value where it has one.
        if plug.and_then(|p| p.get(k)).is_none_or(|q| q[0] <= 0.0) {
            e.wh[hour] += wh;
            e.guessed = true;
        }
    }
    if let Some(plug) = plug {
        for (k, [wh, _, _]) in plug.range(range) {
            let Some((day, hour)) = place(k) else { continue };
            let e = days.entry(day).or_default();
            e.wh[hour] += wh;
            e.plugged += 1;
        }
        days.retain(|day, e| *day >= first && e.plugged >= WHOLE_DAY && !e.guessed);
        return days;
    }
    let (mut begin, mut last) = (None, i64::MIN / 2);
    for day in days.keys().copied().chain([today]) {
        if day - last > BREAK + 1 {
            begin = Some(day);
        }
        last = day;
    }
    let begin = begin.map_or(first, |b| first.max(b + 1));
    days.retain(|day, _| *day >= begin);
    // The PC was off.
    for day in begin..today {
        days.entry(day).or_default();
    }
    days
}

/// Today and this month in the end. `so_far`: the totals of the same logs (`energy::totals_of`).
pub fn expected(estimate: &Hours, plug: Option<&Hours>, so_far: &Totals, now: LocalTime) -> Expected {
    let (y, m, d, h, minute) = now;
    let (today, hour) = (energy::days_from_civil(y, m, d), h as usize % 24);
    let days = finished(estimate, plug, today);
    let of_kind = |kind: bool| days.iter().filter(move |(day, _)| weekend(**day) == kind).map(|(_, e)| e);

    let mut like_today: Vec<&Day> = of_kind(weekend(today)).filter(|e| e.ran()).collect();
    let on_now: Vec<&Day> = like_today.iter().copied().filter(|e| e.seconds[hour] >= RAN).collect();
    if on_now.len() >= ENOUGH {
        like_today = on_now;
    }
    let (Some(this_hour), Some(later)) = (usual(like_today.iter().map(|e| e.wh[hour]).collect()), usual(like_today.iter().map(|e| e.after(hour)).collect())) else {
        return Expected::default();
    };
    // The running hour goes on at its own pace, the more of it is measured – until then as usual.
    let key = format!("{y:04}-{m:02}-{d:02}T{h:02}");
    let gone = minute as f64 / 60.0;
    let (wh, seconds, over) = match (plug.and_then(|p| p.get(&key)).filter(|q| q[0] > 0.0), estimate.get(&key)) {
        // The plug's counter knows the whole hour (longer than an hour when the clock was put back).
        (Some(q), _) => (q[0], q[1], q[1].max(gone * 3600.0)),
        (None, Some(e)) => (e[0], e[1], e[1]),
        _ => (0.0, 0.0, 0.0),
    };
    let known = if over > 0.0 { (seconds / 3600.0).min(gone) } else { 0.0 };
    let pace = if known > 0.0 { wh * 3600.0 / over } else { 0.0 };
    let rest = (1.0 - gone) * (known * pace + (1.0 - known) * this_hour) + later;

    let mut month = Some(so_far.month + rest).filter(|_| so_far.month > 0.0);
    for kind in [false, true] {
        let left = (d + 1..=energy::days_in_month(y, m)).filter(|d| weekend(energy::days_from_civil(y, m, *d)) == kind).count();
        if left > 0 {
            month = month.zip(usual(of_kind(kind).map(|e| e.wh.iter().sum()).collect())).map(|(month, day)| month + left as f64 * day);
        }
    }
    Expected { day: Some(so_far.today + rest), month }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A day of the estimate's log: these hours at so many watts.
    fn day(log: &mut Hours, date: &str, hours: std::ops::Range<u32>, watts: f64) {
        for h in hours {
            log.insert(format!("{date}T{h:02}"), [watts, 3600.0, watts / 2.0]);
        }
    }

    /// The same at the plug: 5 W while the PC is off.
    fn plug_day(log: &mut Hours, date: &str, hours: std::ops::Range<u32>, watts: f64) {
        for h in 0..24 {
            let on = hours.contains(&h);
            log.insert(format!("{date}T{h:02}"), if on { [watts, 3600.0, 0.0] } else { [5.0, 0.0, 0.0] });
        }
    }

    fn date(y: i32, m: u32, d: u32, back: i64) -> String {
        let (y, m, d) = energy::civil_from_days(energy::days_from_civil(y, m, d) - back);
        format!("{y:04}-{m:02}-{d:02}")
    }

    /// `count` days before this one: weekdays 18–22 h at 100 W, weekends 10–22 h at 200 W.
    fn habit(y: i32, m: u32, d: u32, count: i64) -> Hours {
        let mut log = Hours::new();
        for back in 1..=count {
            let (hours, watts) = if weekend(energy::days_from_civil(y, m, d) - back) { (10..22, 200.0) } else { (18..22, 100.0) };
            day(&mut log, &date(y, m, d, back), hours, watts);
        }
        log
    }

    fn ask(estimate: &Hours, plug: Option<&Hours>, now: LocalTime) -> Expected {
        let (y, m, d, ..) = now;
        expected(estimate, plug, &energy::totals_of(estimate, plug, &format!("{y:04}-{m:02}-{d:02}")), now)
    }

    fn near(a: Option<f64>, b: f64) {
        assert!(a.is_some_and(|a| (a - b).abs() < 1e-6), "{a:?}, not {b}");
    }

    #[test]
    fn a_weekday_and_a_weekend_go_on_as_usual() {
        // Wednesday 2026-11-18, half past seven in the evening; today at 300 W since 18:00.
        let mut log = habit(2026, 11, 18, 28);
        log.insert("2026-11-18T18".into(), [300.0, 3600.0, 0.0]);
        log.insert("2026-11-18T19".into(), [150.0, 1800.0, 0.0]);
        // 450 Wh, half an hour half at its own pace and half as usual, two hours as usual.
        let day = 450.0 + 0.5 * (0.5 * 300.0 + 0.5 * 100.0) + 200.0;
        let e = ask(&log, None, (2026, 11, 18, 19, 30));
        near(e.day, day);
        // So far this month: 12 weekdays (400 Wh) and 5 weekend days (2400 Wh); 8 and 4 are left.
        near(e.month, 12.0 * 400.0 + 5.0 * 2400.0 + day + 8.0 * 400.0 + 4.0 * 2400.0);
        // Saturday noon.
        let mut log = habit(2026, 11, 21, 28);
        log.insert("2026-11-21T10".into(), [50.0, 3600.0, 0.0]);
        log.insert("2026-11-21T11".into(), [50.0, 3600.0, 0.0]);
        near(ask(&log, None, (2026, 11, 21, 12, 0)).day, 100.0 + 2000.0);
    }

    #[test]
    fn one_extreme_day_changes_nothing() {
        let mut log = habit(2026, 11, 18, 28);
        day(&mut log, "2026-11-18", 18..19, 100.0);
        let now = (2026, 11, 18, 19, 0);
        let before = ask(&log, None, now);
        day(&mut log, "2026-11-10", 0..24, 900.0);
        near(ask(&log, None, now).day, before.day.unwrap());
        near(ask(&log, None, now).month, before.month.unwrap() + 24.0 * 900.0 - 400.0);
        assert_eq!(usual(vec![9.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(usual((1..=20).map(f64::from).chain([1e9]).collect()), Some((3..=19).sum::<i32>() as f64 / 17.0));
    }

    #[test]
    fn too_few_days_give_no_answer() {
        // Wednesday: the first logged day (Friday) does not count, Monday and Tuesday are too few.
        let now = (2026, 11, 18, 19, 0);
        let mut log = habit(2026, 11, 18, 5);
        day(&mut log, "2026-11-18", 18..19, 100.0);
        assert_eq!(ask(&log, None, now), Expected::default());
        // One more: three weekdays, but only two days of a weekend, and more of them to come.
        let mut log = habit(2026, 11, 18, 6);
        day(&mut log, "2026-11-18", 18..19, 100.0);
        let e = ask(&log, None, now);
        assert_eq!((e.day, e.month), (Some(400.0), None));
        // Nothing but weekdays left (Monday 30 November): the weekends are not needed.
        let mut log = habit(2026, 11, 30, 6);
        day(&mut log, "2026-11-30", 18..19, 100.0);
        assert!(ask(&log, None, (2026, 11, 30, 19, 0)).month.is_some());
        assert_eq!(ask(&Hours::new(), None, now), Expected::default());
        assert_eq!(ask(&Hours::new(), Some(&Hours::new()), now), Expected::default());
    }

    #[test]
    fn days_with_the_pc_off_count_for_the_month_only() {
        // Four weeks, on every other weekday off.
        let (now, mut log) = ((2026, 11, 18, 19, 0), habit(2026, 11, 18, 29));
        for back in 1..=28 {
            if back % 2 == 0 && !weekend(energy::days_from_civil(2026, 11, 18) - back) {
                let off = date(2026, 11, 18, back);
                log.retain(|k, _| !k.starts_with(&off));
            }
        }
        day(&mut log, "2026-11-18", 18..19, 100.0);
        let e = ask(&log, None, now);
        near(e.day, 400.0);
        // 10 of 20 weekdays were off; without two at each end the others still average 200 Wh.
        near(e.month, energy::totals_of(&log, None, "2026-11-18").month + 300.0 + 8.0 * 200.0 + 4.0 * 2400.0);
    }

    #[test]
    fn a_day_on_which_the_pc_ran_at_this_hour_says_more() {
        // Weekdays: mostly from 18 h on, on some from 8 h on – and today it is on at 9.
        let mut log = habit(2026, 11, 18, 28);
        for back in [1, 5, 8, 12] {
            day(&mut log, &date(2026, 11, 18, back), 8..22, 100.0);
        }
        day(&mut log, "2026-11-18", 8..9, 100.0);
        near(ask(&log, None, (2026, 11, 18, 9, 0)).day, 1400.0);
    }

    #[test]
    fn a_log_that_begins_again_is_a_new_one() {
        // A year ago, then nothing until last week.
        let mut log = habit(2025, 11, 18, 60);
        log.extend(habit(2026, 11, 18, 5));
        day(&mut log, "2026-11-18", 18..19, 100.0);
        let now = (2026, 11, 18, 19, 0);
        assert_eq!(ask(&log, None, now), Expected::default(), "the empty year is not a PC that was off");
        // Ten days away: off.
        let mut log = habit(2026, 11, 18, 40);
        log.retain(|k, _| !("2026-11-03".."2026-11-13").contains(&&k[..10]));
        day(&mut log, "2026-11-18", 18..19, 100.0);
        assert!(ask(&log, None, now).month.is_some());
    }

    #[test]
    fn the_plugs_days_and_the_estimated_ones_do_not_mix() {
        let now = (2026, 11, 18, 19, 0);
        let mut estimate = habit(2026, 11, 18, 40);
        day(&mut estimate, "2026-11-18", 18..19, 100.0);
        // The plug: since the 14th (in the afternoon), so Sunday, Monday and Tuesday are whole – too few of each kind.
        let mut plug = Hours::new();
        for h in 15..24 {
            plug.insert(format!("2026-11-14T{h}"), [400.0, 3600.0, 0.0]);
        }
        plug_day(&mut plug, "2026-11-15", 10..22, 400.0);
        for d in 16..=17 {
            plug_day(&mut plug, &format!("2026-11-{d}"), 18..22, 300.0);
        }
        plug.insert("2026-11-18T18".into(), [300.0, 3600.0, 0.0]);
        assert_eq!(ask(&estimate, Some(&plug), now), Expected::default());
        // Whole since the 13th: three weekdays, and only their hours count.
        plug_day(&mut plug, "2026-11-13", 18..22, 300.0);
        plug_day(&mut plug, "2026-11-14", 10..22, 400.0);
        let e = ask(&estimate, Some(&plug), now);
        near(e.day, 300.0 + 3.0 * 300.0 + 2.0 * 5.0);
        assert_eq!(e.month, None);
        // Not one that is estimated in between.
        plug.insert("2026-11-16T20".into(), [0.0, 0.0, 0.0]);
        assert_eq!(ask(&estimate, Some(&plug), now), Expected::default());
        // The same logs with the plug switched off in the settings.
        near(ask(&estimate, None, now).day, 400.0);
    }

    #[test]
    fn a_day_of_standby_counts_for_the_month_only() {
        // At the plug a day with the PC off is there, with its standby.
        let (mut estimate, mut plug) = (Hours::new(), Hours::new());
        for back in 1..=28 {
            let d = date(2026, 11, 18, back);
            if back % 2 == 0 {
                plug_day(&mut plug, &d, 0..0, 0.0);
            } else {
                day(&mut estimate, &d, 18..22, 100.0);
                plug_day(&mut plug, &d, 18..22, 200.0);
            }
        }
        day(&mut estimate, "2026-11-18", 18..19, 100.0);
        plug_day(&mut plug, "2026-11-18", 18..19, 200.0);
        plug.retain(|k, _| k.as_str() < "2026-11-18T19");
        let e = ask(&estimate, Some(&plug), (2026, 11, 18, 19, 0));
        near(e.day, 18.0 * 5.0 + 4.0 * 200.0 + 2.0 * 5.0);
        let (on, off) = (4.0 * 200.0 + 20.0 * 5.0, 24.0 * 5.0);
        let left = e.month.unwrap() - energy::totals_of(&estimate, Some(&plug), "2026-11-18").month - 610.0;
        assert!((left - 12.0 * (on + off) / 2.0).abs() < 1e-6, "{left}");
    }

    #[test]
    fn never_less_than_used_already_at_any_minute() {
        let mut log = habit(2026, 11, 18, 28);
        // Today far more than ever.
        day(&mut log, "2026-11-18", 0..24, 2000.0);
        for h in 0..24 {
            for minute in [0, 1, 30, 59] {
                let mut cut = log.clone();
                cut.retain(|k, _| k.as_str() <= format!("2026-11-18T{h:02}").as_str());
                cut.insert(format!("2026-11-18T{h:02}"), [2000.0 * minute as f64 / 60.0, 60.0 * minute as f64, 0.0]);
                let (e, t) = (ask(&cut, None, (2026, 11, 18, h, minute)), energy::totals_of(&cut, None, "2026-11-18"));
                assert!(e.day.unwrap() >= t.today && e.month.unwrap() >= t.month + e.day.unwrap() - t.today, "{h}:{minute}");
            }
        }
    }

    #[test]
    fn the_running_hour_trusts_its_own_pace_the_more_the_longer_it_is_measured() {
        let mut log = habit(2026, 11, 18, 28);
        let at = |log: &Hours, minute| ask(log, None, (2026, 11, 18, 21, minute)).day.unwrap() - energy::totals_of(log, None, "2026-11-18").today;
        // The PC was switched on a minute ago, 20 minutes into the hour, and draws 600 W: nearly as usual.
        log.insert("2026-11-18T21".into(), [10.0, 60.0, 0.0]);
        let short = at(&log, 21);
        assert!((65.0..75.0).contains(&short), "{short}");
        // Measured for 40 minutes: 20 minutes at two thirds of 600 and a third of 100 W.
        log.insert("2026-11-18T21".into(), [400.0, 2400.0, 0.0]);
        assert!((at(&log, 40) - 1300.0 / 9.0).abs() < 1e-6);
    }

    #[test]
    fn days_of_23_and_25_hours() {
        // Germany 2026: the clock goes forward on Sunday 29 March (no 02 h) and back on Sunday 25 October (02 h twice in one entry).
        for (now, sunday, twice) in [((2026, 4, 5, 12, 0), "2026-03-29", false), ((2026, 11, 1, 12, 0), "2026-10-25", true)] {
            let (y, m, d, ..) = now;
            let (mut estimate, mut plug) = (Hours::new(), Hours::new());
            for back in 1..=28 {
                let date = date(y, m, d, back);
                day(&mut estimate, &date, 0..24, 100.0);
                plug_day(&mut plug, &date, 0..24, 200.0);
                if date == sunday {
                    let two = format!("{date}T02");
                    if twice {
                        estimate.insert(two.clone(), [200.0, 7200.0, 0.0]);
                        plug.insert(two, [400.0, 7200.0, 0.0]);
                    } else {
                        estimate.remove(&two);
                        plug.remove(&two);
                    }
                }
            }
            day(&mut estimate, &date(y, m, d, 0), 0..12, 100.0);
            near(ask(&estimate, None, now).day, 2400.0);
            plug_day(&mut plug, &date(y, m, d, 0), 0..24, 200.0);
            plug.retain(|k, _| *k < format!("{}T12", date(y, m, d, 0)));
            assert_eq!(finished(&estimate, Some(&plug), energy::days_from_civil(y, m, d)).len(), 28, "a day of 23 hours is whole");
            near(ask(&estimate, Some(&plug), now).day, 4800.0);
        }
        // The second 02 h of the long day, half gone: 1.5 h at 100 W are no pace of 300 W.
        let mut log = Hours::new();
        for back in 1..=28 {
            day(&mut log, &date(2026, 10, 25, back), 0..24, 100.0);
        }
        day(&mut log, "2026-10-25", 0..2, 100.0);
        log.insert("2026-10-25T02".into(), [150.0, 5400.0, 0.0]);
        near(ask(&log, None, (2026, 10, 25, 2, 30)).day, 350.0 + 50.0 + 2100.0);
        near(ask(&log.clone(), Some(&log), (2026, 10, 25, 2, 30)).day, 350.0 + 50.0 + 2100.0);
    }

    #[test]
    fn ends_of_months_and_years() {
        // Every day alike: the month is its number of days, whatever day it is.
        for (y, m, days) in [(2026, 12, 31), (2027, 1, 31), (2027, 2, 28), (2028, 2, 29), (2027, 4, 30)] {
            for d in [1, 2, 15, days - 1, days] {
                let mut log = Hours::new();
                for back in 1..=60 {
                    day(&mut log, &date(y, m, d, back), 8..18, 100.0);
                }
                day(&mut log, &date(y, m, d, 0), 8..12, 100.0);
                let e = ask(&log, None, (y, m, d, 12, 0));
                near(e.day, 1000.0);
                near(e.month, 1000.0 * days as f64);
            }
        }
        // The first minutes of a month: nothing used yet, nothing to say (as before) – then at once.
        let mut log = habit(2027, 1, 1, 40);
        assert_eq!(ask(&log, None, (2027, 1, 1, 0, 0)).month, None);
        log.insert("2027-01-01T00".into(), [1.0, 60.0, 0.0]);
        assert!(ask(&log, None, (2027, 1, 1, 0, 1)).month.unwrap() > 20_000.0);
    }

    /// Measures it against logs that are there: HM_LOGS is a folder with copies of the two power logs. Prints only average errors, old way
    /// and new. `cargo test how_far_off -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn how_far_off_on_logs_that_are_there() {
        let folder = std::path::PathBuf::from(std::env::var("HM_LOGS").expect("HM_LOGS"));
        let read = |file: &str| -> Hours {
            let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(folder.join(file)).unwrap()).unwrap();
            serde_json::from_value(v["hours"].clone()).unwrap()
        };
        let (estimate, plug) = (read("power_per_hour_estimated.json"), read("power_per_hour_smart_plug.json"));
        let number = |k: &str| energy::days_from_civil(k[..4].parse().unwrap(), k[5..7].parse().unwrap(), k[8..10].parse().unwrap());
        let (first, last) = (number(estimate.keys().next().unwrap()), number(estimate.keys().next_back().unwrap()));
        for plug in [Some(&plug), None] {
            println!("{}", if plug.is_some() { "with the plug" } else { "estimated only" });
            for h in [10, 15, 20] {
                let (mut n, mut old, mut new) = (0, 0.0, 0.0);
                for today in first + 1..last {
                    let (y, m, d) = energy::civil_from_days(today);
                    let (now, name) = ((y, m, d, h, 0), format!("{y:04}-{m:02}-{d:02}"));
                    let key = format!("{name}T{h:02}");
                    // Only when somebody could have looked: the PC was on.
                    if estimate.get(&key).is_none_or(|e| e[1] < RAN) {
                        continue;
                    }
                    let cut = |hours: &Hours| hours.range(..key.clone()).map(|(k, v)| (k.clone(), *v)).collect::<Hours>();
                    let (e, p) = (cut(&estimate), plug.map(cut));
                    let Some(guess) = ask(&e, p.as_ref(), now).day else { continue };
                    let bars = energy::bars(&e, p.as_ref(), "month", now);
                    let done: Vec<f64> = bars[..29].iter().map(energy::Bar::total).filter(|t| *t > 0.0).collect();
                    let average = (done.iter().sum::<f64>() / done.len() as f64).max(bars[29].total());
                    let real = energy::totals_of(&estimate, plug, &name).today;
                    n += 1;
                    old += (average - real).abs();
                    new += (guess - real).abs();
                }
                println!("  {h}:00, {n} days: average error {:.0} Wh before, {:.0} Wh now", old / n as f64, new / n as f64);
            }
        }
    }
}
