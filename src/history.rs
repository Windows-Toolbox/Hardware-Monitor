//! Minimum, maximum and the last hour of every value – in the monitor's memory only, nothing goes to the disk.
//!
//! The monitor records what it reads each round (also while the window is closed, `monitor.rs`); the window shows a
//! value's minimum and maximum beside it and, on a click, its history (`chart.rs`). The minimum and maximum count
//! from the monitor's start until "Reset" in the window.
//!
//! One slot per 2 seconds, 60 minutes: 1800 numbers per value (7 KB). A value read more often keeps its last reading
//! of the slot; one read less often (the GPU through LHM, the drives, while the window is closed) leaves empty slots
//! between, which the chart bridges.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::sensors::Hardware;

/// Seconds per slot.
pub const STEP: u64 = 2;
/// One hour.
pub const SLOTS: usize = 1800;
/// Sensor types that never change (the RAM's timings) – not kept.
const CONSTANT: [&str; 1] = ["Timing"];

/// One value's history for the window: oldest slot first, `None` where nothing was read; `end` is the second the
/// newest slot ends at.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Series {
    pub id: String,
    pub step: u64,
    pub end: u64,
    pub values: Vec<Option<f32>>,
}

struct Track {
    min: f64,
    max: f64,
    last: f64,
    /// When its minimum and maximum began: the start (also for a value first read later – the drives open after a
    /// few seconds), or the last reset.
    since: u64,
    slots: Box<[f32]>,
    /// The slot number (`second / STEP`) written last.
    head: u64,
}

pub struct History {
    /// When the monitor started (seconds since 1970).
    pub started: u64,
    tracks: HashMap<String, Track>,
}

impl History {
    pub fn new(now: u64) -> History {
        History { started: now, tracks: HashMap::new() }
    }

    /// Records a value read at `now` (seconds since 1970). Not a number: ignored.
    pub fn record(&mut self, id: &str, value: f64, now: u64) {
        if !value.is_finite() {
            return;
        }
        let slot = now / STEP;
        let started = self.started;
        let track = self.tracks.entry(id.to_string()).or_insert_with(|| Track {
            min: value,
            max: value,
            last: value,
            since: started,
            slots: vec![f32::NAN; SLOTS].into_boxed_slice(),
            head: slot,
        });
        track.min = track.min.min(value);
        track.max = track.max.max(value);
        track.last = value;
        if slot < track.head {
            // The clock went back: the minimum and maximum count, the history waits until it is past again.
            return;
        }
        // Slots skipped since the last value are empty – at most the whole hour.
        let skipped = (slot - track.head).min(SLOTS as u64);
        for k in 1..skipped {
            track.slots[((track.head + k) % SLOTS as u64) as usize] = f32::NAN;
        }
        if skipped >= SLOTS as u64 {
            track.slots.fill(f32::NAN);
        }
        track.slots[(slot % SLOTS as u64) as usize] = value as f32;
        track.head = slot;
    }

    /// Records every value of a reading (but no constants).
    pub fn record_reading(&mut self, hardware: &[Hardware], now: u64) {
        for hw in hardware {
            for s in hw.sensors.iter().filter(|s| !CONSTANT.contains(&s.kind.as_str())) {
                self.record(&s.id, s.value, now);
            }
        }
    }

    /// The minimum and maximum start again from the last value – of these values, or of all (`ids` empty).
    pub fn reset(&mut self, ids: &[String], now: u64) {
        for (id, t) in self.tracks.iter_mut() {
            if ids.is_empty() || ids.contains(id) {
                t.min = t.last;
                t.max = t.last;
                t.since = now;
            }
        }
    }

    pub fn min_max(&self, id: &str) -> Option<(f64, f64)> {
        self.tracks.get(id).map(|t| (t.min, t.max))
    }

    /// Since when a value's minimum and maximum count.
    pub fn since(&self, id: &str) -> Option<u64> {
        self.tracks.get(id).map(|t| t.since)
    }

    /// A value's last hour, up to the slot of `now`.
    pub fn series(&self, id: &str, now: u64) -> Option<Series> {
        let t = self.tracks.get(id)?;
        let newest = now / STEP;
        let values = (0..SLOTS as u64)
            .map(|k| {
                // From the oldest (newest - SLOTS + 1) to the newest slot.
                let slot = (newest + k + 1).checked_sub(SLOTS as u64)?;
                if slot > t.head || t.head - slot >= SLOTS as u64 {
                    return None;
                }
                let v = t.slots[(slot % SLOTS as u64) as usize];
                (!v.is_nan()).then_some(v)
            })
            .collect();
        Some(Series { id: id.to_string(), step: STEP, end: (newest + 1) * STEP, values })
    }

    /// Writes the minimum, maximum and – after a reset – the time they count from into the sensors of a reading,
    /// for the window.
    pub fn attach(&self, hardware: &mut [Hardware]) {
        for hw in hardware {
            for s in &mut hw.sensors {
                if let Some(t) = self.tracks.get(&s.id) {
                    s.min = Some(t.min);
                    s.max = Some(t.max);
                    s.since = (t.since > self.started).then_some(t.since);
                }
            }
        }
    }

    /// How many values are kept.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.tracks.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Reading;
    use serde_json::json;

    const T0: u64 = 1_800_000_000;

    #[test]
    fn min_max_and_reset() {
        let mut h = History::new(T0);
        h.record("a", 50.0, T0);
        h.record("a", 70.0, T0 + 2);
        h.record("a", 40.0, T0 + 4);
        h.record("a", f64::NAN, T0 + 6);
        assert_eq!(h.min_max("a"), Some((40.0, 70.0)));
        assert_eq!(h.since("a"), Some(T0));
        h.record("b", 1.0, T0 + 4);
        // A reset of "a" only: from its last value on. "b", first read later, counts since the start.
        h.reset(&["a".to_string()], T0 + 10);
        assert_eq!((h.min_max("a"), h.since("a")), (Some((40.0, 40.0)), Some(T0 + 10)));
        assert_eq!(h.since("b"), Some(T0));
        h.record("a", 45.0, T0 + 12);
        assert_eq!(h.min_max("a"), Some((40.0, 45.0)));
        // All.
        h.reset(&[], T0 + 20);
        assert_eq!((h.min_max("a"), h.min_max("b")), (Some((45.0, 45.0)), Some((1.0, 1.0))));
        assert_eq!(h.min_max("c"), None);
    }

    #[test]
    fn the_last_hour() {
        let mut h = History::new(T0);
        h.record("a", 1.0, T0);
        h.record("a", 2.0, T0 + 1); // the same slot: the last reading counts
        h.record("a", 3.0, T0 + 10);
        let s = h.series("a", T0 + 10).unwrap();
        assert_eq!((s.values.len(), s.step, s.end), (SLOTS, STEP, T0 + 12));
        let n = s.values.len();
        assert_eq!(&s.values[n - 6..], &[Some(2.0), None, None, None, None, Some(3.0)]);
        assert!(s.values[..n - 6].iter().all(Option::is_none));
        // Ten minutes on without a value: the old ones moved left, the newest slots are empty.
        let s = h.series("a", T0 + 610).unwrap();
        assert_eq!(s.values[n - 1 - 300], Some(3.0));
        assert!(s.values[n - 300..].iter().all(Option::is_none));
        // After more than an hour nothing is left of them.
        h.record("a", 9.0, T0 + 4000);
        let s = h.series("a", T0 + 4000).unwrap();
        assert_eq!(s.values.iter().flatten().collect::<Vec<_>>(), vec![&9.0]);
        assert_eq!(h.min_max("a"), Some((1.0, 9.0)), "the minimum and maximum stay since the start");
        // An hour later without values: an empty history, not the old slots seen again.
        assert!(h.series("a", T0 + 4000 + 3600).unwrap().values.iter().all(Option::is_none));
    }

    #[test]
    fn the_clock_going_back() {
        let mut h = History::new(T0);
        h.record("a", 1.0, T0 + 100);
        h.record("a", 5.0, T0);
        assert_eq!(h.min_max("a"), Some((1.0, 5.0)));
        assert_eq!(h.series("a", T0 + 100).unwrap().values.iter().flatten().collect::<Vec<_>>(), vec![&1.0]);
    }

    #[test]
    fn a_reading_and_the_window() {
        let mut h = History::new(T0);
        let r = Reading::parse(&json!({"hardware": [
            {"id": "/ram", "type": "Memory", "name": "Total Memory", "parent": null, "sensors": [
                {"id": "/ram/load/0", "type": "Load", "name": "Memory", "value": 36.0},
                {"id": "/ram/timing/1", "type": "Timing", "name": "tCL", "value": 13.75}]}]}));
        h.record_reading(&r.hardware, T0);
        assert_eq!(h.len(), 1, "no timings");
        let mut hw = r.hardware.clone();
        h.attach(&mut hw);
        let s = &hw[0].sensors[0];
        assert_eq!((s.min, s.max, s.since), (Some(36.0), Some(36.0), None));
        h.reset(&[], T0 + 30);
        h.attach(&mut hw);
        assert_eq!(hw[0].sensors[0].since, Some(T0 + 30));
        assert_eq!(hw[0].sensors[1].min, None);
    }
}
