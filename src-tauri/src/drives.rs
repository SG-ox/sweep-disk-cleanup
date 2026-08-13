//! Volume enumeration straight from the Win32 file system API.

use serde::Serialize;

use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};

use crate::util::{from_wide, system_drive, to_wide};

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

#[derive(Serialize, Clone, Debug)]
pub struct DriveInfo {
    /// "C:"
    pub letter: String,
    /// "C:\\"
    pub root: String,
    pub label: String,
    pub fs: String,
    pub kind: String,
    pub total: u64,
    pub free: u64,
    pub used: u64,
    pub pct: f64,
    pub is_system: bool,
    pub scannable: bool,
}

fn kind_name(t: u32) -> &'static str {
    match t {
        DRIVE_FIXED => "Fixed",
        DRIVE_REMOVABLE => "Removable",
        DRIVE_REMOTE => "Network",
        DRIVE_CDROM => "Optical",
        DRIVE_RAMDISK => "RAM disk",
        _ => "Unknown",
    }
}

fn volume_info(root: &str) -> (String, String) {
    let wide = to_wide(root);
    let mut name = [0u16; 261];
    let mut fs = [0u16; 64];
    let mut serial: u32 = 0;
    let mut maxlen: u32 = 0;
    let mut flags: u32 = 0;
    let ok = unsafe {
        GetVolumeInformationW(
            wide.as_ptr(),
            name.as_mut_ptr(),
            name.len() as u32,
            &mut serial,
            &mut maxlen,
            &mut flags,
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    if ok == 0 {
        (String::new(), String::new())
    } else {
        (from_wide(&name), from_wide(&fs))
    }
}

fn space(root: &str) -> Option<(u64, u64)> {
    let wide = to_wide(root);
    let mut free_to_caller: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_to_caller,
            &mut total,
            &mut total_free,
        )
    };
    if ok == 0 || total == 0 {
        None
    } else {
        Some((total, total_free))
    }
}

/// Every mounted volume that reports a size, newest-letter-last.
pub fn list() -> Vec<DriveInfo> {
    let mask = unsafe { GetLogicalDrives() };
    let sys = system_drive().to_uppercase();
    let mut out = Vec::new();

    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = format!("{}:", (b'A' + i as u8) as char);
        let root = format!("{letter}\\");
        let t = unsafe { GetDriveTypeW(to_wide(&root).as_ptr()) };
        let Some((total, free)) = space(&root) else { continue };
        let (label, fs) = volume_info(&root);
        let used = total.saturating_sub(free);
        out.push(DriveInfo {
            is_system: letter.eq_ignore_ascii_case(&sys),
            scannable: t == DRIVE_FIXED || t == DRIVE_REMOVABLE || t == DRIVE_RAMDISK,
            label: if label.is_empty() {
                match t {
                    DRIVE_FIXED => "Local Disk".into(),
                    DRIVE_REMOVABLE => "Removable Disk".into(),
                    DRIVE_REMOTE => "Network Drive".into(),
                    DRIVE_CDROM => "Optical Drive".into(),
                    _ => "Volume".into(),
                }
            } else {
                label
            },
            kind: kind_name(t).into(),
            pct: if total > 0 {
                used as f64 / total as f64 * 100.0
            } else {
                0.0
            },
            letter,
            root,
            fs,
            total,
            free,
            used,
        });
    }
    out
}
