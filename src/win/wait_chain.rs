//! A single read-only Wait Chain Traversal session per request (54). No debug privilege is requested.

use std::time::Instant;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NO_MORE_FILES,
    ERROR_TOO_MANY_THREADS, HANDLE, WAIT_TIMEOUT,
};
use windows::Win32::System::Diagnostics::Debug::{
    self as wct, CloseThreadWaitChainSession, GetThreadWaitChain, OpenThreadWaitChainSession,
    WAIT_CHAIN_THREAD_OPTIONS, WAITCHAIN_NODE_INFO, WCT_MAX_NODE_COUNT,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::core::{BOOL, Error};

use crate::snapshot::ProcKey;
use super::sysproc::filetime_ticks;

const MAX_THREADS: usize = 1024;
const MAX_CHAINS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Denied,
    Gone,
    Unavailable,
    Timeout,
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
            Self::Denied
        } else if e.code() == ERROR_INVALID_PARAMETER.to_hresult() {
            Self::Gone
        } else {
            Self::Unavailable
        }
    }
}

#[derive(Default)]
pub struct Report {
    pub chains: Vec<Chain>,
    pub denied: bool,
    pub incomplete: bool,
}

pub struct Chain {
    pub thread: u32,
    pub cycle: bool,
    pub nodes: Vec<Node>,
}

pub enum Node {
    Thread { pid: u32, tid: u32, jump: Option<ProcKey> },
    Object { kind: Kind, name: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    CriticalSection, Mutex, Message, Alpc, Com, Activation, Thread, Process, Socket, Smb, Other,
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { let _ = CloseHandle(self.0); }
    }
}

struct Session(*mut std::ffi::c_void);

impl Session {
    fn open() -> Result<Self, Failure> {
        let raw = unsafe { OpenThreadWaitChainSession(Default::default(), None) };
        if raw.is_null() {
            return Err(Error::from_thread().into());
        }
        Ok(Self(raw))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { CloseThreadWaitChainSession(self.0) }
    }
}

impl Handle {
    fn live(&self) -> Result<(), Failure> {
        if unsafe { WaitForSingleObject(self.0, 0) } == WAIT_TIMEOUT { Ok(()) } else { Err(Failure::Gone) }
    }
}

fn process(key: ProcKey) -> Result<Handle, Failure> {
    // A frozen table may still hold a process that has exited, even after its PID is reused.
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    let handle = Handle(unsafe { OpenProcess(access, false, key.pid) }?);
    let (mut created, mut exited, mut kernel, mut user) = Default::default();
    unsafe { GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) }?;
    if filetime_ticks(created) != key.start_time {
        return Err(Failure::Gone);
    }
    handle.live()?;
    Ok(handle)
}

pub fn verify(key: ProcKey) -> Result<(), Failure> {
    process(key).map(drop)
}

/// The first node must still be one of the selected process's threads. Thread IDs also get reused.
fn record(
    report: &mut Report, nodes: &[WAITCHAIN_NODE_INFO], cycle: bool, pid: u32, tid: u32, known: &[ProcKey],
) {
    if nodes.iter().any(|n| n.ObjectStatus == wct::WctStatusNoAccess) {
        report.denied = true;
    }
    let Some((first, rest)) = nodes.split_first().filter(|(n, _)| n.ObjectType == wct::WctThreadType) else {
        report.incomplete = true;
        return;
    };
    // SAFETY: only WctThreadType uses the ThreadObject arm of the WCT union.
    let root = unsafe { first.Anonymous.ThreadObject };
    if root.ProcessId != pid || root.ThreadId != tid {
        report.incomplete = true;
        return;
    }
    if rest.is_empty() && first.ObjectStatus != wct::WctStatusBlocked && !cycle {
        if first.ObjectStatus != wct::WctStatusRunning && first.ObjectStatus != wct::WctStatusNoAccess {
            report.incomplete = true;
        }
        return;
    }
    let mut chain = Chain { thread: tid, cycle, nodes: Vec::new() };
    for n in rest {
        if n.ObjectStatus == wct::WctStatusNoAccess || n.ObjectStatus == wct::WctStatusError {
            report.incomplete = true;
            break;
        }
        if n.ObjectType == wct::WctThreadType {
            let t = unsafe { n.Anonymous.ThreadObject };
            let pid = t.ProcessId;
            // Bind a jump to a process observed before the query. A later snapshot cannot lend it a new identity.
            let jump = known.iter().find(|k| k.pid == pid && pid != root.ProcessId && pid != 0).copied();
            chain.nodes.push(Node::Thread { pid, tid: t.ThreadId, jump });
        } else {
            let kind = match n.ObjectType {
                wct::WctCriticalSectionType => Kind::CriticalSection,
                wct::WctMutexType => Kind::Mutex,
                wct::WctSendMessageType => Kind::Message,
                wct::WctAlpcType => Kind::Alpc,
                wct::WctComType => Kind::Com,
                wct::WctComActivationType => Kind::Activation,
                wct::WctThreadWaitType => Kind::Thread,
                wct::WctProcessWaitType => Kind::Process,
                wct::WctSocketIoType => Kind::Socket,
                wct::WctSmbIoType => Kind::Smb,
                _ => Kind::Other,
            };
            let wide = unsafe { &n.Anonymous.LockObject.ObjectName };
            let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
            chain.nodes.push(Node::Object { kind, name: String::from_utf16_lossy(&wide[..end]) });
        }
    }
    report.chains.push(chain);
}

fn inspect(session: &Session, report: &mut Report, pid: u32, tid: u32, known: &[ProcKey]) {
    let mut nodes = [WAITCHAIN_NODE_INFO::default(); WCT_MAX_NODE_COUNT as usize];
    let mut count = WCT_MAX_NODE_COUNT;
    let mut cycle = BOOL::default();
    let flags = WAIT_CHAIN_THREAD_OPTIONS(wct::WCT_OUT_OF_PROC_FLAG.0 | wct::WCT_OUT_OF_PROC_CS_FLAG.0
        | wct::WCT_OUT_OF_PROC_COM_FLAG.0 | wct::WCT_NETWORK_IO_FLAG);
    // The session is synchronous. Windows holds no pointers to these buffers after the call.
    let result = unsafe { GetThreadWaitChain(session.0, None, flags, tid, &mut count, nodes.as_mut_ptr(), &mut cycle) };
    if let Err(e) = result {
        if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
            report.denied = true;
            return;
        }
        report.incomplete = true;
        // These two errors return a usable prefix of a longer chain.
        if e.code() != ERROR_MORE_DATA.to_hresult() && e.code() != ERROR_TOO_MANY_THREADS.to_hresult() {
            return;
        }
    }
    record(report, &nodes[..count.min(WCT_MAX_NODE_COUNT) as usize], cycle.as_bool(), pid, tid, known);
}

pub fn analyze(key: ProcKey, known: &[ProcKey], deadline: Instant) -> Result<Report, Failure> {
    let subject = process(key)?;
    let threads = Handle(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }?);
    let session = Session::open()?;
    let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    unsafe { Thread32First(threads.0, &mut entry) }?;
    let mut report = Report::default();
    let mut checked = 0;
    loop {
        if Instant::now() >= deadline {
            return Err(Failure::Timeout);
        }
        if entry.th32OwnerProcessID == key.pid {
            if checked >= MAX_THREADS || report.chains.len() >= MAX_CHAINS {
                report.incomplete = true;
                break;
            }
            checked += 1;
            inspect(&session, &mut report, key.pid, entry.th32ThreadID, known);
        }
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        if let Err(e) = unsafe { Thread32Next(threads.0, &mut entry) } {
            if e.code() != ERROR_NO_MORE_FILES.to_hresult() {
                return Err(e.into());
            }
            break;
        }
    }
    subject.live()?;
    if checked == 0 { Err(Failure::Unavailable) } else { Ok(report) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, GetCurrentThreadId, ReleaseMutex,
    };

    fn thread_node(pid: u32, tid: u32) -> WAITCHAIN_NODE_INFO {
        WAITCHAIN_NODE_INFO {
            ObjectType: wct::WctThreadType,
            ObjectStatus: wct::WctStatusBlocked,
            Anonymous: wct::WAITCHAIN_NODE_INFO_0 {
                ThreadObject: wct::WAITCHAIN_NODE_INFO_0_1 {
                    ProcessId: pid,
                    ThreadId: tid,
                    ..Default::default()
                },
            },
        }
    }

    #[test]
    fn a_cycle_keeps_the_wait_object_and_only_links_known_foreign_owners() {
        let subject = ProcKey { pid: 10, start_time: 50 };
        let owner = ProcKey { pid: 11, start_time: 62 };
        let mutex = WAITCHAIN_NODE_INFO {
            ObjectType: wct::WctMutexType,
            ObjectStatus: wct::WctStatusOwned,
            ..Default::default()
        };
        let root = thread_node(10, 8);
        let nodes = [root, mutex, thread_node(11, 9), mutex, thread_node(12, 7), mutex, root];
        let mut report = Report::default();
        record(&mut report, &nodes, true, 10, 8, &[subject, owner]);
        let chain = &report.chains[0];
        assert!(chain.cycle);
        assert_eq!(chain.thread, 8);
        assert!(matches!(chain.nodes[0], Node::Object { kind: Kind::Mutex, .. }));
        assert!(matches!(chain.nodes[1], Node::Thread { tid: 9, jump: Some(k), .. } if k == owner));
        assert!(matches!(chain.nodes[3], Node::Thread { jump: None, .. }));
        assert!(matches!(chain.nodes[5], Node::Thread { jump: None, .. }));
    }

    #[test]
    fn running_denied_and_reused_threads_are_distinguishable() {
        let mut report = Report::default();
        let mut root = thread_node(10, 8);
        root.ObjectStatus = wct::WctStatusRunning;
        record(&mut report, &[root], false, 10, 8, &[]);
        assert!(report.chains.is_empty() && !report.denied && !report.incomplete);
        root.ObjectStatus = wct::WctStatusNoAccess;
        record(&mut report, &[root], false, 10, 8, &[]);
        assert!(report.chains.is_empty() && report.denied);
        let mut report = Report::default();
        record(&mut report, &[thread_node(20, 8)], false, 10, 8, &[]);
        assert!(report.chains.is_empty() && report.incomplete);
    }

    #[test]
    fn a_reused_pid_cannot_be_analyzed_or_followed() {
        let (mut created, mut exited, mut kernel, mut user) = Default::default();
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) }.unwrap();
        let mut key = ProcKey { pid: std::process::id(), start_time: filetime_ticks(created) };
        assert_eq!(verify(key), Ok(()));
        key.start_time += 1;
        assert_eq!(verify(key), Err(Failure::Gone));
        assert!(matches!(analyze(key, &[], Instant::now()), Err(Failure::Gone)));
    }

    #[test]
    #[ignore = "requires access to Windows Wait Chain Traversal"]
    fn sees_a_real_mutex_wait() {
        use std::{sync::mpsc, thread, time::Duration};

        let session = Session::open().unwrap();
        let mutex = Handle(unsafe { CreateMutexW(None, true, None) }.unwrap());
        let raw = mutex.0.0 as usize;
        let (tx, rx) = mpsc::channel();
        // The test owns the mutex until the helper has entered a bounded wait. Keep its handle alive across the join.
        thread::scope(|s| {
            s.spawn(move || {
                let handle = HANDLE(raw as _);
                tx.send(unsafe { GetCurrentThreadId() }).unwrap();
                if unsafe { WaitForSingleObject(handle, 3000) } == WAIT_OBJECT_0 {
                    unsafe { ReleaseMutex(handle) }.unwrap();
                }
            });
            let tid = rx.recv().unwrap();
            let mut report = Report::default();
            for _ in 0..20 {
                thread::sleep(Duration::from_millis(30));
                inspect(&session, &mut report, std::process::id(), tid, &[]);
                if !report.chains.is_empty() || report.denied {
                    break;
                }
            }
            unsafe { ReleaseMutex(mutex.0) }.unwrap();
            assert!(!report.denied, "Windows denied access");
            assert!(report.chains.iter().any(|c| c.thread == tid
                && c.nodes.iter().any(|n| matches!(n, Node::Object { kind: Kind::Mutex, .. }))));
        });
    }
}
