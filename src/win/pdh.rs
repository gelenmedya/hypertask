//! Machine-wide device load from Windows' performance counters (PDH): the counters Windows' own Task Manager and
//! Resource Monitor show, readable without administrator rights. One query, collected once per collector pass.
//!
//! Rates and percentages need two samples, so the first pass after start has none: every value is `None` until it
//! can be computed, and the interface shows "—" rather than a made-up zero.

use std::collections::HashMap;
use std::time::Instant;

use windows::Win32::System::Performance::{
    PDH_CSTATUS_INVALID_DATA, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA,
    PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::core::{HSTRING, PCWSTR};

/// Values above 100 are kept (a core boosting past its base speed reports more than 100 % performance).
const NOCAP100: u32 = 0x8000;

/// One physical disk's load, as Task Manager shows it on the disk's own panel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskLoad {
    /// Windows' number for the disk ("Disk 1").
    pub number: u32,
    /// The drive letters of its volumes, as the counter's instance names them ("1 C: E:").
    pub letters: Vec<char>,
    /// The share of time the disk was busy, 0..=100.
    pub active: f32,
    pub read_bps: u64,
    pub write_bps: u64,
    /// How long a transfer took on average, milliseconds.
    pub response_ms: f32,
}

/// One logical processor's load, named as the `Processor Information` counter names it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CoreLoad {
    pub group: u16,
    pub index: u16,
    /// Share of time not idle, 0..=100.
    pub load: f32,
}

/// One network adapter's traffic, bytes per second.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NicLoad {
    /// The counter's name for the adapter (its description, with a few characters Windows swaps for others).
    pub name: String,
    pub rx_bps: u64,
    pub tx_bps: u64,
}

/// One graphics adapter's memory in use, bytes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuMemory {
    /// The adapter's LUID as the counter writes it ("luid_0x00000000_0x0000d5f1_phys_0").
    pub adapter: String,
    pub dedicated: u64,
    pub shared: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceLoad {
    /// Each logical processor, in (group, index) order; empty until the counter has two samples.
    pub cores: Vec<CoreLoad>,
    /// Still listed by Windows but without a usable percentage this second (66).
    pub core_gaps: Vec<(u16, u16)>,
    /// Each network adapter by itself; `net_rx_bps` and `net_tx_bps` are these added up.
    pub nics: Vec<NicLoad>,
    /// Each graphics adapter's memory in use.
    pub gpu_memory: Vec<GpuMemory>,
    /// Each physical disk, by number; empty until the rates have two samples.
    pub disks: Vec<DiskLoad>,
    /// All network adapters together, bytes per second.
    pub net_rx_bps: Option<u64>,
    pub net_tx_bps: Option<u64>,
    /// The busiest GPU engine, 0..=100, as Task Manager's GPU figure.
    pub gpu: Option<f32>,
    /// The busiest engine on each adapter, by the counter's LUID and physical node.
    pub gpu_by_adapter: HashMap<String, f32>,
    /// The processors' current speed, MHz: the base frequency times the performance share.
    pub cpu_mhz: Option<u32>,
    /// Each process's GPU figure, 0..=100, as Task Manager's GPU column: its busiest engine. Processes that use
    /// no engine are not listed.
    pub gpu_by_pid: HashMap<u32, f32>,
}

pub struct Counters {
    query: PDH_HQUERY,
    disk_idle: Option<PDH_HCOUNTER>,
    disk_read: Option<PDH_HCOUNTER>,
    disk_write: Option<PDH_HCOUNTER>,
    disk_response: Option<PDH_HCOUNTER>,
    net_rx: Option<PDH_HCOUNTER>,
    net_tx: Option<PDH_HCOUNTER>,
    gpu: Option<PDH_HCOUNTER>,
    cpu_freq: Option<PDH_HCOUNTER>,
    cpu_perf: Option<PDH_HCOUNTER>,
    core_time: Option<PDH_HCOUNTER>,
    gpu_dedicated: Option<PDH_HCOUNTER>,
    gpu_shared: Option<PDH_HCOUNTER>,
    /// The adapters' byte totals at the last pass that found no network counters (see [`if_totals`]).
    if_last: Option<(Instant, Totals)>,
}

// The query is only ever used from the collector thread that made it.
unsafe impl Send for Counters {}

impl Counters {
    /// `None` when PDH can't be opened (its service broken or disabled): the devices then show "—".
    pub fn open() -> Option<Counters> {
        Self::query(false)
    }

    /// Closed to the tray, only collect the counters that go into the charts (48).
    pub fn history() -> Option<Counters> {
        Self::query(true)
    }

    fn query(history_only: bool) -> Option<Counters> {
        let mut query = PDH_HQUERY::default();
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            log::warn!("performance counters are unavailable");
            return None;
        }
        // A counter that does not exist on this machine (no GPU counters on some VMs) leaves only its own value empty.
        let add = |path: &str| {
            let mut c = PDH_HCOUNTER::default();
            let status = unsafe { PdhAddEnglishCounterW(query, &HSTRING::from(path), 0, &mut c) };
            if status == 0 {
                Some(c)
            } else {
                log::info!("counter {path} is unavailable (0x{status:08x})");
                None
            }
        };
        let detail = |path: &str| if history_only { None } else { add(path) };
        Some(Counters {
            disk_idle: add(r"\PhysicalDisk(*)\% Idle Time"),
            disk_read: detail(r"\PhysicalDisk(*)\Disk Read Bytes/sec"),
            disk_write: detail(r"\PhysicalDisk(*)\Disk Write Bytes/sec"),
            disk_response: detail(r"\PhysicalDisk(*)\Avg. Disk sec/Transfer"),
            net_rx: add(r"\Network Interface(*)\Bytes Received/sec"),
            net_tx: add(r"\Network Interface(*)\Bytes Sent/sec"),
            gpu: add(r"\GPU Engine(*)\Utilization Percentage"),
            cpu_freq: detail(r"\Processor Information(_Total)\Processor Frequency"),
            cpu_perf: detail(r"\Processor Information(_Total)\% Processor Performance"),
            core_time: add(r"\Processor Information(*)\% Processor Time"),
            gpu_dedicated: add(r"\GPU Adapter Memory(*)\Dedicated Usage"),
            gpu_shared: add(r"\GPU Adapter Memory(*)\Shared Usage"),
            if_last: None,
            query,
        })
    }

    pub fn sample(&mut self, history_only: bool) -> DeviceLoad {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return DeviceLoad::default();
        }
        let gpu = array(self.gpu);
        let (gpu_load, gpu_by_adapter) = gpu_loads(gpu.as_deref());
        // Reuse the same rate counters on minimize and restore. Skip details the charts never use (121).
        let detail = |counter| if history_only { None } else { counter };
        let freq = value(detail(self.cpu_freq), 0);
        let perf = value(detail(self.cpu_perf), NOCAP100);
        let (mut rx, mut tx) = (array(self.net_rx), array(self.net_tx));
        // On some machines Windows has no network counters while all others work: the page said "No data" there. The adapters' own
        // byte totals are read then. (The first pass of a healthy machine comes here too: a rate needs two samples.)
        if rx.as_ref().is_none_or(Vec::is_empty) {
            let now = (Instant::now(), if_totals());
            if let Some((then, last)) = &self.if_last {
                (rx, tx) = if_rates(last, &now.1, now.0.duration_since(*then).as_secs_f64());
            }
            self.if_last = Some(now);
        } else {
            self.if_last = None;
        }
        let mut core_gaps = Vec::new();
        let core_time = read_array(self.core_time, 0, Some(&mut |name| {
            if core_gaps.len() < 1024 && let Some(id) = core_instance(name) {
                core_gaps.push(id);
            }
        }));
        DeviceLoad {
            cores: cores(core_time),
            core_gaps,
            nics: nics(rx.as_deref(), tx.as_deref()),
            gpu_memory: gpu_memory(array(self.gpu_dedicated), array(self.gpu_shared)),
            disks: disks(
                array_with(self.disk_idle, NOCAP100),
                array(detail(self.disk_read)),
                array(detail(self.disk_write)),
                array(detail(self.disk_response)),
            ),
            net_rx_bps: rx.map(|v| to_u64(v.iter().map(|(_, x)| x).sum())),
            net_tx_bps: tx.map(|v| to_u64(v.iter().map(|(_, x)| x).sum())),
            gpu: gpu_load,
            gpu_by_adapter,
            cpu_mhz: freq.zip(perf).map(|(f, p)| (f * p / 100.0).round().max(0.0) as u32),
            gpu_by_pid: if history_only { HashMap::new() } else { gpu.as_deref().map(per_process).unwrap_or_default() },
        }
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

fn to_u64(v: f64) -> u64 {
    if v.is_finite() && v > 0.0 { v as u64 } else { 0 }
}

/// One counter's value; `None` while it has no valid sample (the first pass of a rate counter).
fn value(counter: Option<PDH_HCOUNTER>, extra: u32) -> Option<f64> {
    let mut v = PDH_FMT_COUNTERVALUE::default();
    let status =
        unsafe { PdhGetFormattedCounterValue(counter?, PDH_FMT(PDH_FMT_DOUBLE.0 | extra), None, &mut v) };
    (status == 0 && v.CStatus == 0).then_some(unsafe { v.Anonymous.doubleValue })
}

/// Every instance of a wildcard counter, by instance name. Instances come and go (a process starts using the GPU),
/// and PDH lists the current ones on each collection.
fn array(counter: Option<PDH_HCOUNTER>) -> Option<Vec<(String, f64)>> {
    array_with(counter, 0)
}

fn array_with(counter: Option<PDH_HCOUNTER>, extra: u32) -> Option<Vec<(String, f64)>> {
    read_array(counter, extra, None)
}

fn read_array(counter: Option<PDH_HCOUNTER>, extra: u32, mut gap: Option<&mut dyn FnMut(&str)>) -> Option<Vec<(String, f64)>> {
    let counter = counter?;
    let fmt = PDH_FMT(PDH_FMT_DOUBLE.0 | extra);
    let (mut size, mut count) = (0u32, 0u32);
    let status = unsafe { PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, None) };
    if status != PDH_MORE_DATA || size == 0 {
        return (status == 0).then(Vec::new);
    }
    // the names live in the same buffer, after the items
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let status = unsafe { PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, Some(items)) };
    if status != 0 {
        return None;
    }
    let items = unsafe { std::slice::from_raw_parts(items, count as usize) };
    Some(
        items
            .iter()
            .filter_map(|i| {
                let status = i.FmtValue.CStatus;
                let name = || unsafe { i.szName.to_string() }.unwrap_or_default();
                // An individual processor can have invalid data while its neighbours have readings. Keep its
                // name, never its value. A missing instance, on the other hand, really did leave the list (66).
                match status {
                    PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA => Some((name(), unsafe { i.FmtValue.Anonymous.doubleValue })),
                    PDH_CSTATUS_INVALID_DATA => {
                        if let Some(gap) = &mut gap {
                            gap(&name());
                        }
                        None
                    }
                    _ => None,
                }
            })
            .collect(),
    )
}

/// Task Manager's GPU figure: the per-process shares of each engine added up, and the busiest engine of any adapter.
/// An instance is named `pid_<n>_luid_<a>_<b>_phys_<p>_eng_<e>_engtype_<type>`; the engine is everything from `luid`.
fn gpu_loads(instances: Option<&[(String, f64)]>) -> (Option<f32>, HashMap<String, f32>) {
    let Some(instances) = instances else { return (None, HashMap::new()) };
    let mut engines: HashMap<&str, f64> = HashMap::new();
    for (name, v) in instances {
        let engine = name.find("luid_").map_or(name.as_str(), |i| &name[i..]);
        *engines.entry(engine).or_default() += v;
    }
    // Keep the busiest engine per adapter for Power as well as the busiest one overall for Performance.
    let mut busiest = 0.0f32;
    let mut adapters: HashMap<&str, f32> = HashMap::new();
    for (engine, total) in engines {
        let load = total.clamp(0.0, 100.0) as f32;
        busiest = busiest.max(load);
        if let Some((adapter, _)) = engine.split_once("_eng_") {
            let peak = adapters.entry(adapter).or_default();
            *peak = peak.max(load);
        }
    }
    (Some(busiest), adapters.into_iter().map(|(a, v)| (a.to_owned(), v)).collect())
}

/// A PhysicalDisk instance name: the disk's number, then its drive letters ("1 C: E:"); `_Total` is not a disk.
fn disk_instance(name: &str) -> Option<(u32, Vec<char>)> {
    let mut parts = name.split_whitespace();
    let number = parts.next()?.parse().ok()?;
    let letters = parts.filter_map(|p| p.strip_suffix(':')).filter_map(|l| l.chars().next()).collect();
    Some((number, letters))
}

/// The disks' counters put together by instance; a disk needs its active time to be listed.
fn disks(
    idle: Option<Vec<(String, f64)>>,
    read: Option<Vec<(String, f64)>>,
    write: Option<Vec<(String, f64)>>,
    response: Option<Vec<(String, f64)>>,
) -> Vec<DiskLoad> {
    let lookup = |v: &Option<Vec<(String, f64)>>, name: &str| {
        v.as_ref().and_then(|v| v.iter().find(|(n, _)| n == name).map(|(_, x)| *x)).unwrap_or(0.0)
    };
    let mut out: Vec<DiskLoad> = idle
        .iter()
        .flatten()
        .filter_map(|(name, idle)| {
            let (number, letters) = disk_instance(name)?;
            Some(DiskLoad {
                number,
                letters,
                active: (100.0 - idle).clamp(0.0, 100.0) as f32,
                read_bps: to_u64(lookup(&read, name)),
                write_bps: to_u64(lookup(&write, name)),
                response_ms: (lookup(&response, name) * 1000.0).max(0.0) as f32,
            })
        })
        .collect();
    out.sort_by_key(|d| d.number);
    out
}

/// A `Processor Information` instance name: "<group>,<index>". `_Total` and "<group>,_Total" are sums, not cores.
fn core_instance(name: &str) -> Option<(u16, u16)> {
    let (group, index) = name.split_once(',')?;
    Some((group.parse().ok()?, index.parse().ok()?))
}

/// The cores in order. A machine has at most a few hundred; the cap keeps a misbehaving counter from growing a list.
fn cores(instances: Option<Vec<(String, f64)>>) -> Vec<CoreLoad> {
    let mut out: Vec<CoreLoad> = instances
        .iter()
        .flatten()
        .filter_map(|(name, v)| {
            let (group, index) = core_instance(name)?;
            Some(CoreLoad { group, index, load: (*v).clamp(0.0, 100.0) as f32 })
        })
        .take(1024)
        .collect();
    out.sort_by_key(|c| (c.group, c.index));
    out
}

/// The adapters' received and sent counters put together by instance name; an adapter needs its received counter to
/// be listed (the sent one is 0 when missing). The sum Windows lists as "_Total" does not exist here: callers add up.
fn nics(rx: Option<&[(String, f64)]>, tx: Option<&[(String, f64)]>) -> Vec<NicLoad> {
    let sent = |name: &str| {
        tx.and_then(|v| v.iter().find(|(n, _)| n == name)).map_or(0, |(_, x)| to_u64(*x))
    };
    let mut out: Vec<NicLoad> = rx
        .into_iter()
        .flatten()
        .take(256)
        .map(|(name, v)| NicLoad { name: name.clone(), rx_bps: to_u64(*v), tx_bps: sent(name) })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// An adapter's description as the counters write it.
fn counter_name(description: &str) -> String {
    description.chars().map(|c| match c { '(' => '[', ')' => ']', '#' | '/' | '\\' => '_', c => c }).collect()
}

/// Bytes received and sent, by adapter name.
type Totals = HashMap<String, (u64, u64)>;

/// The bytes each network card has received and sent since it came up. Only real cards: what goes through a tunnel or a virtual
/// switch goes through a card as well.
fn if_totals() -> Totals {
    use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    let mut out = HashMap::new();
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) }.0 != 0 || table.is_null() {
        return out;
    }
    // SAFETY: Windows made the table and says how many rows it has; it is freed below, after the last use.
    let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
    for row in rows {
        // bit 0: a hardware interface; bit 1: a filter's view of one, with the same bytes again
        if row.InterfaceAndOperStatusFlags._bitfield & 0b11 != 0b01 {
            continue;
        }
        let end = row.Description.iter().position(|&c| c == 0).unwrap_or(row.Description.len());
        out.insert(counter_name(&String::from_utf16_lossy(&row.Description[..end])), (row.InOctets, row.OutOctets));
    }
    unsafe { FreeMibTable(table.cast()) };
    out
}

type Rates = Option<Vec<(String, f64)>>;

/// Received and sent bytes per second between two readings of [`if_totals`]. A card that was not there before has no rate yet; one
/// whose total went back (it was reset) counts as 0.
fn if_rates(last: &Totals, now: &Totals, secs: f64) -> (Rates, Rates) {
    if now.is_empty() || secs <= 0.0 {
        return (None, None);
    }
    let both = || now.iter().filter_map(|(name, n)| last.get(name).map(|l| (name, l, n)));
    let rate = |a: u64, b: u64| b.saturating_sub(a) as f64 / secs;
    (
        Some(both().map(|(name, l, n)| (name.clone(), rate(l.0, n.0))).collect()),
        Some(both().map(|(name, l, n)| (name.clone(), rate(l.1, n.1))).collect()),
    )
}

/// Dedicated and shared memory in use per adapter; an adapter needs its dedicated counter to be listed.
fn gpu_memory(dedicated: Option<Vec<(String, f64)>>, shared: Option<Vec<(String, f64)>>) -> Vec<GpuMemory> {
    let shared_of = |name: &str| {
        shared.as_ref().and_then(|v| v.iter().find(|(n, _)| n == name)).map_or(0, |(_, x)| to_u64(*x))
    };
    let mut out: Vec<GpuMemory> = dedicated
        .iter()
        .flatten()
        .take(64)
        .map(|(name, v)| GpuMemory { adapter: name.clone(), dedicated: to_u64(*v), shared: shared_of(name) })
        .collect();
    out.sort_by(|a, b| a.adapter.cmp(&b.adapter));
    out
}

/// The busiest engine of each process: `pid_<n>_` starts every engine instance's name.
fn per_process(instances: &[(String, f64)]) -> HashMap<u32, f32> {
    let mut out: HashMap<u32, f32> = HashMap::new();
    for (name, v) in instances {
        let Some(pid) = name.strip_prefix("pid_").and_then(|r| r.split('_').next()).and_then(|p| p.parse().ok()) else {
            continue;
        };
        if *v > 0.0 {
            let e = out.entry(pid).or_default();
            *e = e.max((*v as f32).clamp(0.0, 100.0));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gpu_figure_is_the_busiest_engine_over_all_processes() {
        let i = |n: &str, v: f64| (n.to_string(), v);
        let v = [
            i("pid_10_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 20.0),
            i("pid_11_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 15.0),
            i("pid_10_luid_0x0_0x1_phys_0_eng_3_engtype_VideoDecode", 30.0),
        ];
        assert_eq!(gpu_loads(Some(&v)).0, Some(35.0));
        assert_eq!(gpu_loads(Some(&[])).0, Some(0.0));
        assert_eq!(gpu_loads(None).0, None);
        assert_eq!(gpu_loads(Some(&[i("pid_1_luid_x_eng_0", 250.0)])).0, Some(100.0));
    }

    #[test]
    fn each_adapter_gets_its_own_busiest_engine() {
        let v = [
            ("pid_1_luid_0x0_0x1_phys_0_eng_0_engtype_3D".into(), 60.0),
            ("pid_2_luid_0x0_0x1_phys_0_eng_0_engtype_3D".into(), 45.0),
            ("pid_1_luid_0x0_0x2_phys_0_eng_0_engtype_3D".into(), 15.0),
            ("pid_1_luid_0x0_0x2_phys_0_eng_1_engtype_Copy".into(), 25.0),
        ];
        let (overall, cards) = gpu_loads(Some(&v));
        assert_eq!(overall, Some(100.0));
        assert_eq!(cards["luid_0x0_0x1_phys_0"], 100.0);
        assert_eq!(cards["luid_0x0_0x2_phys_0"], 25.0);
    }

    #[test]
    fn disk_instances_name_their_number_and_letters() {
        assert_eq!(disk_instance("1 C: E:"), Some((1, vec!['C', 'E'])));
        assert_eq!(disk_instance("0"), Some((0, vec![])));
        assert_eq!(disk_instance("_Total"), None);
        let i = |n: &str, v: f64| Some(vec![(n.to_string(), v)]);
        let d = disks(i("1 C:", 75.0), i("1 C:", 2048.0), None, i("1 C:", 0.004));
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].number, d[0].active, d[0].read_bps, d[0].write_bps), (1, 25.0, 2048, 0));
        assert!((d[0].response_ms - 4.0).abs() < 0.01);
    }

    #[test]
    fn each_process_gets_its_busiest_engine() {
        let i = |n: &str, v: f64| (n.to_string(), v);
        let m = per_process(&[
            i("pid_10_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 20.0),
            i("pid_10_luid_0x0_0x1_phys_0_eng_3_engtype_VideoDecode", 30.0),
            i("pid_11_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 0.0),
            i("garbage", 50.0),
        ]);
        assert_eq!(m.get(&10), Some(&30.0));
        assert_eq!(m.get(&11), None);
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn core_instances_are_group_and_index() {
        assert_eq!(core_instance("0,3"), Some((0, 3)));
        assert_eq!(core_instance("1,12"), Some((1, 12)));
        assert_eq!(core_instance("_Total"), None);
        assert_eq!(core_instance("0,_Total"), None);
        let i = |n: &str, v: f64| (n.to_string(), v);
        let c = cores(Some(vec![i("0,10", 5.0), i("_Total", 9.0), i("0,2", 150.0), i("0,_Total", 8.0), i("0,3", -1.0)]));
        assert_eq!(
            c,
            vec![
                CoreLoad { group: 0, index: 2, load: 100.0 },
                CoreLoad { group: 0, index: 3, load: 0.0 },
                CoreLoad { group: 0, index: 10, load: 5.0 },
            ]
        );
        assert!(cores(None).is_empty());
    }

    #[test]
    fn each_adapter_has_its_own_rates() {
        let i = |n: &str, v: f64| (n.to_string(), v);
        let rx = [i("Wi-Fi", 1500.0), i("Ethernet", 20.0)];
        let tx = [i("Wi-Fi", 300.0)];
        let n = nics(Some(&rx), Some(&tx));
        assert_eq!(
            n,
            vec![
                NicLoad { name: "Ethernet".into(), rx_bps: 20, tx_bps: 0 },
                NicLoad { name: "Wi-Fi".into(), rx_bps: 1500, tx_bps: 300 },
            ]
        );
        assert!(nics(None, Some(&tx)).is_empty());
    }

    #[test]
    fn gpu_memory_is_paired_by_adapter() {
        let i = |n: &str, v: f64| (n.to_string(), v);
        let m = gpu_memory(
            Some(vec![i("luid_0x0_0x2_phys_0", 2.0e9), i("luid_0x0_0x1_phys_0", 5.0e8)]),
            Some(vec![i("luid_0x0_0x2_phys_0", 1.0e8)]),
        );
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].adapter.as_str(), m[0].dedicated, m[0].shared), ("luid_0x0_0x1_phys_0", 500_000_000, 0));
        assert_eq!((m[1].dedicated, m[1].shared), (2_000_000_000, 100_000_000));
        assert!(gpu_memory(None, Some(vec![i("x", 1.0)])).is_empty());
    }

    #[test]
    fn rates_come_from_the_adapters_totals_when_there_are_no_counters() {
        let t = |v: &[(&str, u64, u64)]| v.iter().map(|&(n, r, s)| (n.to_string(), (r, s))).collect::<HashMap<_, _>>();
        let last = t(&[("Wi-Fi", 1000, 500), ("Reset", 9000, 9000)]);
        let now = t(&[("Wi-Fi", 5000, 700), ("Reset", 10, 10), ("New", 77, 77)]);
        let (rx, tx) = if_rates(&last, &now, 2.0);
        assert_eq!(
            nics(rx.as_deref(), tx.as_deref()),
            vec![NicLoad { name: "Reset".into(), rx_bps: 0, tx_bps: 0 }, NicLoad { name: "Wi-Fi".into(), rx_bps: 2000, tx_bps: 100 }]
        );
        assert_eq!(if_rates(&last, &t(&[]), 1.0), (None, None));
        assert_eq!(counter_name("Intel(R) Wi-Fi 6 #2"), "Intel[R] Wi-Fi 6 _2");
    }

    #[test]
    fn minimized_charts_still_read_adapter_totals_without_network_counters() {
        let mut c = Counters::open().expect("PDH");
        c.net_rx = None;
        c.net_tx = None;
        let history = c.sample(true);
        assert!(history.cpu_mhz.is_none() && history.gpu_by_pid.is_empty());
        assert!(c.if_last.is_some(), "the next rate needs the minimized reading (121)");
    }

    #[test]
    fn the_cards_named_from_their_totals_are_those_of_the_counters() {
        let mut c = Counters::open().expect("PDH");
        c.sample(false);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let counters: Vec<String> = c.sample(false).nics.into_iter().map(|n| n.name).collect();
        let totals = if_totals();
        println!("{counters:?}\n{totals:?}");
        assert!(totals.values().any(|t| t.0 > 0) || counters.is_empty());
        assert!(totals.iter().filter(|(_, t)| t.0 > 0).all(|(n, _)| counters.is_empty() || counters.contains(n)));
    }

    #[test]
    fn a_second_sample_gives_values() {
        let mut c = Counters::open().expect("PDH");
        let first = c.sample(false);
        assert!(first.disks.iter().all(|d| d.read_bps == 0), "a rate needs two samples");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let s = c.sample(false);
        assert!(!s.disks.is_empty());
        assert!(s.net_rx_bps.is_some());
        assert!(!s.cores.is_empty(), "no per-core counters");
        assert!(s.cores.iter().all(|c| (0.0..=100.0).contains(&c.load)));
        assert!(s.cpu_mhz.is_some_and(|m| m > 100), "{:?}", s.cpu_mhz);
    }
}
