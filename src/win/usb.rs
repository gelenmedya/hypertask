//! What the USB devices declare they may draw: each awake device's configuration descriptor names its maximum
//! (`bMaxPower`), which the power estimate counts a share of and the page shows as an upper bound. Read through the
//! hubs' query IOCTLs, the way Windows' USB viewer reads them, with a handle that has no read or write right and
//! never through a device's own driver (a mouse, a keyboard, a cooler's controller another program talks to are
//! not opened). A device that sleeps (selective suspend, D2/D3) is not asked, so the read never wakes one: it is
//! counted as asleep. Slow enough to run rarely and only off the window's thread.

use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_Child, CM_Get_DevNode_PropertyW, CM_Get_Sibling};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_Address, DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_PowerData,
    DEVPROPTYPE,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::GUID;

/// The USB devices' declared maximum.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsbPower {
    /// The awake devices' declared maxima added up, watts.
    pub declared_w: f32,
    /// How many awake devices that is.
    pub devices: u32,
    /// Devices that were asleep and not asked.
    pub asleep: u32,
    /// The largest few, by name, for the tooltip.
    pub largest: Vec<(String, f32)>,
}

/// GUID_DEVINTERFACE_USB_HUB, {f18a0e88-c30c-11d0-8815-00a0c906bed8}: root hubs and external hubs alike.
const USB_HUB: GUID = GUID::from_u128(0xf18a0e88_c30c_11d0_8815_00a0c906bed8);
const IOCTL_USB_GET_NODE_INFORMATION: u32 = 0x0022_0408;
const IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX: u32 = 0x0022_0448;
const IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION: u32 = 0x0022_0410;
/// `USB_CONNECTION_STATUS::DeviceConnected`, and `USB_DEVICE_SPEED::UsbSuperSpeed` (from which `bMaxPower` counts
/// in 8 mA steps rather than 2 mA).
const DEVICE_CONNECTED: u32 = 1;
const SUPER_SPEED: u8 = 3;
/// `DEVICE_POWER_STATE::PowerDeviceD0`: working.
const D0: u32 = 1;

/// Watts from a configuration descriptor's `bMaxPower` at 5 V.
pub fn declared_watts(max_power: u8, superspeed: bool) -> f32 {
    let ma = max_power as f32 * if superspeed { 8.0 } else { 2.0 };
    ma * 5.0 / 1000.0
}

pub fn read() -> UsbPower {
    let mut out = UsbPower::default();
    for hub in super::hwinfo::interfaces(&USB_HUB) {
        let Some(dev) = super::hwinfo::Device::open(&hub.path) else { continue };
        // USB_NODE_INFORMATION: NodeType (4), then the hub descriptor: length, type, bNumberOfPorts
        let Some(node) = dev.ioctl(IOCTL_USB_GET_NODE_INFORMATION, &[0u8; 80], 80) else { continue };
        let ports = node.get(6).copied().unwrap_or(0);
        let children = children(hub.instance);
        for port in 1..=ports as u32 {
            // USB_NODE_CONNECTION_INFORMATION_EX, packed: ConnectionIndex @0, DeviceDescriptor @4 (18 bytes),
            // CurrentConfigurationValue @22, Speed @23, DeviceIsHub @24, DeviceAddress @25, NumberOfOpenPipes @27,
            // ConnectionStatus @31
            let mut q = vec![0u8; 512];
            q[0..4].copy_from_slice(&port.to_le_bytes());
            let Some(info) = dev.ioctl(IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, &q, 512) else { continue };
            let status = info.get(31..35).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
            if status != DEVICE_CONNECTED || info.get(24).copied().unwrap_or(0) != 0 {
                continue; // nothing there, or a hub (its devices are counted on its own ports)
            }
            let speed = info.get(23).copied().unwrap_or(0);
            let configured = info.get(22).copied().unwrap_or(0);
            let child = children.iter().find(|(address, _)| *address == port).map(|(_, inst)| *inst);
            let awake = child.and_then(power_state).is_some_and(|d| d == D0);
            if !awake || configured == 0 {
                out.asleep += 1;
                continue;
            }
            // USB_DESCRIPTOR_REQUEST: ConnectionIndex, then the setup packet: GET_DESCRIPTOR (configuration, index
            // of the current configuration - 1), 9 bytes: the configuration descriptor's head, bMaxPower at 8
            let mut r = vec![0u8; 12 + 9];
            r[0..4].copy_from_slice(&port.to_le_bytes());
            r[4] = 0x80;
            r[5] = 6;
            r[6..8].copy_from_slice(&(0x0200u16 | (configured.saturating_sub(1)) as u16).to_le_bytes());
            r[10..12].copy_from_slice(&9u16.to_le_bytes());
            let Some(desc) = dev.ioctl(IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION, &r, 12 + 9) else { continue };
            let Some(&max_power) = desc.get(12 + 8) else { continue };
            let w = declared_watts(max_power, speed >= SUPER_SPEED);
            out.declared_w += w;
            out.devices += 1;
            let name = child
                .and_then(|i| string_property(i, &DEVPKEY_Device_BusReportedDeviceDesc).or_else(|| string_property(i, &DEVPKEY_Device_DeviceDesc)))
                .unwrap_or_else(|| "USB".into());
            out.largest.push((name, w));
        }
    }
    out.largest.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.largest.truncate(6);
    out
}

/// The hub's child devices with their port number (`DEVPKEY_Device_Address` of a USB device is its port).
fn children(hub: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut child = 0u32;
    if unsafe { CM_Get_Child(&mut child, hub, 0) }.0 != 0 {
        return out;
    }
    for _ in 0..256 {
        if let Some(address) = u32_property(child, &DEVPKEY_Device_Address) {
            out.push((address, child));
        }
        let mut next = 0u32;
        if unsafe { CM_Get_Sibling(&mut next, child, 0) }.0 != 0 {
            break;
        }
        child = next;
    }
    out
}

/// `CM_POWER_DATA.PD_MostRecentPowerState` of a device: 1 for D0 (working) up to 4 (D3).
fn power_state(instance: u32) -> Option<u32> {
    let b = property(instance, &DEVPKEY_Device_PowerData)?;
    b.get(4..8).map(|x| u32::from_le_bytes(x.try_into().unwrap()))
}

fn u32_property(instance: u32, key: &DEVPROPKEY) -> Option<u32> {
    let b = property(instance, key)?;
    b.get(0..4).map(|x| u32::from_le_bytes(x.try_into().unwrap()))
}

fn string_property(instance: u32, key: &DEVPROPKEY) -> Option<String> {
    let b = property(instance, key)?;
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&u| u != 0).collect();
    let s = String::from_utf16_lossy(&units).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn property(instance: u32, key: &DEVPROPKEY) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; 512];
    let mut size = bytes.len() as u32;
    let mut kind = DEVPROPTYPE::default();
    let status = unsafe { CM_Get_DevNode_PropertyW(instance, key, &mut kind, Some(bytes.as_mut_ptr()), &mut size, 0) }.0;
    if status != 0 {
        return None;
    }
    bytes.truncate((size as usize).min(512));
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_power_counts_in_2_ma_steps_and_8_ma_on_superspeed() {
        // 250 × 2 mA = 500 mA at 5 V
        assert!((declared_watts(250, false) - 2.5).abs() < 1e-6);
        // 112 × 8 mA = 896 mA
        assert!((declared_watts(112, true) - 4.48).abs() < 1e-6);
        assert_eq!(declared_watts(0, false), 0.0);
    }

    #[test]
    #[ignore = "diagnostic: prints this machine's USB devices"]
    fn print_usb() {
        let t = std::time::Instant::now();
        let u = read();
        println!("{u:#?} in {:?}", t.elapsed());
    }
}
