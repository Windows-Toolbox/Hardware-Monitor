//! The tab "Displays" of the detail window: one box per connected display – its name, the most important facts in one
//! line, whether it runs at its highest refresh rate, and everything else Windows and the display itself tell about it
//! (`displays.rs`; the same fields as in the hardware data). A click on a value copies it.
//!
//! The window reads it itself, the monitor and the bridge have no part in it: on a thread of its own when the tab is
//! shown and every `EVERY` after that, so that a display plugged in or a changed setting shows up; drawing never waits
//! for it, and nothing is read while another tab is shown. In privacy mode the serial number is hidden, also when
//! copying.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, Sense};
use kit::t;
use kit::ui;

use crate::content::Level;
use crate::device_names::DeviceNames;
use crate::displays::{self, Display, Rate};
use crate::hardware_data::{self, Device, HIDDEN};
use crate::panels;
use crate::window::ViewOut;

const EVERY: Duration = Duration::from_secs(5);

type Answer = Result<Vec<Display>, String>;

#[derive(Default)]
pub struct DisplayView {
    /// What was read last.
    known: Option<Answer>,
    reading: Option<Receiver<Answer>>,
    /// When the last reading was started.
    asked: Option<Instant>,
}

impl DisplayView {
    pub fn show(&mut self, ui: &mut egui::Ui, private: bool, names: &DeviceNames, out: &mut ViewOut) {
        self.read(ui.ctx(), displays::read);
        out.footer = Some(t!("displays.hint", seconds = EVERY.as_secs()));
        egui::ScrollArea::vertical().id_salt("displays").auto_shrink(false).show(ui, |ui| {
            let text = match &self.known {
                Some(Ok(list)) if !list.is_empty() => return boxes(ui, list, private, names, out),
                Some(Ok(_)) => t!("displays.none"),
                Some(Err(_)) => t!("displays.unreadable"),
                None => t!("displays.reading"),
            };
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(text).color(ui::muted(ui))).wrap());
        });
    }

    /// Takes what a reading brought and starts the next one when it is time – never two at once, and none while the
    /// window is minimized.
    fn read(&mut self, ctx: &egui::Context, how: fn() -> Answer) {
        if let Some(rx) = &self.reading {
            let answer = match rx.try_recv() {
                Ok(answer) => answer,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("the reading broke off".into()),
            };
            // An error goes to the log once, not every few seconds.
            if let Err(e) = &answer
                && !matches!(&self.known, Some(Err(before)) if before == e)
            {
                kit::app::log(&format!("displays: {e}"));
            }
            self.known = Some(answer);
            self.reading = None;
        }
        if ctx.input(|i| i.viewport().minimized == Some(true)) {
            return;
        }
        let since = self.asked.map(|t| t.elapsed());
        if let Some(wait) = since.and_then(|s| EVERY.checked_sub(s)).filter(|w| !w.is_zero()) {
            return ctx.request_repaint_after(wait);
        }
        self.asked = Some(Instant::now());
        let (tx, rx) = channel();
        self.reading = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(how());
            ctx.request_repaint();
        });
    }
}

fn boxes(ui: &mut egui::Ui, list: &[Display], private: bool, names: &DeviceNames, out: &mut ViewOut) {
    let several = list.iter().filter(|d| d.picture.is_some()).count() > 1;
    // Under the names given to them in the tab "Hardware data".
    let devices = hardware_data::with_names(vec![("displays".into(), hardware_data::displays(list))], names).remove(0).1;
    for (i, (display, device)) in list.iter().zip(devices).enumerate() {
        ui.add_space(6.0);
        // By the display, not by its place in the list: the focus stays where it is when another one comes or goes.
        // (Two that say the same about themselves differ by their number.)
        let twins = list[..i].iter().filter(|d| d.id() == display.id()).count();
        ui.push_id((display.id(), twins), |ui| panels::frame(ui).show(ui, |ui| one(ui, display, &device, several, private, out)));
    }
    ui.add_space(6.0);
}

/// One display's box.
fn one(ui: &mut egui::Ui, display: &Display, device: &Device, several: bool, private: bool, out: &mut ViewOut) {
    ui.set_width(ui.available_width());
    let title = device.shown_name();
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        let b = ui.button(format!("⧉  {}", t!("hw.copy")));
        ui.ctx().accesskit_node_builder(b.id, |node| node.set_description(title.as_str()));
        if b.hovered() {
            out.footer = Some(t!("displays.copy.help"));
        }
        if b.clicked() {
            out.copy = Some((hardware_data::as_text("displays", std::slice::from_ref(device), private) + "\n", t!("displays.copied", name = title)));
        }
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            copyable(ui, RichText::new(&title).size(18.0).strong(), &title, &title, t!("window.click_name", name = title), out);
        });
    });
    let p = display.picture.as_ref();
    let hz = |p: &displays::Picture| format!("{:.0}", p.hz);
    let facts = [
        display.inches(),
        display.resolution(),
        p.filter(|p| p.hz > 0.0).map(|p| format!("{} Hz", hz(p))),
        display.connector(),
        p.filter(|p| several && p.main()).map(|_| t!("displays.main")),
        p.is_none().then(|| t!("hw.value.display_off_short")),
    ];
    let facts: Vec<String> = facts.into_iter().flatten().collect();
    ui.add(egui::Label::new(facts.join(" · ")).wrap());
    let verdict = p.filter(|p| p.hz > 0.0).and_then(|p| p.rate().map(|r| (p, r)));
    if let Some((p, rate)) = verdict {
        ui.add_space(4.0);
        let (text, level) = match rate {
            Rate::Highest => (t!("displays.rate.highest", now = hz(p)), Level::Good),
            Rate::Lower(best) => (t!("displays.rate.lower", now = hz(p), best = best), Level::Warn),
        };
        ui.add(egui::Label::new(RichText::new(text).strong().color(panels::color(ui, level))).wrap());
        if level == Level::Warn {
            panels::small(ui, &t!("displays.rate.lower.hint"));
        }
    }
    ui.add_space(6.0);
    // The names get what they need, but never more than their share of a narrow window.
    let column = (ui.available_width() * 0.4).min(150.0);
    for (field, value) in &device.fields {
        let (name, value) = match (field.as_str(), p) {
            // What Windows offers stands in the line of its own already.
            ("refresh_rate", Some(p)) if verdict.is_some() => (hardware_data::field_name(field), displays::exact_hz(p.hz)),
            _ => (hardware_data::field_name(field), hardware_data::shown(field, value, private).to_string()),
        };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.allocate_ui_with_layout(egui::vec2(column, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(column);
                panels::small(ui, &name);
            });
            ui.vertical(|ui| {
                let explained = hardware_data::explanation(field).unwrap_or_else(|| format!("{name}: {value}"));
                if value == HIDDEN {
                    let hidden = ui.add(egui::Label::new(RichText::new(&value).color(ui::muted(ui))).selectable(false));
                    if hidden.hovered() {
                        out.footer = Some(explained);
                    }
                } else {
                    copyable(ui, RichText::new(&value), &value, &format!("{name}: {value}"), explained, out);
                }
            });
        });
    }
}

/// A text that copies `value` when it is clicked, by mouse, keyboard or screen reader (which hears `says`).
fn copyable(ui: &mut egui::Ui, text: RichText, value: &str, says: &str, footer: String, out: &mut ViewOut) {
    let r = ui.add(egui::Label::new(text).wrap().selectable(false).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), says));
    ui.ctx().accesskit_node_builder(r.id, |node| node.set_description(footer.as_str()));
    if r.hovered() {
        out.footer = Some(footer);
    }
    if r.clicked() {
        out.copy = Some((value.to_string(), t!("window.copied", text = value)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::testing::Screen;
    use egui::accesskit::Action;
    use egui::{Event, Key, Role};

    fn draw(screen: &mut Screen, width: f32, list: &[Display], private: bool, events: Vec<Event>) -> ViewOut {
        let mut out = ViewOut::default();
        screen.draw(events, |ui| {
            ui.set_max_width(width);
            boxes(ui, list, private, &DeviceNames::new(), &mut out);
        });
        out
    }

    fn key(key: Key) -> Vec<Event> {
        [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() }).into()
    }

    fn texts(screen: &Screen) -> Vec<String> {
        [Role::Label, Role::Button].into_iter().flat_map(|r| screen.all(r)).map(|(name, _)| name).collect()
    }

    #[test]
    fn the_boxes() {
        kit::texts!();
        let list = displays::testing::examples();
        // (Only English: the language is one for all tests, which run at the same time.)
        kit::i18n::set_language("en");
        let mut screen = Screen::new();
        draw(&mut screen, 560.0, &list, false, vec![]);
        let all = texts(&screen);
        for text in ["27″ · 2560 × 1440 · 120 Hz · HDMI · main display", "Runs at 60 Hz, 144 Hz is possible", "15.5″ · built in · switched off in Windows", "Refresh rate: 59.95 Hz", "Serial number: SERIAL42"] {
            assert!(all.iter().any(|t| t == text), "{text} not in {all:#?}");
        }
    }

    /// Each value can be copied by keyboard and screen reader; privacy mode hides the serial number, also in the copy.
    #[test]
    fn copying() {
        kit::texts!();
        kit::i18n::set_language("en");
        let list = displays::testing::examples();
        let mut screen = Screen::new();
        draw(&mut screen, 560.0, &list, false, vec![]);
        let ask = |screen: &mut Screen, name: &str, action| {
            let events = screen.ask(name, action);
            let first = draw(screen, 560.0, &list, false, events).copy;
            first.or(draw(screen, 560.0, &list, false, vec![]).copy)
        };
        assert_eq!(ask(&mut screen, "Serial number: SERIAL42", Action::Click), Some(("SERIAL42".into(), "Copied “SERIAL42”".into())));
        assert_eq!(ask(&mut screen, "Samsung TEST27", Action::Click).unwrap().0, "Samsung TEST27");
        assert_eq!(ask(&mut screen, "Refresh rate: 59.95 Hz", Action::Focus), None);
        assert_eq!(draw(&mut screen, 560.0, &list, false, key(Key::Enter)).copy.unwrap().0, "59.95 Hz");

        // The first box's "Copy", reached with the keyboard.
        for private in [false, true] {
            let mut screen = Screen::new();
            draw(&mut screen, 560.0, &list, private, vec![]);
            assert_eq!(texts(&screen).iter().any(|t| t.contains("SERIAL42")), !private);
            draw(&mut screen, 560.0, &list, private, key(Key::Tab));
            draw(&mut screen, 560.0, &list, private, vec![]);
            let (text, message) = draw(&mut screen, 560.0, &list, private, key(Key::Enter)).copy.unwrap();
            assert_eq!(message, "Copied the data of Samsung TEST27");
            assert_eq!((text.contains("SERIAL42"), text.contains(HIDDEN)), (!private, private), "{text}");
        }
    }

    /// In a window as narrow as it can get everything wraps, and nothing sticks out.
    #[test]
    fn a_narrow_window() {
        kit::texts!();
        kit::i18n::set_language("en");
        let list = displays::testing::examples();
        let mut screen = Screen::new();
        for width in [560.0, 300.0] {
            draw(&mut screen, width, &list, false, vec![]);
            let places: Vec<_> = [Role::Label, Role::Button].into_iter().flat_map(|r| screen.places(r)).collect();
            assert!(places.len() > 40);
            for (name, place) in places {
                assert!(place.min.x >= 0.0 && place.max.x <= width, "{name} at {place:?} of {width}");
            }
        }
    }

    /// Reading has a thread of its own: the first frame is there at once, a slow answer holds nothing up, and the next
    /// one is asked for only when it is time. (No real displays: this must pass on a machine without any.)
    #[test]
    fn it_reads_beside_the_drawing() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static READ: AtomicU32 = AtomicU32::new(0);
        fn slow() -> Answer {
            std::thread::sleep(Duration::from_millis(150));
            READ.fetch_add(1, Ordering::SeqCst);
            Ok(displays::testing::examples())
        }
        let (ctx, mut view) = (egui::Context::default(), DisplayView::default());
        let started = Instant::now();
        view.read(&ctx, slow);
        view.read(&ctx, slow);
        assert!(started.elapsed() < Duration::from_millis(100) && view.known.is_none());
        while view.known.is_none() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
            view.read(&ctx, slow);
        }
        assert_eq!(view.known.as_ref().unwrap().as_ref().unwrap().len(), 3);
        assert!(view.reading.is_none(), "not again at once");
        assert_eq!(READ.load(Ordering::SeqCst), 1);
        view.asked = Instant::now().checked_sub(EVERY);
        view.read(&ctx, slow);
        assert!(view.reading.is_some(), "again when it is time");
        // One that breaks off is an error, not a wait without end.
        let (tx, rx) = channel::<Answer>();
        drop(tx);
        view.reading = Some(rx);
        view.read(&ctx, slow);
        assert!(matches!(view.known, Some(Err(_))));
    }
}
