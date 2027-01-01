//! The last hour of a metric, one point per collector pass, kept on the UI side so a chart never recomputes it.
//! Charts show the last minute (`POINTS`); an expanded Performance panel shows the whole retained hour.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::app::Device;
use crate::chart::sparkline::Series;
use crate::format;
use crate::snapshot::Snapshot;
use crate::win::pdh::CoreLoad;

/// One minute at one snapshot a second: what the sidebar cards and the collapsed panels chart.
pub const POINTS: usize = 60;
/// What a flowing minute chart is given: one second more than it spans. Until the line has moved its step, that second
/// covers the left edge, which otherwise stood empty for a moment after every sample (65).
pub const DRAWN: usize = POINTS + 1;
/// How many seconds of history are kept in memory: an hour per device (3600 `f32`, already nothing).
pub const RETAINED: usize = 60 * 60;

/// The network chart never scales below this, so an idle network is a flat line at the bottom, not magnified noise.
pub const NET_FLOOR: f64 = 1_000_000.0; // 1 Mbit/s, in bits per second

#[derive(Clone, Debug, Default)]
pub struct History {
    points: VecDeque<f32>,
    missing: bool,
}

impl History {
    pub fn push(&mut self, v: f32) {
        self.missing = false;
        if self.points.len() == RETAINED {
            self.points.pop_front();
        }
        self.points.push_back(v);
    }

    // A failed query keeps the history, but its last good point is no longer a live reading or a load warning.
    fn sample(&mut self, value: Option<f32>) {
        if let Some(v) = value {
            self.push(v);
        } else {
            self.missing = true;
        }
    }

    /// Oldest first.
    pub fn iter(&self) -> impl Iterator<Item = f32> + '_ {
        self.points.iter().copied()
    }

    /// The newest `n` points, oldest first.
    pub fn last_n(&self, n: usize) -> Vec<f32> {
        let skip = self.points.len().saturating_sub(n);
        self.points.iter().skip(skip).copied().collect()
    }

    pub fn last(&self) -> Option<f32> {
        if self.missing { None } else { self.points.back().copied() }
    }

    /// 0 when empty.
    pub fn max(&self) -> f32 {
        self.iter().fold(0.0, f32::max)
    }

    /// The largest of the newest `n` points, 0 when empty: a minute chart scales to its own peak, so a spike
    /// an hour old cannot flatten it.
    pub fn last_n_max(&self, n: usize) -> f32 {
        self.points.iter().rev().take(n).fold(0.0, |a, &b| a.max(b))
    }
}

/// The top of a rate chart: the smallest 1, 2 or 5 × 10ⁿ at or above `max`, never below `floor`. A fixed set of steps
/// keeps the scale from jumping with every small change in traffic.
pub fn nice_ceiling(max: f64, floor: f64) -> f64 {
    if !max.is_finite() || max <= floor {
        return floor;
    }
    let base = 10f64.powi(max.log10().floor() as i32);
    [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|m| m * base)
        .find(|&v| v >= max)
        .unwrap_or(10.0 * base)
}

/// What a sidebar card or a Performance panel shows for one device: the latest value, the minute as a chart with
/// its scale, and how a point of the chart reads in a tooltip. `chart` is `None` while the device has no data yet
/// (or none at all, as a machine without GPU counters): the card then shows "—", never an invented zero. The hour
/// is not built here: `reading` runs for every device on every frame, so the full series is made only by
/// [`Histories::hour`] for the panel that is open.
#[derive(Clone)]
pub struct Reading {
    pub value: String,
    pub chart: Option<Arc<Series>>,
    pub fmt: fn(f32) -> String,
}

/// One logical processor's last minute, built once per sample while the grid is open (66).
#[derive(Clone, Debug)]
pub struct CoreChart {
    pub group: u16,
    pub index: u16,
    pub series: Arc<Series>,
}

static EMPTY: History = History { points: VecDeque::new(), missing: false };

#[derive(Clone, Default)]
pub struct ChartData {
    pub histories: Histories,
    pub power: crate::power::view::PowerPanel,
}

/// A panel can be opened during a Ctrl hold or Freeze all. Keep its hour and the Power panel
/// on the same sample as the cards, while the collector and the power log keep recording.
#[derive(Default)]
pub struct ChartHistory {
    pub shown: ChartData,
    while_paused: Option<Box<ChartData>>,
}

impl ChartHistory {
    pub fn recording(&mut self) -> &mut ChartData {
        self.while_paused.as_deref_mut().unwrap_or(&mut self.shown)
    }

    pub fn paused(&self) -> bool {
        self.while_paused.is_some()
    }

    pub fn set_paused(&mut self, paused: bool) {
        if paused {
            self.while_paused.get_or_insert_with(|| Box::new(self.shown.clone()));
        } else if let Some(recorded) = self.while_paused.take() {
            self.shown = *recorded;
        }
    }
}

/// Every device's retained hour.
#[derive(Clone, Debug, Default)]
pub struct Histories {
    pub cpu: History,
    pub mem: History,
    /// Each disk's active time, by its number.
    pub disks: std::collections::HashMap<u32, History>,
    /// Bits per second, received + sent.
    pub net: History,
    pub gpu: History,
    /// An index can repeat in another group, and a processor can go offline without the count changing (66).
    cores: BTreeMap<(u16, u16), History>,
    /// A pass without counters keeps the histories but has no current values to show.
    cores_available: bool,
    /// Each network adapter's minute, by the counter's name for it.
    #[allow(dead_code)]
    pub nics: std::collections::HashMap<String, NicHistory>,
    /// Each graphics adapter's memory in use, bytes, by the counter's name for it.
    pub gpu_memory: std::collections::HashMap<String, GpuMemoryHistory>,
}

/// One graphics adapter's dedicated and shared memory in use, in bytes.
#[derive(Clone, Debug, Default)]
pub struct GpuMemoryHistory {
    pub dedicated: History,
    pub shared: History,
}

/// One adapter's received and sent bits per second.
#[derive(Clone, Debug, Default)]
pub struct NicHistory {
    #[allow(dead_code)]
    pub rx: History,
    #[allow(dead_code)]
    pub tx: History,
}

impl Histories {
    pub fn push(&mut self, s: &Snapshot) {
        self.cpu.push(s.cpu_total);
        let memory = if s.mem_total > 0 {
            Some((s.mem_used as f64 / s.mem_total as f64 * 100.0) as f32)
        } else {
            None
        };
        self.mem.sample(memory);
        let d = &s.devices;
        // A failed query also returns an empty list. Wait for disk readings before retiring a drive.
        if d.disks.is_empty() {
            for h in self.disks.values_mut() {
                h.sample(None);
            }
        } else {
            for disk in &d.disks {
                self.disks.entry(disk.number).or_default().push(disk.active);
            }
            self.disks.retain(|n, _| d.disks.iter().any(|disk| disk.number == *n));
        }
        let traffic = d.net_rx_bps.zip(d.net_tx_bps);
        self.net.sample(traffic.map(|(rx, tx)| rx.saturating_add(tx).saturating_mul(8) as f32));
        self.gpu.sample(d.gpu);
        self.push_cores(&d.cores, &d.core_gaps);
        for nic in &d.nics {
            let h = self.nics.entry(nic.name.clone()).or_default();
            h.rx.push(nic.rx_bps.saturating_mul(8) as f32);
            h.tx.push(nic.tx_bps.saturating_mul(8) as f32);
        }
        // an adapter taken out leaves the list
        self.nics.retain(|n, _| d.nics.iter().any(|nic| nic.name == *n));
        for m in &d.gpu_memory {
            let h = self.gpu_memory.entry(m.adapter.clone()).or_default();
            h.dedicated.push(m.dedicated as f32);
            h.shared.push(m.shared as f32);
        }
        // an adapter that is gone (a card in an external enclosure unplugged) leaves the list; a pass with no memory
        // counters at all keeps what there is, as the other lists do
        if !d.gpu_memory.is_empty() {
            self.gpu_memory.retain(|a, _| d.gpu_memory.iter().any(|m| m.adapter == *a));
        }
    }

    fn push_cores(&mut self, loads: &[CoreLoad], gaps: &[(u16, u16)]) {
        let readings = loads
            .iter()
            .filter(|c| (0.0..=100.0).contains(&c.load))
            .map(|c| ((c.group, c.index), c.load));
        self.cores_available = readings.clone().next().is_some();
        if !self.cores_available {
            return;
        }
        // A missing second takes its own space in the minute. Dropping its key would erase the whole
        // history and move every following tile. The renderer leaves a non-finite column blank (66).
        let readings = readings.chain(gaps.iter().map(|&key| (key, f32::NAN)));
        // PDH normally returns the same processors in order. Append in place without allocating a map every second (66).
        if self.cores.keys().copied().eq(readings.clone().map(|(key, _)| key)) {
            for (h, (_, load)) in self.cores.values_mut().zip(readings) {
                h.push(load);
            }
        } else {
            let current: BTreeMap<_, _> = readings.collect();
            self.cores.retain(|key, _| current.contains_key(key));
            for (key, load) in current {
                self.cores.entry(key).or_default().push(load);
            }
        }
    }

    /// The device's history and how its rate charts scale: a fixed top for percent devices, and for the network
    /// the nice ceiling over the peak asked for (`peak` of the points being drawn, so each chart scales to what
    /// it shows: the minute's peak for `reading`, the hour's for `hour`).
    fn scaled(&self, device: Device, peak: impl Fn(&History) -> f32) -> (&History, fn(f32) -> String, f32) {
        fn percent(v: f32) -> String {
            format::percent(v)
        }
        fn bits(v: f32) -> String {
            format::bits(v as u64)
        }
        match device {
            Device::Cpu => (&self.cpu, percent, 100.0),
            Device::Memory => (&self.mem, percent, 100.0),
            Device::Gpu => (&self.gpu, percent, 100.0),
            // the disk's active time, as Task Manager charts it
            Device::Disk(n) => match self.disks.get(&n) {
                Some(h) => (h, percent, 100.0),
                None => (&EMPTY, percent, 100.0),
            },
            Device::Network => (&self.net, bits, nice_ceiling(peak(&self.net) as f64, NET_FLOOR) as f32),
            // the Power panel keeps its own history (`power::view::PowerPanel`)
            Device::Power => (&EMPTY, percent, 100.0),
        }
    }

    pub fn reading(&self, device: Device) -> Reading {
        let (h, fmt, top) = self.scaled(device, |h| h.last_n_max(POINTS));
        Reading {
            value: h.last().map_or_else(|| crate::text::NO_VALUE.into(), fmt),
            chart: h.last().is_some().then(|| Arc::new(Series { values: h.last_n(DRAWN), max: top, span: POINTS, bucket: 1 })),
            fmt,
        }
    }

    /// Each processor still listed by Windows gets a tile. The grid steps once a second, so it needs no
    /// extra point for the sliding left edge (66).
    pub fn core_charts(&self) -> Vec<CoreChart> {
        if !self.cores_available {
            return Vec::new();
        }
        self.cores
            .iter()
            .map(|(&(group, index), h)| CoreChart {
                group,
                index,
                series: Arc::new(Series { values: h.last_n(POINTS), max: 100.0, span: POINTS, bucket: 1 }),
            })
            .collect()
    }

    /// Every retained point with the hour's own scale, for a panel opened full width; `None` while the device has
    /// no data, as [`Histories::reading`]. Built on demand: copying the hour for every device on every frame
    /// would cost far more than the one open panel ever draws.
    pub fn hour(&self, device: Device) -> Option<(Vec<f32>, f32)> {
        let (h, _, top) = self.scaled(device, History::max);
        h.last().is_some().then(|| (h.iter().collect(), top))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_hour_oldest_first() {
        let mut h = History::default();
        for i in 0..RETAINED + 10 {
            h.push(i as f32);
        }
        assert_eq!(h.iter().count(), RETAINED);
        assert_eq!(h.iter().next(), Some(10.0));
        assert_eq!(h.iter().last(), Some((RETAINED + 9) as f32));
        assert_eq!(h.last(), Some((RETAINED + 9) as f32));
        assert_eq!(h.max(), (RETAINED + 9) as f32);
    }

    #[test]
    fn the_reading_charts_the_last_minute_and_the_hour_is_kept() {
        let mut hs = Histories::default();
        for i in 0..90 {
            hs.cpu.push(i as f32);
        }
        let r = hs.reading(Device::Cpu);
        let minute = r.chart.unwrap().values.clone();
        // the minute, and the second that is just leaving on the left
        assert_eq!(minute.len(), DRAWN);
        assert_eq!(minute[0], 29.0);
        let (hour, _) = hs.hour(Device::Cpu).unwrap();
        assert_eq!(hour.len(), 90);
        assert_eq!(hour[0], 0.0);
    }

    #[test]
    fn a_spike_an_hour_ago_scales_the_hour_but_not_the_minute() {
        let mut hs = Histories::default();
        hs.net.push(200_000_000.0);
        for _ in 0..POINTS {
            hs.net.push(2_000_000.0);
        }
        // the minute's own peak is 2 Mbit/s, so its chart tops at 2e6; the hour saw 200 Mbit/s, so its
        // chart tops at 2e8 — each chart scales to the points it draws
        assert_eq!(hs.reading(Device::Network).chart.unwrap().max, 2_000_000.0);
        assert_eq!(hs.hour(Device::Network).unwrap().1, 200_000_000.0);
        assert!(hs.hour(Device::Gpu).is_none());
    }

    #[test]
    fn a_short_history_has_only_its_points() {
        let mut h = History::default();
        h.push(3.0);
        h.push(1.0);
        assert_eq!(h.iter().collect::<Vec<_>>(), vec![3.0, 1.0]);
        assert_eq!(h.max(), 3.0);
    }

    #[test]
    fn empty_history_has_no_points() {
        assert_eq!(History::default().iter().count(), 0);
        assert_eq!(History::default().max(), 0.0);
        assert_eq!(History::default().last(), None);
    }

    #[test]
    fn a_device_without_data_has_no_chart() {
        let h = Histories::default();
        let r = h.reading(Device::Gpu);
        assert!(r.chart.is_none());
        assert_eq!(r.value, crate::text::NO_VALUE);
    }

    #[test]
    fn rate_charts_scale_to_a_nice_ceiling() {
        let mut h = Histories::default();
        h.disks.entry(1).or_default().push(30.0);
        let r = h.reading(Device::Disk(1));
        assert_eq!((r.chart.unwrap().max, r.value.as_str()), (100.0, "30.0%"));
        assert!(h.reading(Device::Disk(7)).chart.is_none());
        h.net.push(10.0);
        assert_eq!(h.reading(Device::Network).chart.unwrap().max, NET_FLOOR as f32);
    }

    #[test]
    fn a_failed_disk_query_does_not_erase_the_hour_or_show_the_last_load() {
        use crate::win::pdh::{DeviceLoad, DiskLoad};
        let disk = |number, active| DiskLoad { number, active, ..Default::default() };
        let mut h = Histories::default();
        h.push(&snapshot_with(DeviceLoad { disks: vec![disk(0, 80.), disk(1, 50.)], ..Default::default() }));
        h.push(&snapshot_with(DeviceLoad::default()));
        assert!(h.hour(Device::Disk(0)).is_none());
        assert!(h.reading(Device::Disk(0)).chart.is_none());

        h.push(&snapshot_with(DeviceLoad { disks: vec![disk(0, 15.)], ..Default::default() }));
        assert_eq!(h.hour(Device::Disk(0)).unwrap().0, [80., 15.]);
        assert!(!h.disks.contains_key(&1));
    }

    fn snapshot_with(devices: crate::win::pdh::DeviceLoad) -> Snapshot {
        Snapshot {
            taken: std::time::Instant::now(),
            procs: Vec::new(),
            threads: 0,
            handles: 0,
            net_per_process: false,
            cpu_total: 0.0,
            mem_used: 0,
            mem_total: 0,
            devices,
            mem_committed: None,
            mem_cached: None,
            uptime_secs: 0,
            collect_ms: 0,
            power: Default::default(),
        }
    }

    #[test]
    fn missing_counters_hide_the_last_load_until_a_new_reading_arrives() {
        use crate::win::pdh::DeviceLoad;
        let mut h = Histories::default();
        let mut snap = snapshot_with(DeviceLoad {
            gpu: Some(99.0), net_rx_bps: Some(125_000), net_tx_bps: Some(0), ..Default::default()
        });
        snap.mem_total = 100;
        snap.mem_used = 50;
        h.push(&snap);
        h.push(&snapshot_with(DeviceLoad::default()));
        for device in [Device::Gpu, Device::Network, Device::Memory] {
            let reading = h.reading(device);
            assert_eq!(reading.value, crate::text::NO_VALUE);
            assert!(reading.chart.is_none());
            assert!(h.hour(device).is_none());
        }
        assert_eq!(h.gpu.last(), None);
        assert_eq!(h.mem.last(), None);

        snap.devices.gpu = Some(0.0);
        snap.devices.net_rx_bps = Some(0);
        snap.mem_used = 0;
        h.push(&snap);
        for (device, first) in [(Device::Gpu, 99.0), (Device::Network, 1_000_000.0), (Device::Memory, 50.0)] {
            assert_eq!(h.reading(device).chart.unwrap().values, [first, 0.0]);
        }
    }

    #[test]
    fn a_small_network_packet_is_distinct_from_an_idle_second() {
        let mut h = Histories::default();
        let mut snap = snapshot_with(crate::win::pdh::DeviceLoad {
            net_rx_bps: Some(60),
            net_tx_bps: Some(0),
            ..Default::default()
        });
        h.push(&snap);
        assert_eq!(h.reading(Device::Network).value, "<1 Kbps");
        snap.devices.net_rx_bps = Some(0);
        h.push(&snap);
        assert_eq!(h.reading(Device::Network).value, "0 Kbps");
    }

    #[test]
    fn reopening_a_paused_panel_keeps_the_same_samples_until_resume() {
        use crate::perf::Hour;
        use crate::win::hwinfo::Hardware;
        use crate::win::pdh::DeviceLoad;

        let mut charts = ChartHistory::default();
        let hw = Hardware::default();
        let record = |charts: &mut ChartHistory, cpu, gpu, watts, second| {
            let mut snap = snapshot_with(DeviceLoad { gpu: Some(gpu), ..Default::default() });
            snap.cpu_total = cpu;
            snap.power.cpu_package = Some(watts);
            let data = charts.recording();
            data.histories.push(&snap);
            data.power.sample(&snap, Some(&hw), snap.taken, second);
        };
        let reopen = |charts: &ChartHistory| {
            Hour::of(&charts.shown.histories, Device::Cpu, None).unwrap().seconds.unwrap()
        };

        record(&mut charts, 12.0, 20.0, 5.0, 120);
        charts.set_paused(true);
        charts.recording().power.usb = Some(crate::win::usb::UsbPower { declared_w: 2.5, ..Default::default() });
        record(&mut charts, 90.0, 80.0, 45.0, 180);
        assert_eq!(reopen(&charts).as_slice(), &[12.0]);
        assert_eq!(charts.shown.histories.gpu.last(), Some(20.0));
        let power = charts.shown.power.now.as_ref().unwrap();
        assert_eq!((power.measured, power.usb_declared), (5.0, None));
        assert_eq!(charts.recording().power.log.current().unwrap().minute, 3);

        charts.set_paused(false);
        assert_eq!(reopen(&charts).as_slice(), &[12.0, 90.0]);
        assert_eq!(charts.shown.histories.gpu.last(), Some(80.0));
        let power = charts.shown.power.now.as_ref().unwrap();
        assert_eq!((power.measured, power.usb_declared), (45.0, Some(2.5)));
    }

    #[test]
    fn per_core_adapter_and_gpu_memory_minutes_are_kept() {
        use crate::win::pdh::{CoreLoad, DeviceLoad, GpuMemory, NicLoad};
        let core = |index, load| CoreLoad { group: 0, index, load };
        let nic = |name: &str, rx, tx| NicLoad { name: name.into(), rx_bps: rx, tx_bps: tx };
        let mut h = Histories::default();
        h.push(&snapshot_with(DeviceLoad {
            cores: vec![core(0, 10.0), core(1, 20.0)],
            nics: vec![nic("Wi-Fi", 100, 50), nic("Ethernet", 1, 2)],
            gpu_memory: vec![
                GpuMemory { adapter: "a".into(), dedicated: 300, shared: 5 },
                GpuMemory { adapter: "b".into(), dedicated: 200, shared: 1 },
            ],
            ..Default::default()
        }));
        assert_eq!(h.cores.len(), 2);
        assert_eq!(h.cores[&(0, 1)].last(), Some(20.0));
        // bits per second
        assert_eq!(h.nics["Wi-Fi"].rx.last(), Some(800.0));
        assert_eq!(h.nics["Wi-Fi"].tx.last(), Some(400.0));
        assert_eq!((h.gpu_memory["a"].dedicated.last(), h.gpu_memory["a"].shared.last()), (Some(300.0), Some(5.0)));
        assert_eq!((h.gpu_memory["b"].dedicated.last(), h.gpu_memory["b"].shared.last()), (Some(200.0), Some(1.0)));
        // a pass without per-core values keeps the lists; an adapter that is gone leaves
        h.push(&snapshot_with(DeviceLoad { nics: vec![nic("Wi-Fi", 0, 0)], ..Default::default() }));
        assert_eq!(h.cores.len(), 2);
        assert_eq!(h.cores[&(0, 0)].iter().count(), 1);
        assert_eq!(h.nics.len(), 1);
        assert_eq!(h.nics["Wi-Fi"].rx.iter().count(), 2);
        // an adapter that is gone leaves the memory lists; a pass without memory counters keeps them
        h.push(&snapshot_with(DeviceLoad {
            gpu_memory: vec![GpuMemory { adapter: "a".into(), dedicated: 1, shared: 1 }],
            ..Default::default()
        }));
        assert_eq!(h.gpu_memory.len(), 1);
        assert_eq!(h.gpu_memory["a"].dedicated.iter().count(), 2);
        h.push(&snapshot_with(DeviceLoad::default()));
        assert_eq!(h.gpu_memory.len(), 1);
        // a processor taken offline leaves the list
        h.push(&snapshot_with(DeviceLoad { cores: vec![core(0, 1.0)], ..Default::default() }));
        assert_eq!(h.cores.len(), 1);
    }

    #[test]
    fn core_charts_follow_the_processor_across_groups_and_changes_in_the_list() {
        use crate::win::pdh::DeviceLoad;
        let core = |group, index, load| CoreLoad { group, index, load };
        let mut h = Histories::default();
        let first = vec![core(1, 2, 40.), core(0, 2, 70.)];
        h.push(&snapshot_with(DeviceLoad { cores: first, ..Default::default() }));
        let frozen = h.core_charts();
        let next = vec![core(0, 10, 23.), core(1, 2, 50.)];
        h.push(&snapshot_with(DeviceLoad { cores: next, ..Default::default() }));
        let charts = h.core_charts();
        assert_eq!(charts.iter().map(|c| (c.group, c.index)).collect::<Vec<_>>(), [(0, 10), (1, 2)]);
        assert_eq!(charts[0].series.values, [23.]);
        assert_eq!(charts[1].series.values, [40., 50.]);
        assert_eq!(frozen[0].series.values, [70.]);
        assert_eq!(frozen[1].series.values, [40.]);
    }

    #[test]
    fn a_counter_gap_keeps_the_tile_and_its_history_until_the_processor_leaves() {
        use crate::win::pdh::DeviceLoad;
        let core = |index, load| CoreLoad { group: 0, index, load };
        let mut h = Histories::default();
        h.push(&snapshot_with(DeviceLoad { cores: vec![core(0, 10.), core(1, 20.)], ..Default::default() }));
        h.push(&snapshot_with(DeviceLoad { cores: vec![core(1, 30.)], core_gaps: vec![(0, 0)], ..Default::default() }));
        let charts = h.core_charts();
        assert_eq!(charts.len(), 2);
        assert_eq!(charts[0].index, 0);
        assert_eq!(charts[0].series.values[0], 10.);
        assert!(charts[0].series.values[1].is_nan());
        assert_eq!(charts[1].series.values, [20., 30.]);
        h.push(&snapshot_with(DeviceLoad { cores: vec![core(0, 40.)], ..Default::default() }));
        let charts = h.core_charts();
        assert_eq!(charts.len(), 1);
        assert_eq!(charts[0].series.values.len(), 3);
        assert_eq!(charts[0].series.values[2], 40.);
    }

    #[test]
    fn a_wholly_unavailable_sample_hides_the_grid_and_preserves_previous_readings() {
        use crate::win::pdh::DeviceLoad;
        let core = |index, load| CoreLoad { group: 0, index, load };
        let mut h = Histories::default();
        h.push(&snapshot_with(DeviceLoad { cores: vec![core(0, 10.), core(1, 20.)], ..Default::default() }));
        h.push(&snapshot_with(DeviceLoad { core_gaps: vec![(0, 0), (0, 1)], ..Default::default() }));
        assert!(h.core_charts().is_empty());
        h.push(&snapshot_with(DeviceLoad { cores: vec![core(0, 0.), core(1, 30.)], ..Default::default() }));
        let charts = h.core_charts();
        assert_eq!(charts[0].series.values, [10., 0.]);
        assert_eq!(charts[1].series.values, [20., 30.]);
    }

    #[test]
    fn core_charts_keep_a_minute_on_one_scale_and_skip_missing_readings() {
        use crate::win::pdh::DeviceLoad;
        let core = |load| CoreLoad { group: 0, index: 0, load };
        let mut h = Histories::default();
        for i in 0..=POINTS {
            h.push(&snapshot_with(DeviceLoad { cores: vec![core(i as f32)], ..Default::default() }));
        }
        for loads in [vec![], vec![core(f32::NAN), core(f32::INFINITY), core(-1.), core(101.)]] {
            h.push(&snapshot_with(DeviceLoad { cores: loads, ..Default::default() }));
            assert!(h.core_charts().is_empty());
        }
        h.push(&snapshot_with(DeviceLoad { cores: vec![core(100.)], ..Default::default() }));
        let charts = h.core_charts();
        let series = &charts[0].series;
        assert_eq!((series.max, series.span, series.bucket), (100., POINTS, 1));
        assert_eq!(series.values.len(), POINTS);
        assert_eq!(series.values.first(), Some(&2.));
        assert_eq!(series.values.last(), Some(&100.));
    }

    #[test]
    fn nice_steps() {
        assert_eq!(nice_ceiling(3.2e6, 1e6), 5e6);
        assert_eq!(nice_ceiling(5e6, 1e6), 5e6);
        assert_eq!(nice_ceiling(5.1e6, 1e6), 1e7);
        assert_eq!(nice_ceiling(1.1e7, 1e6), 2e7);
        assert_eq!(nice_ceiling(1.5e8, 1e6), 2e8);
    }

    #[test]
    fn all_zero_uses_the_floor() {
        assert_eq!(nice_ceiling(0.0, NET_FLOOR), NET_FLOOR);
        assert_eq!(nice_ceiling(f64::NAN, NET_FLOOR), NET_FLOOR);
        assert_eq!(nice_ceiling(-5.0, NET_FLOOR), NET_FLOOR);
        assert_eq!(nice_ceiling(f64::INFINITY, NET_FLOOR), NET_FLOOR);
    }
}
