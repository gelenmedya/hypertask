//! Every string the interface shows, in one place. Each goes through `t!` (see `i18n.rs`); the keys are English and
//! are listed in `i18n_en.rs` and `locales/_source.json` (a test checks the three agree).

use crate::i18n::{fill, t};
use crate::win::process::Priority;

pub fn app_name() -> &'static str {
    "HyperTask"
}
/// The name in the title bar, as rustyfiles writes its own there: lower case.
pub fn app_wordmark() -> &'static str {
    "hypertask"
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

/// No page is unbuilt now; the text stays because the locale files already carry its id (a test checks they only name known keys).
#[allow(dead_code)]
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
/// The header of a card's right-click menu, and its three sizes.
pub fn chart_size() -> &'static str {
    t!("Chart size")
}
pub fn change_graph_to() -> &'static str {
    t!("Change graph to")
}
pub fn overall_utilization() -> &'static str {
    t!("Overall utilization")
}
pub fn chart_small() -> &'static str {
    t!("Small")
}
pub fn chart_medium() -> &'static str {
    t!("Medium")
}
pub fn chart_large() -> &'static str {
    t!("Large")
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
pub fn dedicated_gpu_memory_usage() -> &'static str {
    t!("Dedicated GPU memory usage")
}
pub fn shared_gpu_memory_usage() -> &'static str {
    t!("Shared GPU memory usage")
}
pub fn gpu_memory() -> &'static str {
    t!("GPU memory")
}
pub fn gpu_memory_spilled() -> &'static str {
    t!("Dedicated memory is full: the GPU is using shared (system) memory, which is much slower")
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

pub fn handles_count(value: &str) -> String {
    fill(t!("Handles: {n}"), &[("n", value)])
}

// Status bar and rail
pub fn paused() -> &'static str {
    t!("Paused")
}
pub fn standard() -> &'static str {
    t!("Standard")
}
pub fn collapse_rail() -> &'static str {
    t!("Collapse the sidebar")
}
pub fn expand_rail() -> &'static str {
    t!("Expand the sidebar")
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
pub fn restart() -> &'static str {
    t!("Restart")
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
pub fn task_manager_settings() -> &'static str {
    t!("Task Manager and settings")
}
pub fn record_while_closed() -> &'static str {
    t!("Keep recording usage when the window closes")
}
pub fn open_hypertask() -> &'static str {
    t!("Open HyperTask")
}
pub fn quit() -> &'static str {
    t!("Quit")
}
pub fn recording_tooltip() -> &'static str {
    t!("HyperTask is recording usage history")
}
pub fn recording_unavailable() -> &'static str {
    t!("Background recording is unavailable. HyperTask will stay open.")
}
pub fn search_engine() -> &'static str {
    t!("Search engine")
}
pub fn search_engine_explained() -> &'static str {
    t!("Use this engine to search online for processes, services and startup apps.")
}
pub fn bing() -> &'static str {
    t!("Bing")
}
pub fn google() -> &'static str {
    t!("Google")
}
pub fn duckduckgo() -> &'static str {
    t!("DuckDuckGo")
}
pub fn custom_url() -> &'static str {
    t!("Custom URL")
}
pub fn search_url_hint() -> &'static str {
    t!("Use an HTTP or HTTPS address with {query} once after the site name.")
}
pub fn properties() -> &'static str {
    t!("Properties")
}

pub fn efficiency_failed(name: &str, why: &str) -> String {
    fill(t!("Could not change efficiency mode of “{name}”: {why}."), &[("name", name), ("why", why)])
}

pub fn priority() -> &'static str {
    t!("Priority")
}
/// The names Task Manager gives the priority classes.
pub fn priority_name(p: Priority) -> &'static str {
    match p {
        Priority::Idle => t!("Low"),
        Priority::BelowNormal => t!("Below normal"),
        Priority::Normal => t!("Normal"),
        Priority::AboveNormal => t!("Above normal"),
        Priority::High => t!("High"),
    }
}
pub fn priority_failed(name: &str, why: &str) -> String {
    fill(t!("Could not change the priority of “{name}”: {why}."), &[("name", name), ("why", why)])
}
pub fn priority_set(n: usize) -> String {
    fill(t!("Priority changed: {n}"), &[("n", &n.to_string())])
}
pub fn n_selected(n: usize) -> String {
    fill(t!("{n} selected"), &[("n", &n.to_string())])
}
pub fn end_selected() -> &'static str {
    t!("End selected tasks")
}
pub fn confirm_end_selected(rows: usize, processes: usize) -> String {
    fill(
        t!("End the {rows} selected rows ({n} processes in all)?"),
        &[("rows", &rows.to_string()), ("n", &processes.to_string())],
    )
}
pub fn confirm_end_selected_trees(rows: usize, processes: usize) -> String {
    fill(
        t!("End the {rows} selected rows and their child processes ({n} in all)?"),
        &[("rows", &rows.to_string()), ("n", &processes.to_string())],
    )
}
/// Appended to a batch's result when Windows' own processes (or HyperTask itself) were in it.
pub fn left_alone(n: usize) -> String {
    fill(t!("{n} protected processes were left alone."), &[("n", &n.to_string())])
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

pub fn skip_end_confirm() -> &'static str {
    t!("Don't ask before ending a task")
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

pub fn restarted_explorer() -> &'static str {
    t!("Restarted Windows Explorer")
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

// Now strip
pub fn tile_disk() -> &'static str {
    t!("Disk")
}
/// A tile's line for the network: "↓ 1.2 Mbps  ↑ 80 Kbps".
pub fn tile_net(rx: &str, tx: &str) -> String {
    fill(t!("↓ {rx}  ↑ {tx}"), &[("rx", rx), ("tx", tx)])
}
pub fn tile_gpu_memory(used: &str) -> String {
    fill(t!("{used} graphics memory"), &[("used", used)])
}
/// A tile's line for the graphics memory when the shared part is known: "21,4 GB + 1,3 GB shared".
pub fn tile_gpu_memory_shared(used: &str, shared: &str) -> String {
    fill(t!("{used} + {shared} shared"), &[("used", used), ("shared", shared)])
}
pub fn gpu_view_memory() -> &'static str {
    t!("GPU memory: graph")
}
pub fn gpu_view_load() -> &'static str {
    t!("GPU load: graph")
}
pub fn gpu_view_text() -> &'static str {
    t!("Text")
}
pub fn gpu_view_tip() -> &'static str {
    t!("Click switches the view; right click lists them")
}
/// The GPU tile's load view: "GPU 37 %".
pub fn tile_gpu_load(load: &str) -> String {
    fill(t!("GPU {load}"), &[("load", load)])
}
/// The GPU tile's text view, second line: "0.7 GB shared · 37 %".
pub fn tile_gpu_text_second(shared: &str, load: &str) -> String {
    fill(t!("{shared} shared · {load}"), &[("shared", shared), ("load", load)])
}
pub fn tile_sort_tip(name: &str) -> String {
    fill(t!("Sort the table by {name}"), &[("name", name)])
}
pub fn tile_open_tip(name: &str) -> String {
    fill(t!("Open {name} in Performance"), &[("name", name)])
}

// Row order
pub fn sorting_live() -> &'static str {
    t!("Sorting live")
}
pub fn sorting_held() -> &'static str {
    t!("Sorting held")
}
pub fn sorting_held_tip() -> &'static str {
    t!("The rows keep their places while the pointer is busy on them. They move when it rests.")
}

// Inspector
pub fn details() -> &'static str {
    t!("Details")
}
pub fn close_details() -> &'static str {
    t!("Close details")
}
pub fn resize_tip() -> &'static str {
    t!("Drag to resize. Double-click for the usual width.")
}
pub fn this_pc() -> &'static str {
    t!("This PC")
}
pub fn section_identity() -> &'static str {
    t!("Identity")
}
pub fn section_resources() -> &'static str {
    t!("Resources")
}
pub fn section_members() -> &'static str {
    t!("Members")
}
pub fn section_totals() -> &'static str {
    t!("Totals")
}
pub fn field_path() -> &'static str {
    t!("Path")
}
pub fn field_command_line() -> &'static str {
    t!("Command line")
}
pub fn field_owner() -> &'static str {
    t!("Owner")
}
pub fn field_parent() -> &'static str {
    t!("Parent")
}
pub fn field_handles() -> &'static str {
    t!("Handles")
}
pub fn field_threads() -> &'static str {
    t!("Threads")
}
pub fn field_page_faults() -> &'static str {
    t!("Page faults")
}
pub fn field_private_bytes() -> &'static str {
    t!("Private bytes")
}
pub fn field_page_file() -> &'static str {
    t!("Page file")
}
pub fn field_read() -> &'static str {
    t!("Read")
}
pub fn field_write() -> &'static str {
    t!("Write")
}
pub fn analyze_wait() -> &'static str {
    t!("Analyze wait chain")
}
pub fn wait_partial() -> &'static str {
    t!("Some threads or waits could not be checked.")
}
pub fn wait_none() -> &'static str {
    t!("Windows found no blocked threads.")
}
pub fn wait_cycle() -> &'static str {
    t!("Deadlock detected")
}
pub fn waiting_thread(tid: u32) -> String {
    fill(t!("Thread {tid} is waiting"), &[("tid", &tid.to_string())])
}
pub fn wait_error(value: crate::win::wait_chain::Failure) -> &'static str {
    use crate::win::wait_chain::Failure;
    match value {
        Failure::Denied => t!("Windows denied access. Administrator rights may be required."),
        Failure::Gone => t!("The process has exited or its PID was reused."),
        Failure::Unavailable => t!("Windows could not read the wait chain."),
        Failure::Timeout => t!("Wait chain analysis timed out."),
    }
}
pub fn wait_kind(value: crate::win::wait_chain::Kind) -> &'static str {
    use crate::win::wait_chain::Kind;
    match value {
        Kind::CriticalSection => t!("Critical section"),
        Kind::Mutex => t!("Mutex"),
        Kind::Message => t!("Window message"),
        Kind::Alpc => t!("ALPC call"),
        Kind::Com => t!("COM call"),
        Kind::Activation => t!("COM activation"),
        Kind::Thread => t!("Waiting for thread"),
        Kind::Process => t!("Waiting for process"),
        Kind::Socket => t!("Socket I/O"),
        Kind::Smb => t!("SMB I/O"),
        Kind::Other => t!("Other wait"),
    }
}
pub fn reading() -> &'static str {
    t!("Reading…")
}
pub fn not_available() -> &'static str {
    t!("Not available")
}
/// A process by name and PID: "chrome.exe (PID 1234)".
pub fn parent_alive(name: &str, pid: u32) -> String {
    fill(t!("{name} (PID {pid})"), &[("name", name), ("pid", &pid.to_string())])
}
pub fn parent_ended(pid: u32) -> String {
    fill(t!("PID {pid} (ended)"), &[("pid", &pid.to_string())])
}
pub fn n_processes(n: usize) -> String {
    fill(t!("{n} processes"), &[("n", &n.to_string())])
}
pub fn more_members(n: usize) -> String {
    fill(t!("and {n} more"), &[("n", &n.to_string())])
}
pub fn copy_details() -> &'static str {
    t!("Copy details")
}
pub fn copy_specs() -> &'static str {
    t!("Copy specs")
}
pub fn copied() -> &'static str {
    t!("Copied to the clipboard")
}

// Command palette
pub fn palette_placeholder() -> &'static str {
    t!("Search commands, processes and services")
}
pub fn nothing_matches(query: &str) -> String {
    fill(t!("Nothing matches “{query}”"), &[("query", query)])
}
pub fn palette_hint() -> &'static str {
    t!("↑ ↓ choose · Enter run · Tab actions · Esc close")
}
pub fn tag_page() -> &'static str {
    t!("Page")
}
pub fn tag_action() -> &'static str {
    t!("Action")
}
pub fn tag_process() -> &'static str {
    t!("Process")
}
pub fn tag_service() -> &'static str {
    t!("Service")
}
pub fn show_in_processes() -> &'static str {
    t!("Show in Processes")
}
pub fn show_in_services() -> &'static str {
    t!("Show in Services")
}
pub fn pause_numbers() -> &'static str {
    t!("Pause the numbers")
}
pub fn resume_numbers() -> &'static str {
    t!("Let the numbers move again")
}
pub fn show_details() -> &'static str {
    t!("Show details")
}
pub fn hide_details() -> &'static str {
    t!("Hide details")
}
pub fn search_this_page() -> &'static str {
    t!("Search this page")
}
pub fn hold_ctrl() -> &'static str {
    t!("Hold Ctrl")
}
pub fn gone_from_list(name: &str) -> String {
    fill(t!("“{name}” is no longer in the list"), &[("name", name)])
}

// Empty, loading and failed lists
pub fn no_processes_match(query: &str) -> String {
    fill(t!("No processes match “{query}”"), &[("query", query)])
}
pub fn no_services_match(query: &str) -> String {
    fill(t!("No services match “{query}”"), &[("query", query)])
}
pub fn clear_search() -> &'static str {
    t!("Clear search")
}
pub fn no_services() -> &'static str {
    t!("No services found")
}
pub fn try_again() -> &'static str {
    t!("Try again")
}
pub fn services_unreadable(why: &str) -> String {
    fill(t!("Could not read the services: {why}"), &[("why", why)])
}
pub fn services_slow() -> &'static str {
    t!("The service list is slow to answer")
}
pub fn not_answered_yet() -> &'static str {
    t!("Windows has not answered yet")
}

// Optional columns of the process table
pub fn col_threads() -> &'static str {
    t!("Threads")
}
pub fn col_handles() -> &'static str {
    t!("Handles")
}
pub fn col_commit() -> &'static str {
    t!("Commit")
}
pub fn col_page_file() -> &'static str {
    t!("Page file")
}
pub fn col_page_faults() -> &'static str {
    t!("Page faults")
}
pub fn col_disk_read() -> &'static str {
    t!("Disk read")
}
pub fn col_disk_write() -> &'static str {
    t!("Disk write")
}
pub fn columns_button() -> &'static str {
    t!("Columns")
}
pub fn reset_columns() -> &'static str {
    t!("Reset columns")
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

/// Tabular digits (`tnum`): numbers in a column line up and don't jiggle as they change.
pub fn tabular_digits() -> gpui_kit::FontFeatures {
    const TNUM: gpui_kit::FontFeatureTag = match gpui_kit::FontFeatureTag::new(*b"tnum") {
        Some(t) => t,
        None => panic!("tnum is four letters"),
    };
    gpui_kit::FontFeatures::new([(TNUM, 1)])
}

// Startup apps
pub fn col_publisher() -> &'static str {
    t!("Publisher")
}
pub fn col_location() -> &'static str {
    t!("Location")
}
pub fn col_command() -> &'static str {
    t!("Command")
}
pub fn startup_all() -> &'static str {
    t!("All")
}
pub fn startup_user() -> &'static str {
    t!("Current user")
}
pub fn startup_machine() -> &'static str {
    t!("All users")
}
pub fn startup_folders() -> &'static str {
    t!("Startup folders")
}
pub fn startup_enabled() -> &'static str {
    t!("Enabled")
}
pub fn startup_disabled() -> &'static str {
    t!("Disabled")
}
pub fn startup_unknown() -> &'static str {
    t!("Unknown")
}
pub fn startup_enable() -> &'static str {
    t!("Enable")
}
pub fn startup_disable() -> &'static str {
    t!("Disable")
}
pub fn startup_reveal() -> &'static str {
    t!("Show in folder")
}
pub fn startup_loc_folder_user() -> &'static str {
    t!("Startup folder (you)")
}
pub fn startup_loc_folder_all() -> &'static str {
    t!("Startup folder (all users)")
}
pub fn startup_loc_runonce() -> &'static str {
    t!("Once, at next sign-in")
}
pub fn startup_loc_machine() -> &'static str {
    t!("Registry (all users)")
}
pub fn startup_loc_user() -> &'static str {
    t!("Registry (you)")
}
pub fn startup_file_missing() -> &'static str {
    t!("file not found")
}
pub fn search_startup() -> &'static str {
    t!("Search startup apps")
}
pub fn startup_slow() -> &'static str {
    t!("The startup list is slow to answer")
}
pub fn no_startup() -> &'static str {
    t!("Nothing starts with Windows")
}
pub fn startup_unreadable(why: &str) -> String {
    fill(t!("Could not read the startup apps: {why}"), &[("why", why)])
}
pub fn no_startup_match(query: &str) -> String {
    fill(t!("No startup apps match “{query}”"), &[("query", query)])
}

// Sensors
pub fn tab_sensors() -> &'static str {
    t!("Sensors")
}
pub fn sensor_graphics() -> &'static str {
    t!("Graphics")
}
pub fn sensor_drives() -> &'static str {
    t!("Drives")
}
pub fn sensor_battery() -> &'static str {
    t!("Battery")
}
pub fn sensor_processor() -> &'static str {
    t!("Processor")
}
pub fn sensor_temperature() -> &'static str {
    t!("Temperature")
}
pub fn sensor_fan() -> &'static str {
    t!("Fan")
}
pub fn sensor_charge() -> &'static str {
    t!("Charge")
}
pub fn sensor_power_source() -> &'static str {
    t!("Power source")
}
pub fn sensor_rate() -> &'static str {
    t!("Power")
}
pub fn sensor_voltage() -> &'static str {
    t!("Voltage")
}
pub fn sensor_capacity() -> &'static str {
    t!("Capacity")
}
pub fn sensor_wear() -> &'static str {
    t!("Wear")
}
pub fn sensor_cycles() -> &'static str {
    t!("Charge cycles")
}
pub fn sensor_clock() -> &'static str {
    t!("Clock speed")
}
pub fn sensor_not_reported() -> &'static str {
    t!("Not reported")
}
pub fn sensor_no_battery() -> &'static str {
    t!("This PC has no battery")
}
pub fn sensor_needs_driver() -> &'static str {
    t!("needs a driver, not read")
}
pub fn sensor_cpu_temp() -> &'static str {
    t!("Processor temperature")
}
pub fn sensor_fans() -> &'static str {
    t!("Fan speeds")
}
pub fn sensor_voltages() -> &'static str {
    t!("Voltages")
}
pub fn sensor_unread() -> &'static str {
    t!("Not read")
}
pub fn sensor_no_drivers() -> &'static str {
    t!("HyperTask never installs a driver, so these are left unread rather than guessed.")
}
pub fn sensor_on_ac() -> &'static str {
    t!("On AC power")
}
pub fn sensor_on_battery() -> &'static str {
    t!("On battery")
}
pub fn sensor_watts_in(w: &str) -> String {
    fill(t!("{w} W into the battery"), &[("w", w)])
}
pub fn sensor_watts_out(w: &str) -> String {
    fill(t!("{w} W out of the battery"), &[("w", w)])
}
pub fn sensor_capacity_of(full: &str, design: &str) -> String {
    fill(t!("{full} of {design} mWh"), &[("full", full), ("design", design)])
}
pub fn sensor_camera_and_mic() -> &'static str {
    t!("Camera and microphone")
}
pub fn sensor_camera() -> &'static str {
    t!("Camera")
}
pub fn sensor_microphone() -> &'static str {
    t!("Microphone")
}
pub fn sensor_not_in_use() -> &'static str {
    t!("Not in use")
}

// Service start type
pub fn col_start_type() -> &'static str {
    t!("Startup type")
}
pub fn start_automatic() -> &'static str {
    t!("Automatic")
}
pub fn start_manual() -> &'static str {
    t!("Manual")
}
pub fn start_disabled() -> &'static str {
    t!("Disabled")
}
pub fn start_other() -> &'static str {
    t!("Boot or system")
}
pub fn start_set_automatic() -> &'static str {
    t!("Startup type: Automatic")
}
pub fn start_set_manual() -> &'static str {
    t!("Startup type: Manual")
}
pub fn start_set_disabled() -> &'static str {
    t!("Startup type: Disabled")
}

// Connections
pub fn tab_connections() -> &'static str {
    t!("Connections")
}
pub fn col_protocol() -> &'static str {
    t!("Protocol")
}
pub fn col_local_address() -> &'static str {
    t!("Local address")
}
pub fn col_remote_address() -> &'static str {
    t!("Remote address")
}
pub fn search_connections() -> &'static str {
    t!("Search connections")
}
pub fn conn_listening() -> &'static str {
    t!("Listening")
}
pub fn conn_established() -> &'static str {
    t!("Established")
}
pub fn conn_time_wait() -> &'static str {
    t!("Time wait")
}
pub fn conn_close_wait() -> &'static str {
    t!("Close wait")
}
pub fn conn_syn_sent() -> &'static str {
    t!("Syn sent")
}
pub fn conn_syn_received() -> &'static str {
    t!("Syn received")
}
pub fn conn_fin_wait_1() -> &'static str {
    t!("Fin wait 1")
}
pub fn conn_fin_wait_2() -> &'static str {
    t!("Fin wait 2")
}
pub fn conn_closing() -> &'static str {
    t!("Closing")
}
pub fn conn_last_ack() -> &'static str {
    t!("Last ack")
}
pub fn conn_closed() -> &'static str {
    t!("Closed")
}
pub fn conn_delete_tcb() -> &'static str {
    t!("Delete TCB")
}
pub fn connections_slow() -> &'static str {
    t!("The connection list is slow to answer")
}
pub fn no_connections() -> &'static str {
    t!("No connections found")
}
pub fn connections_unreadable(why: &str) -> String {
    fill(t!("Could not read the connections: {why}"), &[("why", why)])
}
pub fn no_connections_match(query: &str) -> String {
    fill(t!("No connections match “{query}”"), &[("query", query)])
}

// Freezing the Processes list (the user, 2026-12-18)
pub fn freeze_order() -> &'static str {
    t!("Freeze order")
}
pub fn freeze_order_tip() -> &'static str {
    t!("The rows stay where they are; their numbers keep changing")
}
pub fn freeze_all() -> &'static str {
    t!("Freeze all")
}
pub fn freeze_all_tip() -> &'static str {
    t!("The numbers and the rows stand still until you press it again")
}

// Power panel
pub fn card_power() -> &'static str {
    t!("Power")
}
pub fn power_disks() -> &'static str {
    t!("Disks")
}
pub fn power_other() -> &'static str {
    t!("Board and the rest")
}
pub fn unit_w() -> &'static str {
    t!("W")
}
pub fn unit_wh() -> &'static str {
    t!("Wh")
}
pub fn unit_kwh() -> &'static str {
    t!("kWh")
}
pub fn power_now() -> &'static str {
    t!("Now")
}
pub fn power_last_hour() -> &'static str {
    t!("Last hour")
}
pub fn power_last_day() -> &'static str {
    t!("Last 24 hours")
}
pub fn power_energy() -> &'static str {
    t!("Energy")
}
pub fn power_mean_sigma() -> &'static str {
    t!("mean ± σ")
}
pub fn power_min_max(min: &str, max: &str) -> String {
    fill(t!("min {min} · max {max}"), &[("min", min), ("max", max)])
}
pub fn power_measured() -> &'static str {
    t!("measured")
}
pub fn power_estimated() -> &'static str {
    t!("estimate")
}
pub fn power_included() -> &'static str {
    t!("included")
}
pub fn power_split(measured: &str, estimated: &str) -> String {
    fill(t!("{measured} measured + {estimated} estimated"), &[("measured", measured), ("estimated", estimated)])
}
pub fn power_components() -> &'static str {
    t!("Components")
}
pub fn power_wall() -> &'static str {
    t!("From the wall (estimate)")
}
pub fn power_recorded(recorded: &str, span: &str) -> String {
    fill(t!("recorded {recorded} of {span}"), &[("recorded", recorded), ("span", span)])
}
pub fn power_nothing_recorded() -> &'static str {
    t!("nothing recorded yet")
}
pub fn hours_minutes(h: u64, m: u64) -> String {
    fill(t!("{h} h {m} min"), &[("h", &h.to_string()), ("m", &m.to_string())])
}
pub fn hours_only(h: u64) -> String {
    fill(t!("{h} h"), &[("h", &h.to_string())])
}
pub fn minutes_only(m: u64) -> String {
    fill(t!("{m} min"), &[("m", &m.to_string())])
}
pub fn power_share() -> &'static str {
    t!("Share")
}
pub fn memory_modules(n: u32, kind: &str) -> String {
    fill(t!("Memory: {n} × {kind}"), &[("n", &n.to_string()), ("kind", kind)])
}
pub fn power_board() -> &'static str {
    t!("Motherboard and chipset")
}
pub fn power_board_laptop() -> &'static str {
    t!("Board, fan and wireless")
}
pub fn power_fans() -> &'static str {
    t!("Fans and pump")
}
pub fn power_network() -> &'static str {
    t!("Network adapters")
}
pub fn power_vrm() -> &'static str {
    t!("CPU voltage regulator losses")
}
pub fn power_usb(n: u32) -> String {
    fill(t!("USB devices ({n})"), &[("n", &n.to_string())])
}
pub fn how_rapl() -> &'static str {
    t!("Measured by the processor's own energy counter (RAPL package, Windows' Energy Meter counters)")
}
pub fn how_nvml() -> &'static str {
    t!("Measured by the NVIDIA driver (NVML): the whole card")
}
pub fn how_dram() -> &'static str {
    t!("Measured by the processor's memory energy counter (RAPL DRAM)")
}
pub fn how_cpu_estimate(tdp: f32) -> String {
    fill(
        t!("Estimate: no energy counter here. From the processor's class ({tdp} W), its load and its speed; about ±30 %, more at full boost"),
        &[("tdp", &format!("{tdp:.0}"))],
    )
}
pub fn how_gpu_estimate() -> &'static str {
    t!("Estimate: no meter for this card. From its memory size (its class) and its load; about ±50 %")
}
pub fn how_integrated() -> &'static str {
    t!("Integrated graphics: its power is part of the processor's figure, so it is not added again")
}
pub fn how_memory(idle: f32, busy: f32) -> String {
    fill(
        t!("Estimate: {idle}–{busy} W a module for this memory type, by the processor's load (no memory activity counter); about ±50 %"),
        &[("idle", &crate::format::decimal(format!("{idle:.1}"))), ("busy", &crate::format::decimal(format!("{busy:.1}")))],
    )
}
pub fn how_drive(idle: f32, busy: f32) -> String {
    fill(
        t!("Estimate: {idle} W idle to {busy} W busy for this kind of drive, by its active time; about ±50 %"),
        &[("idle", &crate::format::decimal(format!("{idle:.1}"))), ("busy", &crate::format::decimal(format!("{busy:.1}")))],
    )
}
pub fn how_virtual() -> &'static str {
    t!("A virtual disk: a file on another drive, with no power of its own")
}
pub fn how_fixed(w: f32) -> String {
    fill(t!("Estimate: a fixed {w} W; HyperTask has no way to measure it"), &[("w", &format!("{w:.0}"))])
}
pub fn how_vrm() -> &'static str {
    t!("Estimate: 10 % of the processor's power, lost in its voltage regulators before the processor counts it")
}
pub fn how_usb(declared: f32, asleep: u32) -> String {
    fill(
        t!("Estimate: a quarter of the {declared} W the awake devices declare as their most; the declared maximum is an upper bound. Sleeping devices not asked: {asleep}"),
        &[("declared", &crate::format::decimal(format!("{declared:.1}"))), ("asleep", &asleep.to_string())],
    )
}
pub fn power_usb_upto(w: &str) -> String {
    fill(t!("USB devices: up to {w}"), &[("w", w)])
}
pub fn how_wall(eff: &str) -> String {
    fill(
        t!("The components' sum through an assumed power supply efficiency (80 PLUS Gold-like curve, {eff} at this load). Monitors and anything on its own plug are not included. Not checked against a wattmeter."),
        &[("eff", eff)],
    )
}
pub fn how_sigma() -> &'static str {
    t!("σ is the standard deviation of the one-second samples (time-weighted) over the recorded time. Energy counts only the recorded time: HyperTask records while its window is open.")
}
pub fn how_total() -> &'static str {
    t!("No PC has one sensor for its whole power: the total adds what is measured and what is estimated, each line marked")
}
