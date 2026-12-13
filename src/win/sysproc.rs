//! Every process in one system call. `NtQuerySystemInformation(SystemProcessInformation)` returns CPU times, the
//! private working set, I/O counters and thread counts for all processes without opening any of them, so a process
//! that refuses `OpenProcess` (a service, an elevated program) still shows its CPU and memory. Only the executable's
//! path needs a handle, and it is read once per process (`image_path`).

use std::collections::HashMap;
use std::mem::{align_of, size_of};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::Foundation::{CloseHandle, FILETIME, STATUS_INFO_LENGTH_MISMATCH};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    GetSystemTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

/// One process from one system call. Times are in 100 ns ticks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawProc {
    pub pid: u32,
    pub parent: Option<u32>,
    pub name: String,
    /// Creation time as a FILETIME (100 ns ticks since 1601), exactly as `GetProcessTimes` reports it.
    pub create_time: u64,
    /// User + kernel time since the process started.
    pub cpu_time: u64,
    pub private_ws: u64,
    /// Bytes read and written through any handle (files, devices and pipes, not only the disk), since the process
    /// started. Kept apart so the table can show the read and write columns.
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub threads: u32,
    /// Open handles, as Task Manager's Handles column.
    pub handles: u32,
    /// Page faults since the process started (soft and hard together; Windows' own count).
    pub page_faults: u64,
    /// Private bytes (what the process committed for itself), not the private working set: the leak detector and the
    /// Commit column read this.
    pub private_bytes: u64,
    /// Pagefile usage, bytes.
    pub pagefile_bytes: u64,
    /// 4 is the idle priority class, which efficiency mode sets.
    pub base_priority: i32,
}

/// `UNICODE_STRING`
#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

/// The documented head of `SYSTEM_PROCESS_INFORMATION` with the fields `windows` hides as reserved (layout as in the
/// Windows SDK's winternl.h and System Informer's phnt). `SYSTEM_THREAD_INFORMATION` (`ThreadEntry`) entries follow it.
/// Natural `repr(C)` alignment gives the same layout on x64 and ARM64.
#[repr(C)]
struct ProcessEntry {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

/// `SYSTEM_THREAD_INFORMATION` (layout from Windows SDK / phnt, 64-bit).
#[repr(C)]
struct ThreadEntry {
    kernel_time: i64,
    user_time: i64,
    create_time: i64,
    wait_time: u32,
    start_address: usize,
    unique_process: usize,
    unique_thread: usize,
    priority: i32,
    base_priority: i32,
    context_switches: u32,
    thread_state: u32,
    wait_reason: u32,
}

/// Reads every process and a ThreadId -> ProcessId map. `buf` is kept by the caller between passes so the answer
/// (about 700 KB for 350 processes) is not allocated again each second; it is `u64` so the entries are 8-byte aligned.
pub fn processes_and_threads(buf: &mut Vec<u64>) -> windows::core::Result<(Vec<RawProc>, HashMap<u32, u32>)> {
    if buf.is_empty() {
        buf.resize(128 * 1024, 0); // 1 MiB
    }
    loop {
        let bytes = (buf.len() * size_of::<u64>()).min(u32::MAX as usize) as u32;
        let mut needed = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr().cast(), bytes, &mut needed)
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            // Processes may start between this call and the next: leave room for them.
            let want = needed as usize + 64 * 1024;
            buf.resize(want.div_ceil(size_of::<u64>()).max(buf.len() * 2), 0);
            continue;
        }
        status.ok()?;
        let filled = (needed as usize).min(bytes as usize);
        let data = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), filled) };
        return Ok(parse_with_threads(data));
    }
}

#[cfg(test)]
pub fn processes(buf: &mut Vec<u64>) -> windows::core::Result<Vec<RawProc>> {
    processes_and_threads(buf).map(|(procs, _)| procs)
}

/// Walks the entries of a `SystemProcessInformation` answer. Every entry, thread entry, and name is bounds-checked
/// against the buffer, so a short or odd answer ends the walk instead of reading past it.
fn parse_with_threads(data: &[u8]) -> (Vec<RawProc>, HashMap<u32, u32>) {
    let mut out = Vec::with_capacity(512);
    let mut threads = HashMap::with_capacity(4096);
    let base = data.as_ptr() as usize;
    let end = base + data.len();
    let mut offset = 0usize;
    loop {
        if offset + size_of::<ProcessEntry>() > data.len() || !(base + offset).is_multiple_of(align_of::<ProcessEntry>()) {
            break;
        }
        let e = unsafe { &*data.as_ptr().add(offset).cast::<ProcessEntry>() };
        let pid = e.unique_process_id as u32;
        let ppid = e.inherited_from_unique_process_id as u32;
        out.push(RawProc {
            pid,
            parent: (ppid != 0 && ppid != pid).then_some(ppid),
            name: name(&e.image_name, base, end, pid),
            create_time: e.create_time as u64,
            cpu_time: (e.user_time as u64).saturating_add(e.kernel_time as u64),
            private_ws: e.working_set_private_size as u64,
            read_bytes: e.read_transfer_count as u64,
            write_bytes: e.write_transfer_count as u64,
            threads: e.number_of_threads,
            handles: e.handle_count,
            page_faults: e.page_fault_count as u64,
            private_bytes: e.private_page_count as u64,
            pagefile_bytes: e.pagefile_usage as u64,
            base_priority: e.base_priority,
        });

        let entry_end = if e.next_entry_offset != 0 {
            offset.saturating_add(e.next_entry_offset as usize).min(data.len())
        } else {
            data.len()
        };
        let mut t_off = offset + size_of::<ProcessEntry>();
        for _ in 0..e.number_of_threads {
            if t_off + size_of::<ThreadEntry>() > entry_end
                || !(base + t_off).is_multiple_of(align_of::<ThreadEntry>())
            {
                break;
            }
            let t = unsafe { &*data.as_ptr().add(t_off).cast::<ThreadEntry>() };
            let tid = t.unique_thread as u32;
            if tid != 0 {
                threads.insert(tid, t.unique_process as u32);
            }
            t_off += size_of::<ThreadEntry>();
        }

        if e.next_entry_offset == 0 || (e.next_entry_offset as usize) < size_of::<ProcessEntry>() {
            break;
        }
        offset += e.next_entry_offset as usize;
    }
    (out, threads)
}

#[cfg(test)]
fn parse(data: &[u8]) -> Vec<RawProc> {
    parse_with_threads(data).0
}

fn name(s: &UnicodeString, base: usize, end: usize, pid: u32) -> String {
    let start = s.buffer as usize;
    let len = s.length as usize;
    if s.buffer.is_null() || len == 0 {
        // The idle process has no image name; Windows calls it this.
        return if pid == 0 { "System Idle Process".into() } else { String::new() };
    }
    if start < base || start + len > end || !start.is_multiple_of(2) {
        return String::new();
    }
    let units = unsafe { std::slice::from_raw_parts(s.buffer, len / 2) };
    String::from_utf16_lossy(units)
}

pub fn filetime_ticks(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// Idle, kernel and user time of the whole machine, all cores together. Kernel time includes idle time.
pub fn system_times() -> Option<(u64, u64, u64)> {
    let (mut idle, mut kernel, mut user) = Default::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some((filetime_ticks(idle), filetime_ticks(kernel), filetime_ticks(user)))
}

/// Physical memory: (total, available), bytes.
pub fn memory() -> Option<(u64, u64)> {
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
    Some((m.ullTotalPhys, m.ullAvailPhys))
}

/// Committed memory and its limit, and the file cache, bytes: Task Manager's "Committed" and "Cached".
pub fn commit_and_cache() -> Option<(u64, u64, u64)> {
    let mut p = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    unsafe { GetPerformanceInfo(&mut p, p.cb) }.ok()?;
    let page = p.PageSize as u64;
    Some((p.CommitTotal as u64 * page, p.CommitLimit as u64 * page, p.SystemCache as u64 * page))
}

/// Seconds since Windows started.
pub fn uptime_secs() -> u64 {
    (unsafe { GetTickCount64() }) / 1000
}

/// The executable's full path. Needs a limited-information handle, which services and elevated programs refuse to
/// an unelevated caller: then `None`.
pub fn image_path(pid: u32) -> Option<PathBuf> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    let r = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) };
    unsafe {
        let _ = CloseHandle(h);
    }
    r.ok()?;
    buf.truncate(len as usize);
    (!buf.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_matches_the_sdk() {
        // Offsets from System Informer's phnt (ntexapi.h), 64-bit.
        assert_eq!(std::mem::offset_of!(ProcessEntry, create_time), 32);
        assert_eq!(std::mem::offset_of!(ProcessEntry, image_name), 56);
        assert_eq!(std::mem::offset_of!(ProcessEntry, unique_process_id), 80);
        assert_eq!(std::mem::offset_of!(ProcessEntry, working_set_size), 144);
        assert_eq!(std::mem::offset_of!(ProcessEntry, read_operation_count), 208);
        assert_eq!(size_of::<ProcessEntry>(), 256);
    }

    #[test]
    fn the_thread_layout_matches_the_sdk() {
        assert_eq!(size_of::<ThreadEntry>(), 80);
        assert_eq!(std::mem::offset_of!(ThreadEntry, unique_process), 40);
        assert_eq!(std::mem::offset_of!(ThreadEntry, unique_thread), 48);
    }

    #[test]
    fn parse_extracts_threads_per_process() {
        let total = size_of::<ProcessEntry>() + 2 * size_of::<ThreadEntry>();
        let mut buf = vec![0u64; total.div_ceil(8)];
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), total)
        };
        let pe = unsafe { &mut *bytes.as_mut_ptr().cast::<ProcessEntry>() };
        pe.unique_process_id = 424;
        pe.number_of_threads = 2;
        let t0 = unsafe {
            &mut *bytes.as_mut_ptr().add(size_of::<ProcessEntry>()).cast::<ThreadEntry>()
        };
        t0.unique_process = 424;
        t0.unique_thread = 1001;
        let t1 = unsafe {
            &mut *bytes
                .as_mut_ptr()
                .add(size_of::<ProcessEntry>() + size_of::<ThreadEntry>())
                .cast::<ThreadEntry>()
        };
        t1.unique_process = 424;
        t1.unique_thread = 1002;
        let (procs, threads) = parse_with_threads(bytes);
        assert_eq!(procs.len(), 1);
        assert_eq!(procs[0].pid, 424);
        assert_eq!(threads.get(&1001), Some(&424));
        assert_eq!(threads.get(&1002), Some(&424));
    }

    #[test]
    fn this_process_is_listed_with_its_own_numbers() {
        let mut buf = Vec::new();
        let all = processes(&mut buf).unwrap();
        assert!(all.len() > 10, "only {} processes", all.len());
        let me = all.iter().find(|p| p.pid == std::process::id()).expect("this process");
        assert!(me.name.to_ascii_lowercase().ends_with(".exe"), "{}", me.name);
        assert!(me.threads >= 1);
        assert!(me.private_ws > 0);
        assert!(me.create_time > 0);
        assert!(all.iter().any(|p| p.pid == 0 && p.name == "System Idle Process"));
        // The creation time is the one GetProcessTimes reports, so a PID can be checked against it exactly.
        let path = image_path(me.pid).expect("own path");
        assert!(path.is_absolute());
    }

    /// Two entries and a name in one buffer, laid out as `NtQuerySystemInformation` answers.
    fn canned() -> Vec<u64> {
        let entry = size_of::<ProcessEntry>();
        let name_at = 2 * entry;
        let mut buf = vec![0u64; (name_at + 32).div_ceil(8)];
        let base = buf.as_mut_ptr().cast::<u8>();
        let mut first: ProcessEntry = unsafe { std::mem::zeroed() };
        first.next_entry_offset = entry as u32;
        first.unique_process_id = 4;
        let mut second: ProcessEntry = unsafe { std::mem::zeroed() };
        second.number_of_threads = 7;
        second.unique_process_id = 1234;
        second.inherited_from_unique_process_id = 4;
        second.create_time = 132_000_000_000_000_000;
        second.user_time = 30;
        second.kernel_time = 12;
        second.working_set_private_size = 5_000;
        second.base_priority = 8;
        second.handle_count = 321;
        second.page_fault_count = 9_876;
        second.pagefile_usage = 70_000;
        second.private_page_count = 80_000;
        second.read_transfer_count = 1_000;
        second.write_transfer_count = 250;
        let name: Vec<u16> = "app.exe".encode_utf16().collect();
        unsafe {
            let dst = base.add(name_at).cast::<u16>();
            std::ptr::copy_nonoverlapping(name.as_ptr(), dst, name.len());
            second.image_name = UnicodeString {
                length: (name.len() * 2) as u16,
                maximum_length: (name.len() * 2) as u16,
                buffer: dst,
            };
            std::ptr::write(base.cast::<ProcessEntry>(), first);
            std::ptr::write(base.add(entry).cast::<ProcessEntry>(), second);
        }
        buf
    }

    #[test]
    fn a_canned_answer_parses_every_widened_field() {
        let buf = canned();
        let data = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len() * 8) };
        let all = parse(data);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].pid, 4);
        let p = &all[1];
        assert_eq!((p.pid, p.parent, p.name.as_str()), (1234, Some(4), "app.exe"));
        assert_eq!((p.threads, p.handles, p.page_faults), (7, 321, 9_876));
        assert_eq!((p.private_ws, p.private_bytes, p.pagefile_bytes), (5_000, 80_000, 70_000));
        assert_eq!((p.read_bytes, p.write_bytes), (1_000, 250));
        assert_eq!((p.cpu_time, p.base_priority), (42, 8));
    }

    #[test]
    fn a_name_pointing_outside_the_answer_is_dropped() {
        let mut buf = canned();
        let data_len = buf.len() * 8;
        // the second entry's name now points before the buffer
        let entry = size_of::<ProcessEntry>();
        let e = unsafe { &mut *buf.as_mut_ptr().cast::<u8>().add(entry).cast::<ProcessEntry>() };
        e.image_name.buffer = 8usize as *const u16;
        let data = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), data_len) };
        assert_eq!(parse(data)[1].name, "");
    }

    #[test]
    fn a_short_answer_ends_the_walk() {
        assert!(parse(&[]).is_empty());
        assert!(parse(&[0u8; 16]).is_empty());
    }

    #[test]
    fn machine_totals_are_readable() {
        let (idle, kernel, user) = system_times().unwrap();
        assert!(kernel >= idle && user > 0);
        let (total, avail) = memory().unwrap();
        assert!(total > avail && avail > 0);
        let (commit, limit, cache) = commit_and_cache().unwrap();
        assert!(limit >= commit && commit > 0 && cache > 0);
        assert!(uptime_secs() > 0);
    }
}
