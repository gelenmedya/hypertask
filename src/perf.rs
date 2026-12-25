//! The Performance page: every device at once in a grid, each with its last minute as a large chart. A panel opens to
//! full width with details on click and closes on a second click or Esc. Built only while the page is open.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::{Device, TaskManager, device_color, device_label, devices};
use crate::chart::flow::Drawing;
use crate::chart::sparkline::{PathCache, Series, Shape, sparkline};
use crate::empty::{self, Body};
use crate::format;
use crate::gpumem::Usage;
use crate::history::{Histories, RETAINED, Reading};
use crate::win::hwinfo::Hardware;
use crate::look::Look;
use crate::snapshot::Snapshot;
use crate::text;

actions!(performance, [Collapse]);

pub const CONTEXT: &str = "Performance";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Collapse, Some(CONTEXT))]);
}

pub struct PerfState<'a> {
    pub window_width: f32,
    /// Each device's minute, built once per sample: the charts flow at up to 60 frames a second.
    pub readings: &'a HashMap<Device, Reading>,
    pub drawing: Drawing,
    /// Each panel chart's built paths, kept between frames.
    pub caches: &'a HashMap<Device, PathCache>,
    /// The two graphics-memory charts of an opened GPU panel (dedicated, shared).
    pub memory_caches: &'a [PathCache; 2],
    /// The graphics memory in use now, of the adapter the GPU panel shows.
    pub gpu_memory: Option<&'a Usage>,
    pub hardware: Option<&'a Hardware>,
    pub snap: Option<&'a Snapshot>,
    pub expanded: Option<Device>,
    /// How the wait for the first snapshot looks (`empty::layout`): nothing yet, a skeleton, or a stall.
    pub first_data: Body,
    /// Where the skeleton's sheen is, `None` with animations off.
    pub sheen: Option<f32>,
    /// The opened panel's hour, built once per sample by `Hour::of`.
    pub hour: Option<&'a Hour>,
    /// Each card's chart size by its device's key (`Device::key`); a card not in it is medium.
    pub sizes: &'a HashMap<String, ChartSize>,
    /// The Power panel's figures and charts.
    pub power: &'a crate::power::view::PowerPanel,
}

/// How big a card's chart is, chosen per card by a right click on it and kept in the state file. Medium is the size
/// the cards always had.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChartSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl ChartSize {
    pub const ALL: [ChartSize; 3] = [ChartSize::Small, ChartSize::Medium, ChartSize::Large];

    /// The name the state file uses, which stays when the label is translated.
    pub fn key(self) -> &'static str {
        match self {
            ChartSize::Small => "small",
            ChartSize::Medium => "medium",
            ChartSize::Large => "large",
        }
    }

    pub fn from_key(key: &str) -> Option<ChartSize> {
        ChartSize::ALL.into_iter().find(|s| s.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            ChartSize::Small => text::chart_small(),
            ChartSize::Medium => text::chart_medium(),
            ChartSize::Large => text::chart_large(),
        }
    }

    /// The chart's height in a closed card and in an opened one, pixels. Medium is 120 and 200, as always.
    pub fn chart_height(self, open: bool) -> f32 {
        match (self, open) {
            (ChartSize::Small, false) => 56.,
            (ChartSize::Medium, false) => 120.,
            (ChartSize::Large, false) => 220.,
            (ChartSize::Small | ChartSize::Medium, true) => 200.,
            (ChartSize::Large, true) => 320.,
        }
    }

    /// The share of the row a closed card starts from: three small cards, two medium or one large fill a row. Every
    /// card grows to fill what its row leaves, so a row never ends in a hole.
    pub fn basis(self) -> f32 {
        match self {
            ChartSize::Small => 1. / 3.,
            ChartSize::Medium => 0.5,
            ChartSize::Large => 1.,
        }
    }

    /// The narrowest a closed card may be before it goes to the next row: a small card's label and figure still fit.
    pub fn min_width(self) -> f32 {
        match self {
            ChartSize::Small => 190.,
            ChartSize::Medium | ChartSize::Large => 0.,
        }
    }
}

/// An opened panel's retained hour (issue 10 of the chart history): the line thinned to the chart's width, each drawn
/// point standing for `bucket` seconds, and every second kept for the tooltip. Built once per sample for the one open
/// panel, so a frame of the flowing chart copies nothing.
pub struct Hour {
    pub device: Device,
    /// The load chart's hour; `None` while the device has no load figure (the GPU's memory can still have charts).
    pub series: Option<Arc<Series>>,
    pub seconds: Option<Arc<Vec<f32>>>,
    /// The GPU panel's two memory charts (dedicated, shared), each scaled to its total; `None` while the adapter's
    /// totals or its history are not known.
    pub memory: Option<[MemoryChart; 2]>,
}

/// An opened GPU panel's hour of one kind of graphics memory, in bytes, built as the load chart's is.
pub struct MemoryChart {
    pub series: Arc<Series>,
    pub seconds: Arc<Vec<f32>>,
}

// A few seconds squeezed against an empty hour look frozen (#51). The oldest second is left of the span: it covers the
// left edge while the line moves its step, as in the minute charts (`history::DRAWN`).
pub(crate) fn focused_span(samples: usize) -> usize {
    samples.saturating_sub(1).clamp(crate::history::POINTS, RETAINED)
}

impl MemoryChart {
    fn of(values: Vec<f32>, total: u64) -> MemoryChart {
        let (drawn, bucket) = decimated(&values, PANEL_WIDTH_PX);
        MemoryChart {
            series: Arc::new(Series { values: drawn, max: total as f32, span: focused_span(values.len()), bucket }),
            seconds: Arc::new(values),
        }
    }
}

impl Hour {
    pub fn of(histories: &Histories, device: Device, gpu: Option<&Usage>) -> Option<Hour> {
        let load = histories.hour(device).map(|(values, top)| {
            let (drawn, bucket) = decimated(&values, PANEL_WIDTH_PX);
            (Arc::new(Series { values: drawn, max: top, span: focused_span(values.len()), bucket }), Arc::new(values))
        });
        let memory = gpu.filter(|_| device == Device::Gpu).and_then(|u| {
            let h = histories.gpu_memory.get(u.adapter.as_deref()?)?;
            let (dedicated, shared) = (u.dedicated_total.filter(|&t| t > 0)?, u.shared_total.filter(|&t| t > 0)?);
            Some([MemoryChart::of(h.dedicated.iter().collect(), dedicated), MemoryChart::of(h.shared.iter().collect(), shared)])
        });
        if load.is_none() && memory.is_none() {
            return None;
        }
        let (series, seconds) = load.unzip();
        Some(Hour { device, series, seconds, memory })
    }
}

struct Panel {
    device: Device,
    label: String,
    value: String,
    color: Hsla,
    /// The minute and the chart's top, or an opened panel's hour thinned to the chart's width; `None` while the
    /// device has no data: the panel says so instead of drawing an empty chart.
    chart: Option<Arc<Series>>,
    /// Every second behind a thinned chart, for the tooltip; `None` when the chart's own values are every second.
    seconds: Option<Arc<Vec<f32>>>,
    cache: PathCache,
    fmt: fn(f32) -> String,
    /// The device's own name under the label ("AMD Ryzen 5 5600G", "Ethernet"), as Task Manager heads its charts.
    subtitle: Option<String>,
    details: Vec<String>,
    /// The GPU panel's graphics memory (both kinds, used and total); `None` for the other devices.
    memory: Option<Usage>,
}

pub(crate) fn subtitle(device: Device, hw: &Hardware) -> Option<String> {
    match device {
        Device::Cpu => hw.cpu.name.clone(),
        Device::Memory => hw.memory.installed.map(format::bytes),
        Device::Disk(n) => hw.disks.iter().find(|d| d.number == n).and_then(|d| d.model.clone()),
        Device::Network => hw.network.as_ref().map(|n| n.name.clone()),
        Device::Gpu => (!hw.gpus.is_empty()).then(|| hw.gpus.iter().map(|g| g.name.as_str()).collect::<Vec<_>>().join(", ")),
        Device::Power => None,
    }
}

/// What the machine is, after the live figures: the lines Task Manager lists under each chart.
pub(crate) fn hardware_details(device: Device, hw: &Hardware) -> Vec<String> {
    hardware_lines(device, hw, None)
}

/// [`hardware_details`], without the memory totals of the adapter the GPU panel shows live figures for (`memory`):
/// those totals are then written beside what is in use.
fn hardware_lines(device: Device, hw: &Hardware, memory: Option<&Usage>) -> Vec<String> {
    let mut v = Vec::new();
    let mut add = |label: &str, value: Option<String>| {
        if let Some(value) = value {
            v.push(text::detail(label, &value));
        }
    };
    match device {
        Device::Cpu => {
            let c = &hw.cpu;
            add(text::base_speed(), c.base_mhz.map(format::ghz));
            add(text::sockets(), Some(c.sockets.to_string()));
            add(text::cores(), Some(c.cores.to_string()));
            add(text::logical_processors(), Some(c.logical.to_string()));
            add(
                text::virtualization(),
                Some(if c.virtualization { text::enabled() } else { text::disabled() }.to_string()),
            );
            for (i, label) in [text::l1_cache(), text::l2_cache(), text::l3_cache()].into_iter().enumerate() {
                add(label, (c.caches[i] > 0).then(|| format::bytes(c.caches[i])));
            }
        }
        Device::Memory => {
            let m = &hw.memory;
            add(text::cpu_frequency(), m.speed.map(text::mega_transfers));
            add(
                text::slots_used(),
                m.slots_used.zip(m.slots_total).map(|(u, t)| text::of(u, t)),
            );
            add(text::form_factor(), m.form_factor.map(str::to_string));
        }
        Device::Gpu => {
            for g in &hw.gpus {
                let shown = memory.and_then(|u| u.adapter.as_deref()).is_some_and(|a| crate::gpumem::is_adapter(&g.luid, a));
                if !shown {
                    add(text::dedicated_gpu_memory(), Some(format::bytes(g.dedicated)));
                    add(text::shared_gpu_memory(), Some(format::bytes(g.shared)));
                }
                add(text::driver_version(), g.driver.clone());
            }
        }
        Device::Network => {
            if let Some(n) = &hw.network {
                add(text::adapter(), Some(n.adapter.clone()));
                add(text::connection_type(), Some(if n.wireless { "Wi-Fi" } else { "Ethernet" }.to_string()));
                add(text::link_speed(), n.link_speed.map(format::bits));
                add(text::ipv4_address(), n.ipv4.map(|a| a.to_string()));
                add(text::ipv6_address(), n.ipv6.map(|a| a.to_string()));
            }
        }
        Device::Power => {}
        Device::Disk(n) => {
            if let Some(d) = hw.disks.iter().find(|d| d.number == n) {
                add(text::capacity(), d.size.map(format::bytes));
                add(text::disk_type(), d.kind.clone());
                add(text::system_disk(), Some(if d.system { text::yes() } else { text::no() }.to_string()));
                if let Some(h) = &d.health {
                    add(
                        text::disk_health(),
                        h.failing
                            .map(|f| if f { text::disk_failing() } else { text::disk_healthy() }.to_string()),
                    );
                    add(text::temperature(), h.temp_c.map(|t| format!("{t} °C")));
                    add(text::disk_wear_used(), h.wear_used_percent.map(|w| format!("{w}%")));
                    // a spare of zero on a healthy drive is a controller that does not report one;
                    // real exhaustion raises the NVMe critical warning the Health row above shows
                    add(text::disk_spare(), h.spare_percent.filter(|&s| s > 0).map(|s| format!("{s}%")));
                    add(text::disk_reallocated(), h.reallocated.filter(|&r| r > 0).map(|r| r.to_string()));
                }
            }
        }
    }
    v
}

pub(crate) fn details(device: Device, snap: &Snapshot) -> Vec<String> {
    let opt = |v: Option<String>| v.unwrap_or_else(|| text::NO_VALUE.into());
    let d = &snap.devices;
    match device {
        Device::Cpu => vec![
            text::processes_count(snap.procs.len()),
            text::threads_count(&snap.threads.to_string()),
            text::detail(text::cpu_frequency(), &opt(d.cpu_mhz.map(format::ghz))),
            text::detail(text::uptime(), &format::uptime(snap.uptime_secs)),
        ],
        Device::Memory => vec![
            text::detail(text::mem_in_use(), &format::bytes(snap.mem_used)),
            text::detail(
                text::mem_available(),
                &format::bytes(snap.mem_total.saturating_sub(snap.mem_used)),
            ),
            text::detail(
                text::mem_committed(),
                &opt(snap.mem_committed.map(|(c, l)| format::used_of_total(c, l))),
            ),
            text::detail(text::mem_cached(), &opt(snap.mem_cached.map(format::bytes))),
        ],
        Device::Disk(n) => match d.disks.iter().find(|disk| disk.number == n) {
            Some(disk) => vec![
                text::detail(text::disk_active_time(), &format::percent(disk.active)),
                text::detail(text::read_speed(), &format::rate(disk.read_bps)),
                text::detail(text::write_speed(), &format::rate(disk.write_bps)),
                text::detail(text::response_time(), &text::milliseconds(disk.response_ms)),
            ],
            None => Vec::new(),
        },
        Device::Network => vec![
            text::detail(text::net_received(), &opt(d.net_rx_bps.map(|b| format::bits(b * 8)))),
            text::detail(text::net_sent(), &opt(d.net_tx_bps.map(|b| format::bits(b * 8)))),
        ],
        Device::Gpu | Device::Power => Vec::new(),
    }
}

fn panels(s: &PerfState, look: &Look) -> Vec<Panel> {
    devices(s.snap)
    .into_iter()
    .map(|device| {
        let r = s.readings.get(&device).cloned().unwrap_or_else(|| Reading {
            value: text::NO_VALUE.into(),
            chart: None,
            fmt: format::percent,
        });
        let memory = s.gpu_memory.filter(|_| device == Device::Gpu).cloned();
        Panel {
            device,
            label: device_label(device, s.snap),
            // the memory panel heads with "used / total", as Task Manager's
            value: match (device, s.snap) {
                (Device::Memory, Some(snap)) => format::used_of_total(snap.mem_used, snap.mem_total),
                _ => r.value,
            },
            color: device_color(device, &look.metrics),
            // an opened panel shows the whole retained hour (built once per sample, `Hour`); every other the minute
            chart: match s.hour {
                Some(h) if s.expanded == Some(device) && h.device == device => h.series.clone(),
                _ => r.chart,
            },
            seconds: s.hour.filter(|h| s.expanded == Some(device) && h.device == device).and_then(|h| h.seconds.clone()),
            cache: s.caches.get(&device).cloned().unwrap_or_default(),
            fmt: r.fmt,
            subtitle: s.hardware.and_then(|hw| subtitle(device, hw)),
            details: {
                let mut d = s.snap.map(|snap| details(device, snap)).unwrap_or_default();
                d.extend(s.hardware.map(|hw| hardware_lines(device, hw, memory.as_ref())).unwrap_or_default());
                d
            },
            memory,
        }
    })
    .collect()
}

/// A second of history under the chart; `None` for the seconds before HyperTask started.
pub(crate) type Point = (usize, Option<f32>);

/// The chart's seconds under the last `span` points: always `span` long, padded on the left, so the newest
/// second sits at the right edge from the start, as on the sidebar cards.
pub(crate) fn padded(values: &[f32], span: usize) -> Vec<Point> {
    let values = if values.len() > span { &values[values.len() - span..] } else { values };
    let pad = span.saturating_sub(values.len());
    (0..span)
        .map(|i| (i, i.checked_sub(pad).and_then(|j| values.get(j).copied())))
        .collect()
}

/// How wide an opened panel's chart can be, in pixels: the window is at most about this wide. Drawing more
/// points than that only spends the glide's frames on segments no pixel can show.
const PANEL_WIDTH_PX: usize = 1400;

/// `values` thinned to at most `width` points for drawing, keeping both ends and each bucket's peak, so a
/// one-second spike still shows. The tooltip's seconds are not thinned: hover still names every second.
/// Buckets are counted from the newest point, so a new second joins the newest bucket instead of shifting
/// every boundary and making the thinned line shimmer as it glides. Returns the drawn points and how many
/// seconds each one stands for, for [`sparkline`]'s step.
fn decimated(values: &[f32], width: usize) -> (Vec<f32>, usize) {
    if values.len() <= width.max(2) {
        return (values.to_vec(), 1);
    }
    let width = width.max(2);
    let bucket = values.len().div_ceil(width);
    let mut out: Vec<f32> = values
        .rchunks(bucket)
        .map(|b| b.iter().copied().fold(f32::MIN, f32::max))
        .collect();
    out.reverse();
    out[0] = values[0];
    *out.last_mut().unwrap() = *values.last().unwrap();
    (out, bucket)
}

/// The curve is the own monotone sparkline: AreaChart's only smooth curve (natural) swings below 0 and above 100.
/// An invisible AreaChart lies on top for the hover tooltip, its points on the same x positions.
/// A scale's top without a zero fraction: "100%", "5 MB/s", "10 Mbps" (the steps are whole numbers).
pub(crate) fn whole(s: &str) -> String {
    s.replace(".0 ", " ").replace(",0 ", " ").replace(".0%", "%")
}

/// The panel's chart: a faint grid at quarters, as Task Manager draws one, the scale's top written in its corner
/// (a rate chart's scale changes with the traffic, so it has to say what the top means), the curve, and an
/// invisible AreaChart on top for the hover tooltip.
#[allow(clippy::too_many_arguments)] // a chart's whole state, laid out once per frame
fn chart(
    drawing: Drawing,
    id: (&'static str, usize),
    series: Arc<Series>,
    seconds: Option<Arc<Vec<f32>>>,
    cache: PathCache,
    fmt: fn(f32) -> String,
    color: Hsla,
    pal: &crate::look::palette::Palette,
) -> AnyElement {
    let (top, span) = (series.max, series.span);
    // the tooltip names every second, also where the line is drawn thinned
    let hover = AreaChart::new(padded(seconds.as_deref().map_or(&series.values[..], |v| &v[..]), span))
        .id(id)
        // the x labels are hidden; they name each point for the tooltip
        .x(move |d: &Point| SharedString::from(text::seconds_ago(span - 1 - d.0)))
        .y(|d: &Point| d.1.unwrap_or(0.0))
        .linear()
        .stroke(gpui_kit::transparent_black())
        .fill(gpui_kit::transparent_black())
        .y_domain(0.0, top)
        .x_axis(false)
        .grid(false)
        .appear(false)
        .tooltip_value(move |d: &Point, _, _| match d.1 {
            Some(v) => SharedString::from(fmt(v)),
            None => SharedString::from(text::NO_VALUE),
        });
    let grid = v_flex()
        .absolute()
        .inset_0()
        .border_1()
        .border_color(pal.divider)
        .children((0..4).map(|i| {
            div()
                .flex_1()
                .when(i > 0, |el| el.border_t_1().border_color(pal.divider.opacity(0.5)))
        }));
    div()
        .relative()
        .size_full()
        .child(grid)
        .child(
            div()
                .absolute()
                .inset_0()
                .child(sparkline(series, color, drawing, cache, Shape::PANEL)),
        )
        .child(
            div()
                .absolute()
                .top_1()
                .left_1p5()
                .text_xs()
                .text_color(pal.text_tertiary)
                .child(whole(&fmt(top))),
        )
        .child(div().absolute().inset_0().child(hover))
        .into_any_element()
}

/// A byte count on a graphics-memory chart: its tooltip and the scale's top.
fn memory_bytes(v: f32) -> String {
    format::bytes(v as u64)
}

/// "used / total", or only what is in use while the total is not known.
fn memory_figure(used: u64, total: Option<u64>) -> String {
    match total {
        Some(total) => format::used_of_total(used, total),
        None => format::bytes(used),
    }
}

/// The GPU panel's graphics memory, as Task Manager's GPU page has it: the dedicated and the shared memory each with
/// what is in use out of its total, as a thin bar in a closed panel and as the hour's chart in an open one, scaled to
/// the total. When the dedicated memory is full and the GPU has moved on into the shared (`Usage::spills`), the
/// shared figure, bar and chart take the warning colour and a line says why.
fn memory_section(u: &Usage, charts: Option<&[MemoryChart; 2]>, expanded: bool, s: &PerfState, look: &Look, color: Hsla) -> AnyElement {
    let pal = &look.palette;
    let spills = u.spills();
    let rows = [
        (text::dedicated_gpu_memory_usage(), u.dedicated, u.dedicated_total, color, false),
        (text::shared_gpu_memory_usage(), u.shared, u.shared_total, if spills { look.metrics.warm } else { color }, spills),
    ];
    let sections = rows.into_iter().enumerate().map(|(i, (label, used, total, color, warn))| {
        let share = total.filter(|&t| t > 0).map(|t| (used as f64 / t as f64).clamp(0.0, 1.0) as f32);
        let head = h_flex()
            .justify_between()
            .items_end()
            .gap_2()
            .text_xs()
            .child(div().min_w_0().truncate().text_color(if warn { look.metrics.warm } else { pal.text_secondary }).child(label))
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .flex_none()
                    // a dot besides the colour: the warning is never the colour alone
                    .when(warn, |el| el.child(div().size(px(7.)).rounded_full().bg(look.metrics.warm)))
                    .child(
                        div()
                            .text_color(if warn { look.metrics.warm } else { pal.text })
                            .font_features(text::tabular_digits())
                            .child(memory_figure(used, total)),
                    ),
            );
        let body = match (expanded, charts, share) {
            (true, Some(c), _) => div()
                .h(px(80.))
                .child(chart(
                    s.drawing.clone(),
                    ("gpu-memory-chart", i),
                    c[i].series.clone(),
                    Some(c[i].seconds.clone()),
                    s.memory_caches[i].clone(),
                    memory_bytes,
                    color,
                    pal,
                ))
                .into_any_element(),
            (_, _, Some(share)) => div()
                .h(px(4.))
                .w_full()
                .rounded_full()
                .bg(pal.divider)
                .child(div().h_full().w(relative(share)).rounded_full().bg(color))
                .into_any_element(),
            _ => div().into_any_element(),
        };
        v_flex()
            .id(("gpu-memory", i))
            .gap_1()
            .child(head)
            .child(body)
            .when(warn, |el| {
                el.child(div().text_xs().text_color(look.metrics.warm).child(text::gpu_memory_spilled()))
                    .tooltip(move |window, cx| Tooltip::new(text::gpu_memory_spilled()).build(window, cx))
            })
            .into_any_element()
    });
    v_flex().gap_2().children(sections).into_any_element()
}

/// The lines Task Manager lists under the GPU charts: each kind of memory and both together, in use out of the total.
fn memory_lines(u: &Usage, look: &Look) -> Vec<AnyElement> {
    let (all_used, all_total) = u.all();
    let line = |label: &str, used: u64, total: Option<u64>, warn: bool| {
        div()
            .when(warn, |el| el.text_color(look.metrics.warm))
            .child(text::detail(label, &memory_figure(used, total)))
            .into_any_element()
    };
    vec![
        line(text::dedicated_gpu_memory(), u.dedicated, u.dedicated_total, false),
        line(text::shared_gpu_memory(), u.shared, u.shared_total, u.spills()),
        line(text::gpu_memory(), all_used, all_total, false),
    ]
}

fn panel(p: Panel, expanded: bool, size: ChartSize, s: &PerfState, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let (drawing, first, sheen) = (s.drawing.clone(), &s.first_data, s.sheen);
    let pal = &look.palette;
    let device = p.device;
    let memory = p.memory.as_ref().map(|u| {
        let charts = s.hour.filter(|h| expanded && h.device == device).and_then(|h| h.memory.as_ref());
        (memory_section(u, charts, expanded, s, look, p.color), memory_lines(u, look))
    });
    let (memory, memory_lines) = match memory {
        Some((section, lines)) => (Some(section), lines),
        None => (None, Vec::new()),
    };
    // a missing value is muted, as on the sidebar cards
    let value_color = if p.chart.is_some() {
        p.color
    } else {
        pal.text_tertiary
    };
    let height = size.chart_height(expanded);
    let body = match p.chart {
        Some(series) => div()
            .h(px(height))
            .child(chart(drawing, ("perf-chart", device.id()), series, p.seconds, p.cache, p.fmt, p.color, pal))
            .into_any_element(),
        // no minute to draw: still on its way (blocks), or this device has none (and the panel says so)
        None => div()
            .h(px(height))
            .child(match first {
                Body::Skeleton => crate::skeleton::plate(pal, sheen),
                Body::Blank => div().size_full().into_any_element(),
                Body::Stalled => empty::empty_state(pal, "icons/hourglass.svg", text::not_answered_yet().into(), None),
                _ => empty::empty_state(pal, "icons/chart-line.svg", text::no_data().into(), None),
            })
            .into_any_element(),
    };
    v_flex()
        .id(("perf-panel", device.id()))
        .h_full()
        .gap_2()
        .p_3()
        .rounded_lg()
        // a card on the page is a light wash, as Fluent's cards on Mica: the glass or Mica shows through it
        .bg(pal.tile_bg)
        .border_1()
        .border_color(if expanded {
            pal.selection_border
        } else {
            pal.border
        })
        .cursor_pointer()
        .hover(|s| s.bg(pal.tile_hover))
        .child(
            h_flex()
                .justify_between()
                .items_end()
                .child(
                    v_flex()
                        .min_w_0()
                        .child(div().text_xs().text_color(pal.text_secondary).child(p.label.to_uppercase()))
                        .when_some(p.subtitle, |el, name| {
                            el.child(div().text_sm().text_color(pal.text).truncate().child(name))
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .when(size == ChartSize::Small, |el| el.text_xl())
                        .when(size != ChartSize::Small, |el| el.text_2xl())
                        .text_color(value_color)
                        .child(p.value),
                ),
        )
        .child(body)
        .when_some(memory, |el, section| el.child(section))
        .when(expanded && !(p.details.is_empty() && memory_lines.is_empty()), |el| {
            el.child(
                h_flex()
                    .flex_wrap()
                    .gap_x_6()
                    .gap_y_1()
                    .text_sm()
                    .text_color(pal.text_secondary)
                    .children(memory_lines)
                    .children(p.details),
            )
        })
        .on_click(cx.listener(move |this, _, window, cx| this.toggle_panel(device, window, cx)))
        // a right click chooses the chart's size, for this card only
        .context_menu({
            let this = cx.entity().downgrade();
            move |menu, _, _| {
                ChartSize::ALL.iter().fold(menu.label(text::chart_size()), |menu, &choice| {
                    let this = this.clone();
                    menu.item(PopupMenuItem::new(choice.label()).checked(choice == size).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |t, cx| t.set_chart_size(device, choice, cx));
                    }))
                })
            }
        })
        .into_any_element()
}

// Leave room for the sidebar and the gaps. A wide window can fit more cards under the open one (#49).
fn closed_basis(size: ChartSize, width: f32, focused: bool) -> f32 {
    if !focused || size == ChartSize::Large {
        return size.basis();
    }
    let columns = ((width - 200.) / 360.).floor().clamp(2., 4.);
    size.basis().min(1. / columns)
}

pub fn render(
    s: PerfState,
    look: &Look,
    focus: &FocusHandle,
    cx: &mut Context<TaskManager>,
) -> AnyElement {
    let expanded = s.expanded;
    let mut panels = panels(&s, look);
    // Keep the selected device in view when the number of columns changes (#49).
    panels.sort_by_key(|p| Some(p.device) != expanded);
    // Each card starts from its size's share of the row (two medium cards a row, as always) and grows into what its
    // row leaves: the GPU card, last and alone in its row, takes the whole of it, as it always did, and a row of
    // mixed sizes never ends in a hole. An open panel takes the whole row.
    let items = panels
        .into_iter()
        .map(|p| {
            let open = expanded == Some(p.device);
            let size = s.sizes.get(&p.device.key()).copied().unwrap_or_default();
            let basis = if open { 1.0 } else { closed_basis(size, s.window_width, expanded.is_some()) };
            div()
                .p_1()
                .flex_basis(relative(basis))
                .flex_grow(1.)
                .min_w(px(if open { 0. } else { size.min_width() }))
                .child(panel(p, open, size, &s, look, cx))
                .into_any_element()
        })
        .collect::<Vec<_>>();
    // the whole machine's power, after the devices
    let mut items = items;
    // always the whole row: its legend and figures need the width
    let power_index = if expanded == Some(Device::Power) { 0 } else { items.len() };
    items.insert(power_index, {
        let open = expanded == Some(Device::Power);
        div()
            .p_1()
            .w_full()
            .child(crate::power::view::card(s.power, open, s.drawing.clone(), &s.first_data, s.sheen, look, cx))
            .into_any_element()
    });
    div()
        .id(("performance", expanded.map_or(0, |d| d.id() + 1)))
        .key_context(CONTEXT)
        .track_focus(focus)
        .on_action(cx.listener(|this, _: &Collapse, _, cx| this.collapse_panel(cx)))
        .size_full()
        .overflow_y_scroll()
        .p_2()
        // the cards of a row are as tall as its tallest, so a small card beside a medium one ends where it does
        .child(h_flex().flex_wrap().items_stretch().children(items))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{MemoryChart, PANEL_WIDTH_PX, RETAINED, decimated, padded};
    use crate::history::POINTS;

    #[test]
    fn a_memory_chart_is_scaled_to_the_total_not_to_the_peak() {
        let c = MemoryChart::of(vec![1.0e9, 2.0e9, 1.5e9], 16 * 1024 * 1024 * 1024);
        assert_eq!(c.series.max, 16.0 * 1024.0 * 1024.0 * 1024.0);
        assert_eq!(c.series.values, vec![1.0e9, 2.0e9, 1.5e9]);
        assert_eq!((c.series.span, c.series.bucket), (POINTS, 1));
        assert_eq!(c.seconds.len(), 3);
    }

    #[test]
    fn focused_cpu_uses_the_history_collected_so_far() {
        let mut history = super::Histories::default();
        for i in 1..=RETAINED + 1 {
            history.cpu.push((i % 100) as f32);
            if [1, POINTS, 90, RETAINED + 1].contains(&i) {
                let hour = super::Hour::of(&history, super::Device::Cpu, None).unwrap();
                assert_eq!(hour.series.unwrap().span, i.min(RETAINED).saturating_sub(1).max(POINTS));
                assert_eq!(hour.seconds.unwrap().last(), Some(&((i % 100) as f32)));
            }
        }
    }

    #[test]
    fn chart_sizes_read_back_and_medium_is_the_old_size() {
        use super::ChartSize;
        for s in ChartSize::ALL {
            assert_eq!(ChartSize::from_key(s.key()), Some(s));
        }
        assert_eq!(ChartSize::from_key("huge"), None);
        assert_eq!(ChartSize::default(), ChartSize::Medium);
        // the cards as they always were: 120 px closed, 200 px open, two a row
        assert_eq!((ChartSize::Medium.chart_height(false), ChartSize::Medium.chart_height(true)), (120., 200.));
        assert_eq!(ChartSize::Medium.basis(), 0.5);
        // each size is bigger than the one before it, closed and open
        for w in ChartSize::ALL.windows(2) {
            assert!(w[0].chart_height(false) < w[1].chart_height(false));
            assert!(w[0].chart_height(true) <= w[1].chart_height(true));
            assert!(w[0].basis() < w[1].basis());
        }
    }

    #[test]
    fn scale_tops_are_written_whole() {
        assert_eq!(super::whole("100.0%"), "100%");
        assert_eq!(super::whole("5.0 MB/s"), "5 MB/s");
        assert_eq!(super::whole("100,0 %"), "100 %");
        assert_eq!(super::whole("2.5 Mbps"), "2.5 Mbps");
    }

    #[test]
    fn a_short_history_is_padded_on_the_left() {
        let p = padded(&[1.0, 2.0], POINTS);
        assert_eq!(p.len(), POINTS);
        assert_eq!(p[0], (0, None));
        assert_eq!(p[POINTS - 2], (POINTS - 2, Some(1.0)));
        assert_eq!(p[POINTS - 1], (POINTS - 1, Some(2.0)));
    }

    #[test]
    fn a_full_history_is_kept_as_is() {
        let full: Vec<f32> = (0..POINTS).map(|i| i as f32).collect();
        let p = padded(&full, POINTS);
        assert!(p.iter().all(|(i, v)| *v == Some(*i as f32)));
        assert!(padded(&[], POINTS).iter().all(|(_, v)| v.is_none()));
    }

    #[test]
    fn an_hour_span_pads_to_the_hour_and_a_minute_span_keeps_the_newest() {
        let p = padded(&[1.0, 2.0], RETAINED);
        assert_eq!(p.len(), RETAINED);
        assert_eq!(p[RETAINED - 2], (RETAINED - 2, Some(1.0)));
        assert_eq!(p[RETAINED - 1], (RETAINED - 1, Some(2.0)));
        let hour: Vec<f32> = (0..70).map(|i| i as f32).collect();
        let p = padded(&hour, POINTS);
        assert_eq!(p.len(), POINTS);
        assert_eq!(p[0], (0, Some(10.0)));
    }

    #[test]
    fn the_hour_is_decimated_to_the_chart_width_keeping_its_peaks() {
        let mut hour: Vec<f32> = (0..RETAINED).map(|i| (i % 7) as f32).collect();
        hour[1000] = 99.0;
        let (d, bucket) = decimated(&hour, PANEL_WIDTH_PX);
        assert!(d.len() <= PANEL_WIDTH_PX, "{}", d.len());
        assert_eq!(bucket, RETAINED.div_ceil(PANEL_WIDTH_PX));
        assert_eq!(*d.first().unwrap(), hour[0]);
        assert_eq!(*d.last().unwrap(), *hour.last().unwrap());
        assert!(d.contains(&99.0), "the one-second spike survives thinning");
        // a minute is already narrower than its chart: drawn whole, one second a point
        let minute: Vec<f32> = (0..POINTS).map(|i| i as f32).collect();
        assert_eq!(decimated(&minute, PANEL_WIDTH_PX), (minute.clone(), 1));
    }

    #[test]
    fn buckets_are_counted_from_the_newest_point() {
        // A spike's bucket must not move when a second is appended: counted from the newest end, the
        // appended point joins the newest bucket and every earlier boundary stays put.
        let mut series: Vec<f32> = (0..100).map(|i| i as f32).collect();
        series[50] = 500.0;
        let (before, _) = decimated(&series, 10);
        series.push(100.0);
        let (after, _) = decimated(&series, 10);
        let bucket_of = |drawn: &[f32]| drawn.iter().position(|v| *v == 500.0).unwrap();
        assert_eq!(bucket_of(&before), bucket_of(&after), "the spike's bucket moved");
        assert_eq!(before.len(), after.len());
    }

    #[test]
    fn focusing_uses_spare_width_without_overriding_large_cards() {
        use super::{ChartSize::*, closed_basis};
        assert_eq!(closed_basis(Medium, 960., true), 0.5);
        assert_eq!(closed_basis(Medium, 1920., true), 0.25);
        assert_eq!(closed_basis(Medium, 1920., false), 0.5);
        assert_eq!(closed_basis(Large, 1920., true), 1.);
    }
}
