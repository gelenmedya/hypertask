//! Disk I/O per process, from an ETW session on Microsoft-Windows-Kernel-Disk.
//! Read and write completion events (IDs 10 and 11) carry TransferSize and IssuingThreadId.
//! Their byte offsets are resolved once per (event id, version, pointer width) via
//! `TdhGetEventInformation`, cached on the callback thread, and read directly from the payload.
//! `IssuingThreadId` is mapped back to a process ID using the collector's thread table and an
//! `OpenThread` fallback. Buffered writes flushed by the cache manager's lazy writer belong to
//! System (PID 4), which is how this provider attributes them.
//! Starting an ETW session needs administrator rights; unelevated runs (or a failed trace open)
//! fall back to NtQuerySystemInformation I/O counters.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER};
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
    EVENT_HEADER_FLAG_64_BIT_HEADER, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW,
    EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW,
    PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, ProcessTrace,
    PropertyParamCount, PropertyParamLength, PropertyStruct, StartTraceW, TDH_INTYPE_BOOLEAN,
    TDH_INTYPE_DOUBLE, TDH_INTYPE_FILETIME, TDH_INTYPE_FLOAT, TDH_INTYPE_GUID,
    TDH_INTYPE_HEXINT32, TDH_INTYPE_HEXINT64, TDH_INTYPE_INT8, TDH_INTYPE_INT16,
    TDH_INTYPE_INT32, TDH_INTYPE_INT64, TDH_INTYPE_POINTER, TDH_INTYPE_SIZET,
    TDH_INTYPE_SYSTEMTIME, TDH_INTYPE_UINT8, TDH_INTYPE_UINT16, TDH_INTYPE_UINT32,
    TDH_INTYPE_UINT64, TRACE_EVENT_INFO, TRACE_LEVEL_INFORMATION, TdhGetEventInformation,
    WNODE_FLAG_TRACED_GUID,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiskOffsets {
    transfer_size: usize,
    issuing_tid: usize,
}

thread_local! {
    /// Cached payload offsets keyed by (event_id, version, is_64bit) on the single ProcessTrace thread.
    static OFFSET_CACHE: RefCell<HashMap<(u16, u8, bool), Option<DiskOffsets>>> =
        RefCell::new(HashMap::new());
}

/// Returns whether the disk ETW session is currently active.
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

fn fixed_in_type_size(in_type: u16, is_64bit: bool) -> Option<usize> {
    let ptr_size = if is_64bit { 8 } else { 4 };
    match in_type as i32 {
        x if x == TDH_INTYPE_INT8.0 || x == TDH_INTYPE_UINT8.0 => Some(1),
        x if x == TDH_INTYPE_INT16.0 || x == TDH_INTYPE_UINT16.0 => Some(2),
        x if x == TDH_INTYPE_INT32.0
            || x == TDH_INTYPE_UINT32.0
            || x == TDH_INTYPE_FLOAT.0
            || x == TDH_INTYPE_BOOLEAN.0
            || x == TDH_INTYPE_HEXINT32.0 =>
        {
            Some(4)
        }
        x if x == TDH_INTYPE_INT64.0
            || x == TDH_INTYPE_UINT64.0
            || x == TDH_INTYPE_DOUBLE.0
            || x == TDH_INTYPE_FILETIME.0
            || x == TDH_INTYPE_HEXINT64.0 =>
        {
            Some(8)
        }
        x if x == TDH_INTYPE_GUID.0 || x == TDH_INTYPE_SYSTEMTIME.0 => Some(16),
        x if x == TDH_INTYPE_POINTER.0 || x == TDH_INTYPE_SIZET.0 => Some(ptr_size),
        _ => None,
    }
}

/// Reads a NUL-terminated UTF-16 string at `byte_offset` inside `buf`.
fn wide_name_at(buf: &[u8], byte_offset: usize) -> Option<String> {
    if byte_offset >= buf.len() || !byte_offset.is_multiple_of(2) {
        return None;
    }
    let slice = &buf[byte_offset..];
    let mut units = Vec::new();
    for &chunk in slice.as_chunks::<2>().0 {
        let u = u16::from_le_bytes(chunk);
        if u == 0 {
            return Some(String::from_utf16_lossy(&units));
        }
        units.push(u);
    }
    None
}

/// Resolves the byte offsets of `TransferSize` and `IssuingThreadId` from the provider's TDH schema.
fn resolve_offsets_tdh(record: &EVENT_RECORD, is_64bit: bool) -> Option<DiskOffsets> {
    let mut size = 0u32;
    let status = unsafe { TdhGetEventInformation(record, None, None, &mut size) };
    if status != ERROR_INSUFFICIENT_BUFFER.0 || size < size_of::<TRACE_EVENT_INFO>() as u32 {
        return None;
    }
    let mut aligned = vec![0u64; (size as usize).div_ceil(8)];
    let status = unsafe {
        TdhGetEventInformation(
            record,
            None,
            Some(aligned.as_mut_ptr().cast::<TRACE_EVENT_INFO>()),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(aligned.as_ptr().cast::<u8>(), (size as usize).min(aligned.len() * 8))
    };
    let info = unsafe { &*aligned.as_ptr().cast::<TRACE_EVENT_INFO>() };
    let count = info.TopLevelPropertyCount as usize;
    let props = unsafe {
        std::slice::from_raw_parts(info.EventPropertyInfoArray.as_ptr(), count)
    };

    let mut offset = 0usize;
    let mut transfer_size = None;
    let mut issuing_tid = None;

    for prop in props {
        let flags = prop.Flags.0;
        if (flags & (PropertyStruct.0 | PropertyParamLength.0 | PropertyParamCount.0)) != 0 {
            // Stop walking if we hit a variable-length or nested-struct field before finding both.
            break;
        }
        let prop_count = unsafe { prop.Anonymous2.count } as usize;
        if prop_count != 1 {
            break;
        }
        let raw_len = unsafe { prop.Anonymous3.length } as usize;
        let in_type = unsafe { prop.Anonymous1.nonStructType.InType };
        let field_size = if raw_len > 0 {
            raw_len
        } else {
            fixed_in_type_size(in_type, is_64bit)?
        };
        if let Some(name) = wide_name_at(bytes, prop.NameOffset as usize) {
            if name == "TransferSize" && field_size == 4 {
                transfer_size = Some(offset);
            } else if name == "IssuingThreadId" && field_size == 4 {
                issuing_tid = Some(offset);
            }
        }
        offset = offset.checked_add(field_size)?;
        if let (Some(ts), Some(tid)) = (transfer_size, issuing_tid) {
            return Some(DiskOffsets {
                transfer_size: ts,
                issuing_tid: tid,
            });
        }
    }
    None
}

fn cached_offsets(record: &EVENT_RECORD, is_64bit: bool) -> Option<DiskOffsets> {
    let key = (
        record.EventHeader.EventDescriptor.Id,
        record.EventHeader.EventDescriptor.Version,
        is_64bit,
    );
    OFFSET_CACHE.with(|cache| {
        if let Some(&cached) = cache.borrow().get(&key) {
            return cached;
        }
        let resolved = resolve_offsets_tdh(record, is_64bit);
        cache.borrow_mut().insert(key, resolved);
        resolved
    })
}

fn read_fields(offsets: DiskOffsets, payload: &[u8]) -> Option<(u64, u32)> {
    let transfer_size = u32::from_le_bytes(
        payload
            .get(offsets.transfer_size..offsets.transfer_size + 4)?
            .try_into()
            .ok()?,
    ) as u64;
    if transfer_size == 0 {
        return None;
    }
    let issuing_tid = u32::from_le_bytes(
        payload
            .get(offsets.issuing_tid..offsets.issuing_tid + 4)?
            .try_into()
            .ok()?,
    );
    Some((transfer_size, issuing_tid))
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
    if r.EventHeader.ProviderId != PROVIDER || r.UserData.is_null() {
        return;
    }
    if !matches!(r.EventHeader.EventDescriptor.Id, 10 | 11) {
        return;
    }
    let is_64bit = (r.EventHeader.Flags & EVENT_HEADER_FLAG_64_BIT_HEADER as u16) != 0;
    let Some(offsets) = cached_offsets(r, is_64bit) else {
        return;
    };
    let payload = unsafe { std::slice::from_raw_parts(r.UserData.cast::<u8>(), r.UserDataLength as usize) };
    let Some((transfer_size, issuing_tid)) = read_fields(offsets, payload) else {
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
    fn reads_fields_at_resolved_offsets() {
        let offsets = DiskOffsets {
            transfer_size: 8,
            issuing_tid: 52,
        };
        let mut payload = vec![0u8; 56];
        payload[8..12].copy_from_slice(&4096u32.to_le_bytes());
        payload[52..56].copy_from_slice(&8120u32.to_le_bytes());
        assert_eq!(read_fields(offsets, &payload), Some((4096, 8120)));
        assert_eq!(read_fields(offsets, &payload[..55]), None);
        payload[8..12].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(read_fields(offsets, &payload), None);
    }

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
