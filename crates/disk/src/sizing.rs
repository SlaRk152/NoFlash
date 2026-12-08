//! How big the NoFlash partition is and whether the system volume can give it up.

use noflash_core::disk::VolumeInfo;
use noflash_core::{Error, Result};

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;

/// Windows formats FAT32 only up to 32 GiB.
pub const FAT32_MAX_VOLUME: u64 = 32 * GIB;
/// FAT32 cannot hold a file of 4 GiB or more.
pub const FAT32_MAX_FILE: u64 = 4 * GIB - 1;
/// Free space that must stay on the system volume after shrinking.
pub const KEEP_FREE: u64 = 10 * GIB;

/// ISO size plus 5% (at least 256 MiB) for FAT overhead and later edits,
/// rounded up to whole MiB so the partition stays aligned.
pub fn partition_size(iso_bytes: u64) -> u64 {
    let slack = (iso_bytes / 20).max(256 * MIB);
    (iso_bytes + slack).div_ceil(MIB) * MIB
}

/// Checks that `size` can be taken from `vol`.
pub fn check_room(vol: &VolumeInfo, size: u64) -> Result<()> {
    if size > FAT32_MAX_VOLUME {
        return Err(Error::Unsupported("the image is too large for a FAT32 partition (over 32 GiB)".into()));
    }
    let needed = size + KEEP_FREE;
    if vol.free_bytes < needed {
        return Err(Error::InsufficientSpace { needed, available: vol.free_bytes });
    }
    match vol.max_shrink_bytes {
        Some(max) if max < size => Err(Error::InsufficientSpace { needed: size, available: max }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vol(free: u64, max_shrink: Option<u64>) -> VolumeInfo {
        VolumeInfo {
            disk_number: 0,
            partition_number: 3,
            drive_letter: Some('C'),
            label: None,
            filesystem: Some("NTFS".into()),
            size_bytes: 500 * GIB,
            free_bytes: free,
            max_shrink_bytes: max_shrink,
            bitlocker_on: false,
            is_system: true,
        }
    }

    #[test]
    fn size_has_slack_and_alignment() {
        assert_eq!(partition_size(1000 * MIB), 1256 * MIB);
        let big = 6 * GIB + 123;
        let s = partition_size(big);
        assert_eq!(s % MIB, 0);
        assert!(s >= big + big / 20);
    }

    #[test]
    fn room_checks() {
        let size = partition_size(3 * GIB);
        assert!(check_room(&vol(100 * GIB, Some(50 * GIB)), size).is_ok());
        assert!(matches!(check_room(&vol(11 * GIB, None), size), Err(Error::InsufficientSpace { .. })));
        assert!(matches!(check_room(&vol(100 * GIB, Some(GIB)), size), Err(Error::InsufficientSpace { .. })));
        assert!(matches!(check_room(&vol(100 * GIB, None), 40 * GIB), Err(Error::Unsupported(_))));
    }
}
