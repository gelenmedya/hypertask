//! The machine's TCP and UDP endpoints with their owning processes: what `netstat -ano` shows, read through
//! the IP Helper tables. Every process this user may query is listed; an elevated program's sockets are
//! owned by a process this caller cannot read the name of, so its rows show the PID alone (the page fills
//! the name in from the collector's snapshot when it can). Read-only: closing a connection needs
//! administrator rights and is not offered.
//!
//! The page's idea follows Argus's connections page; the code here is written from the IP Helper documentation:
//! `GetExtendedTcpTable` and `GetExtendedUdpTable` with the `*_OWNER_PID` variants return a table that
//! starts with a `DWORD` row count followed by the rows, and the row structs are the ones the SDK declares
//! (`MIB_TCPROW_OWNER_PID`, `MIB_TCP6ROW_OWNER_PID`, `MIB_UDPROW_OWNER_PID`, `MIB_UDP6ROW_OWNER_PID`). The
//! two calls differ only in which table constant and address family they are asked for, so this file has
//! one table reader, one row walker and one `OwnerRow` implementation per row struct.

use std::ffi::c_void;
use std::mem::{align_of, size_of};
use std::net::{Ipv4Addr, Ipv6Addr};

use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
    MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    pub fn name(self) -> &'static str {
        match self {
            Protocol::Tcp => "TCP",
            Protocol::Udp => "UDP",
        }
    }
}

/// A TCP connection's state, as `MIB_TCP_STATE_*` (declared in that numeric order). The page turns it into words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TcpState {
    Closed,
    Listen,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
    DeleteTcb,
}

impl TcpState {
    /// The state a row's `dwState` names: `MIB_TCP_STATE_LISTEN` is 2, `MIB_TCP_STATE_DELETE_TCB` is 12, and
    /// anything outside the declared range is read as closed rather than invented.
    fn from_mib(value: u32) -> TcpState {
        match value {
            2 => TcpState::Listen,
            3 => TcpState::SynSent,
            4 => TcpState::SynReceived,
            5 => TcpState::Established,
            6 => TcpState::FinWait1,
            7 => TcpState::FinWait2,
            8 => TcpState::CloseWait,
            9 => TcpState::Closing,
            10 => TcpState::LastAck,
            11 => TcpState::TimeWait,
            12 => TcpState::DeleteTcb,
            _ => TcpState::Closed,
        }
    }
}

/// One endpoint: where it is, where it talks to (TCP only; a listener and every UDP socket have no
/// remote end), and the process that owns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    pub protocol: Protocol,
    pub local: String,
    pub remote: Option<String>,
    pub state: Option<TcpState>,
    pub pid: u32,
}

/// The four tables `GetExtendedTcpTable` and `GetExtendedUdpTable` can return with owner PIDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Table {
    Tcp4,
    Tcp6,
    Udp4,
    Udp6,
}

impl Table {
    /// The call for this table, with the arguments the documentation lists: no sort, the owning PID, and
    /// the address family the table belongs to. `AF_INET6.0` and `AF_INET.0` are the `ADDRESS_FAMILY` values.
    fn fetch(self, buffer: Option<*mut c_void>, size: &mut u32) -> u32 {
        let sort = false;
        unsafe {
            match self {
                Table::Tcp4 => GetExtendedTcpTable(buffer, size, sort, AF_INET.0 as u32, TCP_TABLE_OWNER_PID_ALL, 0),
                Table::Tcp6 => GetExtendedTcpTable(buffer, size, sort, AF_INET6.0 as u32, TCP_TABLE_OWNER_PID_ALL, 0),
                Table::Udp4 => GetExtendedUdpTable(buffer, size, sort, AF_INET.0 as u32, UDP_TABLE_OWNER_PID, 0),
                Table::Udp6 => GetExtendedUdpTable(buffer, size, sort, AF_INET6.0 as u32, UDP_TABLE_OWNER_PID, 0),
            }
        }
    }
}

/// The most a table may grow to while filling it: past this the read is abandoned rather than
/// allocating without bound (a table of sockets is never anywhere near this on a real machine).
const MAX_TABLE_BYTES: usize = 64 * 1024 * 1024;

/// The first attempt's buffer: far more than a desktop's tables need, so the usual case is one call.
const FIRST_ATTEMPT_BYTES: usize = 64 * 1024;

/// How many times a fill is retried while the table grows underneath it.
const ATTEMPTS: usize = 6;

/// Reads one table into a byte buffer, starting at `FIRST_ATTEMPT_BYTES`.
///
/// The call is asked to fill a buffer, and a table that grew between being sized and being filled answers
/// `ERROR_INSUFFICIENT_BUFFER` with the size it now needs, so the buffer grows to that (plus a quarter and
/// some slack, since sockets open while the list is read) and the fill runs again, up to `MAX_TABLE_BYTES`
/// and `ATTEMPTS` tries. Any other failure, or a table that will not fit, reads as "no rows for this
/// family" rather than as an empty machine.
fn read_table<Q>(query: Q) -> Option<Vec<u8>>
where
    Q: Fn(Option<*mut c_void>, &mut u32) -> u32,
{
    let mut buffer: Vec<u64> = vec![0; FIRST_ATTEMPT_BYTES.div_ceil(8)];
    let mut capacity = buffer.len() * 8;
    for _ in 0..ATTEMPTS {
        let mut size = capacity as u32;
        match query(Some(buffer.as_mut_ptr().cast()), &mut size) {
            0 => {
                let filled = (size as usize).min(capacity);
                let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), filled) };
                return Some(bytes.to_vec());
            }
            rc if rc == ERROR_INSUFFICIENT_BUFFER.0 => {
                let needed = (size as usize).max(capacity);
                if needed > MAX_TABLE_BYTES {
                    return None;
                }
                let grown = needed.saturating_add((needed / 4).max(16 * 1024)).min(MAX_TABLE_BYTES);
                if grown <= capacity {
                    return None;
                }
                capacity = grown;
                buffer.resize(capacity.div_ceil(8), 0);
            }
            _ => return None,
        }
    }
    None
}

/// Where the rows begin in a table buffer: the SDK declares each table as
/// `{ DWORD dwNumEntries; <ROW> table[ANY_SIZE]; }`, so the array starts at the first offset that leaves
/// room for the count and satisfies the row struct's alignment.
fn row_start<T>() -> usize {
    let count = size_of::<u32>();
    let align = align_of::<T>();
    count.div_ceil(align) * align
}

/// Hands each row of a table buffer to `keep`, in the order the API returned them. A count that claims
/// more rows than the buffer holds stops the walk at the last whole row instead of reading past the end.
fn each_row<T, F>(bytes: &[u8], mut keep: F)
where
    T: Copy,
    F: FnMut(T),
{
    let start = row_start::<T>();
    let stride = size_of::<T>();
    let Some(count) = bytes.get(0..size_of::<u32>()).map(|c| u32::from_ne_bytes(c.try_into().unwrap()) as usize)
    else {
        return;
    };
    let mut offset = start;
    for _ in 0..count {
        if offset + stride > bytes.len() {
            return;
        }
        // The rows are not guaranteed to sit at the buffer's own alignment, so they are read as bytes.
        keep(unsafe { std::ptr::read_unaligned(bytes.as_ptr().add(offset).cast::<T>()) });
        offset += stride;
    }
}

/// A row struct as this module needs it: the fields the four owner tables share, read into one `Connection`.
trait OwnerRow: Copy {
    fn connection(&self) -> Connection;
}

impl OwnerRow for MIB_TCPROW_OWNER_PID {
    fn connection(&self) -> Connection {
        let state = TcpState::from_mib(self.dwState);
        Connection {
            protocol: Protocol::Tcp,
            local: address_v4(self.dwLocalAddr, self.dwLocalPort),
            // A listener has no peer; the table still fills the remote fields with zeros.
            remote: match state {
                TcpState::Listen => None,
                _ => Some(address_v4(self.dwRemoteAddr, self.dwRemotePort)),
            },
            state: Some(state),
            pid: self.dwOwningPid,
        }
    }
}

impl OwnerRow for MIB_TCP6ROW_OWNER_PID {
    fn connection(&self) -> Connection {
        let state = TcpState::from_mib(self.dwState);
        Connection {
            protocol: Protocol::Tcp,
            local: address_v6(self.ucLocalAddr, self.dwLocalPort),
            remote: match state {
                TcpState::Listen => None,
                _ => Some(address_v6(self.ucRemoteAddr, self.dwRemotePort)),
            },
            state: Some(state),
            pid: self.dwOwningPid,
        }
    }
}

impl OwnerRow for MIB_UDPROW_OWNER_PID {
    fn connection(&self) -> Connection {
        Connection {
            protocol: Protocol::Udp,
            local: address_v4(self.dwLocalAddr, self.dwLocalPort),
            remote: None,
            state: None,
            pid: self.dwOwningPid,
        }
    }
}

impl OwnerRow for MIB_UDP6ROW_OWNER_PID {
    fn connection(&self) -> Connection {
        Connection {
            protocol: Protocol::Udp,
            local: address_v6(self.ucLocalAddr, self.dwLocalPort),
            remote: None,
            state: None,
            pid: self.dwOwningPid,
        }
    }
}

/// Reads one table and appends its rows. A table that cannot be read contributes nothing.
fn collect<T: OwnerRow>(table: Table, out: &mut Vec<Connection>) {
    let Some(bytes) = read_table(|buffer, size| table.fetch(buffer, size)) else {
        return;
    };
    each_row::<T, _>(&bytes, |row| out.push(row.connection()));
}

/// Every TCP and UDP endpoint on the machine, listeners included. A family whose table cannot be read
/// contributes nothing rather than failing the whole list.
pub fn list() -> Vec<Connection> {
    let mut out = Vec::new();
    collect::<MIB_TCPROW_OWNER_PID>(Table::Tcp4, &mut out);
    collect::<MIB_TCP6ROW_OWNER_PID>(Table::Tcp6, &mut out);
    collect::<MIB_UDPROW_OWNER_PID>(Table::Udp4, &mut out);
    collect::<MIB_UDP6ROW_OWNER_PID>(Table::Udp6, &mut out);
    out
}

/// A row's port: the documentation keeps it in the low 16 bits in network byte order, so it is read the way
/// `ntohs` would read it.
fn port_of(word: u32) -> u16 {
    u16::from_be((word & 0xFFFF) as u16)
}

/// An IPv4 endpoint. The DWORD holds the four octets in memory order, which is what `Ipv4Addr` wants.
fn address_v4(address: u32, port: u32) -> String {
    format!("{}:{}", Ipv4Addr::from(address.to_ne_bytes()), port_of(port))
}

/// An IPv6 endpoint. The address is bracketed so the colon before the port cannot be read as part of it.
fn address_v6(address: [u8; 16], port: u32) -> String {
    format!("[{}]:{}", Ipv6Addr::from(address), port_of(port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_is_read_from_the_low_half() {
        assert_eq!(port_of(8080u16.to_be() as u32), 8080);
        assert_eq!(port_of(0), 0);
        // The high half is not part of the port even when a value carries one.
        assert_eq!(port_of(0xABCD_0000 | 80u16.to_be() as u32), 80);
    }

    #[test]
    fn an_ipv4_endpoint_keeps_the_stored_octets() {
        // 127.0.0.1 as the tables carry it: the octets in memory order.
        let stored = u32::from_ne_bytes([127, 0, 0, 1]);
        assert_eq!(address_v4(stored, 80u16.to_be() as u32), "127.0.0.1:80");
    }

    #[test]
    fn an_ipv6_endpoint_is_bracketed() {
        let address = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
        assert_eq!(address_v6(address.octets(), 443u16.to_be() as u32), "[fe80::1]:443");
    }

    #[test]
    fn a_state_is_read_by_its_declared_number() {
        assert_eq!(TcpState::from_mib(2), TcpState::Listen);
        assert_eq!(TcpState::from_mib(5), TcpState::Established);
        assert_eq!(TcpState::from_mib(1), TcpState::Closed);
        assert_eq!(TcpState::from_mib(99), TcpState::Closed);
    }

    #[test]
    fn a_listener_has_no_peer_and_a_connection_does() {
        let listener = MIB_TCPROW_OWNER_PID {
            dwState: 2,
            dwLocalAddr: u32::from_ne_bytes([127, 0, 0, 1]),
            dwLocalPort: 8080u16.to_be() as u32,
            dwRemoteAddr: 0,
            dwRemotePort: 0,
            dwOwningPid: 42,
        };
        let listening = listener.connection();
        assert_eq!(listening.local, "127.0.0.1:8080");
        assert_eq!(listening.remote, None);
        assert_eq!(listening.state, Some(TcpState::Listen));

        let peer = MIB_TCPROW_OWNER_PID { dwState: 5, dwRemotePort: 443u16.to_be() as u32, ..listener };
        let established = peer.connection();
        assert_eq!(established.state, Some(TcpState::Established));
        assert_eq!(established.remote.as_deref(), Some("0.0.0.0:443"));
    }

    #[test]
    fn a_udp_row_has_no_state_and_no_peer() {
        let row = MIB_UDPROW_OWNER_PID {
            dwLocalAddr: u32::from_ne_bytes([0, 0, 0, 0]),
            dwLocalPort: 5353u16.to_be() as u32,
            dwOwningPid: 7,
        };
        let connection = row.connection();
        assert_eq!(connection.protocol, Protocol::Udp);
        assert_eq!(connection.state, None);
        assert_eq!(connection.remote, None);
        assert_eq!(connection.pid, 7);
    }

    #[test]
    fn the_row_walk_stops_at_the_buffer_end() {
        // Count 7 claimed, one row of buffer: the walk keeps the one row that fits.
        let mut bytes = vec![0u8; 4 + 24];
        bytes[0..4].copy_from_slice(&7u32.to_ne_bytes());
        bytes[4..8].copy_from_slice(&5u32.to_ne_bytes());
        let mut seen = Vec::new();
        each_row::<MIB_TCPROW_OWNER_PID, _>(&bytes, |row| seen.push(row.dwState));
        assert_eq!(seen, vec![5]);
    }

    #[test]
    fn a_row_walk_over_a_short_buffer_reads_nothing() {
        let mut seen = 0;
        each_row::<MIB_TCPROW_OWNER_PID, _>(&[0u8; 2], |_| seen += 1);
        assert_eq!(seen, 0);
        each_row::<MIB_TCPROW_OWNER_PID, _>(&[], |_| seen += 1);
        assert_eq!(seen, 0);
    }

    #[test]
    fn a_growing_table_is_retried_until_it_fits() {
        // the fill fails twice with ERROR_INSUFFICIENT_BUFFER and a growing size, then succeeds
        use std::cell::Cell;
        let calls = Cell::new(0u32);
        let query = |ptr: Option<*mut c_void>, size: &mut u32| -> u32 {
            let n = calls.get();
            calls.set(n + 1);
            if ptr.is_none() {
                *size = 4096;
                return ERROR_INSUFFICIENT_BUFFER.0;
            }
            match n {
                0 => {
                    *size = 8192;
                    ERROR_INSUFFICIENT_BUFFER.0
                }
                1 => {
                    *size = 16384;
                    ERROR_INSUFFICIENT_BUFFER.0
                }
                _ => 0,
            }
        };
        let bytes = read_table(query).expect("retries until the table fits");
        assert!(bytes.len() >= 16384, "filled buffer holds the whole table, got {}", bytes.len());
    }

    #[test]
    fn a_table_that_never_fits_gives_up() {
        use std::cell::Cell;
        let calls = Cell::new(0u32);
        let query = |ptr: Option<*mut c_void>, size: &mut u32| -> u32 {
            let n = calls.get();
            calls.set(n + 1);
            if ptr.is_none() {
                *size = (MAX_TABLE_BYTES + 8) as u32;
                return ERROR_INSUFFICIENT_BUFFER.0;
            }
            *size = (calls.get() * 4 * 1024 * 1024).max(64 * 1024);
            ERROR_INSUFFICIENT_BUFFER.0
        };
        assert!(read_table(query).is_none(), "a table past the cap is abandoned, not allocated");
    }

    #[test]
    fn a_failing_table_is_not_an_empty_machine() {
        let query = |_: Option<*mut c_void>, _: &mut u32| -> u32 { 87 };
        assert!(read_table(query).is_none());
    }

    #[test]
    fn this_listeners_socket_is_listed_with_this_pid() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let all = list();
        let mine = all
            .iter()
            .find(|c| c.local == format!("127.0.0.1:{port}"))
            .expect("our listening socket");
        assert_eq!(mine.protocol, Protocol::Tcp);
        assert_eq!(mine.state, Some(TcpState::Listen));
        assert_eq!(mine.pid, std::process::id());
        assert!(mine.remote.is_none());
    }
}
