//! Turning a snapshot into table rows: filtering, sorting, the process tree and grouping by
//! application. Pure functions over plain data, so they are unit-tested without a window.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use crate::win::process::Priority;
use crate::snapshot::{LeakKind, ProcInfo, ProcKey, Snapshot};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    /// Every process on its own row.
    #[default]
    List,
    /// Processes under their parents.
    Tree,
    /// As Windows 11's Task Manager: Apps, Background processes and Windows processes, each process shown by its
    /// program's own name and the processes of one program under one expandable row.
    Types,
}

impl ViewMode {
    /// The name the saved state uses.
    pub fn key(self) -> &'static str {
        match self {
            ViewMode::List => "list",
            ViewMode::Tree => "tree",
            ViewMode::Types => "types",
        }
    }

    pub fn from_key(key: &str) -> Option<ViewMode> {
        [ViewMode::List, ViewMode::Tree, ViewMode::Types].into_iter().find(|m| m.key() == key)
    }
}

/// The three sections of the Types view, in their order on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// A program with a window the user can switch to.
    App,
    Background,
    Windows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Pid,
    Cpu,
    Memory,
    Io,
    Gpu,
    Net,
    Threads,
    Handles,
    Commit,
    PageFile,
    PageFaults,
    DiskRead,
    DiskWrite,
    Priority,
    // Temporary comparison keys, excluded from the persisted keys in ALL.
    MemoryChange,
    HandlesChange,
    ThreadsChange,
}

impl SortKey {
    const ALL: [SortKey; 15] = [
        SortKey::Name,
        SortKey::Pid,
        SortKey::Cpu,
        SortKey::Memory,
        SortKey::Io,
        SortKey::Gpu,
        SortKey::Net,
        SortKey::Threads,
        SortKey::Handles,
        SortKey::Commit,
        SortKey::PageFile,
        SortKey::PageFaults,
        SortKey::DiskRead,
        SortKey::DiskWrite,
        SortKey::Priority,
    ];

    /// The name the saved state uses.
    pub fn key(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Pid => "pid",
            SortKey::Cpu => "cpu",
            SortKey::Memory => "memory",
            SortKey::Io => "io",
            SortKey::Gpu => "gpu",
            SortKey::Net => "net",
            SortKey::Threads => "threads",
            SortKey::Handles => "handles",
            SortKey::Commit => "commit",
            SortKey::PageFile => "pagefile",
            SortKey::PageFaults => "faults",
            SortKey::DiskRead => "read",
            SortKey::DiskWrite => "write",
            SortKey::Priority => "priority",
            SortKey::MemoryChange => "memory-change",
            SortKey::HandlesChange => "handles-change",
            SortKey::ThreadsChange => "threads-change",
        }
    }

    pub fn from_key(key: &str) -> Option<SortKey> {
        SortKey::ALL.into_iter().find(|k| k.key() == key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub desc: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            desc: false,
        }
    }
}

/// What a row stands for. Stable across snapshots, so selection and expansion survive refreshes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RowKey {
    Proc(ProcKey),
    /// An application group, keyed by its lowercased executable path (or name when the path is hidden).
    App(String),
    /// A section's heading in the Types view: not a process, nothing to end.
    Section(Kind),
}

/// Only the sampled counters are retained. The full identity distinguishes recycled PIDs.
#[derive(Debug)]
pub struct Baseline {
    counters: HashMap<ProcKey, (u64, u32, u32)>,
    pub new_only: bool,
    pub mode: ViewMode,
    pub sort: Sort,
    pub columns: super::columns::ColumnSet,
}

impl Baseline {
    pub fn capture(snap: &Snapshot, mode: ViewMode, sort: Sort, columns: super::columns::ColumnSet) -> Self {
        Self {
            counters: snap.procs.iter().map(|p| (p.key(), (p.memory, p.handles, p.threads))).collect(),
            new_only: false,
            mode,
            sort,
            columns,
        }
    }

    fn change(&self, p: &ProcInfo) -> Option<Change> {
        let &(memory, handles, threads) = self.counters.get(&p.key())?;
        Some(Change {
            memory: i128::from(p.memory) - i128::from(memory),
            handles: i64::from(p.handles) - i64::from(handles),
            threads: i64::from(p.threads) - i64::from(threads),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub memory: i128,
    pub handles: i64,
    pub threads: i64,
}

/// The counters of the optional columns (the column picker): for a group, its processes added up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    pub change: Option<Change>,
    pub threads: u64,
    pub handles: u64,
    pub page_faults: u64,
    /// Private bytes.
    pub commit: u64,
    pub pagefile: u64,
    pub read_bps: u64,
    pub write_bps: u64,
}

impl Extra {
    fn of(p: &ProcInfo) -> Self {
        Self::sum([p])
    }

    fn sum<'a>(members: impl IntoIterator<Item = &'a ProcInfo>) -> Self {
        members.into_iter().fold(Self::default(), |a, p| Self {
            change: None,
            threads: a.threads + u64::from(p.threads),
            handles: a.handles + u64::from(p.handles),
            page_faults: a.page_faults.saturating_add(p.page_faults),
            commit: a.commit.saturating_add(p.private_bytes),
            pagefile: a.pagefile.saturating_add(p.pagefile_bytes),
            read_bps: a.read_bps.saturating_add(p.io_read_bps),
            write_bps: a.write_bps.saturating_add(p.io_write_bps),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub key: RowKey,
    pub name: String,
    /// `name` in lower case, made once: the sort compares names for every pair of rows, and lowercasing both of them
    /// each time was most of its cost.
    pub lname: String,
    pub pid: Option<u32>,
    pub exe: Option<Arc<PathBuf>>,
    pub cpu: f32,
    pub memory: u64,
    pub io_bps: u64,
    pub gpu: f32,
    /// Bits per second; `None` when not counted (unelevated).
    pub net_bps: Option<u64>,
    /// Efficiency mode is on: for a group, in every one of its processes.
    pub efficiency: bool,
    /// The priority class; for a group the one all its processes share, else `None` (as for real-time).
    pub priority: Option<Priority>,
    /// What the optional columns show.
    pub extra: Extra,
    /// The collector suspects a leak in this row (for a group: in any of its processes).
    pub leak: Option<LeakKind>,
    pub depth: u16,
    /// The row can be expanded (it has children / members).
    pub expandable: bool,
    pub expanded: bool,
    /// Processes the row stands for: 1 for a process, the member count for a group.
    pub members: u32,
}

impl Row {
    /// A row shown under another name than its process's file name (the program's own name in the By type view).
    fn renamed(&mut self, name: String) {
        self.lname = name.to_lowercase();
        self.name = name;
    }
}

#[derive(Debug, Default)]
pub struct ViewState {
    pub baseline: Option<Box<Baseline>>,
    pub mode: ViewMode,
    pub sort: Sort,
    /// Lowercased search text; empty shows everything.
    pub filter: String,
    /// Tree mode: processes whose children are hidden.
    pub collapsed: HashSet<ProcKey>,
    /// Apps mode: groups that are open.
    pub expanded_apps: HashSet<String>,
    /// While the order is held (see `anim`): the rank each row had on screen. Rows are then ordered by it, wherever
    /// the sort would put them, and rows it has not seen yet come after those it has.
    pub ranks: Option<HashMap<RowKey, u32>>,
}

fn matches(p: &ProcInfo, filter: &str) -> bool {
    filter.is_empty()
        || p.name.to_lowercase().contains(filter)
        || p.description.as_deref().is_some_and(|d| d.to_lowercase().contains(filter))
        || p.pid.to_string().starts_with(filter)
}

/// The name the Types view shows: the program's own name, or the file name when it has none.
fn display_name(p: &ProcInfo) -> String {
    p.description.as_deref().map_or_else(|| p.name.clone(), str::to_string)
}

fn priority_rank(p: Option<Priority>) -> Option<usize> {
    p.and_then(|p| Priority::ALL.iter().position(|x| *x == p))
}

fn cmp_f32(a: f32, b: f32) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// Compares two rows by the sort key, falling back to name and PID so the order is total and
/// rows with equal values do not swap places between refreshes.
fn cmp_rows(a: &Row, b: &Row, sort: Sort) -> Ordering {
    let by_name = || a.lname.cmp(&b.lname).then(a.pid.cmp(&b.pid));
    let primary = match sort.key {
        SortKey::Name => by_name(),
        SortKey::Pid => a.pid.cmp(&b.pid),
        SortKey::Cpu => cmp_f32(a.cpu, b.cpu),
        SortKey::Memory => a.memory.cmp(&b.memory),
        SortKey::Io => a.io_bps.cmp(&b.io_bps),
        SortKey::Gpu => cmp_f32(a.gpu, b.gpu),
        SortKey::Net => a.net_bps.cmp(&b.net_bps),
        SortKey::Threads => a.extra.threads.cmp(&b.extra.threads),
        SortKey::Handles => a.extra.handles.cmp(&b.extra.handles),
        SortKey::Commit => a.extra.commit.cmp(&b.extra.commit),
        SortKey::PageFile => a.extra.pagefile.cmp(&b.extra.pagefile),
        SortKey::PageFaults => a.extra.page_faults.cmp(&b.extra.page_faults),
        SortKey::DiskRead => a.extra.read_bps.cmp(&b.extra.read_bps),
        SortKey::DiskWrite => a.extra.write_bps.cmp(&b.extra.write_bps),
        // lowest class first; a group whose processes differ (or real-time) comes before all of them
        SortKey::Priority => priority_rank(a.priority).cmp(&priority_rank(b.priority)),
        SortKey::MemoryChange | SortKey::HandlesChange | SortKey::ThreadsChange => {
            // Keep newcomers below measured changes, in either direction.
            match (a.extra.change, b.extra.change) {
                (Some(x), Some(y)) => match sort.key {
                    SortKey::HandlesChange => x.handles.cmp(&y.handles),
                    SortKey::ThreadsChange => x.threads.cmp(&y.threads),
                    _ => x.memory.cmp(&y.memory),
                },
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                (None, None) => Ordering::Equal,
            }
        }
    };
    let primary = if sort.desc {
        primary.reverse()
    } else {
        primary
    };
    primary.then_with(by_name)
}

/// The order of two rows in `view`: by the ranks it holds when there are any, else by its sort.
fn cmp_view(a: &Row, b: &Row, view: &ViewState) -> Ordering {
    match &view.ranks {
        Some(ranks) => match (ranks.get(&a.key), ranks.get(&b.key)) {
            (Some(x), Some(y)) => x.cmp(y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => cmp_rows(a, b, view.sort),
        },
        None => cmp_rows(a, b, view.sort),
    }
}

fn proc_row(p: &ProcInfo, depth: u16) -> Row {
    Row {
        key: RowKey::Proc(p.key()),
        name: p.name.clone(),
        lname: p.name.to_lowercase(),
        pid: Some(p.pid),
        exe: p.exe.clone(),
        cpu: p.cpu,
        memory: p.memory,
        io_bps: p.io_bps,
        gpu: p.gpu,
        net_bps: p.net_bps,
        efficiency: p.efficiency,
        priority: Priority::from_base(p.base_priority),
        extra: Extra::of(p),
        leak: p.leak,
        depth,
        expandable: false,
        expanded: false,
        members: 1,
    }
}

/// The parent a process really has in this snapshot. A recorded parent PID is ignored when
/// that PID now belongs to a process started later than the child (the real parent exited and
/// its PID was reused), and a process is never its own parent (PID 0 on Windows).
pub fn real_parents(procs: &[ProcInfo]) -> Vec<Option<usize>> {
    let by_pid: HashMap<u32, usize> = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    procs
        .iter()
        .map(|p| {
            let pi = *by_pid.get(&p.parent?)?;
            let parent = &procs[pi];
            (parent.pid != p.pid && parent.start_time <= p.start_time).then_some(pi)
        })
        .collect()
}

pub fn build_rows(snap: &Snapshot, view: &ViewState) -> Vec<Row> {
    match view.mode {
        ViewMode::List => {
            let mut rows: Vec<Row> = snap
                .procs
                .iter()
                .filter(|p| matches(p, &view.filter))
                .filter_map(|p| {
                    let mut row = proc_row(p, 0);
                    if let Some(base) = &view.baseline {
                        row.extra.change = base.change(p);
                        if base.new_only && row.extra.change.is_some() {
                            return None;
                        }
                    }
                    Some(row)
                })
                .collect();
            rows.sort_by(|a, b| cmp_view(a, b, view));
            rows
        }
        ViewMode::Tree => build_tree(snap, view),
        ViewMode::Types => build_types(snap, view),
    }
}

fn build_tree(snap: &Snapshot, view: &ViewState) -> Vec<Row> {
    let procs = &snap.procs;
    let parents = real_parents(procs);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); procs.len()];
    let mut roots = Vec::new();
    for (i, parent) in parents.iter().enumerate() {
        match parent {
            Some(pi) => children[*pi].push(i),
            None => roots.push(i),
        }
    }

    // While searching, keep matches and their ancestors, so a match is shown in its place.
    let visible: Option<HashSet<usize>> = (!view.filter.is_empty()).then(|| {
        let mut keep = HashSet::new();
        for (i, p) in procs.iter().enumerate() {
            if matches(p, &view.filter) {
                let mut cur = Some(i);
                while let Some(c) = cur {
                    if !keep.insert(c) {
                        break;
                    }
                    cur = parents[c];
                }
            }
        }
        keep
    });
    let shown = |i: &usize| visible.as_ref().is_none_or(|v| v.contains(i));

    // one row per process, made once: the sort compares them many times over
    let base: Vec<Row> = procs.iter().map(|p| proc_row(p, 0)).collect();
    let sort_ix = |ixs: &mut Vec<usize>| ixs.sort_by(|a, b| cmp_view(&base[*a], &base[*b], view));

    let mut out = Vec::with_capacity(procs.len());
    let mut roots: Vec<usize> = roots.into_iter().filter(|i| shown(i)).collect();
    sort_ix(&mut roots);
    // Iterative depth-first walk: a deep tree must not overflow the stack.
    let mut stack: Vec<(usize, u16)> = roots.into_iter().rev().map(|i| (i, 0)).collect();
    while let Some((i, depth)) = stack.pop() {
        let p = &procs[i];
        let mut kids: Vec<usize> = children[i].iter().copied().filter(|c| shown(c)).collect();
        let mut row = base[i].clone();
        row.depth = depth;
        row.expandable = !kids.is_empty();
        // A search opens the branches it matched in.
        row.expanded = row.expandable && (visible.is_some() || !view.collapsed.contains(&p.key()));
        out.push(row);
        if out.last().is_some_and(|r| r.expanded) {
            sort_ix(&mut kids);
            stack.extend(kids.into_iter().rev().map(|c| (c, depth.saturating_add(1))));
        }
    }
    out
}

/// The priority every process of a group has, or `None` when they differ or one has none of the classes.
fn common_priority(members: &[&ProcInfo]) -> Option<Priority> {
    let first = Priority::from_base(members.first()?.base_priority)?;
    members.iter().all(|p| Priority::from_base(p.base_priority) == Some(first)).then_some(first)
}

/// The processes a set of selected rows stands for, each once and in the rows' order: the batch for End or Priority.
/// A group stands for all its processes; a heading and a row whose process has already left stand for none. With
/// `tree` each process brings its descendants, deepest first, so a child is ended before its parent.
pub fn batch_targets<'a>(snap: &Snapshot, keys: impl IntoIterator<Item = &'a RowKey>, tree: bool) -> Vec<ProcKey> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for key in keys {
        for root in row_targets(snap, key) {
            let family = if tree { tree_targets(snap, root) } else { vec![root] };
            out.extend(family.into_iter().filter(|k| seen.insert(*k)));
        }
    }
    out
}

/// The group a process belongs to in Apps mode.
pub fn app_key(p: &ProcInfo) -> String {
    match &p.exe {
        Some(exe) => exe.to_string_lossy().to_lowercase(),
        None => p.name.to_lowercase(),
    }
}

fn build_types(snap: &Snapshot, view: &ViewState) -> Vec<Row> {
    let mut groups: HashMap<String, Vec<&ProcInfo>> = HashMap::new();
    for p in &snap.procs {
        groups.entry(app_key(p)).or_default().push(p);
    }
    // a search finds an application by any of its processes and then shows all of them
    groups.retain(|_, members| members.iter().any(|p| matches(p, &view.filter)));

    // A program is an app when any of its processes has a window, as a browser's many processes count as one app.
    let mut sections: HashMap<Kind, Vec<(Row, Vec<&ProcInfo>)>> = HashMap::new();
    for (key, members) in groups {
        let kind = if members.iter().any(|p| p.has_window) {
            Kind::App
        } else if members.iter().all(|p| p.windows_component) {
            Kind::Windows
        } else {
            Kind::Background
        };
        let entry = if let [only] = members.as_slice() {
            let mut row = proc_row(only, 0);
            row.renamed(display_name(only));
            (row, Vec::new())
        } else {
            let first = members
                .iter()
                .min_by_key(|p| (p.start_time, p.pid))
                .expect("group is not empty");
            let name = display_name(first);
            let head = Row {
                key: RowKey::App(key.clone()),
                lname: name.to_lowercase(),
                name,
                pid: None,
                exe: first.exe.clone(),
                cpu: members.iter().map(|p| p.cpu).sum::<f32>().min(100.0),
                memory: members.iter().map(|p| p.memory).sum(),
                io_bps: members.iter().map(|p| p.io_bps).sum(),
                gpu: members.iter().map(|p| p.gpu).sum::<f32>().min(100.0),
                net_bps: members.iter().map(|p| p.net_bps).sum(),
                efficiency: members.iter().all(|p| p.efficiency),
                priority: common_priority(&members),
                extra: Extra::sum(members.iter().copied()),
                leak: members.iter().find_map(|p| p.leak),
                depth: 0,
                expandable: true,
                expanded: !view.filter.is_empty() || view.expanded_apps.contains(&key),
                members: members.len() as u32,
            };
            (head, members)
        };
        sections.entry(kind).or_default().push(entry);
    }

    let mut out = Vec::new();
    for kind in [Kind::App, Kind::Background, Kind::Windows] {
        let Some(mut heads) = sections.remove(&kind) else {
            continue;
        };
        heads.sort_by(|a, b| cmp_view(&a.0, &b.0, view));
        out.push(Row {
            key: RowKey::Section(kind),
            name: String::new(),
            lname: String::new(),
            pid: None,
            exe: None,
            cpu: 0.0,
            memory: 0,
            io_bps: 0,
            gpu: 0.0,
            net_bps: None,
            efficiency: false,
            priority: None,
            extra: Extra::default(),
            leak: None,
            depth: 0,
            expandable: false,
            expanded: false,
            // as Task Manager counts: applications, not their processes
            members: heads.len() as u32,
        });
        for (head, members) in heads {
            let expanded = head.expanded;
            out.push(head);
            if expanded {
                let mut kids: Vec<Row> = members
                    .iter()
                    .map(|p| {
                        let mut row = proc_row(p, 1);
                        row.renamed(display_name(p));
                        row
                    })
                    .collect();
                kids.sort_by(|a, b| cmp_view(a, b, view));
                out.extend(kids);
            }
        }
    }
    out
}

/// Processes a row stands for: the process itself, or every member of an application group.
pub fn row_targets(snap: &Snapshot, key: &RowKey) -> Vec<ProcKey> {
    match key {
        RowKey::Proc(k) => snap
            .procs
            .iter()
            .any(|p| p.key() == *k)
            .then_some(*k)
            .into_iter()
            .collect(),
        RowKey::App(app) => snap
            .procs
            .iter()
            .filter(|p| app_key(p) == *app)
            .map(|p| p.key())
            .collect(),
        RowKey::Section(_) => Vec::new(),
    }
}

/// A process and all its descendants, deepest first, so children are ended before their parent
/// and cannot be re-parented away in between.
pub fn tree_targets(snap: &Snapshot, root: ProcKey) -> Vec<ProcKey> {
    let procs = &snap.procs;
    let Some(root_ix) = procs.iter().position(|p| p.key() == root) else {
        return Vec::new();
    };
    let parents = real_parents(procs);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); procs.len()];
    for (i, parent) in parents.iter().enumerate() {
        if let Some(pi) = parent {
            children[*pi].push(i);
        }
    }
    let mut order = Vec::new();
    let mut stack = vec![root_ix];
    let mut seen = HashSet::new();
    while let Some(i) = stack.pop() {
        if seen.insert(i) {
            order.push(i);
            stack.extend(children[i].iter().copied());
        }
    }
    order.into_iter().rev().map(|i| procs[i].key()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn the_saved_names_of_a_view_and_a_sort_read_back() {
        for m in [ViewMode::List, ViewMode::Tree, ViewMode::Types] {
            assert_eq!(ViewMode::from_key(m.key()), Some(m));
        }
        for k in SortKey::ALL {
            assert_eq!(SortKey::from_key(k.key()), Some(k));
        }
        assert_eq!(ViewMode::from_key("grid"), None);
        assert_eq!(SortKey::from_key(""), None);
    }

    fn p(pid: u32, parent: Option<u32>, name: &str, start: u64, cpu: f32, mem: u64) -> ProcInfo {
        ProcInfo {
            pid,
            parent,
            name: name.into(),
            exe: Some(Arc::new(PathBuf::from(format!("C:\\Apps\\{name}")))),
            description: None,
            has_window: false,
            windows_component: false,
            efficiency: false,
            base_priority: 8,
            start_time: start,
            cpu,
            memory: mem,
            io_bps: 0,
            gpu: 0.0,
            net_bps: None,
            io_read_bps: 0,
            io_write_bps: 0,
            handles: 0,
            page_faults: 0,
            private_bytes: 0,
            pagefile_bytes: 0,
            threads: 0,
            leak: None,
        }
    }

    fn snap(procs: Vec<ProcInfo>) -> Snapshot {
        Snapshot {
            taken: Instant::now(),
            procs,
            threads: 0,
            handles: 0,
            net_per_process: false,
            cpu_total: 0.0,
            mem_used: 0,
            mem_total: 0,
            devices: Default::default(),
            mem_committed: None,
            mem_cached: None,
            uptime_secs: 0,
            collect_ms: 0,
            power: Default::default(),
        }
    }

    fn names(rows: &[Row]) -> Vec<(&str, u16)> {
        rows.iter().map(|r| (r.name.as_str(), r.depth)).collect()
    }

    fn sample() -> Snapshot {
        snap(vec![
            p(1, None, "init.exe", 10, 0.0, 10),
            p(2, Some(1), "shell.exe", 11, 5.0, 200),
            p(3, Some(2), "chrome.exe", 12, 20.0, 500),
            p(4, Some(3), "chrome.exe", 13, 1.0, 100),
            p(5, Some(1), "Agent.exe", 14, 2.0, 50),
        ])
    }

    #[test]
    fn list_sorts_by_name_case_insensitively_then_pid() {
        let rows = build_rows(&sample(), &ViewState::default());
        assert_eq!(
            rows.iter().map(|r| r.pid.unwrap()).collect::<Vec<_>>(),
            vec![5, 3, 4, 1, 2]
        );
    }

    #[test]
    fn list_sorts_by_cpu_descending() {
        let view = ViewState {
            sort: Sort {
                key: SortKey::Cpu,
                desc: true,
            },
            ..Default::default()
        };
        let rows = build_rows(&sample(), &view);
        assert_eq!(
            rows.iter().map(|r| r.pid.unwrap()).collect::<Vec<_>>(),
            vec![3, 2, 5, 4, 1]
        );
    }

    #[test]
    fn held_ranks_order_the_rows_whatever_the_sort_says() {
        let s = sample();
        let rank = |ix: usize, n: u32| (RowKey::Proc(s.procs[ix].key()), n);
        let view = ViewState {
            sort: Sort { key: SortKey::Cpu, desc: true },
            // process 5 first, then process 1: neither is where the sort would put it
            ranks: Some(HashMap::from([rank(4, 0), rank(0, 1)])),
            ..Default::default()
        };
        let rows = build_rows(&s, &view);
        // the rows the ranks know, in their order, then the rest by the sort (CPU, heaviest first)
        assert_eq!(rows.iter().map(|r| r.pid.unwrap()).collect::<Vec<_>>(), vec![5, 1, 3, 2, 4]);
    }

    #[test]
    fn held_ranks_order_the_children_of_a_branch_too() {
        let s = sample();
        let view = ViewState {
            mode: ViewMode::Tree,
            sort: Sort { key: SortKey::Cpu, desc: true },
            // under process 1 the sort puts 2 (5 percent) before 5 (2 percent); the ranks say 5 first
            ranks: Some(HashMap::from([(RowKey::Proc(s.procs[4].key()), 0)])),
            ..Default::default()
        };
        assert_eq!(names(&build_rows(&s, &view)), vec![("init.exe", 0), ("Agent.exe", 1), ("shell.exe", 1), ("chrome.exe", 2), ("chrome.exe", 3)]);
    }

    #[test]
    fn a_row_keeps_its_lower_case_name_for_the_sort() {
        let rows = build_rows(&sample(), &ViewState::default());
        assert!(rows.iter().all(|r| r.lname == r.name.to_lowercase()));
        // and the program's own name in the By type view, not the file's
        let mut s = types_sample();
        s.procs[0].description = Some("Zeta Program".into());
        let types = build_rows(&s, &types_view());
        assert!(types.iter().filter(|r| !matches!(r.key, RowKey::Section(_))).all(|r| r.lname == r.name.to_lowercase()));
    }

    #[test]
    fn search_matches_name_or_pid_prefix() {
        let view = ViewState {
            filter: "chrome".into(),
            ..Default::default()
        };
        assert_eq!(build_rows(&sample(), &view).len(), 2);
        let view = ViewState {
            filter: "5".into(),
            ..Default::default()
        };
        assert_eq!(build_rows(&sample(), &view)[0].pid, Some(5));
    }

    #[test]
    fn tree_nests_children_and_sorts_siblings() {
        let view = ViewState {
            mode: ViewMode::Tree,
            ..Default::default()
        };
        let rows = build_rows(&sample(), &view);
        assert_eq!(
            names(&rows),
            vec![
                ("init.exe", 0),
                ("Agent.exe", 1),
                ("shell.exe", 1),
                ("chrome.exe", 2),
                ("chrome.exe", 3)
            ]
        );
        assert!(rows[0].expandable && rows[0].expanded);
    }

    #[test]
    fn tree_hides_children_of_collapsed_processes() {
        let s = sample();
        let mut view = ViewState {
            mode: ViewMode::Tree,
            ..Default::default()
        };
        view.collapsed.insert(s.procs[1].key());
        let rows = build_rows(&s, &view);
        assert_eq!(
            names(&rows),
            vec![("init.exe", 0), ("Agent.exe", 1), ("shell.exe", 1)]
        );
        assert!(rows[2].expandable && !rows[2].expanded);
    }

    #[test]
    fn tree_search_keeps_ancestors_of_matches() {
        let view = ViewState {
            mode: ViewMode::Tree,
            filter: "agent".into(),
            ..Default::default()
        };
        assert_eq!(
            names(&build_rows(&sample(), &view)),
            vec![("init.exe", 0), ("Agent.exe", 1)]
        );
    }

    #[test]
    fn a_reused_parent_pid_is_not_a_parent() {
        // PID 7 started after its "child": the real parent exited and 7 was reused.
        let s = snap(vec![
            p(7, None, "new.exe", 100, 0.0, 1),
            p(8, Some(7), "orphan.exe", 50, 0.0, 1),
        ]);
        let view = ViewState {
            mode: ViewMode::Tree,
            ..Default::default()
        };
        assert_eq!(
            names(&build_rows(&s, &view)),
            vec![("new.exe", 0), ("orphan.exe", 0)]
        );
    }

    #[test]
    fn a_process_that_is_its_own_parent_is_a_root() {
        let s = snap(vec![p(0, Some(0), "Idle", 0, 0.0, 0)]);
        let view = ViewState {
            mode: ViewMode::Tree,
            ..Default::default()
        };
        assert_eq!(names(&build_rows(&s, &view)), vec![("Idle", 0)]);
    }

    fn types_sample() -> Snapshot {
        let mut s = sample();
        // chrome has a window in one of its processes; init and shell are Windows' own
        s.procs[3].has_window = true;
        s.procs[2].description = Some("Google Chrome".into());
        s.procs[0].windows_component = true;
        s.procs[1].windows_component = true;
        s
    }

    fn types_view() -> ViewState {
        ViewState {
            mode: ViewMode::Types,
            sort: Sort {
                key: SortKey::Memory,
                desc: true,
            },
            ..Default::default()
        }
    }

    #[test]
    fn an_optional_column_sorts_by_its_own_counter_and_a_group_adds_its_processes_up() {
        let mut s = sample();
        // chrome.exe, two processes (3 and 4): their threads and handles add up in the program's row
        s.procs[2].threads = 10;
        s.procs[3].threads = 5;
        s.procs[2].handles = 100;
        s.procs[3].handles = 1;
        s.procs[0].threads = 40;
        let by = |key| ViewState { mode: ViewMode::List, sort: Sort { key, desc: true }, ..Default::default() };
        let rows = build_rows(&s, &by(SortKey::Threads));
        assert_eq!(rows[0].pid, Some(1), "most threads first");
        assert_eq!(rows[1].pid, Some(3));
        let types = ViewState { mode: ViewMode::Types, ..by(SortKey::Handles) };
        let rows = build_rows(&s, &types);
        let chrome = rows.iter().find(|r| r.name == "chrome.exe" && r.members == 2).expect("the group");
        assert_eq!((chrome.extra.threads, chrome.extra.handles), (15, 101));
    }

    #[test]
    fn priority_sorts_by_class_and_a_mixed_group_comes_first() {
        let mut s = sample();
        s.procs[1].base_priority = 13; // high
        s.procs[4].base_priority = 4; // idle
        let by = |desc| ViewState { mode: ViewMode::List, sort: Sort { key: SortKey::Priority, desc }, ..Default::default() };
        let rows = build_rows(&s, &by(true));
        assert_eq!(rows[0].pid, Some(2), "high first when heaviest is first");
        assert_eq!(rows.last().and_then(|r| r.pid), Some(5), "idle last");
    }

    #[test]
    fn types_sort_programs_into_apps_background_and_windows() {
        let rows = build_rows(&types_sample(), &types_view());
        let keys: Vec<&RowKey> = rows.iter().map(|r| &r.key).collect();
        assert_eq!(keys[0], &RowKey::Section(Kind::App));
        assert_eq!(keys[1], &RowKey::App("c:\\apps\\chrome.exe".into()));
        assert_eq!(keys[2], &RowKey::Section(Kind::Background));
        assert_eq!(rows[3].pid, Some(5)); // Agent.exe
        assert_eq!(keys[4], &RowKey::Section(Kind::Windows));
        // the Windows section, by memory: shell (200) before init (10)
        assert_eq!((rows[5].pid, rows[6].pid), (Some(2), Some(1)));
        assert_eq!((rows[0].members, rows[2].members, rows[4].members), (1, 1, 2));
    }

    #[test]
    fn a_group_sums_its_processes_and_takes_the_program_name() {
        let rows = build_rows(&types_sample(), &types_view());
        let chrome = &rows[1];
        assert_eq!(chrome.name, "Google Chrome");
        assert_eq!((chrome.members, chrome.memory, chrome.expanded), (2, 600, false));
        assert!(row_targets(&types_sample(), &RowKey::Section(Kind::App)).is_empty());
    }

    #[test]
    fn an_open_group_lists_its_processes_under_it() {
        let mut view = types_view();
        view.expanded_apps.insert("c:\\apps\\chrome.exe".into());
        let rows = build_rows(&types_sample(), &view);
        assert_eq!(
            names(&rows[1..4]),
            vec![("Google Chrome", 0), ("Google Chrome", 1), ("chrome.exe", 1)]
        );
    }

    #[test]
    fn search_finds_the_program_name_too() {
        let mut view = types_view();
        view.filter = "google".into();
        let rows = build_rows(&types_sample(), &view);
        assert_eq!(rows.len(), 4, "the section, the group open for the search, and its two processes");
    }

    #[test]
    fn tree_targets_are_deepest_first_and_skip_other_branches() {
        let s = sample();
        let pids: Vec<u32> = tree_targets(&s, s.procs[1].key())
            .iter()
            .map(|k| k.pid)
            .collect();
        assert_eq!(pids, vec![4, 3, 2]);
    }

    fn pids_of(targets: &[ProcKey]) -> Vec<u32> {
        targets.iter().map(|k| k.pid).collect()
    }

    #[test]
    fn a_batch_names_every_process_once_in_the_rows_order() {
        let s = sample();
        let key = |i: usize| RowKey::Proc(s.procs[i].key());
        let group = RowKey::App("c:\\apps\\chrome.exe".into());
        // a group and one of its own members, then a heading, then a process that has since left
        let gone = RowKey::Proc(ProcKey { pid: 9, start_time: 1 });
        let keys = [key(4), group, key(3), RowKey::Section(Kind::App), gone];
        assert_eq!(pids_of(&batch_targets(&s, &keys, false)), vec![5, 3, 4]);
        assert!(batch_targets(&s, &[RowKey::Section(Kind::Windows)], false).is_empty());
    }

    #[test]
    fn a_batch_with_trees_ends_every_child_before_its_parent() {
        let s = sample();
        let keys = [RowKey::Proc(s.procs[2].key()), RowKey::Proc(s.procs[1].key())];
        // 3's family first, then 2's: 4 and 3 are not named twice, and 2 comes after the children it brought in
        assert_eq!(pids_of(&batch_targets(&s, &keys, true)), vec![4, 3, 2]);
        let keys = [RowKey::Proc(s.procs[1].key()), RowKey::Proc(s.procs[2].key())];
        assert_eq!(pids_of(&batch_targets(&s, &keys, true)), vec![4, 3, 2]);
    }

    #[test]
    fn a_group_shows_a_priority_only_when_all_its_processes_share_one() {
        let mut s = types_sample();
        let open = |s: &Snapshot| {
            let mut view = types_view();
            view.expanded_apps.insert("c:\\apps\\chrome.exe".into());
            build_rows(s, &view).into_iter().find(|r| matches!(r.key, RowKey::App(_))).unwrap()
        };
        assert_eq!(open(&s).priority, Some(Priority::Normal));
        s.procs[3].base_priority = 4;
        assert_eq!(open(&s).priority, None);
        s.procs[2].base_priority = 4;
        assert_eq!(open(&s).priority, Some(Priority::Idle));
        // real-time has no entry in the menu
        s.procs[2].base_priority = 24;
        s.procs[3].base_priority = 24;
        assert_eq!(open(&s).priority, None);
    }

    #[test]
    fn targets_of_a_vanished_process_are_empty() {
        let s = sample();
        let gone = ProcKey {
            pid: 3,
            start_time: 999,
        };
        assert!(row_targets(&s, &RowKey::Proc(gone)).is_empty());
        assert!(tree_targets(&s, gone).is_empty());
    }

    #[test]
    fn a_leak_hint_reaches_the_row_and_its_group() {
        let mut leaky = p(7, None, "leaky.exe", 100, 0.0, 0);
        leaky.leak = Some(LeakKind::Handles);
        let s = snap(vec![leaky, p(8, None, "leaky.exe", 101, 0.0, 0)]);
        let rows = build_rows(&s, &ViewState::default());
        let row = rows.iter().find(|r| r.pid == Some(7)).expect("leaky row");
        assert_eq!(row.leak, Some(LeakKind::Handles));
        let view = ViewState {
            mode: ViewMode::Types,
            ..Default::default()
        };
        let rows = build_rows(&s, &view);
        let head = rows
            .iter()
            .find(|r| matches!(r.key, RowKey::App(_)))
            .expect("group row");
        assert_eq!(head.leak, Some(LeakKind::Handles));
    }
}
