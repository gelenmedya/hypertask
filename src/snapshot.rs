//! Immutable data the collector hands to the UI. The UI never queries the system itself:
//! it only draws the latest snapshot it was given.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// One process as seen by one collection pass.
// The widened counters (handles, faults, private bytes, the read/write split) are read by the optional columns, the
// inspector and the leak detector of the next steps; they are collected now so those steps add no system call.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub exe: Option<Arc<PathBuf>>,
    /// The program's own name from its version resource ("Google Chrome"), shown in place of the file name where
    /// the table shows applications.
    pub description: Option<Arc<str>>,
    /// Efficiency mode is on (EcoQoS): Task Manager's green leaf.
    pub efficiency: bool,
    /// The process has a window the user can switch to: it is an app, in Task Manager's words.
    pub has_window: bool,
    /// Its program is part of Windows (in the Windows folder, or not readable at all unelevated).
    pub windows_component: bool,
    /// Process creation time as a FILETIME (100 ns ticks since 1601). Together with the PID it identifies
    /// a process: PIDs are reused, so actions check this before touching a PID.
    pub start_time: u64,
    /// Share of the whole machine, 0..=100 (not per core).
    pub cpu: f32,
    /// Private working set, bytes: what Windows' Task Manager shows as a process's memory.
    pub memory: u64,
    /// Bytes read + written per second over the last interval, through files, devices and pipes: not only the disk.
    pub io_bps: u64,
    /// Disk bytes read + written per second from ETW; `None` unelevated.
    pub disk_bps: Option<u64>,
    /// The process's busiest GPU engine, 0..=100.
    pub gpu: f32,
    /// Bits per second sent + received; `None` unelevated, where Windows doesn't let them be counted.
    pub net_bps: Option<u64>,
    /// Bytes read and written per second over the last interval; they add up to `io_bps`.
    pub io_read_bps: u64,
    pub io_write_bps: u64,
    pub handles: u32,
    /// Page faults since the process started.
    pub page_faults: u64,
    /// Private bytes: what the process committed for itself (the private working set is `memory`).
    pub private_bytes: u64,
    pub pagefile_bytes: u64,
    pub threads: u32,
    /// The scheduler's base priority: 4 idle, 6 below normal, 8 normal, 10 above normal, 13 high, 24 real-time.
    pub base_priority: i32,
    /// The process looks like it is leaking something (see `leaks`): shown as a warning sign, never hidden.
    pub leak: Option<LeakKind>,
}

/// What a process appears to be leaking. A hint from the collector's observation, not a diagnosis: the table
/// marks it and says why, and leaves the ending to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeakKind {
    /// Its handle count is far beyond normal, seen at once.
    ExtremeHandles,
    /// Its handle floor kept rising over ten minutes.
    Handles,
    /// It has accumulated an unusual number of live child processes.
    Children,
    /// One of several idle leftovers of a program whose parent is gone.
    Orphans,
}

impl ProcInfo {
    pub fn key(&self) -> ProcKey {
        ProcKey {
            pid: self.pid,
            start_time: self.start_time,
        }
    }
}

/// A process identity that survives PID reuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProcKey {
    pub pid: u32,
    pub start_time: u64,
}

#[derive(Debug)]
pub struct Snapshot {
    pub taken: Instant,
    pub procs: Vec<ProcInfo>,
    /// Threads of every process together.
    pub threads: u32,
    /// Open handles of every process together.
    pub handles: u32,
    /// Per-process network traffic is being counted (Task Manager runs as administrator).
    pub net_per_process: bool,
    /// Per-process disk I/O is being counted via ETW (Task Manager runs as administrator).
    pub disk_per_process: bool,
    /// Whole-machine CPU load, 0..=100.
    pub cpu_total: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    /// Disk, network, GPU and CPU speed from the performance counters; each `None` until it can be computed.
    pub devices: crate::win::pdh::DeviceLoad,
    /// Committed memory and the commit limit, bytes.
    pub mem_committed: Option<(u64, u64)>,
    /// The file cache, bytes.
    pub mem_cached: Option<u64>,
    /// Seconds since Windows started.
    pub uptime_secs: u64,
    /// How long the collection pass took: a slow system shows up here, not as a frozen window.
    pub collect_ms: u32,
}
