//! The last half minute of each process's CPU and memory, for the little charts in the table's cells. Kept on the UI
//! side from the snapshots the table is given, one point per snapshot: a process that is gone is dropped at once, so
//! the store is never larger than the list of processes, and each one holds at most `SPAN` points.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use super::model::{RowKey, app_key};
use crate::chart::sparkline::Series;
use crate::snapshot::{ProcKey, Snapshot};

/// Half a minute at one snapshot a second.
pub const SPAN: usize = 30;

/// A row's cell: which of its numbers a chart shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Metric {
    Cpu,
    Memory,
}

#[derive(Debug, Default)]
struct Trend {
    cpu: VecDeque<f32>,
    mem: VecDeque<f32>,
    /// The snapshot this was last fed from; what is behind is dropped.
    seen: u64,
}

impl Trend {
    fn push(&mut self, cpu: f32, mem: u64, seen: u64) {
        if self.cpu.len() == SPAN {
            self.cpu.pop_front();
            self.mem.pop_front();
        }
        self.cpu.push_back(cpu);
        self.mem.push_back(mem as f32);
        self.seen = seen;
    }
}

#[derive(Debug, Default)]
pub struct Trends {
    by_proc: HashMap<ProcKey, Trend>,
    /// A program's processes added up, as its row in the By type view is.
    by_app: HashMap<String, Trend>,
    /// Counts the snapshots fed in; a chart built from an older count is out of date.
    generation: u64,
}

impl Trends {
    /// Takes one snapshot in.
    pub fn push(&mut self, snap: &Snapshot) {
        self.generation += 1;
        let gen_ = self.generation;
        let mut apps: HashMap<String, (f32, u64)> = HashMap::new();
        for p in &snap.procs {
            self.by_proc.entry(p.key()).or_default().push(p.cpu, p.memory, gen_);
            let sum = apps.entry(app_key(p)).or_default();
            sum.0 += p.cpu;
            sum.1 += p.memory;
        }
        for (app, (cpu, mem)) in apps {
            self.by_app.entry(app).or_default().push(cpu.min(100.0), mem, gen_);
        }
        self.by_proc.retain(|_, t| t.seen == gen_);
        self.by_app.retain(|_, t| t.seen == gen_);
    }

    /// The chart of a row's number, `None` while there is not yet a line to draw (a process's first second) or for a
    /// section's heading.
    pub fn series(&self, key: &RowKey, metric: Metric) -> Option<Arc<Series>> {
        let t = match key {
            RowKey::Proc(k) => self.by_proc.get(k)?,
            RowKey::App(app) => self.by_app.get(app)?,
            RowKey::Section(_) => return None,
        };
        let mut values: Vec<f32> = match metric {
            Metric::Cpu => t.cpu.iter().copied().collect(),
            Metric::Memory => t.mem.iter().copied().collect(),
        };
        if values.len() < 2 {
            return None;
        }
        if metric == Metric::Memory {
            // memory hardly ever falls to nothing: the chart starts at the half minute's lowest, so a slow climb or a
            // leak shows as a slope and not as a flat line near the top
            let low = values.iter().copied().filter(|v| v.is_finite()).fold(f32::MAX, f32::min);
            values.iter_mut().for_each(|v| *v = (*v - low).max(0.0));
        }
        Some(Arc::new(Series { max: scale(metric, &values), values, span: SPAN, bucket: 1 }))
    }
}

/// The top of a cell's chart: its own peak with a little room, never below a floor that keeps a quiet process's
/// noise from filling the cell. The cell has no axis, so what it shows is the shape of the last half minute. A memory
/// chart is measured from the lowest point (see `Trends::series`).
pub fn scale(metric: Metric, values: &[f32]) -> f32 {
    let peak = values.iter().copied().filter(|v| v.is_finite()).fold(0.0, f32::max);
    let floor = match metric {
        // two percent of the machine
        Metric::Cpu => 2.0,
        // a range of 4 MB: a change smaller than that is noise
        Metric::Memory => 4.0 * 1024.0 * 1024.0,
    };
    (peak * 1.1).max(floor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::model::Kind;
    use crate::snapshot::ProcInfo;

    fn proc(pid: u32, exe: &str, cpu: f32, mem: u64) -> ProcInfo {
        ProcInfo {
            pid,
            parent: None,
            name: format!("p{pid}.exe"),
            exe: Some(Arc::new(exe.into())),
            description: None,
            efficiency: false,
            has_window: false,
            windows_component: false,
            start_time: pid as u64,
            cpu,
            memory: mem,
            io_bps: 0,
            disk_bps: None,
            gpu: 0.0,
            net_bps: None,
            io_read_bps: 0,
            io_write_bps: 0,
            handles: 0,
            page_faults: 0,
            private_bytes: 0,
            pagefile_bytes: 0,
            threads: 1,
            base_priority: 8,
            leak: None,
        }
    }

    fn snap(procs: Vec<ProcInfo>) -> Snapshot {
        Snapshot {
            taken: std::time::Instant::now(),
            procs,
            threads: 0,
            handles: 0,
            net_per_process: false,
            disk_per_process: false,
            cpu_total: 0.0,
            mem_used: 0,
            mem_total: 0,
            devices: Default::default(),
            mem_committed: None,
            mem_cached: None,
            uptime_secs: 0,
            collect_ms: 0,
        }
    }

    #[test]
    fn a_process_needs_two_seconds_before_it_has_a_line() {
        let mut t = Trends::default();
        let key = RowKey::Proc(proc(1, "c:\\a.exe", 0.0, 0).key());
        t.push(&snap(vec![proc(1, "c:\\a.exe", 1.0, 100)]));
        assert!(t.series(&key, Metric::Cpu).is_none());
        t.push(&snap(vec![proc(1, "c:\\a.exe", 2.0, 100)]));
        let s = t.series(&key, Metric::Cpu).unwrap();
        assert_eq!((s.values.clone(), s.span), (vec![1.0, 2.0], SPAN));
    }

    #[test]
    fn only_the_last_half_minute_is_kept() {
        let mut t = Trends::default();
        for i in 0..SPAN + 10 {
            t.push(&snap(vec![proc(1, "c:\\a.exe", i as f32, 0)]));
        }
        let s = t.series(&RowKey::Proc(proc(1, "c:\\a.exe", 0.0, 0).key()), Metric::Cpu).unwrap();
        assert_eq!(s.values.len(), SPAN);
        assert_eq!(s.values[0], 10.0);
    }

    #[test]
    fn a_process_that_ended_leaves_nothing_behind() {
        let mut t = Trends::default();
        t.push(&snap(vec![proc(1, "c:\\a.exe", 1.0, 1), proc(2, "c:\\b.exe", 1.0, 1)]));
        t.push(&snap(vec![proc(1, "c:\\a.exe", 1.0, 1)]));
        assert_eq!((t.by_proc.len(), t.by_app.len()), (1, 1));
    }

    #[test]
    fn a_program_charts_its_processes_added_up() {
        let mut t = Trends::default();
        for _ in 0..2 {
            t.push(&snap(vec![proc(1, "c:\\A.exe", 3.0, 10), proc(2, "c:\\a.exe", 4.0, 20)]));
        }
        let s = t.series(&RowKey::App("c:\\a.exe".into()), Metric::Cpu).unwrap();
        assert_eq!(s.values, vec![7.0, 7.0]);
        // memory is drawn from the lowest point of the half minute: all of it equal is a flat line at the bottom
        let m = t.series(&RowKey::App("c:\\a.exe".into()), Metric::Memory).unwrap();
        assert_eq!(m.values, vec![0.0, 0.0]);
    }

    #[test]
    fn a_memory_chart_starts_at_the_lowest_point_of_the_half_minute() {
        let mut t = Trends::default();
        let key = RowKey::Proc(proc(1, "c:\\a.exe", 0.0, 0).key());
        for mem in [500_000_000u64, 502_000_000, 510_000_000] {
            t.push(&snap(vec![proc(1, "c:\\a.exe", 1.0, mem)]));
        }
        let m = t.series(&key, Metric::Memory).unwrap();
        assert_eq!(m.values, vec![0.0, 2_000_000.0, 10_000_000.0]);
        // CPU keeps its zero line
        let c = t.series(&key, Metric::Cpu).unwrap();
        assert_eq!(c.values, vec![1.0, 1.0, 1.0]);
    }

    #[test]
    fn a_heading_has_no_chart() {
        let mut t = Trends::default();
        for _ in 0..2 {
            t.push(&snap(vec![proc(1, "c:\\a.exe", 1.0, 1)]));
        }
        assert!(t.series(&RowKey::Section(Kind::App), Metric::Cpu).is_none());
    }

    #[test]
    fn the_scale_has_a_floor_and_some_room_above_the_peak() {
        assert_eq!(scale(Metric::Cpu, &[0.0, 0.1]), 2.0);
        assert!((scale(Metric::Cpu, &[10.0, 50.0]) - 55.0).abs() < 1e-4);
        assert_eq!(scale(Metric::Memory, &[1.0]), 4.0 * 1024.0 * 1024.0);
        assert_eq!(scale(Metric::Cpu, &[f32::NAN, 1.0]), 2.0);
    }
}
