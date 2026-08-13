//! Recycle Bin size query and emptying, via the shell API.

use std::ptr::null_mut;

use windows_sys::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQueryRecycleBinW, SHQUERYRBINFO};

const SHERB_NOCONFIRMATION: u32 = 0x0000_0001;
const SHERB_NOPROGRESSUI: u32 = 0x0000_0002;
const SHERB_NOSOUND: u32 = 0x0000_0004;

/// (bytes, item count) across every drive's bin.
pub fn query() -> (u64, u64) {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    // A null root path asks about all drives at once.
    let hr = unsafe { SHQueryRecycleBinW(null_mut(), &mut info) };
    if hr != 0 {
        return (0, 0);
    }
    (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64)
}

/// Empties every bin. Returns the number of bytes that were in it.
pub fn empty() -> Result<u64, String> {
    let (before, _) = query();
    let hr = unsafe {
        SHEmptyRecycleBinW(
            null_mut(),
            null_mut(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        )
    };
    // S_OK, or "the bin was already empty".
    if hr == 0 || hr as u32 == 0x8027_000A {
        Ok(before)
    } else {
        Err(format!("could not empty the Recycle Bin (0x{hr:08X})"))
    }
}
