//! The Sensors page: the readings Windows gives without a driver (graphics temperature and fan, drive temperatures,
//! battery, processor clock), and a plain list of what needs a driver and is therefore not read. HyperTask never
//! installs a kernel driver, so it never guesses those either. The readings come from a thread of their own every
//! few seconds, and only while the page is shown.

use std::time::Duration;

use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::future::{Either, select};
use futures::{FutureExt as _, StreamExt as _};

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::look::Look;
use crate::look::palette::Palette;
use crate::text;
use crate::win::sensors::{DeviceUser, Sensors};

const REFRESH: Duration = Duration::from_secs(3);
/// A read that has not answered by now is dropped from the page's mind: the thread may hang on a driver, and the page
/// keeps the last readings instead of waiting.
const READ_TIMEOUT: Duration = Duration::from_secs(8);

pub struct SensorsView {
    data: Option<Sensors>,
    cpu_mhz: Option<u32>,
    shown: bool,
    palette: Palette,
    /// Asks the loop to read now (the page was just opened).
    wake: UnboundedSender<()>,
}

impl SensorsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (wake, mut wake_rx) = unbounded::<()>();
        cx.spawn(async move |this, cx| {
            loop {
                let shown = match this.update(cx, |this, _| this.shown) {
                    Ok(s) => s,
                    Err(_) => break,
                };
                if shown {
                    let read = Box::pin(crate::blocking::run("hypertask-sensors", crate::win::sensors::read));
                    let answer = match select(read, cx.background_executor().timer(READ_TIMEOUT)).await {
                        Either::Left((answer, _)) => answer,
                        // no answer: keep waiting for this one read (a second would join a hung one), the old readings stay
                        Either::Right((_, read)) => read.await,
                    };
                    if let Some(sensors) = answer
                        && this
                            .update(cx, |this, cx| {
                                this.data = Some(sensors);
                                cx.notify();
                            })
                            .is_err()
                    {
                        break;
                    }
                }
                let pause = cx.background_executor().timer(REFRESH).fuse();
                let asked = wake_rx.next().fuse();
                futures::pin_mut!(pause, asked);
                futures::select! {
                    _ = pause => {}
                    asked = asked => {
                        if asked.is_none() {
                            break;
                        }
                    }
                }
            }
        })
        .detach();
        Self { data: None, cpu_mhz: None, shown: false, palette: Palette::dark(None), wake }
    }

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if shown {
            let _ = self.wake.unbounded_send(());
        }
        cx.notify();
    }

    pub fn set_look(&mut self, look: &Look, cx: &mut Context<Self>) {
        self.palette = look.palette;
        cx.notify();
    }

    /// The processor's current clock, from the collector's counters (the page reads no sensor for it).
    pub fn set_cpu_mhz(&mut self, mhz: Option<u32>, cx: &mut Context<Self>) {
        if self.cpu_mhz != mhz {
            self.cpu_mhz = mhz;
            cx.notify();
        }
    }
}

/// One line of a section: what it is, and its value, which is muted when it is not a reading.
fn line(p: &Palette, label: impl Into<SharedString>, value: Option<String>) -> Div {
    let (value, color) = match value {
        Some(v) => (v, p.text),
        None => (text::sensor_not_reported().to_string(), p.text_tertiary),
    };
    h_flex()
        .justify_between()
        .gap_4()
        .py_1()
        .child(div().text_color(p.text_secondary).truncate().child(label.into()))
        .child(div().text_color(color).flex_none().child(value))
}

fn section(p: &Palette, title: &'static str, rows: Vec<Div>) -> Div {
    v_flex()
        .w_full()
        .max_w(px(640.))
        .gap_1()
        .p_3()
        .rounded_lg()
        // a light wash, as the Performance panels: the glass or Mica shows through
        .bg(p.tile_bg)
        .child(div().pb_1().text_color(p.text).font_weight(FontWeight::SEMIBOLD).child(title))
        .children(rows)
}

fn celsius(c: f32) -> String {
    crate::format::decimal(format!("{c:.1} °C"))
}

/// One line of the Camera and microphone section: active app names with an accent dot and path tooltip, or "Not in use".
fn capture_line(p: &Palette, id: &'static str, label: &'static str, users: &[DeviceUser]) -> AnyElement {
    if users.is_empty() {
        return h_flex()
            .justify_between()
            .gap_4()
            .py_1()
            .child(div().text_color(p.text_secondary).truncate().child(label))
            .child(div().text_color(p.text_tertiary).flex_none().child(text::sensor_not_in_use()))
            .into_any_element();
    }
    let names = users.iter().map(|u| u.name.as_str()).collect::<Vec<_>>().join(", ");
    let tip = users.iter().map(|u| u.detail.as_str()).collect::<Vec<_>>().join("\n");
    h_flex()
        .id(id)
        .justify_between()
        .items_center()
        .gap_4()
        .py_1()
        .child(div().text_color(p.text_secondary).flex_none().child(label))
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(div().size(px(6.)).rounded_full().flex_none().bg(p.accent))
                .child(div().text_color(p.text).truncate().child(names)),
        )
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .into_any_element()
}

impl Render for SensorsView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let mut sections: Vec<Div> = Vec::new();
        let data = self.data.clone().unwrap_or_default();

        let mut gpu_rows = Vec::new();
        for g in &data.gpus {
            gpu_rows.push(div().py_1().text_color(p.text).truncate().child(g.name.clone()));
            gpu_rows.push(line(&p, text::sensor_temperature(), g.temp_c.map(celsius)));
            gpu_rows.push(line(&p, text::sensor_fan(), g.fan_rpm.map(|r| format!("{r} RPM"))));
        }
        if !gpu_rows.is_empty() {
            sections.push(section(&p, text::sensor_graphics(), gpu_rows));
        }

        if !data.disks.is_empty() {
            let rows = data.disks.iter().map(|(name, t)| line(&p, name.clone(), t.map(|t| format!("{t} °C")))).collect();
            sections.push(section(&p, text::sensor_drives(), rows));
        }

        sections.push(match &data.battery {
            None if self.data.is_some() => section(&p, text::sensor_battery(), vec![div().py_1().text_color(p.text_tertiary).child(text::sensor_no_battery())]),
            None => section(&p, text::sensor_battery(), vec![]),
            Some(b) => {
                let mut rows = vec![line(&p, text::sensor_charge(), b.percent.map(|c| format!("{c} %")))];
                rows.push(line(&p, text::sensor_power_source(), Some(if b.on_ac { text::sensor_on_ac() } else { text::sensor_on_battery() }.to_string())));
                rows.push(line(
                    &p,
                    text::sensor_rate(),
                    b.watts.map(|w| if w >= 0.0 { text::sensor_watts_in(&format!("{w:.1}")) } else { text::sensor_watts_out(&format!("{:.1}", -w)) }),
                ));
                rows.push(line(&p, text::sensor_voltage(), b.volts.map(|v| format!("{v:.2} V"))));
                rows.push(line(
                    &p,
                    text::sensor_capacity(),
                    b.full_mwh.zip(b.design_mwh).map(|(f, d)| text::sensor_capacity_of(&f.to_string(), &d.to_string())),
                ));
                rows.push(line(&p, text::sensor_wear(), b.wear_percent().map(|w| format!("{w} %"))));
                rows.push(line(&p, text::sensor_cycles(), b.cycles.map(|c| c.to_string())));
                section(&p, text::sensor_battery(), rows)
            }
        });

        sections.push(section(&p, text::sensor_processor(), vec![line(&p, text::sensor_clock(), self.cpu_mhz.map(crate::format::ghz))]));

        let capture_rows = if self.data.is_some() {
            vec![
                div().child(capture_line(&p, "sensor-camera", text::sensor_camera(), &data.camera)),
                div().child(capture_line(&p, "sensor-microphone", text::sensor_microphone(), &data.microphone)),
            ]
        } else {
            Vec::new()
        };
        sections.push(section(&p, text::sensor_camera_and_mic(), capture_rows));

        let needs = [text::sensor_cpu_temp(), text::sensor_fans(), text::sensor_voltages()]
            .into_iter()
            .map(|n| h_flex().justify_between().gap_4().py_1().child(div().text_color(p.text_secondary).child(n)).child(div().text_color(p.text_tertiary).child(text::sensor_needs_driver())))
            .collect();
        sections.push(section(&p, text::sensor_unread(), needs).child(div().pt_1().text_xs().text_color(p.text_tertiary).child(text::sensor_no_drivers())));

        div()
            .id("sensors")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .child(v_flex().gap_3().children(sections))
    }
}
