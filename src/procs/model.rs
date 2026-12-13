//! Turning a snapshot into table rows: filtering, sorting, the process tree and grouping by
//! application. Pure functions over plain data, so they are unit-tested without a window.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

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

#[derive(Clone, Debug)]
pub struct Row {
    pub key: RowKey,
    pub name: String,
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
    /// The collector suspects a leak in this row (for a group: in any of its processes).
    pub leak: Option<LeakKind>,
    pub depth: u16,
    /// The row can be expanded (it has children / members).
    pub expandable: bool,
    pub expanded: bool,
    /// Processes the row stands for: 1 for a process, the member count for a group.
    pub members: u32,
}

#[derive(Debug, Default)]
pub struct ViewState {
    pub mode: ViewMode,
    pub sort: Sort,
    /// Lowercased search text; empty shows everything.
    pub filter: String,
    /// Tree mode: processes whose children are hidden.
    pub collapsed: HashSet<ProcKey>,
    /// Apps mode: groups that are open.
    pub expanded_apps: HashSet<String>,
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

fn cmp_f32(a: f32, b: f32) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// Compares two rows by the sort key, falling back to name and PID so the order is total and
/// rows with equal values do not swap places between refreshes.
fn cmp_rows(a: &Row, b: &Row, sort: Sort) -> Ordering {
    let by_name = || {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.pid.cmp(&b.pid))
    };
    let primary = match sort.key {
        SortKey::Name => by_name(),
        SortKey::Pid => a.pid.cmp(&b.pid),
        SortKey::Cpu => cmp_f32(a.cpu, b.cpu),
        SortKey::Memory => a.memory.cmp(&b.memory),
        SortKey::Io => a.io_bps.cmp(&b.io_bps),
        SortKey::Gpu => cmp_f32(a.gpu, b.gpu),
        SortKey::Net => a.net_bps.cmp(&b.net_bps),
    };
    let primary = if sort.desc {
        primary.reverse()
    } else {
        primary
    };
    primary.then_with(by_name)
}

fn proc_row(p: &ProcInfo, depth: u16) -> Row {
    Row {
        key: RowKey::Proc(p.key()),
        name: p.name.clone(),
        pid: Some(p.pid),
        exe: p.exe.clone(),
        cpu: p.cpu,
        memory: p.memory,
        io_bps: p.disk_bps.unwrap_or(p.io_bps),
        gpu: p.gpu,
        net_bps: p.net_bps,
        efficiency: p.efficiency,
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

/// While Ctrl is held the rows stay where they are, as in Task Manager (issue 17), so the row about to be clicked does
/// not move away. Each row still takes its fresh numbers. A row whose process has ended keeps its last ones, and a new
/// process waits, until Ctrl is let go: nothing is inserted or removed under the pointer either.
pub fn hold_order(previous: &[Row], fresh: Vec<Row>) -> Vec<Row> {
    let mut by_key: HashMap<RowKey, Row> = fresh.into_iter().map(|r| (r.key.clone(), r)).collect();
    previous.iter().map(|old| by_key.remove(&old.key).unwrap_or_else(|| old.clone())).collect()
}

pub fn build_rows(snap: &Snapshot, view: &ViewState) -> Vec<Row> {
    match view.mode {
        ViewMode::List => {
            let mut rows: Vec<Row> = snap
                .procs
                .iter()
                .filter(|p| matches(p, &view.filter))
                .map(|p| proc_row(p, 0))
                .collect();
            rows.sort_by(|a, b| cmp_rows(a, b, view.sort));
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

    let sort_ix = |ixs: &mut Vec<usize>| {
        ixs.sort_by(|a, b| {
            cmp_rows(
                &proc_row(&procs[*a], 0),
                &proc_row(&procs[*b], 0),
                view.sort,
            )
        });
    };

    let mut out = Vec::with_capacity(procs.len());
    let mut roots: Vec<usize> = roots.into_iter().filter(|i| shown(i)).collect();
    sort_ix(&mut roots);
    // Iterative depth-first walk: a deep tree must not overflow the stack.
    let mut stack: Vec<(usize, u16)> = roots.into_iter().rev().map(|i| (i, 0)).collect();
    while let Some((i, depth)) = stack.pop() {
        let p = &procs[i];
        let mut kids: Vec<usize> = children[i].iter().copied().filter(|c| shown(c)).collect();
        let mut row = proc_row(p, depth);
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
            row.name = display_name(only);
            (row, Vec::new())
        } else {
            let first = members
                .iter()
                .min_by_key(|p| (p.start_time, p.pid))
                .expect("group is not empty");
            let head = Row {
                key: RowKey::App(key.clone()),
                name: display_name(first),
                pid: None,
                exe: first.exe.clone(),
                cpu: members.iter().map(|p| p.cpu).sum::<f32>().min(100.0),
                memory: members.iter().map(|p| p.memory).sum(),
                io_bps: members.iter().map(|p| p.disk_bps.unwrap_or(p.io_bps)).sum(),
                gpu: members.iter().map(|p| p.gpu).sum::<f32>().min(100.0),
                net_bps: members.iter().map(|p| p.net_bps).sum(),
                efficiency: members.iter().all(|p| p.efficiency),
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
        heads.sort_by(|a, b| cmp_rows(&a.0, &b.0, view.sort));
        out.push(Row {
            key: RowKey::Section(kind),
            name: String::new(),
            pid: None,
            exe: None,
            cpu: 0.0,
            memory: 0,
            io_bps: 0,
            gpu: 0.0,
            net_bps: None,
            efficiency: false,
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
                        row.name = display_name(p);
                        row
                    })
                    .collect();
                kids.sort_by(|a, b| cmp_rows(a, b, view.sort));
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
            start_time: start,
            cpu,
            memory: mem,
            io_bps: 0,
            disk_bps: None,
            gpu: 0.0,
            net_bps: None,
            leak: None,
        }
    }

    fn snap(procs: Vec<ProcInfo>) -> Snapshot {
        Snapshot {
            taken: Instant::now(),
            procs,
            threads: 0,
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
    fn ctrl_held_keeps_the_rows_in_place_with_fresh_numbers() {
        let by_cpu = ViewState { sort: Sort { key: SortKey::Cpu, desc: true }, ..ViewState::default() };
        let before = build_rows(&sample(), &by_cpu);
        let pids = |rows: &[Row]| rows.iter().map(|r| r.pid.unwrap()).collect::<Vec<_>>();
        assert_eq!(pids(&before), vec![3, 2, 5, 4, 1]);

        // a second later: init.exe is the busiest, chrome.exe (4) has ended and a new process (6) has started
        let mut procs = sample().procs;
        procs[0].cpu = 50.0;
        procs.retain(|p| p.pid != 4);
        procs.push(p(6, Some(1), "new.exe", 15, 90.0, 10));
        let later = snap(procs);

        let held = hold_order(&before, build_rows(&later, &by_cpu));
        assert_eq!(pids(&held), vec![3, 2, 5, 4, 1], "nothing moves, nothing is added or removed");
        assert_eq!(held[4].cpu, 50.0, "a row that stays takes its fresh numbers");
        assert_eq!(held[3].cpu, 1.0, "an ended process keeps its last numbers");

        // Ctrl let go: the next snapshot is sorted afresh
        assert_eq!(pids(&build_rows(&later, &by_cpu)), vec![6, 1, 3, 2, 5]);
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

    #[test]
    fn disk_bps_overrides_io_bps_when_present() {
        let mut s = types_sample();
        s.disk_per_process = true;
        s.procs[2].io_bps = 10_000;
        s.procs[2].disk_bps = Some(1_200);
        s.procs[3].io_bps = 20_000;
        s.procs[3].disk_bps = Some(300);
        s.procs[4].io_bps = 500;
        s.procs[4].disk_bps = None;
        let rows = build_rows(&s, &types_view());
        let chrome = rows.iter().find(|r| matches!(r.key, RowKey::App(_))).unwrap();
        assert_eq!(chrome.io_bps, 1_500);
        let agent = rows.iter().find(|r| r.pid == Some(5)).unwrap();
        assert_eq!(agent.io_bps, 500);
    }
}
