//! The background collector: one thread that refreshes system data on a fixed interval and
//! publishes immutable snapshots. Nothing here runs on the UI thread, so a slow system call
//! (a hung process, a handle we cannot open) delays the next snapshot, never the window.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::snapshot::{ProcInfo, ProcKey, Snapshot};
use crate::win::{appinfo, disketw, netetw, pdh, sysproc};

pub const INTERVAL: Duration = Duration::from_secs(1);

/// Starts the collector thread. The channel holds at most a couple of snapshots: when the UI
/// falls behind, new snapshots are dropped rather than queued, so it always catches up to
/// fresh data instead of replaying stale ones. The thread ends when the receiver is dropped.
pub fn spawn() -> mpsc::Receiver<Arc<Snapshot>> {
    let (mut tx, rx) = mpsc::channel::<Arc<Snapshot>>(1);
    // The Processes menu tells the collector the remembered rules changed over this handoff, when its save
    // lands; the collector never stats the file, so a slow or roaming profile cannot stall a pass.
    let rules_rx = crate::rules::channel();
    thread::Builder::new()
        .name("hypertask-collector".into())
        .spawn(move || {
            let mut state = Collector::new(rules_rx);
            loop {
                let started = Instant::now();
                // A panic inside one pass (a bug or an odd process) must not kill data collection.
                match catch_unwind(AssertUnwindSafe(|| state.collect())) {
                    Ok(snap) => match tx.try_send(Arc::new(snap)) {
                        Ok(()) => {}
                        Err(e) if e.is_full() => log::debug!("UI is behind, snapshot dropped"),
                        Err(_) => break, // the window is gone
                    },
                    Err(_) => {
                        log::error!("collection pass panicked; starting over with a fresh state");
                        state = Collector::new(crate::rules::channel());
                    }
                }
                thread::sleep(INTERVAL.saturating_sub(started.elapsed()));
            }
        })
        .expect("spawn collector thread");
    rx
}

struct Collector {
    /// The previous pass's counters, for turning totals into rates. A process is matched by PID and creation time,
    /// so a reused PID starts from zero instead of inheriting another process's numbers.
    prev: HashMap<ProcKey, (u64, u64)>,
    /// Executable paths, read once per process: opening a process is the slow part.
    paths: HashMap<ProcKey, Option<Arc<PathBuf>>>,
    /// Descriptions by program: many processes share one (a browser's dozens), and each is read once.
    descriptions: HashMap<Arc<PathBuf>, Option<Arc<str>>>,
    windir: PathBuf,
    prev_system: Option<(u64, u64, u64)>,
    last_refresh: Option<Instant>,
    buf: Vec<u64>,
    counters: Option<pdh::Counters>,
    /// The per-process network trace runs: only as administrator.
    net: bool,
    /// Per-app rules from `rules.toml`, read once at start and replaced when the menu's save lands.
    rules: crate::rules::RuleBook,
    /// The menu's saves, taken once a pass; its slot is shared with `crate::rules` for the app's lifetime.
    rules_rx: crate::rules::RulesRx,
    /// Leak hints over the passes this collector has seen.
    leaks: crate::leaks::LeakWatch,
    /// The per-process disk I/O trace runs: only as administrator.
    disk: bool,
}

impl Collector {
    fn new(rules_rx: crate::rules::RulesRx) -> Self {
        let elevated = crate::win::shell::is_elevated();
        Self {
            prev: HashMap::new(),
            paths: HashMap::new(),
            descriptions: HashMap::new(),
            windir: std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from),
            prev_system: None,
            last_refresh: None,
            buf: Vec::new(),
            counters: pdh::Counters::open(),
            net: elevated
                && netetw::start()
                    .map_err(|e| log::warn!("per-process network traffic: {e}"))
                    .is_ok(),
            rules: crate::rules::RuleBook::new(crate::rules::saved().unwrap_or_else(crate::rules::loaded)),
            rules_rx,
            leaks: crate::leaks::LeakWatch::new(),
            disk: elevated
                && disketw::start()
                    .map_err(|e| log::warn!("per-process disk I/O: {e}"))
                    .is_ok(),
        }
    }

    /// Apply the remembered per-app rules. A process whose rule is not on it yet is planned again, at a
    /// pace that slows after the first few refusals (see `RuleBook`), so a starting process gets its rule
    /// promptly and a permanent refusal costs little; a refusal is logged once per process. A rule that
    /// applied is not put on again until its program's rule changes. Priority first: efficiency mode sets
    /// the idle class itself, so it goes last and wins. Opening a process per unapplied match is the
    /// collector's existing cost class.
    fn apply_rules(&mut self, procs: &[ProcInfo]) {
        if let Some(rules) = crate::rules::take(&self.rules_rx) {
            self.rules.set_rules(rules);
        }
        if self.rules.is_empty() {
            return;
        }
        let rows: Vec<(ProcKey, &str)> = procs.iter().map(|p| (p.key(), p.name.as_str())).collect();
        for (key, rule) in self.rules.plan(&rows) {
            let mut failed: Option<String> = None;
            if let Some(priority) = rule.priority
                && let Err(e) = crate::win::process::set_priority(key, priority.into())
            {
                failed = Some(format!("priority: {e}"));
            }
            if rule.efficiency
                && let Err(e) = crate::win::process::set_efficiency(key, true)
            {
                failed = Some(match failed {
                    Some(prior) => format!("{prior}; efficiency: {e}"),
                    None => format!("efficiency: {e}"),
                });
            }
            // logged once per process per rule: a refusal that never ends (an elevated or
            // protected process of the same name) must not write a line a second for as long
            // as it lives; the book slows its retry to once in thirty passes after a few
            match failed {
                None => self.rules.done(key, rule),
                Some(why) => {
                    if self.rules.refused(key, &rule) {
                        log::warn!("the rule for {} could not be applied to pid {}: {why}", rule.name, key.pid);
                    }
                }
            }
=======
            disk: elevated
                && disketw::start()
                    .map_err(|e| log::warn!("per-process disk I/O: {e}"))
                    .is_ok(),
>>>>>>> 5f0bef1 (feat(win): track per-process disk I/O via Microsoft-Windows-Kernel-Disk ETW)
        }
    }

    fn collect(&mut self) -> Snapshot {
        let started = Instant::now();
        let disk_active = self.disk && disketw::is_active();
        let raw = if disk_active {
            match sysproc::processes_and_threads(&mut self.buf) {
                Ok((r, threads_map)) => {
                    disketw::update_threads(threads_map);
                    r
                }
                Err(e) => {
                    log::warn!("reading the process list failed: {e}");
                    Vec::new()
                }
            }
        } else {
            match sysproc::processes(&mut self.buf) {
                Ok(r) => r,
                Err(e) => {
                    log::warn!("reading the process list failed: {e}");
                    Vec::new()
                }
            }
        };
        let system = sysproc::system_times();
        let (mem_total, mem_avail) = sysproc::memory().unwrap_or_default();
        let devices = self.counters.as_mut().map(|c| c.sample()).unwrap_or_default();
        let commit = sysproc::commit_and_cache();
        let windows = appinfo::window_pids();
        let net = self.net.then(netetw::take);
        let disk = disk_active.then(disketw::take);

        // I/O counters are totals; turn the difference since the previous pass into a rate.
        let now = Instant::now();
        let secs = self
            .last_refresh
            .map(|t| now.duration_since(t).as_secs_f64())
            .filter(|s| *s > 0.05);
        self.last_refresh = Some(now);

        // Kernel time includes idle time, so kernel + user is every core's wall time: a process's share of it is its
        // share of the whole machine, which is what the CPU column shows.
        let (busy, machine) = match (self.prev_system, system) {
            (Some((pi, pk, pu)), Some((i, k, u))) => {
                let machine = (k + u).saturating_sub(pk + pu);
                (machine.saturating_sub(i.saturating_sub(pi)), machine)
            }
            _ => (0, 0),
        };
        self.prev_system = system;
        let share = |ticks: u64| {
            if machine == 0 {
                0.0
            } else {
                (ticks as f64 / machine as f64 * 100.0).clamp(0.0, 100.0) as f32
            }
        };

        let mut prev = HashMap::with_capacity(raw.len());
        let mut threads = 0u32;
        let mut procs = Vec::with_capacity(raw.len());
        let mut leak_rows = Vec::with_capacity(raw.len());
        for r in raw {
            let key = ProcKey {
                pid: r.pid,
                start_time: r.create_time,
            };
            threads = threads.saturating_add(r.threads);
            let (cpu_ticks, io_bytes) = match self.prev.get(&key) {
                Some(&(c, io)) => (r.cpu_time.saturating_sub(c), r.io_bytes.saturating_sub(io)),
                None => (0, 0),
            };
            prev.insert(key, (r.cpu_time, r.io_bytes));
            // Idle and System own no executable file.
            let exe = if r.pid <= 4 {
                None
            } else {
                self.paths
                    .entry(key)
                    .or_insert_with(|| sysproc::image_path(r.pid).map(Arc::new))
                    .clone()
            };
            let description = exe.as_ref().and_then(|e| {
                self.descriptions
                    .entry(e.clone())
                    .or_insert_with(|| appinfo::file_description(e).map(Arc::from))
                    .clone()
            });
            // Idle and System have no program file but are not services: Task Manager lists them as Windows'.
            let windows_component = appinfo::is_windows_component(exe.as_deref().map(|p| p.as_path()), &self.windir);
            leak_rows.push(crate::leaks::Obs {
                key,
                pid: r.pid,
                parent: r.parent,
                start_time: r.create_time,
                cpu_time: r.cpu_time,
                handles: r.handles,
                exe: exe.clone(),
            });
            procs.push(ProcInfo {
                pid: r.pid,
                parent: r.parent,
                name: r.name,
                description,
                has_window: windows.contains(&r.pid),
                // Only idle-priority processes can be in efficiency mode, and the few there are asked. Where Windows
                // can't tell (Windows 10), the idle priority efficiency mode sets is taken as the sign.
                efficiency: r.base_priority == 4
                    && r.pid > 4
                    && crate::win::process::in_efficiency_mode(r.pid).unwrap_or(true),
                windows_component,
                exe,
                start_time: r.create_time,
                // The idle process's "CPU" is the unused share of the machine; as in Task Manager's Processes tab it
                // is not shown as load (a red 95 % on it would read as a busy process).
                cpu: if r.pid == 0 { 0.0 } else { share(cpu_ticks) },
                memory: r.private_ws,
                gpu: devices.gpu_by_pid.get(&r.pid).copied().unwrap_or(0.0),
                net_bps: net.as_ref().map(|m| match (m.get(&r.pid), secs) {
                    (Some((sent, received)), Some(s)) => ((sent + received) as f64 * 8.0 / s) as u64,
                    _ => 0,
                }),
                io_bps: match secs {
                    Some(s) => (io_bytes as f64 / s) as u64,
                    None => 0,
                },
                // Set from the whole pass below, once every process is known.
                leak: None,
                disk_bps: disk.as_ref().map(|m| match (m.get(&r.pid), secs) {
                    (Some(&bytes), Some(s)) => (bytes as f64 / s) as u64,
                    _ => 0,
                }),
            });
        }
        self.paths.retain(|k, _| prev.contains_key(k));
        // programs no process runs any more
        let live: std::collections::HashSet<&Arc<PathBuf>> = procs.iter().filter_map(|p| p.exe.as_ref()).collect();
        self.descriptions.retain(|k, _| live.contains(k));
        self.prev = prev;
        self.apply_rules(&procs);

        let findings = self.leaks.observe(now, &leak_rows);
        if !findings.is_empty() {
            for p in &mut procs {
                p.leak = findings.get(&p.key()).copied();
            }
        }

        Snapshot {
            taken: now,
            procs,
            threads,
            net_per_process: self.net,
            disk_per_process: disk_active,
            cpu_total: share(busy),
            mem_used: mem_total.saturating_sub(mem_avail),
            mem_total,
            devices,
            mem_committed: commit.map(|(c, l, _)| (c, l)),
            mem_cached: commit.map(|(_, _, cache)| cache),
            uptime_secs: sysproc::uptime_secs(),
            collect_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "diagnostic: prints live data"]
    fn print_live_sample() {
        let mut c = Collector::new(crate::rules::channel());
        c.collect();
        std::thread::sleep(Duration::from_millis(1500));
        let s = c.collect();
        let mut by_cpu: Vec<_> = s.procs.iter().collect();
        by_cpu.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap());
        for p in by_cpu.iter().take(5) {
            println!(
                "cpu {:>6.2} mem {:>12} pid {:>6} {} exe={:?}",
                p.cpu, p.memory, p.pid, p.name, p.exe
            );
        }
        let with_exe = s.procs.iter().filter(|p| p.exe.is_some()).count();
        println!(
            "total {} with exe {} cpu_total {}",
            s.procs.len(),
            with_exe,
            s.cpu_total
        );
        for _ in 0..3 {
            std::thread::sleep(Duration::from_secs(1));
            let s = c.collect();
            let sum: f32 = s.procs.iter().filter(|p| p.pid != 0).map(|p| p.cpu).sum();
            println!("sum procs {sum:.2} total {:.2}", s.cpu_total);
        }
        for p in s
            .procs
            .iter()
            .filter(|p| p.name == "bash.exe" || p.name == "AnyDesk.exe")
            .take(3)
        {
            println!("check pid {} mem {} exe {:?}", p.pid, p.memory, p.exe);
        }
    }
}
