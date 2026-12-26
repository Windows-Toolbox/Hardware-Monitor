//! The boxes above the values of some tabs (`"box"` in `detail_window.json`): in the GPU tab why the clock is held
//! back, how much of its power limit the card uses and its PCIe link (from the Nvidia driver, `nvml.rs`); in the RAM
//! tab the speed of the memory against what its modules are made for – does XMP work? (WMI, `hardware_data.rs`); in
//! the motherboard tab what the colours of the voltages mean; in the CPU tab a Ryzen's PPT, TDC and EDC against their
//! limits (from its SMU, `ryzen.rs`).

use eframe::egui::{self, Color32, RichText, Sense};
use kit::t;
use kit::ui;

use crate::content::Level;
use crate::drive_view::grouped;
use crate::energy::num;
use crate::hardware_data::Speed;
use crate::nvml::{Facts, Limit, pcie_gen};
use crate::ryzen::{self, Limits};
use crate::window::ViewOut;

/// From this share of its power limit on, the card's bar is yellow: it draws about all it may.
const NEAR_LIMIT: f64 = 95.0;

/// From this load (%) on, a card runs its link as fast as it can – a slower one is then no longer "idle".
const BUSY: f64 = 60.0;

pub fn color(ui: &egui::Ui, level: Level) -> Color32 {
    match level {
        Level::Good => ui::good(ui),
        Level::Warn => ui::warn(ui),
        Level::Bad => ui::bad(ui),
    }
}

pub fn frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(10, 8))
}

/// A line of parts, some of them bold and coloured, that wraps as a whole.
fn line(ui: &mut egui::Ui, parts: &[(String, Option<Color32>)]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (text, strong) in parts {
            match strong {
                Some(c) => ui.label(RichText::new(text).strong().color(*c)),
                None => ui.label(text),
            };
        }
    });
}

pub fn small(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(ui::muted(ui))).wrap());
}

/// The PCIe link as the GPU tab shows it: the value ("4.0 x8", "1.1 x8 (idle)"), the line below it, a colour when
/// something is wrong. `None` without a link.
pub fn pcie(f: &Facts) -> Option<(String, String, Option<Level>)> {
    let ((g, w), (max_g, max_w)) = (f.link?, f.link_max?);
    let card = f.card_gen.unwrap_or(max_g).max(max_g);
    // `max_w` is what card and slot have together; the card's own lanes (from Windows) tell a narrow slot.
    let own_w = f.card_width.unwrap_or(max_w).max(max_w);
    let busy = f.load.is_some_and(|l| l >= BUSY);
    let mut value = format!("{} x{w}", pcie_gen(g));
    let full = format!("{} x{max_w}", pcie_gen(max_g));
    // Slower than it can while working: a riser cable or a bad contact makes a link train down.
    if g < max_g && busy {
        return Some((value, t!("gpu.pcie.slow_busy", link = full), Some(Level::Warn)));
    }
    // A card shifts down when it has little to do – normal, the line below says so.
    if g < max_g {
        value += &format!(" {}", t!("gpu.pcie.idle"));
    }
    Some(if w < own_w {
        (value, t!("gpu.pcie.narrow", link = format!("{} x{own_w}", pcie_gen(card)), width = w), Some(Level::Warn))
    } else if card > max_g {
        (value, t!("gpu.pcie.slot", card = pcie_gen(card), slot = pcie_gen(max_g)), Some(Level::Warn))
    } else {
        (value, t!("gpu.pcie.full", link = full), None)
    })
}

/// The power drawn against the limit: "163 / 165 W · 99 %" and the percentage.
pub fn power(f: &Facts) -> Option<(String, f64)> {
    let (w, limit) = (f.power?, f.limit.filter(|l| *l > 0.0)?);
    let pct = w / limit * 100.0;
    Some((format!("{} / {} W · {} %", num(w, 0), num(limit, 0), num(pct, 0)), pct))
}

/// The GPU tab's box.
pub fn gpu(ui: &mut egui::Ui, f: &Facts, out: &mut ViewOut) {
    let reason = f.reasons.map(Limit::of);
    let power = power(f);
    let link = pcie(f);
    if reason.is_none() && power.is_none() && link.is_none() {
        return;
    }
    ui.add_space(6.0);
    let shown = frame(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if let Some(r) = reason {
            line(ui, &[(format!("{} ", t!("gpu.limited_by")), None), (t!(&format!("gpu.limit.{}", r.id())), Some(color(ui, r.level())))]);
            small(ui, &t!(&format!("gpu.limit.{}.hint", r.id())));
            ui.add_space(6.0);
        }
        ui.columns(2, |cols| {
            if let Some((text, pct)) = &power {
                let ui = &mut cols[0];
                egui::Sides::new().show(ui, |ui| ui.label(t!("gpu.power_limit")), |ui| ui.label(RichText::new(text).strong()));
                bar(ui, *pct);
            }
            if let Some((value, below, level)) = &link {
                let ui = &mut cols[1];
                let strong = RichText::new(value).strong();
                let strong = match level {
                    Some(l) => strong.color(color(ui, *l)),
                    None => strong,
                };
                egui::Sides::new().show(ui, |ui| ui.label(t!("gpu.pcie")), |ui| ui.label(strong));
                small(ui, below);
            }
        });
    });
    if shown.response.contains_pointer() {
        out.footer = Some(t!("gpu.box.help"));
    }
    ui.add_space(2.0);
}

/// A bar of `pct` % (of 100), yellow from `NEAR_LIMIT` on.
fn bar(ui: &mut egui::Ui, pct: f64) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), Sense::hover());
    ui.painter().rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    let filled = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() * (pct.clamp(0.0, 100.0) / 100.0) as f32, rect.height()));
    ui.painter().rect_filled(filled, 3.0, if pct >= NEAR_LIMIT { ui::warn(ui) } else { ui::accent(ui) });
}

/// One limit as the CPU tab shows it: "60 / 142 W · 43 %", or only the value when the BIOS gives no limit.
pub fn limit_text(l: &ryzen::Limit, unit: &str) -> String {
    match (l.limit, l.pct()) {
        (Some(limit), Some(pct)) => format!("{} / {} {unit} · {} %", num(l.value, 0), num(limit, 0), num(pct, 0)),
        _ => format!("{} {unit}", num(l.value, 0)),
    }
}

/// The CPU tab's box: PPT, TDC and EDC against their limits – the one closest to its limit holds the clock back.
pub fn ryzen(ui: &mut egui::Ui, l: &Limits, out: &mut ViewOut) {
    ui.add_space(6.0);
    let shown = frame(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if let Some((which, pct)) = l.closest() {
            let name = t!(&format!("ryzen.{which}"));
            let level = if pct >= NEAR_LIMIT { Level::Warn } else { Level::Good };
            line(ui, &[(format!("{} ", t!("ryzen.closest")), None), (format!("{name} · {} %", num(pct, 0)), Some(color(ui, level)))]);
            small(ui, &if pct >= NEAR_LIMIT { t!("ryzen.at_limit", name = name) } else { t!("ryzen.below") });
            ui.add_space(6.0);
        }
        for (key, limit, unit) in [("ppt", &l.ppt, "W"), ("tdc", &l.tdc, "A"), ("edc", &l.edc, "A")] {
            // Narrow: the name is cut short, the value stays whole.
            egui::Sides::new().shrink_left().truncate().show(ui, |ui| ui.label(t!(&format!("ryzen.{key}.long"))), |ui| ui.label(RichText::new(limit_text(limit, unit)).strong()));
            if let Some(pct) = limit.pct() {
                bar(ui, pct);
            }
            ui.add_space(2.0);
        }
    });
    if shown.response.contains_pointer() {
        out.footer = Some(t!("ryzen.help"));
    }
    ui.add_space(2.0);
}

/// The RAM tab's box: `speed` from the hardware data, `reading` while they are still being read.
pub fn ram(ui: &mut egui::Ui, speed: Option<&Speed>, reading: bool, out: &mut ViewOut) {
    ui.add_space(6.0);
    let shown = frame(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let Some(s) = speed else {
            small(ui, &t!(if reading { "ram.reading" } else { "ram.unknown" }));
            return;
        };
        let level = color(ui, s.level());
        let mut parts = vec![(format!("{} ", t!("ram.running")), None), (format!("{} MT/s", grouped(s.now as f64)), Some(level))];
        if let Some(rated) = s.rated {
            let verdict = match (s.xmp, s.ok()) {
                (true, true) => "ram.xmp_on",
                (true, false) => "ram.xmp_off",
                (false, true) => "ram.as_rated",
                (false, false) => "ram.below",
            };
            parts.push((format!(" {} ", t!("ram.rated", rated = grouped(rated as f64))), None));
            parts.push((t!(verdict), Some(level)));
        }
        line(ui, &parts);
        let hint = match (s.xmp, s.ok()) {
            (true, true) => t!("ram.hint.xmp_on"),
            (true, false) => t!("ram.hint.xmp_off", rated = grouped(s.rated.unwrap_or(0) as f64)),
            _ => t!("ram.hint.plain"),
        };
        small(ui, &hint);
    });
    if shown.response.contains_pointer() {
        out.footer = Some(t!("ram.help"));
    }
    ui.add_space(2.0);
}

/// The motherboard tab's line about the colours of the voltages.
pub fn voltages(ui: &mut egui::Ui, out: &mut ViewOut) {
    ui.add_space(6.0);
    let muted = ui::muted(ui);
    let response = ui
        .horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let plain = |ui: &mut egui::Ui, text: String| ui.label(RichText::new(text).size(12.0).color(muted));
            let strong = |ui: &mut egui::Ui, text: String, c: Color32| ui.label(RichText::new(text).size(12.0).strong().color(c));
            plain(ui, format!("{} ", t!("volt.legend")));
            strong(ui, t!("volt.green"), ui::good(ui));
            plain(ui, format!(" {} ", t!("volt.green_means")));
            strong(ui, t!("volt.yellow"), ui::warn(ui));
            plain(ui, format!(" {}", t!("volt.yellow_means")));
        })
        .response;
    if response.contains_pointer() {
        out.footer = Some(t!("volt.help"));
    }
    ui.add_space(2.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_and_the_limit_in_words() {
        kit::texts!();
        kit::i18n::set_language("en");
        let r = ryzen::Limit { value: 60.4, limit: Some(142.0) };
        assert_eq!(limit_text(&r, "W"), "60 / 142 W · 43 %");
        assert_eq!(limit_text(&ryzen::Limit { value: 60.4, limit: None }, "W"), "60 W");
        let f = Facts { link: Some((4, 8)), link_max: Some((4, 8)), card_gen: Some(4), power: Some(163.4), limit: Some(165.0), ..Default::default() };
        assert_eq!(pcie(&f), Some(("4.0 x8".into(), "The card can do 4.0 x8 – full link. When idle it shifts down, that is normal.".into(), None)));
        assert_eq!(power(&f), Some(("163 / 165 W · 99 %".into(), 163.4 / 165.0 * 100.0)));
        // Idle: shifted down, nothing wrong.
        let idle = Facts { link: Some((1, 8)), ..f.clone() };
        assert_eq!(pcie(&idle).map(|p| (p.0, p.2)), Some(("1.1 x8 (idle)".into(), None)));
        // Fewer lanes than the card has: worth a look.
        let narrow = Facts { link: Some((4, 4)), ..f.clone() };
        assert_eq!(pcie(&narrow).map(|p| p.2), Some(Some(Level::Warn)));
        // An x16 card in an x4 slot: the driver's maximum is the slot's, the card's own lanes come from Windows.
        let x16_in_x4 = Facts { link: Some((4, 4)), link_max: Some((4, 4)), card_width: Some(16), ..f.clone() };
        assert_eq!(
            pcie(&x16_in_x4),
            Some(("4.0 x4".into(), "The card can do 4.0 x16 but runs at x4 only – is it in the right slot (mostly the top long one)?".into(), Some(Level::Warn)))
        );
        // Shifted down while it works hard: not idle.
        let busy = Facts { link: Some((3, 8)), load: Some(99.0), ..f.clone() };
        assert_eq!(pcie(&busy).map(|p| (p.0, p.2)), Some(("3.0 x8".into(), Some(Level::Warn))));
        let resting = Facts { load: Some(3.0), ..idle.clone() };
        assert_eq!(pcie(&resting).map(|p| (p.0, p.2)), Some(("1.1 x8 (idle)".into(), None)));
        // A PCIe 4.0 card in a 3.0 slot.
        let slot = Facts { link: Some((3, 8)), link_max: Some((3, 8)), ..f.clone() };
        assert_eq!(pcie(&slot).map(|p| (p.1, p.2)), Some(("The card can do 4.0, the slot only 3.0.".into(), Some(Level::Warn))));
        assert_eq!(pcie(&Facts::default()), None);
    }
}
