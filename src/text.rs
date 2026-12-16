//! Every string the interface shows, in one place. Each goes through `t!` (see `i18n.rs`); the keys are English and
//! are listed in `i18n_en.rs` and `locales/_source.json` (a test checks the three agree).

use crate::i18n::{fill, t};

pub fn app_name() -> &'static str {
    "HyperTask"
}

// Pages
pub fn tab_processes() -> &'static str {
    t!("Processes")
}
pub fn tab_performance() -> &'static str {
    t!("Performance")
}
pub fn tab_startup() -> &'static str {
    t!("Startup apps")
}
pub fn tab_services() -> &'static str {
    t!("Services")
}

pub fn not_built_yet(page: &str) -> String {
    fill(t!("The {page} page isn't built yet"), &[("page", page)])
}

// Sidebar cards
pub fn card_cpu() -> &'static str {
    t!("CPU")
}
pub fn card_memory() -> &'static str {
    t!("Memory")
}
pub fn card_network() -> &'static str {
    t!("Network")
}
pub fn card_gpu() -> &'static str {
    t!("GPU")
}

// Performance page
pub fn no_data() -> &'static str {
    t!("No data")
}
pub fn cpu_frequency() -> &'static str {
    t!("Speed")
}
pub fn uptime() -> &'static str {
    t!("Up time")
}
pub fn mem_in_use() -> &'static str {
    t!("In use")
}
pub fn mem_available() -> &'static str {
    t!("Available")
}
pub fn mem_committed() -> &'static str {
    t!("Committed")
}
pub fn mem_cached() -> &'static str {
    t!("Cached")
}
pub fn base_speed() -> &'static str {
    t!("Base speed")
}
pub fn sockets() -> &'static str {
    t!("Sockets")
}
pub fn cores() -> &'static str {
    t!("Cores")
}
pub fn logical_processors() -> &'static str {
    t!("Logical processors")
}
pub fn virtualization() -> &'static str {
    t!("Virtualization")
}
pub fn enabled() -> &'static str {
    t!("Enabled")
}
pub fn disabled() -> &'static str {
    t!("Disabled")
}
pub fn l1_cache() -> &'static str {
    t!("L1 cache")
}
pub fn l2_cache() -> &'static str {
    t!("L2 cache")
}
pub fn l3_cache() -> &'static str {
    t!("L3 cache")
}
pub fn slots_used() -> &'static str {
    t!("Slots used")
}
pub fn form_factor() -> &'static str {
    t!("Form factor")
}
pub fn dedicated_gpu_memory() -> &'static str {
    t!("Dedicated GPU memory")
}
pub fn shared_gpu_memory() -> &'static str {
    t!("Shared GPU memory")
}
pub fn driver_version() -> &'static str {
    t!("Driver version")
}
pub fn connection_type() -> &'static str {
    t!("Connection type")
}
pub fn link_speed() -> &'static str {
    t!("Link speed")
}
pub fn system_disk() -> &'static str {
    t!("System disk")
}
pub fn capacity() -> &'static str {
    t!("Capacity")
}
pub fn disk_type() -> &'static str {
    t!("Type")
}
pub fn read_speed() -> &'static str {
    t!("Read speed")
}
pub fn write_speed() -> &'static str {
    t!("Write speed")
}
pub fn response_time() -> &'static str {
    t!("Average response time")
}
pub fn yes() -> &'static str {
    t!("Yes")
}
pub fn no() -> &'static str {
    t!("No")
}
/// "1.4 ms", and "0.04 ms" below one: a fast disk answers in hundredths of a millisecond, and "0.0" would hide it.
pub fn milliseconds(ms: f32) -> String {
    let v = crate::format::decimal(if ms < 1.0 { format!("{ms:.2}") } else { format!("{ms:.1}") });
    fill(t!("{n} ms"), &[("n", &v)])
}
/// "Disk 1 (C: D:)": Windows' number for a disk and the drive letters on it.
pub fn disk_label(n: u32, letters: &[char]) -> String {
    let base = fill(t!("Disk {n}"), &[("n", &n.to_string())]);
    if letters.is_empty() {
        return base;
    }
    let l: Vec<String> = letters.iter().map(|c| format!("{c}:")).collect();
    format!("{base} ({})", l.join(" "))
}
pub fn adapter() -> &'static str {
    t!("Adapter")
}
pub fn disk_health() -> &'static str {
    t!("Health")
}
pub fn disk_healthy() -> &'static str {
    t!("Healthy")
}
pub fn disk_failing() -> &'static str {
    t!("Failing")
}
pub fn temperature() -> &'static str {
    t!("Temperature")
}
pub fn disk_wear_used() -> &'static str {
    t!("Percentage used")
}
pub fn disk_spare() -> &'static str {
    t!("Available spare")
}
pub fn disk_reallocated() -> &'static str {
    t!("Reallocated sectors")
}
pub fn ipv4_address() -> &'static str {
    t!("IPv4 address")
}
pub fn ipv6_address() -> &'static str {
    t!("IPv6 address")
}
/// Memory speed: "3200 MT/s".
pub fn mega_transfers(n: u32) -> String {
    fill(t!("{n} MT/s"), &[("n", &n.to_string())])
}
/// "2 of 4" (slots).
pub fn of(used: u32, total: u32) -> String {
    fill(t!("{used} of {total}"), &[("used", &used.to_string()), ("total", &total.to_string())])
}
pub fn disk_active_time() -> &'static str {
    t!("Active time")
}
pub fn net_received() -> &'static str {
    t!("Received")
}
pub fn net_sent() -> &'static str {
    t!("Sent")
}

pub fn detail(label: &str, value: &str) -> String {
    format!("{label}: {value}")
}

/// A chart point's age in the tooltip: "−12 s".
pub fn seconds_ago(n: usize) -> String {
    if n >= 90 {
        let m = n / 60;
        fill(t!("−{m} min"), &[("m", &m.to_string())])
    } else {
        fill(t!("−{n} s"), &[("n", &n.to_string())])
    }
}

// Elevation
pub fn run_as_admin() -> &'static str {
    t!("Run as administrator")
}
pub fn admin() -> &'static str {
    t!("Administrator")
}
pub fn elevation_cancelled() -> &'static str {
    t!("Running as administrator was cancelled")
}

// Status line
pub fn collecting() -> &'static str {
    t!("Collecting data…")
}

pub fn processes_count(n: usize) -> String {
    fill(t!("Processes: {n}"), &[("n", &n.to_string())])
}

pub fn threads_count(value: &str) -> String {
    fill(t!("Threads: {n}"), &[("n", value)])
}

/// The add-on's own cost, shown so its frugality can be checked at a glance.
pub fn own_usage(cpu: &str, memory: &str) -> String {
    fill(t!("HyperTask: {cpu} CPU, {memory}"), &[("cpu", cpu), ("memory", memory)])
}

pub fn stale_data(secs: u64) -> String {
    fill(t!("No new data for {n} s: the system is responding slowly"), &[("n", &secs.to_string())])
}

pub fn collect_time(ms: u32) -> String {
    fill(t!("collected in {n} ms"), &[("n", &ms.to_string())])
}

// Processes table
pub fn col_name() -> &'static str {
    t!("Name")
}
pub fn col_pid() -> &'static str {
    "PID"
}
pub fn col_cpu() -> &'static str {
    t!("CPU")
}
pub fn col_memory() -> &'static str {
    t!("Memory")
}
pub fn col_io() -> &'static str {
    t!("I/O")
}
pub fn col_disk() -> &'static str {
    t!("Disk")
}
/// The I/O column's header tooltip: the counters Windows keeps per process are not disk-only.
pub fn col_io_tooltip() -> &'static str {
    t!("Reads and writes per second through files, devices and pipes: not only the disk")
}
/// Why a process row carries the warning sign: what the collector suspects it is leaking.
pub fn leak_tooltip(kind: crate::snapshot::LeakKind) -> &'static str {
    use crate::snapshot::LeakKind;
    match kind {
        LeakKind::ExtremeHandles => t!("Possible leak: an unusual number of open handles"),
        LeakKind::Handles => t!("Possible leak: handles keep growing"),
        LeakKind::Children => t!("Possible leak: many child processes"),
        LeakKind::Orphans => t!("Possible leak: idle leftovers"),
    }
}
/// The I/O column's header tooltip when elevated ETW disk counters are active.
pub fn col_disk_io_tooltip() -> &'static str {
    t!("Disk read and write bytes per second per process (buffered writes flushed by the cache appear under System)")
}
pub fn col_gpu() -> &'static str {
    t!("GPU")
}
/// The Network header's tooltip while per-process traffic can't be counted.
pub fn col_network_tooltip() -> &'static str {
    t!("Network traffic per process needs administrator rights: use Run as administrator at the bottom of the sidebar. The total above is the whole machine's.")
}
pub fn col_network() -> &'static str {
    t!("Network")
}
/// A value the add-on does not collect (yet): shown honestly instead of an invented number.
pub const NO_VALUE: &str = "—";

// Processes toolbar and menus
pub fn search_placeholder() -> &'static str {
    t!("Search by name or PID")
}
pub fn mode_list() -> &'static str {
    t!("List")
}
pub fn mode_tree() -> &'static str {
    t!("Tree")
}
pub fn mode_types() -> &'static str {
    t!("By type")
}

/// A section's heading in the By type view, with the number of processes in it.
pub fn section(kind: crate::procs::model::Kind, n: usize) -> String {
    use crate::procs::model::Kind;
    let label = match kind {
        Kind::App => t!("Apps ({n})"),
        Kind::Background => t!("Background processes ({n})"),
        Kind::Windows => t!("Windows processes ({n})"),
    };
    fill(label, &[("n", &n.to_string())])
}
pub fn open_location() -> &'static str {
    t!("Location")
}
pub fn open_file_location() -> &'static str {
    t!("Open file location")
}
pub fn end_tree() -> &'static str {
    t!("End tree")
}
pub fn end_process_tree() -> &'static str {
    t!("End process tree")
}
pub fn end_task() -> &'static str {
    t!("End task")
}
pub fn end_app() -> &'static str {
    t!("End all of the app's processes")
}

pub fn efficiency_mode() -> &'static str {
    t!("Efficiency mode")
}
pub fn rule_efficiency() -> &'static str {
    t!("Always use efficiency mode for this app")
}
pub fn rule_removal_note() -> &'static str {
    t!("Removing a rule does not undo what it set on a running process")
}
pub fn priority_idle() -> &'static str {
    t!("Idle")
}
pub fn priority_below_normal() -> &'static str {
    t!("Below normal")
}
pub fn priority_normal() -> &'static str {
    t!("Normal")
}
pub fn priority_above_normal() -> &'static str {
    t!("Above normal")
}
pub fn priority_high() -> &'static str {
    t!("High")
}
pub fn rules_failed(why: &str) -> String {
    fill(t!("Saving the rule failed: {why}"), &[("why", why)])
}
pub fn search_online() -> &'static str {
    t!("Search online")
}
pub fn properties() -> &'static str {
    t!("Properties")
}

pub fn efficiency_failed(name: &str, why: &str) -> String {
    fill(t!("Could not change efficiency mode of “{name}”: {why}."), &[("name", name), ("why", why)])
}

pub fn col_description() -> &'static str {
    t!("Description")
}
pub fn col_status() -> &'static str {
    t!("Status")
}
pub fn col_group() -> &'static str {
    t!("Group")
}
pub fn search_services() -> &'static str {
    t!("Search by name, description or PID")
}
pub fn service_running() -> &'static str {
    t!("Running")
}
pub fn service_starting() -> &'static str {
    t!("Starting")
}
pub fn service_stopping() -> &'static str {
    t!("Stopping")
}
pub fn service_paused() -> &'static str {
    t!("Paused")
}
pub fn service_stopped() -> &'static str {
    t!("Stopped")
}
pub fn service_start() -> &'static str {
    t!("Start")
}
pub fn service_stop() -> &'static str {
    t!("Stop")
}
pub fn service_restart() -> &'static str {
    t!("Restart")
}
pub fn open_services() -> &'static str {
    t!("Open Services")
}
pub fn service_failed(name: &str, why: &str) -> String {
    fill(t!("Could not change “{name}”: {why}."), &[("name", name), ("why", why)])
}
pub fn service_did_not_stop() -> &'static str {
    t!("the service did not stop within 30 seconds")
}

// The Task Manager replacement (gelenmedya/hypertask#1): HyperTask in place of Windows' Task Manager for
// Ctrl+Shift+Esc and every other `taskmgr` start. The registry write needs administrator rights, so enabling
// and disabling both ask through the UAC prompt; the state shown is read live, never a stored guess.
pub fn replace_task_manager() -> &'static str {
    t!("Replace Task Manager")
}
/// The sidebar entry while the replacement is on: clicking it restores Windows' Task Manager.
pub fn restore_task_manager() -> &'static str {
    t!("Restore Task Manager")
}
pub fn confirm_replace_task_manager() -> &'static str {
    t!("Replace Windows' Task Manager with HyperTask? Ctrl+Shift+Esc and every other Task Manager start will open HyperTask instead. Windows will ask for administrator permission. You can restore the default any time from HyperTask.")
}
pub fn confirm_restore_task_manager() -> &'static str {
    t!("Restore Windows' Task Manager? Ctrl+Shift+Esc will open Windows' Task Manager again. Windows will ask for administrator permission.")
}
pub fn task_manager_replaced() -> &'static str {
    t!("HyperTask now opens in place of Windows' Task Manager")
}
pub fn task_manager_restored() -> &'static str {
    t!("Windows' Task Manager is restored")
}
/// The declined-prompt outcome, for either direction.
pub fn replacement_cancelled() -> &'static str {
    t!("The change was cancelled: Windows' Task Manager is unchanged")
}
/// Another program (Process Explorer, a debugger) already owns the replacement: offered, never overwritten.
pub fn replacement_other(value: &str) -> String {
    fill(t!("Another program already replaces Task Manager ({value}): HyperTask won't overwrite it"), &[("value", value)])
}
pub fn replacement_failed() -> &'static str {
    t!("The Task Manager replacement could not be changed")
}
pub fn open_windows_task_manager() -> &'static str {
    t!("Open Windows Task Manager")
}
pub fn open_taskmgr_failed(why: &str) -> String {
    fill(t!("Could not open Windows Task Manager: {why}."), &[("why", why)])
}
/// The elevated helper ran but could not start the real Task Manager (the elevation fallback in
/// `win::shell`): the start itself, not the prompt, is what failed.
pub fn taskmgr_open_failed() -> &'static str {
    t!("Windows Task Manager could not be started")
}
/// The user declined the UAC prompt for "Open Windows Task Manager": nothing was being changed, so the
/// cancellation wording of the replacement toggle would read wrong.
pub fn taskmgr_not_opened() -> &'static str {
    t!("Windows Task Manager was not opened")
}

// Ending processes
pub fn end() -> &'static str {
    t!("End")
}
pub fn cancel() -> &'static str {
    t!("Cancel")
}
pub fn unsaved_data_lost() -> &'static str {
    t!("Unsaved data in these programs will be lost.")
}
pub fn already_ended_all() -> &'static str {
    t!("The processes have already ended")
}
/// Appended to a message after a space.
pub fn restart_as_admin_hint() -> &'static str {
    t!("Restart HyperTask as administrator (the button at the bottom of the sidebar).")
}

pub fn already_ended(name: &str) -> String {
    fill(t!("“{name}” has already ended"), &[("name", name)])
}

pub fn confirm_end_process(name: &str, pid: u32) -> String {
    fill(t!("End “{name}” (PID {pid})?"), &[("name", name), ("pid", &pid.to_string())])
}

pub fn confirm_end_app(name: &str, count: usize) -> String {
    fill(t!("End all {n} processes of “{name}”?"), &[("name", name), ("n", &count.to_string())])
}

pub fn confirm_end_tree(name: &str, count: usize) -> String {
    fill(
        t!("End “{name}” and its child processes ({n} in all)?"),
        &[("name", name), ("n", &count.to_string())],
    )
}

pub fn ended_count(n: usize) -> String {
    fill(t!("Processes ended: {n}"), &[("n", &n.to_string())])
}

pub fn pid_label(pid: u32) -> String {
    format!("PID {pid}")
}

pub fn could_not_end(name: &str, why: &str) -> String {
    fill(t!("Could not end “{name}”: {why}."), &[("name", name), ("why", why)])
}

/// Appended to a message after a space.
pub fn still_running(n: usize) -> String {
    fill(t!("Still running: {n}."), &[("n", &n.to_string())])
}

/// Appended to a message after a space.
pub fn ended_too(n: usize) -> String {
    fill(t!("Ended: {n}."), &[("n", &n.to_string())])
}

pub fn path_hidden(name: &str) -> String {
    fill(
        t!("The path of “{name}” is hidden: Windows doesn't let it be read without administrator rights"),
        &[("name", name)],
    )
}

pub fn explorer_failed(err: &str) -> String {
    fill(t!("Could not open Explorer: {err}"), &[("err", err)])
}

/// The context menu's question and the file-lockers dialog's title.
pub fn who_is_using() -> &'static str {
    t!("Who is using this file?")
}

pub fn no_process_using() -> &'static str {
    t!("No process is using it (among the processes this user may see)")
}

/// Unelevated, the Restart Manager cannot see other users' processes or
/// elevated ones, so an empty answer is not proof that nobody holds the file.
/// Appended wherever the empty answer is shown.
pub fn not_seen_hint() -> &'static str {
    t!("Restart HyperTask as administrator to also see elevated processes and processes of other users")
}

/// Shown next to a holder the dialog will not end: a critical system process,
/// the Idle/System pseudo-processes, or HyperTask itself.
pub fn not_endable_note() -> &'static str {
    t!("(not ended)")
}

/// The walk stopped early (its file limit or its time budget), or the Manager
/// refused some files: say how many were not checked.
pub fn file_check_truncated(checked: usize, skipped: usize) -> String {
    let n = checked.to_string();
    let m = skipped.to_string();
    fill(t!("Only the first {n} files were checked; {m} more were not checked"), &[("n", &n), ("m", &m)])
}

pub fn file_check_failed(err: &str) -> String {
    fill(t!("Checking who is using it failed: {error}"), &[("error", err)])
}

// Why a process could not be ended
pub fn kill_gone() -> &'static str {
    t!("the process has already ended")
}
pub fn kill_reused() -> &'static str {
    t!("the process has already ended and its PID belongs to another process now")
}
pub fn kill_access_denied() -> &'static str {
    t!("access denied: it needs administrator rights")
}
pub fn kill_protected() -> &'static str {
    t!("a system process: ending it would stop Windows")
}

// Units
pub fn unit_b() -> &'static str {
    t!("B")
}
pub fn unit_kb() -> &'static str {
    t!("KB")
}
pub fn unit_mb() -> &'static str {
    t!("MB")
}
pub fn unit_gb() -> &'static str {
    t!("GB")
}
pub fn unit_kbps() -> &'static str {
    t!("Kbps")
}
pub fn unit_mbps() -> &'static str {
    t!("Mbps")
}
pub fn unit_gbps() -> &'static str {
    t!("Gbps")
}
pub fn unit_ghz() -> &'static str {
    t!("GHz")
}
/// Appended to a size unit for a rate: "MB" + "/s".
pub fn per_second() -> &'static str {
    t!("/s")
}

// The shortcut key (issue 1)
/// The Start menu shortcut's comment, shown in its tooltip.
pub fn shortcut_description() -> &'static str {
    t!("Opens HyperTask from anywhere")
}
pub fn shortcut_key() -> &'static str {
    t!("Shortcut key")
}
pub fn shortcut_key_is(key: &str) -> String {
    fill(t!("Shortcut key: {key}"), &[("key", key)])
}
pub fn shortcut_explained() -> &'static str {
    t!("Press the keys that should open HyperTask: Ctrl and Alt with a letter, a digit or F1 to F12. HyperTask puts itself in the Start menu with them, so they work while it is closed too.")
}
pub fn shortcut_press() -> &'static str {
    t!("Press the keys…")
}
pub fn shortcut_needs_ctrl_alt() -> &'static str {
    t!("Use Ctrl and Alt with a letter, a digit or F1 to F12")
}
pub fn shortcut_taken(key: &str) -> String {
    fill(t!("Another program already uses {key}, so it may not open HyperTask"), &[("key", key)])
}
pub fn save() -> &'static str {
    t!("Save")
}
pub fn remove() -> &'static str {
    t!("Remove")
}
pub fn shortcut_failed(why: &str) -> String {
    fill(t!("Couldn't change the shortcut key: {why}"), &[("why", why)])
}
