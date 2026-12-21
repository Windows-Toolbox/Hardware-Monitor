//! The limits of a Ryzen processor from its SMU's PM table (the bridge's `pm_table`): PPT (the power of the whole
//! socket, W), TDC (the current the voltage regulators may give for long, A) and EDC (the peak current, A), each
//! now and its limit. Whichever is closest to its limit holds the clock back – the CPU tab's box shows the three.
//!
//! Where the values stand depends on the table's version. The layouts are those of ryzen_monitor (`pm_tables.c`),
//! which zensmu and LibreHardwareMonitor confirm for the first values; checked on a 5800X3D (0x380905, 2026-12-20):
//! PPT 142 W, TDC 95 A, EDC 140 A – AMD's limits for a 105-W processor. Another version: no box, nothing guessed.

use serde::{Deserialize, Serialize};

/// Where the values of one table version stand (float index = byte offset / 4).
struct Layout {
    version: u32,
    /// The first core's time in C0 (busy, %) and how many cores the table has room for.
    c0: usize,
    cores: usize,
}

/// PPT limit/value at 0/1, TDC at 2/3, EDC at 8/9 – the same in every one of these.
const LAYOUTS: [Layout; 6] = [
    // Ryzen 3000 (Matisse)
    Layout { version: 0x240903, c0: 203, cores: 8 },
    Layout { version: 0x240803, c0: 259, cores: 16 },
    // Ryzen 5000 (Vermeer): one CCD (5600X, 5800X, 5800X3D), two (5900X, 5950X)
    Layout { version: 0x380904, c0: 225, cores: 8 },
    Layout { version: 0x380905, c0: 228, cores: 8 },
    Layout { version: 0x380804, c0: 281, cores: 16 },
    Layout { version: 0x380805, c0: 284, cores: 16 },
];

/// One limit: the value now and the limit (`None` when the BIOS leaves it at 0, as some do for PPT).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
pub struct Limit {
    pub value: f64,
    pub limit: Option<f64>,
}

impl Limit {
    /// The share of the limit used, in %.
    pub fn pct(&self) -> Option<f64> {
        self.limit.map(|l| self.value / l * 100.0)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
pub struct Limits {
    pub ppt: Limit,
    pub tdc: Limit,
    /// Worked out: the table's EDC value is the peak of a core at full load; like ryzen_monitor and zensmu it is
    /// weighted by how busy the cores are, and never below TDC.
    pub edc: Limit,
}

impl Limits {
    /// The one closest to its limit: "ppt", "tdc" or "edc" and its share in %.
    pub fn closest(&self) -> Option<(&'static str, f64)> {
        [("ppt", self.ppt), ("tdc", self.tdc), ("edc", self.edc)].into_iter().filter_map(|(k, l)| l.pct().map(|p| (k, p))).max_by(|a, b| a.1.total_cmp(&b.1))
    }
}

/// The start of a bridge error that may go away by itself (another program held the PCI mutex): asked again.
pub const BUSY: &str = "busy: ";

/// Whether this table version has a layout here – for another one the SMU is not asked again.
pub fn known(version: u32) -> bool {
    LAYOUTS.iter().any(|l| l.version == version)
}

/// A limit that makes sense: above 0 and not absurd (a misread table gives huge or tiny numbers).
fn limit(v: f32, most: f32) -> Option<f64> {
    (v.is_finite() && v >= 1.0 && v <= most).then_some(v as f64)
}

/// The limits from the bridge's answer – `None` for a table version without a layout here, or one that reads wrong.
pub fn parse(version: u32, values: &[f32]) -> Option<Limits> {
    let layout = LAYOUTS.iter().find(|l| l.version == version)?;
    let get = |i: usize| values.get(i).copied().filter(|v| v.is_finite() && *v >= 0.0);
    // Busy share of the cores: the ones switched off (a 6-core 5600X has 8 in the table) are 0.
    let busy: Vec<f32> = values.get(layout.c0..layout.c0 + layout.cores)?.iter().copied().filter(|v| v.is_finite() && *v > 0.0 && *v <= 100.0).collect();
    let (ppt, tdc, edc_raw) = (get(1)?, get(3)?, get(9)?);
    // A table that is still empty (the SMU refused to copy it) or not what the layout says.
    if ppt > 1000.0 || tdc > 1000.0 || edc_raw > 1000.0 || values.iter().take(10).all(|v| *v == 0.0) {
        return None;
    }
    let usage = if busy.is_empty() { 0.0 } else { busy.iter().sum::<f32>() / busy.len() as f32 / 100.0 };
    let edc = (edc_raw * usage).max(tdc);
    Some(Limits {
        ppt: Limit { value: ppt as f64, limit: limit(values[0], 1000.0) },
        tdc: Limit { value: tdc as f64, limit: limit(values[2], 1000.0) },
        edc: Limit { value: edc as f64, limit: limit(values[8], 1000.0) },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 5800X3D's table of 2026-12-20 (LHM's report, version 0x380905): the values that matter, the rest 0.
    fn x3d() -> Vec<f32> {
        let mut t = vec![0.0f32; 600];
        for (i, v) in [142.0, 60.37568, 95.0, 33.0177, 90.0, 58.3868, 1087.877, 3.401607, 140.0, 118.9051].iter().enumerate() {
            t[i] = *v;
        }
        for (i, v) in [73.38158, 81.50754, 61.98944, 80.20708, 44.13045, 41.35086, 55.44318, 49.89249].iter().enumerate() {
            t[228 + i] = *v;
        }
        t
    }

    #[test]
    fn the_limits_of_a_5800x3d() {
        let l = parse(0x380905, &x3d()).unwrap();
        assert_eq!(l.ppt, Limit { value: 60.37568f32 as f64, limit: Some(142.0) });
        assert_eq!(l.tdc.limit, Some(95.0));
        assert!((l.tdc.value - 33.0).abs() < 0.1);
        // 118.9 A at full load, the cores ~61 % busy: ~72 A.
        assert!((l.edc.value - 72.4).abs() < 0.5, "{}", l.edc.value);
        assert_eq!(l.edc.limit, Some(140.0));
        let (which, pct) = l.closest().unwrap();
        assert_eq!(which, "edc");
        assert!((pct - 51.7).abs() < 0.5, "{pct}");
    }

    #[test]
    fn idle_cores_never_put_edc_below_tdc() {
        let mut t = x3d();
        for v in &mut t[228..236] {
            *v = 1.0;
        }
        let l = parse(0x380905, &t).unwrap();
        assert_eq!(l.edc.value, l.tdc.value);
    }

    #[test]
    fn what_cannot_be_read_gives_no_box() {
        // A version without a layout here, an empty table (the SMU refused to copy), a short answer.
        assert_eq!(parse(0x400005, &x3d()), None);
        assert!(known(0x380905) && !known(0x400005));
        assert_eq!(parse(0x380905, &[0.0; 600]), None);
        assert_eq!(parse(0x380905, &x3d()[..100]), None);
        // A BIOS that leaves the PPT limit at 0: the value without a limit.
        let mut t = x3d();
        t[0] = 0.0;
        let l = parse(0x380905, &t).unwrap();
        assert_eq!((l.ppt.limit, l.ppt.pct()), (None, None));
        assert_eq!(l.closest().map(|c| c.0), Some("edc"));
    }
}
