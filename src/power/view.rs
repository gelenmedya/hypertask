//! The Power panel of the Performance page: the stacked chart of the machine's watts (the processor, the graphics,
//! the memory, the drives and the rest, the total as its outline), the figures now, over the last hour and over the
//! last day (energy, mean ± σ, least and most, and how much of the span was recorded), and, opened, every component
//! with its watts, its share and whether its figure is measured or estimated.

use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::log::{self as plog, Minute, PowerLog, Stats};
use super::{Breakdown, Group, Source};
use crate::app::{Device, TaskManager};
use crate::chart::flow::Drawing;
use crate::chart::stacked::{StackCache, Stacked, decimated, stacked};
use crate::format;
use crate::history::{DRAWN, History, POINTS, nice_ceiling};
use crate::look::Look;
use crate::snapshot::Snapshot;
use crate::text;
use crate::win::hwinfo::Hardware;
use crate::win::usb::UsbPower;

/// How often the USB devices' declared power is read again: plugging a device in is rare, and the read asks each
/// awake device for a descriptor.
pub const USB_EVERY: std::time::Duration = std::time::Duration::from_secs(600);
/// The chart's scale never goes below this, so an idle machine is not a magnified wobble.
const FLOOR_W: f64 = 50.0;
/// An opened panel's hour is thinned to about the chart's width.
const HOUR_WIDTH_PX: usize = 1400;

/// The Power panel's state, kept by the window and fed once per sample.
#[derive(Clone, Default)]
pub struct PowerPanel {
    pub now: Option<Breakdown>,
    /// Each group's watts, a point a sample, the last hour; and the totals.
    groups: [History; 5],
    totals: History,
    pub log: PowerLog,
    pub hour: Stats,
    pub day: Stats,
    /// The file has been read: from then on each finished minute is appended to it at once.
    loaded: bool,
    /// Minutes finished before the file was read, appended after it.
    pending: Vec<Minute>,
    last: Option<Instant>,
    pub usb: Option<UsbPower>,
    usb_at: Option<Instant>,
    /// The charts, built once per sample: the minute for a closed card, the hour for an opened one.
    minute: Option<Arc<Stacked>>,
    hour_chart: Option<(Arc<Stacked>, Arc<Vec<f32>>)>,
    cache: StackCache,
    /// The last sample's minute, and an opened panel's day: each minute's mean total, `None` where nothing was recorded.
    minute_now: u32,
    day_chart: Option<Arc<Vec<Option<f32>>>>,
}

impl PowerPanel {
    /// One sample: the breakdown of `snap`, recorded in the history once the hardware is known (before it the
    /// estimates are missing and the total would be too low). Returns the minutes ready to be appended to the file.
    pub fn sample(&mut self, snap: &Snapshot, hw: Option<&Hardware>, now: Instant, unix_secs: u64) -> Vec<Minute> {
        let b = super::estimate(snap, hw, self.usb.as_ref());
        // a step is the time since the last sample; after a gap (the window hidden, the machine asleep) only the
        // sample's own second counts
        let dt = match self.last {
            Some(t) => {
                let s = now.saturating_duration_since(t).as_secs_f32();
                if s > plog::MAX_STEP_SECS { 1.0 } else { s.max(0.05) }
            }
            None => 1.0,
        };
        self.last = Some(now);
        let mut ready = Vec::new();
        if hw.is_some() {
            let v = plog::values_of(&b);
            for g in Group::ALL {
                self.groups[g.index()].push(b.groups[g.index()]);
            }
            self.totals.push(b.dc);
            if let Some(ended) = self.log.add(unix_secs, &v, dt) {
                if self.loaded {
                    ready.push(ended);
                } else {
                    self.pending.push(ended);
                }
            }
            let minute = (unix_secs / 60) as u32;
            self.minute_now = minute;
            self.hour = self.log.stats(minute, 60);
            self.day = self.log.stats(minute, 24 * 60);
            if !ready.is_empty() || !self.pending.is_empty() {
                for (name, s) in [("hour", &self.hour), ("day", &self.day)] {
                    let d = &s.series[plog::DC];
                    log::debug!(
                        "power {name}: recorded {:.0} s, {:.3} Wh, mean {:.2} W, sigma {:.2} W, min {:.1}, max {:.1}",
                        s.recorded_secs, d.energy_wh, d.mean, d.sigma, d.min, d.max
                    );
                }
            }
            if let (Some(model), Some(measured)) = (cpu_model_check(snap, hw), snap.power.cpu_package) {
                log::debug!("power: cpu measured {measured:.1} W, model {model:.1} W");
            }
        }
        log::debug!(
            "power: meters {} us; dc {:.1} W (measured {:.1}, estimated {:.1}), wall {:.1} W; {}",
            snap.power.cost_us,
            b.dc,
            b.measured,
            b.estimated,
            b.wall,
            b.parts.iter().map(|p| format!("{}={:.2}{}", p.name, p.watts, match p.source { Source::Measured => "m", Source::Estimated => "e", Source::Included => "i" })).collect::<Vec<_>>().join("; ")
        );
        self.now = Some(b);
        ready
    }

    /// The file's minutes have been read: merged with what this run recorded meanwhile. Returns the minutes that
    /// finished while it was being read, to be appended now.
    pub fn loaded(&mut self, minutes: Vec<Minute>, unix_secs: u64) -> Vec<Minute> {
        self.log.merge_loaded(minutes);
        self.loaded = true;
        let minute = (unix_secs / 60) as u32;
        self.hour = self.log.stats(minute, 60);
        self.day = self.log.stats(minute, 24 * 60);
        std::mem::take(&mut self.pending)
    }

    /// What to write when the program ends: the minute being recorded (and anything not written yet).
    pub fn tail(&self) -> Vec<Minute> {
        let mut v = self.pending.clone();
        v.extend(self.log.current().cloned());
        v
    }

    pub fn usb_due(&self, now: Instant) -> bool {
        self.usb_at.is_none_or(|t| now.saturating_duration_since(t) >= USB_EVERY)
    }

    pub fn usb_asked(&mut self, now: Instant) {
        self.usb_at = Some(now);
    }

    /// The charts from the histories as they stand: the minute always, the hour only for an opened panel.
    pub fn rebuild(&mut self, open: bool) {
        let top = |peak: f32| nice_ceiling(peak as f64, FLOOR_W) as f32;
        self.minute = self.totals.last().map(|_| {
            let bands: Vec<Vec<f32>> = self.groups.iter().map(|h| h.last_n(DRAWN)).collect();
            let peak = self.totals.last_n_max(POINTS);
            Arc::new(Stacked { bands, max: top(peak), span: POINTS, bucket: 1 })
        });
        self.hour_chart = (open && self.totals.last().is_some()).then(|| {
            let bands: Vec<Vec<f32>> = self.groups.iter().map(|h| h.iter().collect()).collect();
            let (drawn, bucket) = decimated(&bands, HOUR_WIDTH_PX);
            let seconds: Vec<f32> = self.totals.iter().collect();
            let peak = self.totals.max();
            (Arc::new(Stacked { bands: drawn, max: top(peak), span: crate::perf::focused_span(seconds.len()), bucket }), Arc::new(seconds))
        });
        self.day_chart = (open && self.minute_now > 0).then(|| Arc::new(self.log.per_minute(self.minute_now, 24 * 60, plog::DC)));
    }
}

/// The processor model's figure beside the measured one, for the log: how far off the estimate would have been on a
/// machine that has the counter.
fn cpu_model_check(snap: &Snapshot, hw: Option<&Hardware>) -> Option<f32> {
    let h = hw?;
    let class = super::cpu_class(h.cpu.name.as_deref().unwrap_or(""), h.cpu.cores);
    let speed = match (snap.devices.cpu_mhz, h.cpu.base_mhz) {
        (Some(now), Some(base)) if base > 0 => now as f32 / base as f32,
        _ => 1.0,
    };
    Some(super::cpu_estimate(class, snap.cpu_total / 100.0, speed))
}

pub fn group_color(g: Group, look: &Look) -> Hsla {
    let m = &look.metrics;
    match g {
        Group::Cpu => m.cpu,
        Group::Gpu => m.gpu,
        Group::Memory => m.memory,
        Group::Disks => m.disk,
        Group::Other => look.palette.text_tertiary,
    }
}

/// A figure with the estimate's mark: \"≈ 52 W\" when any part of it is estimated.
fn approx(w: f32, estimated: bool) -> String {
    if estimated { format!("≈ {}", format::watts(w)) } else { format::watts(w) }
}

/// What the panel shows over a span: energy, mean ± σ, least and most, how much was recorded.
fn span_block(title: &str, s: &Stats, look: &Look) -> AnyElement {
    let pal = &look.palette;
    let d = &s.series[plog::DC];
    let wall = &s.series[plog::WALL];
    let recorded = s.recorded_secs > 0.0;
    let line = |label: &str, value: String| {
        h_flex()
            .justify_between()
            .gap_3()
            .child(div().text_color(pal.text_secondary).child(label.to_string()))
            .child(div().text_color(pal.text).font_features(text::tabular_digits()).child(value))
    };
    v_flex()
        .flex_1()
        .min_w(px(200.))
        .gap_0p5()
        .p_2()
        .rounded_md()
        .bg(pal.tile_bg)
        .border_1()
        .border_color(pal.divider)
        .text_sm()
        .child(div().text_xs().text_color(pal.text_secondary).child(title.to_uppercase()))
        .when(!recorded, |el| el.child(div().text_color(pal.text_tertiary).child(text::power_nothing_recorded())))
        .when(recorded, |el| {
            el.child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .child(div().text_xl().text_color(look.metrics.power).child(format::energy(d.energy_wh)))
                    .child(div().text_xs().text_color(pal.text_tertiary).child(text::power_energy())),
            )
            .child(line(text::power_mean_sigma(), format!("{} ± {}", format::watts(d.mean), format::watts(d.sigma))))
            .child(div().text_xs().text_color(pal.text_tertiary).child(text::power_min_max(&format::watts(d.min), &format::watts(d.max))))
            .child(line(text::power_wall(), format!("≈ {}", format::energy(wall.energy_wh))))
        })
        .child(
            div()
                .text_xs()
                .text_color(pal.text_tertiary)
                .child(text::power_recorded(&format::span(s.recorded_secs), &format::span(s.span_secs))),
        )
        .id(SharedString::from(format!("power-span-{title}")))
        .tooltip(|window, cx| Tooltip::new(text::how_sigma()).build(window, cx))
        .into_any_element()
}

/// The figures now: the components' total split into measured and estimated, and the wall estimate.
fn now_block(b: &Breakdown, look: &Look) -> AnyElement {
    let pal = &look.palette;
    let eff = format!("{:.0} %", b.efficiency * 100.0);
    v_flex()
        .id("power-now")
        .flex_1()
        .min_w(px(200.))
        .gap_0p5()
        .p_2()
        .rounded_md()
        .bg(pal.tile_bg)
        .border_1()
        .border_color(pal.divider)
        .text_sm()
        .child(div().text_xs().text_color(pal.text_secondary).child(text::power_now().to_uppercase()))
        .child(
            h_flex()
                .items_end()
                .gap_2()
                .child(div().text_xl().text_color(look.metrics.power).child(approx(b.dc, b.estimated > 0.0)))
                .child(div().text_xs().text_color(pal.text_tertiary).child(text::power_components())),
        )
        .child(div().text_xs().text_color(pal.text_secondary).child(text::power_split(&format::watts(b.measured), &format::watts(b.estimated))))
        .child(
            h_flex()
                .justify_between()
                .gap_3()
                .child(div().text_color(pal.text_secondary).child(text::power_wall()))
                .child(div().text_color(pal.text).child(format!("≈ {}", format::watts(b.wall)))),
        )
        .when_some(b.usb_declared.filter(|w| *w > 0.0), |el, w| {
            el.child(div().text_xs().text_color(pal.text_tertiary).child(text::power_usb_upto(&format::watts(w))))
        })
        .tooltip(move |window, cx| Tooltip::new(text::how_wall(&eff)).build(window, cx))
        .into_any_element()
}

/// Split the day at exact minute boundaries (36). At 625 columns the floating-point end of the
/// last column rounded down to 1439, hiding the current minute. Both counts are at most 1440.
fn day_range(c: usize, cols: usize, n: usize) -> std::ops::Range<usize> {
    c * n / cols..(c + 1) * n / cols
}

/// An opened panel's last day, a column per pixel (the minutes under it averaged), each as tall as the mean total of
/// its minutes; where nothing was recorded (HyperTask was not running) there is no column, so a gap reads as a gap,
/// not as a machine that took nothing.
fn day_chart(data: Arc<Vec<Option<f32>>>, look: &Look) -> AnyElement {
    let pal = &look.palette;
    let color = look.metrics.power;
    let peak = data.iter().flatten().fold(0.0f32, |a, b| a.max(*b));
    let top = nice_ceiling(peak as f64, FLOOR_W) as f32;
    let bars = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let n = data.len();
            if n == 0 || w <= 0.0 || h <= 0.0 {
                return;
            }
            let cols = (w.floor() as usize).clamp(1, n);
            let col_w = w / cols as f32;
            for c in 0..cols {
                let minutes = &data[day_range(c, cols, n)];
                let (sum, count) = minutes.iter().flatten().fold((0.0f32, 0u32), |(s, k), v| (s + v, k + 1));
                if count == 0 {
                    continue;
                }
                let tall = (h * (sum / count as f32) / top).clamp(1.0, h);
                let origin = point(bounds.origin.x + px(c as f32 * col_w), bounds.origin.y + px(h - tall));
                window.paint_quad(fill(Bounds { origin, size: size(px(col_w.max(1.0)), px(tall)) }, color.opacity(0.8)));
            }
        },
    )
    .size_full();
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .text_color(pal.text_tertiary)
                .child(text::power_last_day().to_uppercase())
                .child(format::watts(top)),
        )
        .child(div().h(px(56.)).border_b_1().border_color(pal.divider).child(bars))
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .text_color(pal.text_tertiary)
                .child(format!("−{}", text::hours_only(24)))
                .child(text::power_now()),
        )
        .into_any_element()
}

/// The legend under the chart: each group's colour, name and watts now.
fn legend(b: &Breakdown, look: &Look) -> AnyElement {
    let pal = &look.palette;
    h_flex()
        .flex_wrap()
        .gap_x_4()
        .gap_y_1()
        .text_xs()
        .children(Group::ALL.iter().map(|&g| {
            let estimated = b.parts.iter().any(|p| p.group == g && p.source == Source::Estimated);
            h_flex()
                .gap_1p5()
                .items_center()
                .child(div().size(px(8.)).rounded_sm().bg(group_color(g, look)))
                .child(div().text_color(pal.text_secondary).child(g.label().to_string()))
                .child(div().text_color(pal.text).font_features(text::tabular_digits()).child(approx(b.groups[g.index()], estimated)))
        }))
        .into_any_element()
}

/// Every component: name, the mark, watts and share of the total; its tooltip says where the figure comes from.
fn parts_list(b: &Breakdown, look: &Look) -> AnyElement {
    let pal = &look.palette;
    let m = &look.metrics;
    let total = b.dc.max(0.001);
    let head = h_flex()
        .gap_2()
        .px_1()
        .text_xs()
        .text_color(pal.text_tertiary)
        .child(div().flex_none().size(px(8.)))
        .child(div().flex_1().min_w_0().child(text::power_components().to_uppercase()))
        .child(div().flex_none().w(px(84.)))
        .child(div().flex_none().w(px(76.)).text_right().child(text::unit_w()))
        .child(div().flex_none().w(px(56.)).text_right().child(text::power_share()));
    v_flex()
        .gap_0p5()
        .text_sm()
        .child(head)
        .children(b.parts.iter().enumerate().map(|(i, p)| {
            let (mark, mark_color) = match p.source {
                Source::Measured => (text::power_measured(), m.disk),
                Source::Estimated => (text::power_estimated(), m.warm),
                Source::Included => (text::power_included(), pal.text_tertiary),
            };
            let how = p.how.clone();
            let share = match p.source {
                Source::Included => text::NO_VALUE.to_string(),
                _ => format::percent(p.watts / total * 100.0),
            };
            let watts = match p.source {
                Source::Estimated => approx(p.watts, true),
                _ => format::watts(p.watts),
            };
            h_flex()
                .id(("power-part", i))
                .gap_2()
                .px_1()
                .py_0p5()
                .rounded_sm()
                .hover(|s| s.bg(pal.hover))
                .child(div().flex_none().size(px(8.)).rounded_sm().bg(group_color(p.group, look)))
                .child(div().flex_1().min_w_0().truncate().text_color(pal.text).child(p.name.clone()))
                .child(
                    div()
                        .flex_none()
                        // one width for every mark, so the columns after it line up
                        .w(px(84.))
                        .text_center()
                        .truncate()
                        .rounded_sm()
                        .text_xs()
                        .border_1()
                        .border_color(mark_color.opacity(0.6))
                        .text_color(mark_color)
                        .child(mark),
                )
                .child(div().flex_none().w(px(76.)).text_right().font_features(text::tabular_digits()).child(watts))
                .child(
                    div()
                        .flex_none()
                        .w(px(56.))
                        .text_right()
                        .text_color(pal.text_secondary)
                        .font_features(text::tabular_digits())
                        .child(share),
                )
                .tooltip(move |window, cx| Tooltip::new(how.clone()).build(window, cx))
        }))
        .into_any_element()
}

/// The stacked chart with the page's grid, the scale's top in its corner, and an invisible chart on top whose
/// tooltip names each second's total.
fn chart(data: Arc<Stacked>, seconds: Option<Arc<Vec<f32>>>, drawing: Drawing, cache: StackCache, look: &Look) -> AnyElement {
    let pal = &look.palette;
    let (top, span) = (data.max, data.span);
    let totals = seconds.map_or_else(|| data.totals(), |s| s.to_vec());
    let hover = AreaChart::new(crate::perf::padded(&totals, span))
        .id("power-chart")
        .x(move |d: &crate::perf::Point| SharedString::from(text::seconds_ago(span - 1 - d.0)))
        .y(|d: &crate::perf::Point| d.1.unwrap_or(0.0))
        .linear()
        .stroke(gpui_kit::transparent_black())
        .fill(gpui_kit::transparent_black())
        .y_domain(0.0, top)
        .x_axis(false)
        .grid(false)
        .appear(false)
        .tooltip_value(move |d: &crate::perf::Point, _, _| match d.1 {
            Some(v) => SharedString::from(format::watts(v)),
            None => SharedString::from(text::NO_VALUE),
        });
    let grid = v_flex()
        .absolute()
        .inset_0()
        .border_1()
        .border_color(pal.divider)
        .children((0..4).map(|i| div().flex_1().when(i > 0, |el| el.border_t_1().border_color(pal.divider.opacity(0.5)))));
    let colors = Group::ALL.iter().map(|&g| group_color(g, look)).collect();
    div()
        .relative()
        .size_full()
        .child(grid)
        .child(div().absolute().inset_0().child(stacked(data, colors, look.metrics.power, drawing, cache)))
        .child(div().absolute().top_1().left_1p5().text_xs().text_color(pal.text_tertiary).child(format::watts(top)))
        .child(div().absolute().inset_0().child(hover))
        .into_any_element()
}

/// The Power card: closed, the minute's chart, the legend and a line of the hour's and the day's figures; opened,
/// the hour's chart, the figures now, over the hour and over the day, and every component.
#[allow(clippy::too_many_arguments)] // the card's whole state, laid out once per frame
pub fn card(
    p: &PowerPanel,
    open: bool,
    drawing: Drawing,
    first_data: &crate::empty::Body,
    sheen: Option<f32>,
    look: &Look,
    cx: &mut Context<TaskManager>,
) -> AnyElement {
    let pal = &look.palette;
    let device = Device::Power;
    // the other panels' heights: 120 px closed, 200 px opened
    let height = if open { 200. } else { 120. };
    let b = p.now.as_ref();
    let value = b.map_or_else(|| text::NO_VALUE.to_string(), |b| approx(b.dc, b.estimated > 0.0));
    let subtitle = b.map(|b| text::power_split(&format::watts(b.measured), &format::watts(b.estimated)));
    let (data, seconds) = match (&p.hour_chart, open) {
        (Some((d, s)), true) => (Some(d.clone()), Some(s.clone())),
        _ => (p.minute.clone(), None),
    };
    let body = match data {
        Some(d) => div().h(px(height)).child(chart(d, seconds, drawing, p.cache.clone(), look)).into_any_element(),
        None => div()
            .h(px(height))
            .child(match first_data {
                crate::empty::Body::Skeleton => crate::skeleton::plate(pal, sheen),
                _ => crate::empty::empty_state(pal, "icons/chart-line.svg", text::not_answered_yet().into(), None),
            })
            .into_any_element(),
    };
    let summary = |label: &str, s: &Stats| {
        let d = &s.series[plog::DC];
        if s.recorded_secs > 0.0 {
            format!("{label}: {} · {} ± {}", format::energy(d.energy_wh), format::watts(d.mean), format::watts(d.sigma))
        } else {
            format!("{label}: {}", text::NO_VALUE)
        }
    };
    v_flex()
        .id(("perf-panel", device.id()))
        .h_full()
        .gap_2()
        .p_3()
        .rounded_lg()
        .bg(pal.tile_bg)
        .border_1()
        .border_color(if open { pal.selection_border } else { pal.border })
        .cursor_pointer()
        .hover(|s| s.bg(pal.tile_hover))
        .child(
            h_flex()
                .justify_between()
                .items_end()
                .gap_2()
                .child(
                    v_flex()
                        .min_w_0()
                        .child(div().text_xs().text_color(pal.text_secondary).child(text::card_power().to_uppercase()))
                        .when_some(subtitle, |el, s| el.child(div().text_sm().text_color(pal.text).truncate().child(s))),
                )
                .child(
                    div()
                        .id("power-total")
                        .flex_none()
                        .text_2xl()
                        .text_color(if b.is_some() { look.metrics.power } else { pal.text_tertiary })
                        .child(value)
                        .tooltip(|window, cx| Tooltip::new(text::how_total()).build(window, cx)),
                ),
        )
        .child(body)
        .when_some(b, |el, b| el.child(legend(b, look)))
        .when(!open, |el| {
            el.child(
                h_flex()
                    .flex_wrap()
                    .gap_x_4()
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .font_features(text::tabular_digits())
                    .child(summary(text::power_last_hour(), &p.hour))
                    .child(summary(text::power_last_day(), &p.day)),
            )
        })
        .when(open, |el| {
            el.when_some(b, |el, b| {
                el.child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .items_stretch()
                        .child(now_block(b, look))
                        .child(span_block(text::power_last_hour(), &p.hour, look))
                        .child(span_block(text::power_last_day(), &p.day, look)),
                )
                .when_some(p.day_chart.clone(), |el, d| el.child(day_chart(d, look)))
                .child(parts_list(b, look))
                .child(div().text_xs().text_color(pal.text_tertiary).child(text::how_total()))
            })
        })
        .on_click(cx.listener(move |this, _, window, cx| this.toggle_panel(device, window, cx)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::day_range;

    #[test]
    fn day_chart_keeps_the_only_recorded_minute_at_the_right_edge() {
        let mut day = [None; 24 * 60];
        day[1439] = Some(75.0);
        for cols in [625, 1100] {
            let last = &day[day_range(cols - 1, cols, day.len())];
            assert_eq!(last.last(), Some(&Some(75.0)), "{cols} columns");
        }
    }

    #[test]
    fn day_chart_covers_each_minute_once_at_every_width() {
        let n = 24 * 60;
        for cols in 1..=n {
            let mut next = 0;
            for c in 0..cols {
                let range = day_range(c, cols, n);
                assert_eq!(range.start, next);
                assert!(!range.is_empty());
                next = range.end;
            }
            assert_eq!(next, n, "{cols} columns");
        }
    }
}
