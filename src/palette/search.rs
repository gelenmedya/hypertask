//! What the command palette searches and in what order it answers. Everything here is plain data and runs over what is
//! already in memory (the commands, the latest snapshot's processes, the services read last), so a keystroke never
//! waits on the system. A process is known by its PID and start time, as everywhere else: a result for a process that
//! has ended since the palette opened finds nothing to act on instead of acting on a newer process with the same PID.

use crate::registry::Command;
use crate::snapshot::{ProcKey, Snapshot};
use crate::text;
use crate::win::services::{Action, StartType, State};

/// What a result stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Command(Command),
    Process(ProcKey),
    Service(String),
}

/// The kinds, in the order they win a tie.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Command,
    Process,
    Service,
}

/// One thing the palette can find.
#[derive(Clone, Debug)]
pub struct Entry {
    pub target: Target,
    pub kind: Kind,
    pub title: String,
    /// The grey text after the title: the key, the PID, the service's state.
    pub detail: String,
    /// Lower-case texts a query is matched against, the first being the title.
    fields: Vec<String>,
    /// Only for a process: its PID, for a query of digits.
    pid: Option<u32>,
    /// Breaks a tie: the busier process first.
    weight: f32,
    /// A service's state and startup type, for the actions it offers.
    pub state: Option<State>,
    start: Option<StartType>,
}

/// A service as the palette needs to know it.
#[derive(Clone, Debug)]
pub struct ServiceInfo {
    pub name: String,
    pub display: String,
    pub state: State,
    pub start: Option<StartType>,
}

/// What a process result can be asked to do, as the table's own actions have it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcAction {
    /// Select it in the Processes list.
    Show,
    End,
    EndTree,
    OpenLocation,
    Efficiency,
    SearchOnline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceAction {
    /// Select it in the Services list.
    Show,
    Start,
    Stop,
    Restart,
}

/// What choosing a row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Run {
    Command(Command),
    Process(ProcKey, ProcAction),
    Service(String, ServiceAction),
}

impl Entry {
    /// What choosing the result does by default: take the user to it.
    pub fn run(&self) -> Run {
        match &self.target {
            Target::Command(c) => Run::Command(*c),
            Target::Process(k) => Run::Process(*k, ProcAction::Show),
            Target::Service(n) => Run::Service(n.clone(), ServiceAction::Show),
        }
    }

    /// What Tab offers for the result: the actions on that process or service, with their names. A command has none.
    /// A service offers only what its state allows.
    pub fn actions(&self) -> Vec<(Run, String)> {
        match &self.target {
            Target::Command(_) => Vec::new(),
            Target::Process(k) => [
                (ProcAction::Show, text::show_in_processes()),
                (ProcAction::End, text::end_task()),
                (ProcAction::EndTree, text::end_process_tree()),
                (ProcAction::OpenLocation, text::open_file_location()),
                (ProcAction::Efficiency, text::efficiency_mode()),
                (ProcAction::SearchOnline, text::search_online()),
            ]
            .into_iter()
            .map(|(a, name)| (Run::Process(*k, a), name.to_string()))
            .collect(),
            Target::Service(n) => {
                let can = |action: Action| self.state.is_some_and(|state| action.allowed(state, self.start));
                let mut v = vec![(ServiceAction::Show, text::show_in_services())];
                if can(Action::Start) {
                    v.push((ServiceAction::Start, text::service_start()));
                }
                if can(Action::Stop) {
                    v.push((ServiceAction::Stop, text::service_stop()));
                }
                if can(Action::Restart) {
                    v.push((ServiceAction::Restart, text::service_restart()));
                }
                v.into_iter().map(|(a, name)| (Run::Service(n.clone(), a), name.to_string())).collect()
            }
        }
    }
}

/// The most of each kind a search returns: a list the eye can take in at once.
const MAX_COMMANDS: usize = 8;
const MAX_PROCESSES: usize = 8;
const MAX_SERVICES: usize = 6;

#[derive(Default)]
pub struct Index {
    entries: Vec<Entry>,
}

impl Index {
    /// `commands` are the ones that make sense now, with their titles and keys already worked out.
    pub fn build(commands: &[(Command, String, Option<String>)], snap: Option<&Snapshot>, services: &[ServiceInfo]) -> Self {
        let mut entries = Vec::with_capacity(commands.len() + snap.map_or(0, |s| s.procs.len()) + services.len());
        for (c, title, key) in commands {
            entries.push(Entry {
                target: Target::Command(*c),
                kind: Kind::Command,
                title: title.clone(),
                detail: key.clone().unwrap_or_default(),
                fields: vec![title.to_lowercase(), c.aliases().to_string()],
                pid: None,
                weight: 0.0,
                state: None,
                start: None,
            });
        }
        for p in snap.into_iter().flat_map(|s| s.procs.iter()) {
            // the program's own name finds it as well as the file name: "Google Chrome" and chrome.exe
            let mut fields = vec![p.name.to_lowercase()];
            if let Some(d) = p.description.as_deref() {
                fields.push(d.to_lowercase());
            }
            entries.push(Entry {
                target: Target::Process(p.key()),
                kind: Kind::Process,
                title: p.name.clone(),
                detail: text::pid_label(p.pid),
                fields,
                pid: Some(p.pid),
                weight: p.cpu,
                state: None,
                start: None,
            });
        }
        for s in services {
            entries.push(Entry {
                target: Target::Service(s.name.clone()),
                kind: Kind::Service,
                title: s.display.clone(),
                detail: s.name.clone(),
                fields: vec![s.display.to_lowercase(), s.name.to_lowercase()],
                pid: None,
                weight: 0.0,
                state: Some(s.state),
                start: s.start,
            });
        }
        Self { entries }
    }

    /// The answer to a query, best first. Nothing typed lists the commands.
    pub fn search(&self, query: &str) -> Vec<&Entry> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return self.entries.iter().filter(|e| e.kind == Kind::Command).take(MAX_COMMANDS * 2).collect();
        }
        let chars: Vec<char> = q.chars().collect();
        let mut hits: Vec<(i32, &Entry)> =
            self.entries.iter().filter_map(|e| e.score(&chars, &q).map(|s| (s, e))).collect();
        hits.sort_by(|(sa, a), (sb, b)| {
            sb.cmp(sa)
                .then(a.kind.cmp(&b.kind))
                .then(b.weight.partial_cmp(&a.weight).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        });
        let mut counts = [0usize; 3];
        let caps = [MAX_COMMANDS, MAX_PROCESSES, MAX_SERVICES];
        hits.into_iter()
            .filter(|(_, e)| {
                let n = &mut counts[e.kind as usize];
                *n += 1;
                *n <= caps[e.kind as usize]
            })
            .map(|(_, e)| e)
            .collect()
    }
}

impl Entry {
    fn score(&self, q: &[char], q_str: &str) -> Option<i32> {
        let mut best = self.fields.iter().filter_map(|f| fuzzy(q, f)).max();
        if let Some(pid) = self.pid
            && q_str.bytes().all(|b| b.is_ascii_digit())
        {
            let digits = pid.to_string();
            let by_pid = if digits == q_str {
                Some(900)
            } else if digits.starts_with(q_str) {
                Some(450)
            } else {
                None
            };
            best = best.max(by_pid);
        }
        best
    }
}

/// How well `q` matches `text` (both lower case), or `None`. An exact match beats a prefix, which beats a word start,
/// which beats a run inside a word, which beats letters in order with gaps between them.
pub fn fuzzy(q: &[char], text: &str) -> Option<i32> {
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.chars().collect();
    if t.len() < q.len() {
        return None;
    }
    // the shorter the text, the closer the match: "cmd" is nearer "cmd.exe" than "cmdkey.exe"
    let slack = (t.len() - q.len()).min(100) as i32;
    if t == q {
        return Some(1000);
    }
    if let Some(score) = run_score(&t, q) {
        return Some(score - slack);
    }
    // letters in order: each gap costs, each letter that starts a word or follows its predecessor earns
    let mut score = 100;
    let mut from = 0;
    let mut last: Option<usize> = None;
    for &c in q {
        let at = from + t[from..].iter().position(|x| *x == c)?;
        if last.is_some_and(|l| at == l + 1) {
            score += 8;
        } else {
            score -= (at - last.map_or(0, |l| l + 1)).min(20) as i32;
        }
        if at == 0 || !t[at - 1].is_alphanumeric() {
            score += 6;
        }
        last = Some(at);
        from = at + 1;
    }
    Some(score.clamp(1, 299))
}

fn run_score(t: &[char], q: &[char]) -> Option<i32> {
    // The "in" inside Windows must not hide the stronger match at the start of Installer.
    let mut inside = None;
    for (at, run) in t.windows(q.len()).enumerate() {
        if run != q {
            continue;
        }
        if at == 0 {
            return Some(800);
        }
        let penalty = at.min(50) as i32;
        if !t[at - 1].is_alphanumeric() {
            return Some(600 - penalty);
        }
        inside.get_or_insert(400 - penalty);
    }
    inside
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Instant;

    use super::*;
    use crate::app::Page;
    use crate::snapshot::ProcInfo;

    fn q(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    fn proc(pid: u32, start: u64, name: &str, desc: Option<&str>, cpu: f32) -> ProcInfo {
        ProcInfo {
            pid,
            parent: None,
            name: name.into(),
            exe: Some(Arc::new(PathBuf::from(format!("C:\\Apps\\{name}")))),
            description: desc.map(Arc::from),
            efficiency: false,
            has_window: false,
            windows_component: false,
            start_time: start,
            cpu,
            memory: 0,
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
            base_priority: 8,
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

    fn cmds() -> Vec<(Command, String, Option<String>)> {
        vec![
            (Command::Page(Page::Processes), "Processes".into(), Some("Ctrl+1".into())),
            (Command::Page(Page::Services), "Services".into(), Some("Ctrl+4".into())),
            (Command::TogglePause, "Pause the numbers".into(), None),
        ]
    }

    fn titles(hits: &[&Entry]) -> Vec<String> {
        hits.iter().map(|e| e.title.clone()).collect()
    }

    #[test]
    fn an_exact_match_beats_a_prefix_a_word_start_a_run_and_scattered_letters() {
        let s = |t: &str| fuzzy(&q("cmd"), t);
        let order = [s("cmd"), s("cmd.exe"), s("run cmd"), s("xcmdx"), s("c:\\my docs")];
        assert!(order.iter().all(Option::is_some), "{order:?}");
        let v: Vec<i32> = order.into_iter().flatten().collect();
        assert!(v.windows(2).all(|w| w[0] > w[1]), "{v:?}");
        assert_eq!(s("notepad"), None, "letters that are not there do not match");
        assert_eq!(fuzzy(&q("dmc"), "cmd"), None, "the order of the letters matters");
    }

    #[test]
    fn a_shorter_text_is_a_closer_match() {
        assert!(fuzzy(&q("cmd"), "cmd.exe") > fuzzy(&q("cmd"), "cmdkey.exe"));
    }

    #[test]
    fn a_word_start_still_counts_when_the_letters_also_occur_inside_an_earlier_word() {
        let services = [
            ("AudioSrv", "Windows Audio"),
            ("W32Time", "Windows Time"),
            ("WSearch", "Windows Search"),
            ("SDRSVC", "Windows Backup"),
            ("wuauserv", "Windows Update"),
            ("Spooler", "Print Spooler"),
            ("msiserver", "Windows Installer"),
        ]
        .map(|(name, display)| ServiceInfo { name: name.into(), display: display.into(), state: State::Running, start: None });
        let idx = Index::build(&[], None, &services);
        let hits = titles(&idx.search("in"));
        assert_eq!(hits[0], "Windows Installer", "{hits:?}");
    }

    #[test]
    fn nothing_typed_lists_the_commands_and_nothing_else() {
        let s = snap(vec![proc(10, 1, "a.exe", None, 1.0)]);
        let idx = Index::build(&cmds(), Some(&s), &[]);
        let hits = idx.search("   ");
        assert_eq!(titles(&hits), ["Processes", "Services", "Pause the numbers"]);
    }

    #[test]
    fn a_page_is_found_by_a_few_letters_and_ranks_above_a_loose_process_match() {
        let s = snap(vec![proc(10, 1, "pr_oc_esses_helper.exe", None, 50.0)]);
        let idx = Index::build(&cmds(), Some(&s), &[]);
        let hits = idx.search("proc");
        assert_eq!(hits[0].target, Target::Command(Command::Page(Page::Processes)));
    }

    #[test]
    fn a_process_is_found_by_its_file_name_its_program_name_and_its_pid() {
        let s = snap(vec![proc(4242, 7, "chrome.exe", Some("Google Chrome"), 3.0), proc(5, 8, "calc.exe", None, 0.0)]);
        let idx = Index::build(&[], Some(&s), &[]);
        assert_eq!(titles(&idx.search("chrome")), ["chrome.exe"]);
        assert_eq!(titles(&idx.search("google")), ["chrome.exe"]);
        assert_eq!(titles(&idx.search("4242")), ["chrome.exe"]);
        assert_eq!(titles(&idx.search("42")), ["chrome.exe"], "a PID prefix finds it too");
        assert!(idx.search("firefox").is_empty());
    }

    #[test]
    fn an_exact_pid_beats_a_name_that_merely_contains_the_digits() {
        let s = snap(vec![proc(1234, 1, "app.exe", None, 0.0), proc(9, 2, "tool1234.exe", None, 90.0)]);
        let idx = Index::build(&[], Some(&s), &[]);
        let hits = idx.search("1234");
        assert_eq!(hits[0].target, Target::Process(ProcKey { pid: 1234, start_time: 1 }));
    }

    #[test]
    fn two_processes_with_one_name_are_two_results_each_with_its_own_pid_and_start_time() {
        let s = snap(vec![
            proc(100, 11, "svc.exe", None, 1.0),
            proc(200, 22, "svc.exe", None, 9.0),
            // the PID of the first, reused later by a newer process
            proc(100, 33, "svc.exe", None, 0.0),
        ]);
        let idx = Index::build(&[], Some(&s), &[]);
        let hits = idx.search("svc");
        let keys: Vec<ProcKey> = hits
            .iter()
            .filter_map(|e| if let Target::Process(k) = e.target { Some(k) } else { None })
            .collect();
        assert_eq!(keys.len(), 3);
        // the busiest first, among equals
        assert_eq!(keys[0], ProcKey { pid: 200, start_time: 22 });
        // the same PID with another start time is another process
        assert!(keys.contains(&ProcKey { pid: 100, start_time: 11 }));
        assert!(keys.contains(&ProcKey { pid: 100, start_time: 33 }));
    }

    #[test]
    fn each_kind_is_capped_so_the_list_stays_short() {
        let procs: Vec<ProcInfo> = (0..40).map(|i| proc(i + 1, i as u64, &format!("worker{i}.exe"), None, i as f32)).collect();
        let s = snap(procs);
        let services: Vec<ServiceInfo> = (0..30)
            .map(|i| ServiceInfo { name: format!("svc{i}"), display: format!("Worker service {i}"), state: State::Running, start: None })
            .collect();
        let idx = Index::build(&cmds(), Some(&s), &services);
        let hits = idx.search("worker");
        assert_eq!(hits.iter().filter(|e| e.kind == Kind::Process).count(), MAX_PROCESSES);
        assert_eq!(hits.iter().filter(|e| e.kind == Kind::Service).count(), MAX_SERVICES);
    }

    #[test]
    fn a_service_is_found_by_its_display_name_and_by_its_key_name() {
        let services = vec![ServiceInfo { name: "wuauserv".into(), display: "Windows Update".into(), state: State::Stopped, start: None }];
        let idx = Index::build(&[], None, &services);
        assert_eq!(idx.search("update").len(), 1);
        assert_eq!(idx.search("wuau").len(), 1);
        assert_eq!(idx.search("update")[0].state, Some(State::Stopped));
    }

    #[test]
    fn tab_offers_a_processs_actions_keyed_by_pid_and_start_time() {
        let s = snap(vec![proc(100, 11, "svc.exe", None, 1.0)]);
        let idx = Index::build(&cmds(), Some(&s), &[]);
        let hit = idx.search("svc")[0];
        let key = ProcKey { pid: 100, start_time: 11 };
        assert_eq!(hit.run(), Run::Process(key, ProcAction::Show));
        let acts = hit.actions();
        assert!(acts.iter().all(|(r, _)| matches!(r, Run::Process(k, _) if *k == key)));
        assert!(acts.iter().any(|(r, _)| *r == Run::Process(key, ProcAction::End)));
        // a command has no actions of its own
        assert!(idx.search("")[0].actions().is_empty());
    }

    #[test]
    fn a_service_offers_only_what_its_state_allows() {
        let svc = |state| vec![ServiceInfo {
            name: "Spooler".into(), display: "Print Spooler".into(), state, start: Some(StartType::Manual),
        }];
        let acts = |state| {
            let idx = Index::build(&[], None, &svc(state));
            idx.search("spool")[0].actions().into_iter().map(|(r, _)| r).collect::<Vec<_>>()
        };
        let has = |v: &[Run], a| v.contains(&Run::Service("Spooler".into(), a));
        let stopped = acts(State::Stopped);
        assert!(has(&stopped, ServiceAction::Start) && !has(&stopped, ServiceAction::Stop));
        let running = acts(State::Running);
        assert!(has(&running, ServiceAction::Stop) && has(&running, ServiceAction::Restart) && !has(&running, ServiceAction::Start));
        let starting = acts(State::Starting);
        assert!(has(&starting, ServiceAction::Show) && !has(&starting, ServiceAction::Start) && !has(&starting, ServiceAction::Stop));
    }

    #[test]
    fn a_command_is_found_by_an_alias() {
        let idx = Index::build(&cmds(), None, &[]);
        assert_eq!(idx.search("freeze")[0].target, Target::Command(Command::TogglePause));
    }
}
