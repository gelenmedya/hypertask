//! What the machine is, as Windows' Task Manager shows it beside the charts: the processor's name, speed, cores and
//! caches; the memory's speed, slots and form factor; the graphics adapters; the network connection. It doesn't
//! change while the machine runs, so it is read once, on a thread of its own, without administrator rights.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIDevice, IDXGIFactory1};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, GetLogicalDrives, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::core::{HSTRING, Interface as _};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
    GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6};
use windows::Win32::System::SystemInformation::{
    CpuSetInformation, GetLogicalProcessorInformationEx, GetPhysicallyInstalledSystemMemory,
    GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION, GetSystemFirmwareTable, RSMB, RelationAll,
    RelationCache, RelationProcessorCore, RelationProcessorPackage, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, IsProcessorFeaturePresent, PF_VIRT_FIRMWARE_ENABLED,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hardware {
    pub cpu: Cpu,
    pub memory: Memory,
    pub gpus: Vec<Gpu>,
    pub network: Option<Network>,
    pub disks: Vec<Disk>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    /// Windows' number for it: "Disk 0" in Disk Management and Task Manager.
    pub number: u32,
    pub model: Option<String>,
    /// "SSD", "HDD", "SSD (NVMe)", "Removable"...
    pub kind: Option<String>,
    pub size: Option<u64>,
    /// The drive letters of its volumes.
    pub letters: Vec<char>,
    /// Windows is on it.
    pub system: bool,
    /// What the drive itself reports about its health, when it can be read without administrator rights.
    pub health: Option<DiskHealth>,
}

/// A drive's own health report: a failure prediction and the few counters that mean the same thing on
/// every drive (temperature, wear, spare, reallocated sectors). `None` fields are "not reported", never
/// invented.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskHealth {
    /// SMART predicts failure, or an NVMe critical warning bit is set.
    pub failing: Option<bool>,
    /// Percentage of rated endurance used (NVMe health log).
    pub wear_used_percent: Option<u8>,
    /// Available spare, percent (NVMe health log).
    pub spare_percent: Option<u8>,
    /// Temperature in Celsius (NVMe composite temperature, or SMART attribute C2).
    pub temp_c: Option<i32>,
    /// Reallocated sectors (SMART attribute 05h raw value).
    pub reallocated: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cpu {
    pub name: Option<String>,
    pub base_mhz: Option<u32>,
    pub sockets: u32,
    pub cores: u32,
    pub logical: u32,
    /// Bytes of L1, L2 and L3 cache, every core's added up, as Task Manager counts them.
    pub caches: [u64; 3],
    /// Hardware virtualization is switched on in the firmware.
    pub virtualization: bool,
    /// Every logical processor with its class, in Windows' order (group, then index).
    pub core_classes: Vec<Core>,
}

/// What a logical processor is on a hybrid chip. A chip whose cores are all alike has only `Performance`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoreClass {
    #[default]
    Performance,
    Efficiency,
    /// The low-power cores some chips have beside the efficiency ones.
    LowPower,
}

/// One logical processor: the same (group, index) pair the `Processor Information` counter names it by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Core {
    pub group: u16,
    pub index: u16,
    pub class: CoreClass,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Memory {
    /// Installed, bytes (what the modules hold, not what Windows can use).
    pub installed: Option<u64>,
    /// MT/s the modules run at.
    pub speed: Option<u32>,
    pub slots_used: Option<u32>,
    pub slots_total: Option<u32>,
    pub form_factor: Option<&'static str>,
    /// "DDR4", "DDR5", "LPDDR5"…: what the power estimate of the modules goes by.
    pub kind: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub name: String,
    /// The adapter's LUID as the "GPU Adapter Memory" counter starts its instance names with it
    /// ("luid_0x00000000_0x0000d5f1"): how the live memory figures are matched to this adapter.
    pub luid: String,
    pub dedicated: u64,
    pub shared: u64,
    /// The user-mode driver's version, "31.0.24033.1003".
    pub driver: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    /// "Ethernet", "Wi-Fi": the connection's name in Windows.
    pub name: String,
    /// The adapter ("Realtek PCIe GbE Family Controller").
    pub adapter: String,
    pub ipv4: Option<Ipv4Addr>,
    pub ipv6: Option<Ipv6Addr>,
    pub wireless: bool,
    /// Bits per second the link was negotiated at.
    pub link_speed: Option<u64>,
}

pub fn read() -> Hardware {
    Hardware {
        cpu: cpu(),
        memory: memory(),
        gpus: gpus(),
        network: network(),
        disks: disks(),
    }
}

fn cpu() -> Cpu {
    let key = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    let mut c = Cpu {
        name: super::registry::hklm_string(key, "ProcessorNameString").map(|s| s.trim().to_string()),
        base_mhz: super::registry::hklm_dword(key, "~MHz"),
        logical: unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) },
        virtualization: unsafe { IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) }.as_bool(),
        core_classes: cores(),
        ..Cpu::default()
    };
    let mut len = 0u32;
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationAll, None, &mut len) };
    if len == 0 {
        return c;
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    if unsafe { GetLogicalProcessorInformationEx(RelationAll, Some(buf.as_mut_ptr().cast()), &mut len) }.is_err() {
        return c;
    }
    let bytes = len as usize;
    let mut offset = 0usize;
    // records of their own size each; every one is checked to lie inside what Windows wrote
    while offset + size_of::<u32>() * 2 <= bytes {
        let rec = unsafe { &*(buf.as_ptr().cast::<u8>().add(offset).cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()) };
        let size = rec.Size as usize;
        if size == 0 || offset + size > bytes {
            break;
        }
        match rec.Relationship {
            r if r == RelationProcessorCore => c.cores += 1,
            r if r == RelationProcessorPackage => c.sockets += 1,
            r if r == RelationCache => {
                let cache = unsafe { rec.Anonymous.Cache };
                if (1..=3).contains(&cache.Level) {
                    c.caches[cache.Level as usize - 1] += cache.CacheSize as u64;
                }
            }
            _ => {}
        }
        offset += size;
    }
    c
}

/// Windows' efficiency class of each logical processor (`GetSystemCpuSetInformation`; a higher number is a faster,
/// hungrier core), as (group, index, class). Empty where the call fails: the cores are then drawn without a class.
fn cpu_sets() -> Vec<(u16, u8, u8)> {
    let mut len = 0u32;
    let _ = unsafe { GetSystemCpuSetInformation(None, 0, &mut len, None, None) };
    if len == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let info = buf.as_mut_ptr().cast::<SYSTEM_CPU_SET_INFORMATION>();
    if !unsafe { GetSystemCpuSetInformation(Some(info), len, &mut len, None, None) }.as_bool() {
        return Vec::new();
    }
    let bytes = (len as usize).min(buf.len() * 8);
    let base = buf.as_ptr().cast::<u8>();
    let (mut offset, mut out) = (0usize, Vec::new());
    // records of their own size each; every one is checked to lie inside what Windows wrote
    while offset + size_of::<SYSTEM_CPU_SET_INFORMATION>() <= bytes {
        let rec = unsafe { std::ptr::read_unaligned(base.add(offset).cast::<SYSTEM_CPU_SET_INFORMATION>()) };
        let size = rec.Size as usize;
        if size < size_of::<SYSTEM_CPU_SET_INFORMATION>() || offset + size > bytes {
            break;
        }
        if rec.Type == CpuSetInformation {
            let c = unsafe { rec.Anonymous.CpuSet };
            out.push((c.Group, c.LogicalProcessorIndex, c.EfficiencyClass));
        }
        offset += size;
    }
    out
}

/// Names each class by rank. One class on the whole chip is a chip of alike cores: all `Performance`. With two, the
/// lower is `Efficiency`; with three or more, the lowest is `LowPower` and the ones between are `Efficiency`.
pub fn classify(classes: &[u8]) -> Vec<CoreClass> {
    let mut ranks: Vec<u8> = classes.to_vec();
    ranks.sort_unstable();
    ranks.dedup();
    classes
        .iter()
        .map(|c| match ranks.iter().position(|r| r == c) {
            Some(i) if i + 1 == ranks.len() => CoreClass::Performance,
            Some(0) if ranks.len() >= 3 => CoreClass::LowPower,
            Some(_) => CoreClass::Efficiency,
            None => CoreClass::Performance,
        })
        .collect()
}

/// How many logical processors there are of each class: (performance, efficiency, low-power).
pub fn class_counts(cores: &[Core]) -> (usize, usize, usize) {
    let count = |class| cores.iter().filter(|c| c.class == class).count();
    (count(CoreClass::Performance), count(CoreClass::Efficiency), count(CoreClass::LowPower))
}

fn cores() -> Vec<Core> {
    let sets = cpu_sets();
    let classes = classify(&sets.iter().map(|s| s.2).collect::<Vec<_>>());
    let mut v: Vec<Core> = sets
        .iter()
        .zip(classes)
        .map(|(&(group, index, _), class)| Core { group, index: index as u16, class })
        .collect();
    v.sort_by_key(|c| (c.group, c.index));
    v
}

fn memory() -> Memory {
    let mut kb = 0u64;
    let installed = unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) }.ok().map(|_| kb * 1024);
    let size = unsafe { GetSystemFirmwareTable(RSMB, 0, None) };
    let mut m = Memory {
        installed,
        ..Memory::default()
    };
    if size == 0 {
        return m;
    }
    let mut buf = vec![0u8; size as usize];
    let got = unsafe { GetSystemFirmwareTable(RSMB, 0, Some(&mut buf)) } as usize;
    // RawSMBIOSData: 8 bytes of header, then the structures
    if got > 8 {
        let table = parse_memory_devices(&buf[8..got.min(buf.len())]);
        m.speed = table.speed;
        m.slots_used = Some(table.used);
        m.slots_total = table.total.or(Some(table.devices)).filter(|&t| t > 0);
        m.form_factor = table.form_factor;
        m.kind = table.kind;
    }
    m
}

#[derive(Debug, Default, PartialEq)]
struct MemoryTable {
    devices: u32,
    used: u32,
    total: Option<u32>,
    speed: Option<u32>,
    form_factor: Option<&'static str>,
    kind: Option<&'static str>,
}

/// SMBIOS type 16 (the memory array: how many slots) and type 17 (each slot: what is in it). Every read is
/// bounds-checked: a firmware table is whatever the board's maker wrote.
fn parse_memory_devices(data: &[u8]) -> MemoryTable {
    let u16_at = |s: &[u8], at: usize| s.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let mut t = MemoryTable::default();
    let mut i = 0usize;
    while i + 4 <= data.len() {
        let (kind, len) = (data[i], data[i + 1] as usize);
        if len < 4 || i + len > data.len() {
            break;
        }
        let s = &data[i..i + len];
        match kind {
            // physical memory array used as system memory (Use = 3)
            16 if s.get(5) == Some(&3) => {
                if let Some(n) = u16_at(s, 0x0D) {
                    *t.total.get_or_insert(0) += n as u32;
                }
            }
            17 => {
                t.devices += 1;
                let size = u16_at(s, 0x0C).unwrap_or(0);
                if size != 0 && size != 0xFFFF {
                    t.used += 1;
                    t.form_factor = t.form_factor.or(match s.get(0x0E) {
                        Some(0x09) => Some("DIMM"),
                        Some(0x0D) => Some("SODIMM"),
                        Some(0x0B) => Some("Row of chips"),
                        _ => None,
                    });
                    // the memory type (SMBIOS 3.x numbering), for the power estimate
                    t.kind = t.kind.or(match s.get(0x12) {
                        Some(0x18) => Some("DDR3"),
                        Some(0x1A) => Some("DDR4"),
                        Some(0x1B) => Some("LPDDR"),
                        Some(0x1C) => Some("LPDDR2"),
                        Some(0x1D) => Some("LPDDR3"),
                        Some(0x1E) => Some("LPDDR4"),
                        Some(0x22) => Some("DDR5"),
                        Some(0x23) => Some("LPDDR5"),
                        _ => None,
                    });
                    // the configured speed (what the modules run at), else their rated one
                    let speed = u16_at(s, 0x20).filter(|&v| v != 0 && v != 0xFFFF).or(u16_at(s, 0x15));
                    if let Some(v) = speed.filter(|&v| v != 0 && v != 0xFFFF) {
                        t.speed = Some(t.speed.map_or(v as u32, |cur: u32| cur.min(v as u32)));
                    }
                }
            }
            127 => break, // end of table
            _ => {}
        }
        // the formatted part is followed by its strings, ended by two zero bytes
        let mut j = i + len;
        while j + 1 < data.len() && !(data[j] == 0 && data[j + 1] == 0) {
            j += 1;
        }
        i = j + 2;
    }
    t
}

pub fn gpus() -> Vec<Gpu> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let mut out: Vec<Gpu> = Vec::new();
    for i in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        // the Basic Render Driver is software, not a graphics card
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_string();
        // one card is listed once per output it drives
        if !out.iter().any(|g| g.name == name) {
            // the user-mode driver's version, packed as four 16-bit parts
            let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok().map(|v| {
                let v = v as u64;
                format!("{}.{}.{}.{}", v >> 48, (v >> 32) & 0xFFFF, (v >> 16) & 0xFFFF, v & 0xFFFF)
            });
            out.push(Gpu {
                name,
                luid: format!("luid_0x{:08x}_0x{:08x}", desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart),
                dedicated: desc.DedicatedVideoMemory as u64,
                shared: desc.SharedSystemMemory as u64,
                driver,
            });
        }
    }
    out
}

/// The connection the machine reaches the network through: an adapter that is up and has a gateway, a wired or
/// wireless one before a tunnel (a VPN's adapter also has a gateway, but it is not the machine's own connection).
fn network() -> Option<Network> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut len = 16 * 1024u32;
    let mut buf: Vec<u64>;
    loop {
        buf = vec![0u64; (len as usize).div_ceil(8)];
        let r = unsafe {
            GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr().cast()), &mut len)
        };
        match r {
            0 => break,
            111 => continue, // ERROR_BUFFER_OVERFLOW: `len` now says how much
            _ => return None,
        }
    }
    // IF_TYPE_ETHERNET_CSMACD and IF_TYPE_IEEE80211
    const PHYSICAL: [u32; 2] = [6, 71];
    let mut best: Option<(bool, Network)> = None;
    let mut cur = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !cur.is_null() {
        let a = unsafe { &*cur };
        cur = a.Next;
        if a.OperStatus != IfOperStatusUp || a.FirstGatewayAddress.is_null() {
            continue;
        }
        let physical = PHYSICAL.contains(&a.IfType);
        if best.as_ref().is_some_and(|(p, _)| *p || !physical) {
            continue;
        }
        let mut net = Network {
            name: unsafe { a.FriendlyName.to_string() }.unwrap_or_default(),
            adapter: unsafe { a.Description.to_string() }.unwrap_or_default(),
            wireless: a.IfType == 71,
            // u64::MAX means unknown
            link_speed: (a.TransmitLinkSpeed != 0 && a.TransmitLinkSpeed != u64::MAX).then_some(a.TransmitLinkSpeed),
            ..Network::default()
        };
        let mut addr = a.FirstUnicastAddress;
        while !addr.is_null() {
            let u = unsafe { &*addr };
            addr = u.Next;
            match ip_of(u.Address.lpSockaddr) {
                Some(IpAddr::V4(v4)) => net.ipv4 = net.ipv4.or(Some(v4)),
                // a link-local address (fe80::) is not the one Task Manager shows when there is another
                Some(IpAddr::V6(v6)) if net.ipv6.is_none_or(|cur| cur.is_unicast_link_local()) => net.ipv6 = Some(v6),
                _ => {}
            }
        }
        best = Some((physical, net));
    }
    best.map(|(_, n)| n)
}

const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const IOCTL_STORAGE_PREDICT_FAILURE: u32 = 0x002D_1100;
const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

/// A device opened for queries only (no read or write right): enough for the IOCTLs here, and allowed unelevated.
pub(super) struct Device(HANDLE);

impl Device {
    pub(super) fn open(path: &str) -> Option<Device> {
        Self::open_with(path, 0)
    }

    pub(super) fn open_with(path: &str, access: u32) -> Option<Device> {
        unsafe {
            CreateFileW(
                &HSTRING::from(path),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .ok()
        .map(Device)
    }

    /// One IOCTL; the bytes it wrote.
    pub(super) fn ioctl(&self, code: u32, input: &[u8], out_len: usize) -> Option<Vec<u8>> {
        let mut out = vec![0u8; out_len];
        let mut got = 0u32;
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                (!input.is_empty()).then_some(input.as_ptr().cast()),
                input.len() as u32,
                Some(out.as_mut_ptr().cast()),
                out.len() as u32,
                Some(&mut got),
                None,
            )
        }
        .ok()?;
        out.truncate(got as usize);
        Some(out)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// A zero-terminated ASCII string at an offset the descriptor gives (0: none).
fn ascii_at(b: &[u8], offset: u32) -> Option<String> {
    let rest = b.get(offset as usize..).filter(|_| offset != 0)?;
    let end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
    let s = String::from_utf8_lossy(&rest[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// STORAGE_PROPERTY_QUERY for a property id, standard query.
fn property_query(id: u32) -> [u8; 12] {
    let mut q = [0u8; 12];
    q[..4].copy_from_slice(&id.to_le_bytes());
    q
}

/// The model from a STORAGE_DEVICE_DESCRIPTOR: the product id, after the vendor when the product doesn't start with
/// it ("Samsung SSD 980 1TB"; ATA disks leave the vendor empty).
fn model_of(d: &[u8]) -> Option<String> {
    let vendor = ascii_at(d, u32_at(d, 12)?);
    let product = ascii_at(d, u32_at(d, 16)?)?;
    Some(match vendor {
        Some(v) if !product.to_lowercase().starts_with(&v.to_lowercase()) => format!("{v} {product}"),
        _ => product,
    })
}

/// Solid state or spinning, and the bus when it says more (NVMe, USB), as Task Manager writes it.
fn kind_of(bus: u32, seek_penalty: Option<bool>, removable: bool) -> Option<String> {
    let base = match seek_penalty {
        Some(false) => "SSD",
        Some(true) => "HDD",
        None if removable => return Some("Removable".into()),
        None => return None,
    };
    Some(match bus {
        17 => format!("{base} (NVMe)"),
        7 => format!("{base} (USB)"),
        _ => base.to_string(),
    })
}

/// The SMART attributes of a 512-byte drive-data sector at the health fields worth showing: the
/// temperature (C2h, first raw byte) and the reallocated-sector count (05h raw value). The table starts
/// at byte 2 of the sector, 30 entries of 12 bytes (to byte 362; id, flags, current, worst, raw[6],
/// reserved), and a zero id ends it.
fn parse_smart_sector(sector: &[u8]) -> DiskHealth {
    let mut health = DiskHealth::default();
    let mut at = 2usize;
    while at + 12 <= sector.len() && at < 362 {
        let entry = &sector[at..at + 12];
        match entry[0] {
            0 => break,
            0xC2 => {
                let temp = entry[5] as i32;
                if (1..100).contains(&temp) {
                    health.temp_c = Some(temp);
                }
            }
            0x05 => {
                let mut raw = [0u8; 8];
                raw[..6].copy_from_slice(&entry[5..11]);
                health.reallocated = Some(u64::from_le_bytes(raw));
            }
            _ => {}
        }
        at += 12;
    }
    health
}

/// SMART through the legacy failure-prediction query: one class-driver call returns the prediction and
/// the whole attribute sector. Best effort: a drive that will not answer unelevated simply reports
/// nothing. An all-zero sector is not a report, so at least one attribute must be present. The drive is
/// opened for reading only (read/write when elevated, then read): the query needs no write right, so a
/// plain read handle is enough and the least-privilege one is tried first.
fn smart_health(path: &str) -> Option<DiskHealth> {
    let own = Device::open_with(path, 0x8000_0000).or_else(|| Device::open_with(path, 0x8000_0000 | 0x4000_0000));
    let dev = own?;
    let data = dev.ioctl(IOCTL_STORAGE_PREDICT_FAILURE, &[], 516)?;
    if data.len() < 516 {
        return None;
    }
    let mut health = parse_smart_sector(&data[4..516]);
    if health.temp_c.is_none() && health.reallocated.is_none() {
        return None;
    }
    health.failing = Some(u32_at(&data, 0)? != 0);
    Some(health)
}

/// NVMe SMART/Health log (page 02h) at the fields worth showing. Layout from the NVMe spec: byte 0 is
/// the critical-warning bitfield, bytes 1–2 the composite temperature in kelvin, byte 3 the available
/// spare percent, byte 4 the spare threshold, byte 5 the percentage of rated endurance used (which
/// saturates at 255, so 255 is a real reading, not "not reported"). Failing means bits 0, 2 or 3:
/// spare below threshold, reliability degraded, or read-only mode; bit 1, the temperature warning, is
/// a note, not a failure.
fn parse_nvme_log(log: &[u8]) -> Option<DiskHealth> {
    let byte = |at: usize| log.get(at).copied();
    if log.len() < 6 {
        return None;
    }
    let kelvin = u16::from_le_bytes([log[1], log[2]]) as i32;
    let warning = byte(0).unwrap_or(0);
    Some(DiskHealth {
        failing: Some(warning & 0b1101 != 0),
        wear_used_percent: byte(5),
        spare_percent: byte(3),
        temp_c: (kelvin >= 250).then_some(kelvin - 273),
        reallocated: None,
    })
}

/// Log page 02h through the storage protocol property (device scope). The property API wants one shared
/// input/output buffer: a `STORAGE_PROPERTY_QUERY`, then a `STORAGE_PROTOCOL_SPECIFIC_DATA` describing
/// the request, then the page at the offset the specific data names.
fn nvme_log_page(dev: &Device) -> Option<Vec<u8>> {
    use windows::Win32::System::Ioctl::{NVMeDataTypeLogPage, ProtocolTypeNvme};
    const QUERY: usize = 8; // STORAGE_PROPERTY_QUERY: PropertyId + QueryType
    const SPECIFIC: usize = 40; // STORAGE_PROTOCOL_SPECIFIC_DATA: ten u32
    const PAGE_LEN: usize = 512;
    let mut buffer = vec![0u8; QUERY + SPECIFIC + PAGE_LEN];
    let mut put = |at: usize, v: u32| buffer[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, 50); // StorageDeviceProtocolSpecificProperty
    put(4, 0); // PropertyStandardQuery
    put(QUERY, ProtocolTypeNvme.0 as u32);
    put(QUERY + 4, NVMeDataTypeLogPage.0 as u32);
    put(QUERY + 8, 2); // health log page id
    put(QUERY + 16, SPECIFIC as u32); // ProtocolDataOffset, from the specific data
    put(QUERY + 20, PAGE_LEN as u32);
    let mut returned = 0u32;
    unsafe {
        DeviceIoControl(
            dev.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(buffer.as_ptr().cast()),
            buffer.len() as u32,
            Some(buffer.as_mut_ptr().cast()),
            buffer.len() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    let data = buffer.get(..returned as usize)?;
    // STORAGE_PROTOCOL_DATA_DESCRIPTOR: echoed sizes and specific data, then the page where asked.
    if u32_at(data, 0)? as usize != QUERY + SPECIFIC || u32_at(data, QUERY)? != ProtocolTypeNvme.0 as u32 {
        return None;
    }
    let at = QUERY + u32_at(data, QUERY + 16)? as usize;
    let len = u32_at(data, QUERY + 20)? as usize;
    if len < PAGE_LEN {
        return None;
    }
    data.get(at..at + PAGE_LEN).map(|page| page.to_vec())
}

/// The `DEVPKEY_Device_Service` property key (devpkey.h): a device node's driver service name.
const SERVICE_KEY: windows::Win32::Foundation::DEVPROPKEY = windows::Win32::Foundation::DEVPROPKEY {
    fmtid: windows::core::GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 6,
};

/// A device-interface member: its interface path and its device instance. The enumeration the driver
/// lookup walks, one member at a time, so the caller can match on the device number itself.
pub(super) struct DiskInterface {
    pub(super) path: String,
    pub(super) instance: u32,
}

/// Every disk device interface present, in enumeration order. Each member's detail buffer is sized from
/// a first call that reports the required length, then read; a member that cannot be read is skipped.
fn disk_interfaces() -> Vec<DiskInterface> {
    interfaces(&windows::Win32::System::Ioctl::GUID_DEVINTERFACE_DISK)
}

/// The same for any device interface class (the battery sensors use it).
pub(super) fn interfaces(class: &windows::core::GUID) -> Vec<DiskInterface> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    };

    let Ok(set) = (unsafe { SetupDiGetClassDevsW(Some(class), None, None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for member in 0u32.. {
        let mut iface: SP_DEVICE_INTERFACE_DATA = unsafe { std::mem::zeroed() };
        iface.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInterfaces(set, None, class, member, &mut iface) }.is_err() {
            break;
        }
        let mut needed = 0u32;
        let _ = unsafe { SetupDiGetDeviceInterfaceDetailW(set, &iface, None, 0, Some(&mut needed), None) };
        if needed == 0 {
            continue;
        }
        let mut detail = vec![0u8; needed as usize];
        let detail_ptr = detail.as_mut_ptr().cast::<windows::Win32::Devices::DeviceAndDriverInstallation::SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        unsafe {
            (*detail_ptr).cbSize =
                std::mem::size_of::<windows::Win32::Devices::DeviceAndDriverInstallation::SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        }
        let mut devinfo = unsafe { std::mem::zeroed::<windows::Win32::Devices::DeviceAndDriverInstallation::SP_DEVINFO_DATA>() };
        devinfo.cbSize = std::mem::size_of_val(&devinfo) as u32;
        if unsafe { SetupDiGetDeviceInterfaceDetailW(set, &iface, Some(detail_ptr), needed, None, Some(&mut devinfo)) }.is_err() {
            continue;
        }
        let path_at = std::mem::offset_of!(windows::Win32::Devices::DeviceAndDriverInstallation::SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
        let units = unsafe {
            let base = detail.as_ptr().add(path_at).cast::<u16>();
            let mut n = 0;
            while *base.add(n) != 0 {
                n += 1;
            }
            std::slice::from_raw_parts(base, n)
        };
        out.push(DiskInterface {
            path: String::from_utf16_lossy(units),
            instance: devinfo.DevInst,
        });
    }
    unsafe {
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// The service name of device instance `instance`, from its `DEVPKEY_Device_Service` property: a
/// string property, read into a fixed buffer (a service name is a registry key name, far shorter).
fn service_of(instance: u32) -> Option<String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::CM_Get_DevNode_PropertyW;
    let mut bytes = [0u8; 512];
    let mut size = bytes.len() as u32;
    let mut kind = windows::Win32::Devices::Properties::DEVPROPTYPE::default();
    let status = unsafe { CM_Get_DevNode_PropertyW(instance, &SERVICE_KEY, &mut kind, Some(bytes.as_mut_ptr()), &mut size, 0) }.0;
    if status != 0 || kind != windows::Win32::Devices::Properties::DEVPROP_TYPE_STRING {
        return None;
    }
    let units: Vec<u16> = bytes[..(size as usize).min(bytes.len())]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    let name = String::from_utf16_lossy(&units);
    (!name.is_empty()).then_some(name)
}

/// The PnP parent of `instance`: the device that serves it. `None` at the root, or when the instance
/// names itself.
fn parent_of(instance: u32) -> Option<u32> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::CM_Get_Parent;
    let mut parent = 0u32;
    if unsafe { CM_Get_Parent(&mut parent, instance, 0) }.0 != 0 || parent == instance || parent == 0 {
        return None;
    }
    Some(parent)
}

/// The service of the controller behind physical disk `number` ("stornvme" for Microsoft's NVMe
/// miniport, "storahci"/"atapi" for the inbox SATA drivers). The disk's own `Driver` value names its
/// class key, not its controller, so the service is read from the PnP parent: disk interface →
/// device number → parent device → its `DEVPKEY_Device_Service` property, which is where the service
/// name lives. Written from the SetupDi/CfgMgr32 documentation.
fn controller_service(number: u32) -> Option<String> {
    use windows::Win32::System::Ioctl::IOCTL_STORAGE_GET_DEVICE_NUMBER;
    for iface in disk_interfaces() {
        let Some(dev) = Device::open(&iface.path) else { continue };
        let Some(got) = dev.ioctl(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], 12) else {
            continue;
        };
        if u32_at(&got, 4) != Some(number) {
            continue;
        }
        return parent_of(iface.instance).and_then(service_of);
    }
    None
}

/// A disk's health, by bus and by the driver that serves it: NVMe drives through their health log —
/// but only behind Microsoft's NVMe miniport, the one driver known to answer protocol queries safely
/// (some vendor miniports stall or crash the machine on them) — and SATA drives through the SMART
/// failure-prediction query, but only behind the inbox ATA drivers (`storahci`/`atapi`). Every other
/// disk (USB bridges, RAID/RST, virtual disks) gets no health read at all: the ATA layout must not be
/// applied to whatever vendor bytes such a bridge hands back. The service is the controller's, read
/// from the PnP parent (see `controller_service`); a disk whose controller cannot be named gets no
/// health either.
fn health_of(dev: &Device, path: &str, bus: u32, number: u32) -> Option<DiskHealth> {
    let service = controller_service(number)?;
    if bus == 17 {
        if !service.eq_ignore_ascii_case("stornvme") {
            return None;
        }
        nvme_log_page(dev).and_then(|log| parse_nvme_log(&log))
    } else if service.eq_ignore_ascii_case("storahci") || service.eq_ignore_ascii_case("atapi") {
        smart_health(path)
    } else {
        None
    }
}

pub fn disks() -> Vec<Disk> {
    let system_letter = std::env::var("SystemDrive").ok().and_then(|s| s.chars().next()).map(|c| c.to_ascii_uppercase());
    // which disk each drive letter's volume lies on
    let mut letters: Vec<(char, Vec<u32>)> = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        // DRIVE_REMOVABLE 2, DRIVE_FIXED 3: not network or optical drives
        let t = unsafe { GetDriveTypeW(&HSTRING::from(format!("{letter}:\\"))) };
        if t != 2 && t != 3 {
            continue;
        }
        let Some(vol) = Device::open(&format!(r"\\.\{letter}:")) else {
            continue;
        };
        // VOLUME_DISK_EXTENTS: a count, then 24-byte extents whose first field is the disk number
        if let Some(b) = vol.ioctl(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], 8 + 24 * 8) {
            let n = u32_at(&b, 0).unwrap_or(0) as usize;
            let numbers = (0..n.min(8)).filter_map(|e| u32_at(&b, 8 + e * 24)).collect();
            letters.push((letter, numbers));
        }
    }
    let mut out = Vec::new();
    let mut misses = 0;
    for number in 0..64u32 {
        let Some(dev) = Device::open(&format!(r"\\.\PhysicalDrive{number}")) else {
            // numbers can have gaps (a disk taken out); stop after a run of empty ones
            misses += 1;
            if misses > 8 {
                break;
            }
            continue;
        };
        misses = 0;
        let desc = dev.ioctl(IOCTL_STORAGE_QUERY_PROPERTY, &property_query(0), 1024);
        let seek = dev
            .ioctl(IOCTL_STORAGE_QUERY_PROPERTY, &property_query(7), 12)
            .and_then(|b| b.get(8).map(|&v| v != 0));
        let size = dev.ioctl(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256).and_then(|b| u64_at(&b, 24));
        let (model, bus, removable) = match &desc {
            // STORAGE_DEVICE_DESCRIPTOR: RemovableMedia at 10, BusType at 28
            Some(d) => (model_of(d), u32_at(d, 28).unwrap_or(0), d.get(10).is_some_and(|&r| r != 0)),
            None => (None, 0, false),
        };
        let mut on_it: Vec<char> = letters.iter().filter(|(_, n)| n.contains(&number)).map(|(l, _)| *l).collect();
        on_it.sort_unstable();
        out.push(Disk {
            number,
            model,
            kind: kind_of(bus, seek, removable),
            size: size.filter(|&s| s > 0),
            system: system_letter.is_some_and(|s| on_it.contains(&s)),
            letters: on_it,
            health: health_of(&dev, &format!(r"\\.\PhysicalDrive{number}"), bus, number),
        });
    }
    out
}

fn ip_of(sa: *const SOCKADDR) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    unsafe {
        match (*sa).sa_family {
            f if f == AF_INET => {
                let v4 = &*sa.cast::<SOCKADDR_IN>();
                Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(v4.sin_addr.S_un.S_addr))))
            }
            f if f == AF_INET6 => {
                let v6 = &*sa.cast::<SOCKADDR_IN6>();
                Some(IpAddr::V6(Ipv6Addr::from(v6.sin6_addr.u.Byte)))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_kinds_read_as_task_manager_writes_them() {
        assert_eq!(kind_of(17, Some(false), false).as_deref(), Some("SSD (NVMe)"));
        assert_eq!(kind_of(11, Some(true), false).as_deref(), Some("HDD"));
        assert_eq!(kind_of(7, None, true).as_deref(), Some("Removable"));
        assert_eq!(kind_of(11, None, false), None);
        // a descriptor: vendor at 40, product at 48
        let mut d = vec![0u8; 64];
        d[12..16].copy_from_slice(&40u32.to_le_bytes());
        d[16..20].copy_from_slice(&48u32.to_le_bytes());
        d[40..47].copy_from_slice(b"Samsung");
        d[48..55].copy_from_slice(b"SSD 980");
        assert_eq!(model_of(&d).as_deref(), Some("Samsung SSD 980"));
        d[12..16].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(model_of(&d).as_deref(), Some("SSD 980"));
    }

    #[test]
    fn classes_are_named_by_rank() {
        use CoreClass::*;
        assert_eq!(classify(&[]), vec![]);
        // a chip of alike cores is not "efficiency" cores
        assert_eq!(classify(&[0, 0, 0, 0]), vec![Performance; 4]);
        assert_eq!(classify(&[1, 1, 0, 0, 1]), vec![Performance, Performance, Efficiency, Efficiency, Performance]);
        // three classes: the lowest are the low-power cores
        assert_eq!(classify(&[2, 1, 0, 2]), vec![Performance, Efficiency, LowPower, Performance]);
        // only the order counts, not the numbers
        assert_eq!(classify(&[5, 9]), vec![Efficiency, Performance]);
    }

    #[test]
    fn classes_are_counted() {
        let core = |index, class| Core { group: 0, index, class };
        let v = [core(0, CoreClass::Performance), core(1, CoreClass::Efficiency), core(2, CoreClass::Efficiency)];
        assert_eq!(class_counts(&v), (1, 2, 0));
        assert_eq!(class_counts(&[]), (0, 0, 0));
    }

    #[test]
    fn every_logical_processor_has_a_class() {
        let c = cores();
        assert_eq!(c.len() as u32, unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) });
        assert!(c.windows(2).all(|w| (w[0].group, w[0].index) < (w[1].group, w[1].index)));
    }

    #[test]
    fn this_machine_is_described() {
        let h = read();
        assert!(h.disks.iter().any(|d| d.system && d.size.is_some()), "{:?}", h.disks);
        assert!(h.cpu.name.as_deref().is_some_and(|n| !n.is_empty()));
        assert!(h.cpu.cores >= 1 && h.cpu.logical >= h.cpu.cores && h.cpu.sockets >= 1);
        assert!(h.cpu.caches[1] > 0, "an L2 cache");
        assert!(h.memory.installed.is_some_and(|b| b > 1 << 30));
    }

    #[test]
    fn an_nvme_health_log_reads_at_its_offsets() {
        // NVMe spec, health log page 02h: byte 3 available spare, byte 4 spare threshold, byte 5
        // percentage used. 255 on percentage used is its saturation value, a real reading.
        let mut log = vec![0u8; 512];
        log[1..3].copy_from_slice(&315u16.to_le_bytes()); // 315 K = 42 °C
        log[3] = 98; // available spare
        log[4] = 10; // spare threshold
        log[5] = 3; // percentage used
        let h = parse_nvme_log(&log).unwrap();
        assert_eq!(h.temp_c, Some(42));
        assert_eq!(h.spare_percent, Some(98));
        assert_eq!(h.wear_used_percent, Some(3));
        assert_eq!(h.failing, Some(false));
        // byte 7 is reserved: it must not be read as wear or spare
        log[7] = 77;
        let h = parse_nvme_log(&log).unwrap();
        assert_eq!(h.spare_percent, Some(98));
        assert_eq!(h.wear_used_percent, Some(3));
        // saturation is a reading, not "not reported"
        log[5] = 255;
        let h = parse_nvme_log(&log).unwrap();
        assert_eq!(h.wear_used_percent, Some(255));
        // the temperature-warning bit (1) alone is a note, not a failure; 0, 2 and 3 mean failing
        log[0] = 0b0010;
        assert_eq!(parse_nvme_log(&log).unwrap().failing, Some(false));
        for bit in [0b0001u8, 0b0100, 0b1000] {
            log[0] = bit;
            assert_eq!(parse_nvme_log(&log).unwrap().failing, Some(true), "bit {bit:#b}");
        }
        assert!(parse_nvme_log(&log[..4]).is_none());
    }

    #[test]
    fn a_smart_sector_reads_temperature_and_reallocated() {
        // STORAGE_PREDICT_FAILURE.VendorSpecific is the SMART data sector: its attribute table starts
        // at byte 2, 30 entries of 12 bytes (to byte 362), raw value at entry bytes 6..12.
        let mut sector = vec![0u8; 512];
        let mut put = |at: usize, id: u8, raw: [u8; 6]| {
            sector[at] = id;
            sector[at + 5..at + 11].copy_from_slice(&raw);
        };
        put(2, 0x05, [3, 0, 0, 0, 0, 0]);
        put(14, 0xC2, [41, 20, 55, 0, 0, 0]);
        // the zero id after the table ends it
        let h = parse_smart_sector(&sector);
        assert_eq!(h.reallocated, Some(3));
        assert_eq!(h.temp_c, Some(41));
        assert!(parse_smart_sector(&vec![0u8; 512]).temp_c.is_none());
    }

    #[test]
    #[ignore = "diagnostic: prints live disk health"]
    fn print_disk_health() {
        for d in read().disks {
            println!("disk {} {:?}: controller={:?} health={:?}", d.number, d.model, controller_service(d.number), d.health);
        }
    }

    /// A type 16 array with 4 slots, one filled SODIMM slot at 3200 MT/s configured, one empty slot, end of table.
    #[test]
    fn memory_slots_speed_and_form_factor() {
        let mut t = Vec::new();
        // type 16, length 0x17: Use (offset 5) = 3, number of devices (0x0D) = 4
        let mut a = vec![16u8, 0x17, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0];
        a.extend_from_slice(&4u16.to_le_bytes());
        a.resize(0x17, 0);
        t.extend(&a);
        t.extend([0, 0]);
        let slot = |size: u16| {
            let mut s = vec![0u8; 0x22];
            s[0] = 17;
            s[1] = 0x22;
            s[0x0C..0x0E].copy_from_slice(&size.to_le_bytes());
            s[0x0E] = 0x0D;
            s[0x12] = 0x22;
            s[0x15..0x17].copy_from_slice(&3600u16.to_le_bytes());
            s[0x20..0x22].copy_from_slice(&3200u16.to_le_bytes());
            s
        };
        t.extend(slot(8192));
        t.extend(b"BANK 0\0\0");
        t.extend(slot(0));
        t.extend([0, 0]);
        t.extend([127, 4, 0, 0, 0, 0]);
        let m = parse_memory_devices(&t);
        assert_eq!(
            m,
            MemoryTable {
                devices: 2,
                used: 1,
                total: Some(4),
                speed: Some(3200),
                form_factor: Some("SODIMM"),
                kind: Some("DDR5"),
            }
        );
        assert_eq!(parse_memory_devices(&[17, 200, 0]), MemoryTable::default());
    }
}

#[cfg(test)]
mod diag {
    #[test]
    #[ignore = "diagnostic: prints this machine"]
    fn print() {
        println!("{:#?}", super::read());
    }
}
