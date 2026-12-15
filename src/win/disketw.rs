//! Disk I/O per process, from an ETW session on Microsoft-Windows-Kernel-Disk.
//! Read and write completion events (IDs 10 and 11) carry TransferSize and IssuingThreadId,
//! read by name through TDH and mapped back to a process ID using the collector's thread table
//! and an OpenThread fallback.
//! Starting an ETW session needs administrator rights; unelevated runs (or a failed trace open)
//! fall back to NtQuerySystemInformation I/O counters.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
    EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
    EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD,
    PROCESS_TRACE_MODE_REAL_TIME, PROPERTY_DATA_DESCRIPTOR, ProcessTrace, StartTraceW,
    TRACE_LEVEL_INFORMATION, TdhGetProperty, WNODE_FLAG_TRACED_GUID,
};
use windows::Win32::System::Threading::{
    GetProcessIdOfThread, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
};
use windows::core::{GUID, HSTRING, PWSTR};

const SESSION: &str = "rustyfiles-hypertask-disk";

/// Microsoft-Windows-Kernel-Disk.
const PROVIDER: GUID = GUID::from_u128(0xc7bde69a_e1e0_4177_b6ef_283ad1525271);

/// True while the real-time trace session is active and delivering events.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Bytes read and written per PID since the last `take`.
static TOTALS: Mutex<Option<HashMap<u32, u64>>> = Mutex::new(None);

/// ThreadId -> ProcessId map refreshed on each collector tick while active.
static THREAD_PIDS: Mutex<Option<HashMap<u32, u32>>> = Mutex::new(None);

/// Returns whether the disk ETW session is currently active.
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

fn tdh_u32(record: &EVENT_RECORD, name: &HSTRING) -> Option<u32> {
    let desc = PROPERTY_DATA_DESCRIPTOR {
        PropertyName: name.as_ptr() as u64,
        ArrayIndex: u32::MAX,
        Reserved: 0,
    };
    let mut buf = [0u8; 4];
    let status = unsafe { TdhGetProperty(record, None, &[desc], &mut buf) };
    (status == 0).then(|| u32::from_le_bytes(buf))
}

/// Replaces the cached ThreadId -> ProcessId table from the collector's process snapshot.
pub fn update_threads(map: HashMap<u32, u32>) {
    *THREAD_PIDS.lock().unwrap_or_else(|e| e.into_inner()) = Some(map);
}

fn lookup_thread_pid(tid: u32) -> Option<u32> {
    let Ok(h) = (unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, tid) }) else {
        return None;
    };
    let pid = unsafe { GetProcessIdOfThread(h) };
    unsafe {
        let _ = CloseHandle(h);
    }
    (pid != 0).then_some(pid)
}

/// Resolves an issuing thread ID to its owning PID.
/// Never falls back to `EventHeader.ProcessId`, because disk completion events often fire in
/// DPC/kernel context where the header PID is unrelated to the process that issued the I/O.
fn resolve_pid(issuing_tid: u32) -> Option<u32> {
    if issuing_tid == 0 {
        return None;
    }
    if let Some(&pid) = THREAD_PIDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&issuing_tid))
    {
        return Some(pid);
    }
    let pid = lookup_thread_pid(issuing_tid)?;
    THREAD_PIDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(issuing_tid, pid);
    Some(pid)
}

fn record_bytes(pid: u32, transfer_size: u64) {
    if transfer_size == 0 {
        return;
    }
    let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
    let entry = totals.get_or_insert_with(HashMap::new).entry(pid).or_default();
    *entry = entry.saturating_add(transfer_size);
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    let Some(r) = (unsafe { record.as_ref() }) else { return };
    if r.EventHeader.ProviderId != PROVIDER {
        return;
    }
    if !matches!(r.EventHeader.EventDescriptor.Id, 10 | 11) {
        return;
    }
    let transfer_size = match tdh_u32(r, &HSTRING::from("TransferSize")) {
        Some(n) if n > 0 => n as u64,
        _ => return,
    };
    let Some(issuing_tid) = tdh_u32(r, &HSTRING::from("IssuingThreadId")) else {
        return;
    };
    let Some(pid) = resolve_pid(issuing_tid) else {
        return;
    };
    record_bytes(pid, transfer_size);
}

/// Disk bytes read and written per process since the previous call.
pub fn take() -> HashMap<u32, u64> {
    TOTALS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default()
}

/// EVENT_TRACE_PROPERTIES followed by room for the session's name, which Windows writes there.
fn properties() -> Vec<u64> {
    let bytes = size_of::<EVENT_TRACE_PROPERTIES>() + (SESSION.len() + 1) * 2 + 64;
    let mut buf = vec![0u64; bytes.div_ceil(8)];
    let p = unsafe { &mut *buf.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>() };
    p.Wnode.BufferSize = (buf.len() * 8) as u32;
    p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p.Wnode.ClientContext = 1; // QueryPerformanceCounter timestamps
    p.BufferSize = 64; // 64 KB buffers: disk events are much more frequent than network ones
    p.MinimumBuffers = 16;
    p.MaximumBuffers = 64;
    p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p.FlushTimer = 1; // deliver at least once a second, as the collector reads
    p.LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    buf
}

/// Stops the session by name, whoever started it (this run, or one that crashed).
pub fn stop() {
    ACTIVE.store(false, Ordering::Relaxed);
    let mut props = properties();
    let r = unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE::default(),
            &HSTRING::from(SESSION),
            props.as_mut_ptr().cast(),
            EVENT_TRACE_CONTROL_STOP,
        )
    };
    if r.0 == 0 {
        let p = unsafe { &*props.as_ptr().cast::<EVENT_TRACE_PROPERTIES>() };
        if p.EventsLost > 0 {
            log::warn!("disk trace lost {} events", p.EventsLost);
        }
    }
    *TOTALS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *THREAD_PIDS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Starts the session and a thread that delivers its events. `Err` says why (unelevated: access denied).
pub fn start() -> Result<(), String> {
    stop();
    let mut props = properties();
    let mut handle = CONTROLTRACE_HANDLE::default();
    let r = unsafe { StartTraceW(&mut handle, &HSTRING::from(SESSION), props.as_mut_ptr().cast()) };
    if r.0 != 0 {
        return Err(format!("StartTrace: {}", windows::core::Error::from(r.to_hresult()).message()));
    }
    let r = unsafe {
        EnableTraceEx2(
            handle,
            &PROVIDER,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
            TRACE_LEVEL_INFORMATION as u8,
            u64::MAX,
            0,
            0,
            None,
        )
    };
    if r.0 != 0 {
        stop();
        return Err(format!("EnableTrace: {}", windows::core::Error::from(r.to_hresult()).message()));
    }
    ACTIVE.store(true, Ordering::Relaxed);
    if let Err(e) = thread::Builder::new().name("hypertask-disk".into()).spawn(|| {
        let mut name: Vec<u16> = SESSION.encode_utf16().chain(Some(0)).collect();
        let mut log = EVENT_TRACE_LOGFILEW {
            LoggerName: PWSTR(name.as_mut_ptr()),
            ..Default::default()
        };
        log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        log.Anonymous2.EventRecordCallback = Some(on_event);
        let trace = unsafe { OpenTraceW(&mut log) };
        if trace.Value == u64::MAX {
            log::warn!("disk trace could not be opened; falling back to handle I/O counters");
            stop();
            return;
        }
        // returns when the session stops
        let r = unsafe { ProcessTrace(&[trace], None, None) };
        if r.0 != 0 {
            log::warn!("disk trace ended: {r:?}");
        }
        unsafe {
            let _ = CloseTrace(trace);
        }
        ACTIVE.store(false, Ordering::Relaxed);
    }) {
        stop();
        return Err(e.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn resolve_pid_uses_thread_map_and_drops_unknown() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = HashMap::new();
        map.insert(8120, 4242);
        update_threads(map);

        assert_eq!(resolve_pid(8120), Some(4242));
        assert_eq!(resolve_pid(0), None);
        // Unknown TID that does not exist in OS should be dropped (None), never attributed to another PID.
        assert_eq!(resolve_pid(u32::MAX), None);

        *THREAD_PIDS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[test]
    fn unelevated_the_session_is_refused() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if crate::win::shell::is_elevated() {
            return;
        }
        assert!(start().is_err());
        assert!(!is_active());
    }

    #[test]
    fn totals_accumulation_saturates_on_overflow() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take();
        let pid = 4242u32;
        record_bytes(pid, u64::MAX - 10);
        record_bytes(pid, 4096);
        record_bytes(pid, 0);
        let totals = take();
        assert_eq!(totals.get(&pid), Some(&u64::MAX));
        assert!(take().is_empty());
    }
}
