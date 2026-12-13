//! Disk I/O per process, from an ETW session on Microsoft-Windows-Kernel-Disk.
//! Read and write completion events (IDs 10 and 11) carry TransferSize and IssuingThreadId,
//! which is mapped back to a process ID using the collector's thread table and an OpenThread fallback.
//! Starting an ETW session needs administrator rights; unelevated runs fall back to NtQuerySystemInformation I/O counters.

use std::collections::HashMap;
use std::sync::Mutex;
use std::thread;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
    EVENT_HEADER_FLAG_64_BIT_HEADER, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW,
    EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW,
    PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, ProcessTrace, StartTraceW,
    TRACE_LEVEL_INFORMATION, WNODE_FLAG_TRACED_GUID,
};
use windows::Win32::System::Threading::{
    GetProcessIdOfThread, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
};
use windows::core::{GUID, HSTRING, PWSTR};

const SESSION: &str = "rustyfiles-hypertask-disk";

/// Microsoft-Windows-Kernel-Disk.
const PROVIDER: GUID = GUID::from_u128(0xc7bde69a_e1e0_4177_b6ef_283ad1525271);

/// Bytes read and written per PID since the last `take`.
static TOTALS: Mutex<Option<HashMap<u32, u64>>> = Mutex::new(None);

/// ThreadId -> ProcessId map refreshed on each collector tick.
static THREAD_PIDS: Mutex<Option<HashMap<u32, u32>>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiskEvent {
    transfer_size: u64,
    issuing_tid: u32,
}

/// Parses Microsoft-Windows-Kernel-Disk Read (10) and Write (11) completion events.
///
/// Layout:
/// - `0..4`: DiskNumber (u32)
/// - `4..8`: IrpFlags (u32)
/// - `8..12`: TransferSize (u32)
/// - `12..16`: ResponseTime (u32)
/// - `16..24`: ByteOffset (u64)
/// - `24..24+ptr`: FileObject (pointer)
/// - `24+ptr..24+2*ptr`: Irp (pointer)
/// - `24+2*ptr..32+2*ptr`: HighResResponseTime (u64)
/// - `32+2*ptr..36+2*ptr`: IssuingThreadId (u32)
fn parse(event_id: u16, is_64bit: bool, payload: &[u8]) -> Option<DiskEvent> {
    if !matches!(event_id, 10 | 11) {
        return None;
    }
    let ptr_size = if is_64bit { 8 } else { 4 };
    let tid_off = 32 + 2 * ptr_size;
    let transfer_size = u32::from_le_bytes(payload.get(8..12)?.try_into().ok()?) as u64;
    if transfer_size == 0 {
        return None;
    }
    let issuing_tid = u32::from_le_bytes(payload.get(tid_off..tid_off + 4)?.try_into().ok()?);
    Some(DiskEvent {
        transfer_size,
        issuing_tid,
    })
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

fn resolve_pid(issuing_tid: u32, header_pid: u32) -> Option<u32> {
    if issuing_tid != 0 {
        if let Some(&pid) = THREAD_PIDS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|m| m.get(&issuing_tid))
        {
            return Some(pid);
        }
        if let Some(pid) = lookup_thread_pid(issuing_tid) {
            THREAD_PIDS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(HashMap::new)
                .insert(issuing_tid, pid);
            return Some(pid);
        }
    }
    (header_pid != u32::MAX).then_some(header_pid)
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    let Some(r) = (unsafe { record.as_ref() }) else { return };
    if r.EventHeader.ProviderId != PROVIDER || r.UserData.is_null() {
        return;
    }
    let is_64bit = (r.EventHeader.Flags & EVENT_HEADER_FLAG_64_BIT_HEADER as u16) != 0;
    let payload = unsafe { std::slice::from_raw_parts(r.UserData.cast::<u8>(), r.UserDataLength as usize) };
    let Some(ev) = parse(r.EventHeader.EventDescriptor.Id, is_64bit, payload) else {
        return;
    };
    let Some(pid) = resolve_pid(ev.issuing_tid, r.EventHeader.ProcessId) else {
        return;
    };
    let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
    let entry = totals.get_or_insert_with(HashMap::new).entry(pid).or_default();
    *entry = entry.saturating_add(ev.transfer_size);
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
    p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p.FlushTimer = 1; // deliver at least once a second, as the collector reads
    p.LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    buf
}

/// Stops the session by name, whoever started it (this run, or one that crashed).
pub fn stop() {
    let mut props = properties();
    unsafe {
        let _ = ControlTraceW(
            CONTROLTRACE_HANDLE::default(),
            &HSTRING::from(SESSION),
            props.as_mut_ptr().cast(),
            EVENT_TRACE_CONTROL_STOP,
        );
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
    thread::Builder::new()
        .name("hypertask-disk".into())
        .spawn(|| {
            let mut name: Vec<u16> = SESSION.encode_utf16().chain(Some(0)).collect();
            let mut log = EVENT_TRACE_LOGFILEW {
                LoggerName: PWSTR(name.as_mut_ptr()),
                ..Default::default()
            };
            log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            log.Anonymous2.EventRecordCallback = Some(on_event);
            let trace = unsafe { OpenTraceW(&mut log) };
            if trace.Value == u64::MAX {
                log::warn!("disk trace could not be opened");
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
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload_64(transfer_size: u32, issuing_tid: u32) -> Vec<u8> {
        let mut p = vec![0u8; 52];
        p[8..12].copy_from_slice(&transfer_size.to_le_bytes());
        p[48..52].copy_from_slice(&issuing_tid.to_le_bytes());
        p
    }

    fn payload_32(transfer_size: u32, issuing_tid: u32) -> Vec<u8> {
        let mut p = vec![0u8; 44];
        p[8..12].copy_from_slice(&transfer_size.to_le_bytes());
        p[40..44].copy_from_slice(&issuing_tid.to_le_bytes());
        p
    }

    #[test]
    fn parses_64bit_read_and_write_events() {
        assert_eq!(
            parse(10, true, &payload_64(4096, 8120)),
            Some(DiskEvent {
                transfer_size: 4096,
                issuing_tid: 8120,
            })
        );
        assert_eq!(
            parse(11, true, &payload_64(65536, 9001)),
            Some(DiskEvent {
                transfer_size: 65536,
                issuing_tid: 9001,
            })
        );
    }

    #[test]
    fn parses_32bit_read_and_write_events() {
        assert_eq!(
            parse(10, false, &payload_32(1024, 42)),
            Some(DiskEvent {
                transfer_size: 1024,
                issuing_tid: 42,
            })
        );
        assert_eq!(
            parse(11, false, &payload_32(2048, 99)),
            Some(DiskEvent {
                transfer_size: 2048,
                issuing_tid: 99,
            })
        );
    }

    #[test]
    fn ignores_non_rw_zero_and_truncated_events() {
        let p64 = payload_64(4096, 100);
        assert_eq!(parse(12, true, &p64), None);
        assert_eq!(parse(14, true, &p64), None);
        assert_eq!(parse(10, true, &payload_64(0, 100)), None);
        assert_eq!(parse(10, true, &p64[..51]), None);
        let p32 = payload_32(4096, 100);
        assert_eq!(parse(11, false, &p32[..43]), None);
        assert_eq!(parse(10, false, &[]), None);
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn unelevated_the_session_is_refused() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if crate::win::shell::is_elevated() {
            return;
        }
        assert!(start().is_err());
    }

    #[test]
    fn totals_accumulation_saturates_on_overflow() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = take();
        let pid = 4242u32;
        {
            let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
            totals.get_or_insert_with(HashMap::new).insert(pid, u64::MAX - 10);
        }
        let mut payload = payload_64(4096, 0);
        let mut rec: EVENT_RECORD = unsafe { std::mem::zeroed() };
        rec.EventHeader.ProviderId = PROVIDER;
        rec.EventHeader.EventDescriptor.Id = 10;
        rec.EventHeader.Flags = EVENT_HEADER_FLAG_64_BIT_HEADER as u16;
        rec.EventHeader.ProcessId = pid;
        rec.UserData = payload.as_mut_ptr().cast();
        rec.UserDataLength = payload.len() as u16;
        unsafe { on_event(&mut rec) };
        let totals = take();
        assert_eq!(totals.get(&pid), Some(&u64::MAX));
        assert!(take().is_empty());
    }
}
