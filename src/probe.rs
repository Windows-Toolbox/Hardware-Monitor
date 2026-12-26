//! What Windows says about connections, without admin rights and without the bridge – for the tab "Hardware data":
//! the PCIe link of a card or an NVMe drive (Plug and Play properties), the SATA speed of a drive (its ATA identify
//! data, which the storage driver hands out to anyone), whether a network adapter is connected and how fast.
//! Each answer is `None` where Windows does not give it; nothing here waits long.

use std::collections::HashMap;
use std::ffi::c_void;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW,
    CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_PropertyW, CM_Get_Parent, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows_sys::Win32::Foundation::{CloseHandle, DEVPROPKEY, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::core::GUID;

/// A PCIe link: generation (1 = 2.5 GT/s … 5 = 32 GT/s) and lanes, now and at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub generation: u32,
    pub width: u32,
    pub max_generation: u32,
    pub max_width: u32,
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

const fn key(data1: u32, data2: u16, data3: u16, data4: [u8; 8], pid: u32) -> DEVPROPKEY {
    DEVPROPKEY { fmtid: GUID { data1, data2, data3, data4 }, pid }
}

// DEVPKEY_PciDevice_* (devpkey.h): the link as the PCIe capability of the device reports it.
const PCI: (u32, u16, u16, [u8; 8]) = (0x3ab22e31, 0x8264, 0x4b4e, [0x9a, 0xf5, 0xa8, 0xd2, 0xd8, 0xe3, 0x3e, 0x62]);
const SPEED: DEVPROPKEY = key(PCI.0, PCI.1, PCI.2, PCI.3, 9);
const WIDTH: DEVPROPKEY = key(PCI.0, PCI.1, PCI.2, PCI.3, 10);
const MAX_SPEED: DEVPROPKEY = key(PCI.0, PCI.1, PCI.2, PCI.3, 11);
const MAX_WIDTH: DEVPROPKEY = key(PCI.0, PCI.1, PCI.2, PCI.3, 12);
/// DEVPKEY_Device_InstanceId.
const INSTANCE_ID: DEVPROPKEY = key(0x78c34fc8, 0x104a, 0x4aca, [0x9e, 0xa4, 0x52, 0x4d, 0x52, 0x99, 0x6e, 0x57], 256);
/// GUID_DEVINTERFACE_DISK.
const DISKS: GUID = GUID { data1: 0x53f56307, data2: 0xb6bf, data3: 0x11d0, data4: [0x94, 0xf2, 0x00, 0xa0, 0xc9, 0x1e, 0xfb, 0x8b] };

/// A number property of a device node.
fn number(node: u32, key: &DEVPROPKEY) -> Option<u32> {
    let (mut kind, mut value, mut size) = (0u32, 0u32, 4u32);
    let ok = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, (&mut value as *mut u32).cast(), &mut size, 0) } == CR_SUCCESS;
    (ok && size == 4).then_some(value)
}

fn node(instance: &str) -> Option<u32> {
    let id = wide(instance);
    let mut node = 0u32;
    (unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) } == CR_SUCCESS).then_some(node)
}

fn link_of(node: u32) -> Option<Link> {
    let link = Link { generation: number(node, &SPEED)?, width: number(node, &WIDTH)?, max_generation: number(node, &MAX_SPEED)?, max_width: number(node, &MAX_WIDTH)? };
    // Not trained (0) or a value outside what PCIe has: nothing to show.
    [link.generation, link.max_generation].iter().all(|g| (1..=7).contains(g)).then_some(link).filter(|l| l.width > 0 && l.max_width > 0)
}

/// The PCIe link of a device by its instance id ("PCI\VEN_10DE&DEV_2803&…\4&…"): its maximum is the device's own –
/// what the card can do, not what the slot allows. The slot itself Windows does not tell: PCIe ports and switches
/// (class 06/04) have none of these properties (checked 2026-12-20 on an X570S: only devices at the end of a link do).
pub fn pcie_link(instance: &str) -> Option<Link> {
    link_of(node(instance)?)
}

/// DEVPKEY_Device_BusNumber.
const BUS: DEVPROPKEY = key(0xa45c254e, 0xdf1c, 0x4efd, [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0], 23);

/// The card with these PCI IDs ("10DE", "2803") – on PCI bus `bus` when there are two alike. For the Nvidia
/// driver's card, which knows its IDs and bus but not its instance id.
pub fn card_by_ids(vendor: &str, device: &str, bus: Option<u32>) -> Option<Link> {
    let filter = wide("PCI");
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut size = 0u32;
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut size, filter.as_ptr(), flags) } != CR_SUCCESS || size == 0 {
        return None;
    }
    let mut buffer = vec![0u16; size as usize];
    if unsafe { CM_Get_Device_ID_ListW(filter.as_ptr(), buffer.as_mut_ptr(), size, flags) } != CR_SUCCESS {
        return None;
    }
    let prefix = format!("PCI\\VEN_{vendor}&DEV_{device}").to_uppercase();
    let alike: Vec<(String, u32)> = buffer
        .split(|c| *c == 0)
        .map(String::from_utf16_lossy)
        .filter(|id| id.to_uppercase().starts_with(&prefix))
        .filter_map(|id| node(&id).map(|n| (id, n)))
        .collect();
    let chosen = alike.iter().find(|(_, n)| bus.is_some() && number(*n, &BUS) == bus).or(alike.first())?;
    link_of(chosen.1)
}

/// The PCIe link of each disk's controller by disk number. Only for NVMe drives is that the drive's own link – a SATA
/// disk's controller is the chipset's SATA controller, whose link says nothing about the drive: the caller asks only
/// for NVMe drives.
pub fn disk_links() -> HashMap<u32, Link> {
    let mut out = HashMap::new();
    for path in interfaces(&DISKS) {
        let Some(number) = disk_number(&path) else { continue };
        let Some(instance) = interface_instance(&path) else { continue };
        let Some(disk) = node(&instance) else { continue };
        let mut parent = 0u32;
        if unsafe { CM_Get_Parent(&mut parent, disk, 0) } != CR_SUCCESS {
            continue;
        }
        if let Some(link) = link_of(parent) {
            out.insert(number, link);
        }
    }
    out
}

/// The present device interfaces of a class: their paths.
fn interfaces(class: &GUID) -> Vec<Vec<u16>> {
    let mut size = 0u32;
    if unsafe { CM_Get_Device_Interface_List_SizeW(&mut size, class, std::ptr::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) } != CR_SUCCESS || size == 0 {
        return vec![];
    }
    let mut buffer = vec![0u16; size as usize];
    if unsafe { CM_Get_Device_Interface_ListW(class, std::ptr::null(), buffer.as_mut_ptr(), size, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) } != CR_SUCCESS {
        return vec![];
    }
    // A list of strings, each ended by 0, the list by another 0.
    buffer.split(|c| *c == 0).filter(|p| !p.is_empty()).map(|p| p.iter().copied().chain(std::iter::once(0)).collect()).collect()
}

pub fn interface_instance(path: &[u16]) -> Option<String> {
    let mut buffer = vec![0u16; 512];
    let (mut kind, mut size) = (0u32, (buffer.len() * 2) as u32);
    let ok = unsafe { CM_Get_Device_Interface_PropertyW(path.as_ptr(), &INSTANCE_ID, &mut kind, buffer.as_mut_ptr().cast(), &mut size, 0) } == CR_SUCCESS;
    if !ok {
        return None;
    }
    let text: Vec<u16> = buffer.into_iter().take_while(|c| *c != 0).collect();
    Some(String::from_utf16_lossy(&text))
}

/// Opens a disk without asking for read or write access – enough for the questions below, no admin rights needed.
fn open(path: &[u16]) -> Option<isize> {
    let handle = unsafe { CreateFileW(path.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
    (handle != INVALID_HANDLE_VALUE && !handle.is_null()).then_some(handle as isize)
}

fn ioctl(handle: isize, code: u32, input: &[u8], output: &mut [u8]) -> bool {
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(handle as *mut c_void, code, input.as_ptr().cast(), input.len() as u32, output.as_mut_ptr().cast(), output.len() as u32, &mut returned, std::ptr::null_mut())
    } != 0;
    ok && returned > 0
}

fn close(handle: isize) {
    unsafe { CloseHandle(handle as *mut c_void) };
}

/// The number of a disk (the N of \\.\PhysicalDriveN, the `DeviceId` of the hardware data).
fn disk_number(path: &[u16]) -> Option<u32> {
    const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
    let handle = open(path)?;
    // STORAGE_DEVICE_NUMBER: type, number, partition.
    let mut out = [0u8; 12];
    let ok = ioctl(handle, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut out);
    close(handle);
    ok.then(|| u32::from_le_bytes([out[4], out[5], out[6], out[7]]))
}

/// SATA speed of a drive: (the fastest its interface supports, the one it runs at) as SATA generations (1 = 1.5,
/// 2 = 3, 3 = 6 Gb/s). From its identify data, which `IOCTL_STORAGE_QUERY_PROPERTY` gives without admin rights
/// (tested 2026-12-20 on two SATA SSDs).
pub fn sata_speed(disk: u32) -> Option<(u32, u32)> {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    // STORAGE_PROPERTY_QUERY (property, query type) followed by STORAGE_PROTOCOL_SPECIFIC_DATA (40 bytes), then the
    // 512 bytes of identify data.
    const HEAD: usize = 8 + 40;
    let mut input = vec![0u8; HEAD + 512];
    let mut put = |at: usize, v: u32| input[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, 50); // StorageDeviceProtocolSpecificProperty
    put(4, 0); // PropertyStandardQuery
    put(8, 2); // ProtocolTypeAta
    put(12, 1); // AtaDataTypeIdentify
    put(24, 40); // the data's offset from the start of STORAGE_PROTOCOL_SPECIFIC_DATA
    put(28, 512); // its length
    let handle = open(&wide(&format!(r"\\.\PhysicalDrive{disk}")))?;
    let mut output = vec![0u8; input.len()];
    let ok = ioctl(handle, IOCTL_STORAGE_QUERY_PROPERTY, &input, &mut output);
    close(handle);
    if !ok {
        return None;
    }
    // STORAGE_PROTOCOL_DATA_DESCRIPTOR: version, size, then the protocol data with its offset at 16.
    let at = |i: usize| u32::from_le_bytes([output[i], output[i + 1], output[i + 2], output[i + 3]]) as usize;
    let start = 8 + at(8 + 16);
    let word = |n: usize| output.get(start + 2 * n..start + 2 * n + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    sata_generations(word(76)?, word(77)?)
}

/// Identify word 76 (the SATA generations supported, bits 1–3) and word 77 (bits 1–3: the generation now) →
/// (fastest supported, now). `None` for a drive that is not SATA (0 or all ones).
pub fn sata_generations(w76: u16, w77: u16) -> Option<(u32, u32)> {
    if w76 == 0 || w76 == 0xFFFF {
        return None;
    }
    let supported = (1..=3).rev().find(|g| w76 & (1 << g) != 0)?;
    // An unknown "now" (0, or above what the drive can) is 0.
    let now = ((w77 >> 1) & 0x7) as u32;
    Some((supported, if (1..=supported).contains(&now) { now } else { 0 }))
}

/// A SATA generation in Gb/s: 1 → 1.5, 2 → 3, 3 → 6.
pub fn sata_gbit(generation: u32) -> f64 {
    match generation {
        1 => 1.5,
        2 => 3.0,
        _ => 6.0,
    }
}

/// A network adapter's connection: connected or not, and the speed in bits per second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Connection {
    pub connected: bool,
    pub speed: u64,
}

/// The connection of each network adapter by its description – the same text as the `Name` WMI gives it.
pub fn connections() -> HashMap<String, Connection> {
    let mut out: HashMap<String, (Connection, bool)> = HashMap::new();
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) } != 0 || table.is_null() {
        return HashMap::new();
    }
    unsafe {
        let count = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        for row in rows {
            let description: Vec<u16> = row.Description.iter().copied().take_while(|c| *c != 0).collect();
            let description = String::from_utf16_lossy(&description);
            // Bit 0: a hardware interface (not a filter or virtual one sitting on it).
            let hardware = row.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
            let connection = Connection { connected: row.MediaConnectState == 1, speed: row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed) };
            // The same description can come more than once: the hardware one, and of those a connected one, wins.
            let better = out.get(&description).is_none_or(|(c, h)| (hardware, connection.connected) > (*h, c.connected));
            if better {
                out.insert(description, (connection, hardware));
            }
        }
        FreeMibTable(table.cast());
    }
    out.into_iter().map(|(d, (c, _))| (d, Connection { speed: if c.connected { c.speed } else { 0 }, ..c })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sata_words() {
        // Measured on the developer's SanDisk SSD PLUS: 1.5, 3 and 6 Gb/s supported, running at 6.
        assert_eq!(sata_generations(0x850E, 0x0006), Some((3, 3)));
        // Supports 6, runs at 3 (an old port or cable).
        assert_eq!(sata_generations(0x850E, 0x0004), Some((3, 2)));
        assert_eq!(sata_generations(0x0000, 0x0006), None);
        assert_eq!(sata_generations(0xFFFF, 0xFFFF), None);
        // "Now" unknown.
        assert_eq!(sata_generations(0x0006, 0x0000), Some((2, 0)));
        assert_eq!((sata_gbit(1), sata_gbit(2), sata_gbit(3)), (1.5, 3.0, 6.0));
    }

    /// On the developer's PC: an Nvidia card at PCIe 4.0 x8, two NVMe drives, two SATA drives, an Ethernet adapter.
    /// Elsewhere it only shows what it finds.
    #[test]
    fn reads_what_windows_has() {
        let links = disk_links();
        let sata: Vec<(u32, Option<(u32, u32)>)> = (0..6).map(|d| (d, sata_speed(d))).collect();
        let connections = connections();
        // The developer's RTX 4060 Ti: a card with 8 lanes.
        let nvidia = ["2803", "2805"].iter().find_map(|d| card_by_ids("10DE", d, None));
        println!("disks {links:?}\nsata {sata:?}\nnet {connections:?}\ncard {nvidia:?}");
        for l in links.values() {
            assert!(l.width <= l.max_width && l.generation <= l.max_generation, "{l:?}");
        }
    }
}
