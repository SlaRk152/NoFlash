//! How big the NoFlash partition is and whether the system volume can give it up.

use noflash_core::disk::VolumeInfo;
use noflash_core::{Error, Result};

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;

/// Windows formats FAT32 only up to 32 GiB.
pub const FAT32_MAX_VOLUME: u64 = 32 * GIB;
/// FAT32 cannot hold a file of 4 GiB or more.
pub const FAT32_MAX_FILE: u64 = 4 * GIB - 1;

/// The refusal for an image with a file FAT32 cannot hold that NoFlash cannot move to a
/// second partition. Only Ubuntu-style (casper) and Fedora-style (dracut) live images can
/// find their big file on another partition; for any other image the file cannot be split.
pub fn too_big_for_fat32(largest_file: u64) -> String {
    format!(
        "the image holds a file of {:.1} GiB, but FAT32 (the only file system every UEFI firmware can boot from) cannot store a file of 4 GiB or more, and this image's live system cannot be split into smaller files or find that file on a second partition",
        largest_file as f64 / GIB as f64
    )
}

/// Size of the NTFS data partition for `data_bytes` of files: a margin of 64 MiB plus 1%
/// for NTFS metadata, rounded up to whole MiB.
pub fn data_partition_size(data_bytes: u64) -> u64 {
    (data_bytes + 64 * MIB + data_bytes / 100).div_ceil(MIB) * MIB
}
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
    check_room_all(vol, &[size])
}

/// Total shrink for a set of partitions.
pub fn total_size(sizes: &[u64]) -> u64 {
    sizes.iter().sum()
}

/// Checks that all partitions fit: each obeys the FAT32 volume limit, and together
/// they leave [`KEEP_FREE`] free on `vol` and stay within what Windows lets it shrink.
pub fn check_room_all(vol: &VolumeInfo, sizes: &[u64]) -> Result<()> {
    check_room_split(vol, sizes, &[])
}

/// Like [`check_room_all`] for FAT32 partitions of `fat` sizes plus NTFS data partitions of
/// `data` sizes (which have no 32 GiB limit).
pub fn check_room_split(vol: &VolumeInfo, fat: &[u64], data: &[u64]) -> Result<()> {
    if fat.iter().any(|&s| s > FAT32_MAX_VOLUME) {
        return Err(Error::Unsupported("the image is too large for a FAT32 partition (over 32 GiB)".into()));
    }
    let total = total_size(fat) + total_size(data);
    let needed = total + KEEP_FREE;
    if vol.free_bytes < needed {
        return Err(Error::InsufficientSpace { needed, available: vol.free_bytes });
    }
    match vol.max_shrink_bytes {
        Some(max) if max < total => Err(Error::InsufficientSpace { needed: total, available: max }),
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
    fn data_partition_has_a_margin_and_alignment() {
        // 64 MiB plus 1%, whole MiB.
        assert_eq!(data_partition_size(7 * GIB), (7 * GIB + 64 * MIB + 7 * GIB / 100).div_ceil(MIB) * MIB);
        assert_eq!(data_partition_size(0), 64 * MIB);
        for bytes in [1, 4 * GIB + 7, 7 * GIB + 123_456_789] {
            let s = data_partition_size(bytes);
            assert_eq!(s % MIB, 0);
            assert!(s >= bytes + 64 * MIB + bytes / 100);
            assert!(s < bytes + 65 * MIB + bytes / 100);
        }
    }

    #[test]
    fn split_room_check_adds_data_and_limits_only_fat32() {
        let fat = partition_size(GIB);
        let data = data_partition_size(7 * GIB);
        let free = fat + data + KEEP_FREE;
        assert!(check_room_split(&vol(free, None), &[fat], &[data]).is_ok());
        assert!(matches!(check_room_split(&vol(free - MIB, None), &[fat], &[data]), Err(Error::InsufficientSpace { .. })));
        assert!(matches!(check_room_split(&vol(500 * GIB, Some(fat)), &[fat], &[data]), Err(Error::InsufficientSpace { .. })));
        // 40 GiB of NTFS is fine, 40 GiB of FAT32 is not.
        assert!(check_room_split(&vol(500 * GIB, None), &[fat], &[40 * GIB]).is_ok());
        assert!(matches!(check_room_split(&vol(500 * GIB, None), &[40 * GIB], &[]), Err(Error::Unsupported(_))));
    }

    #[test]
    fn refusal_message_names_the_size() {
        let m = too_big_for_fat32(5 * GIB);
        assert!(m.contains("5.0 GiB") && m.contains("4 GiB"));
    }

    #[test]
    fn room_checks() {
        let size = partition_size(3 * GIB);
        assert!(check_room(&vol(100 * GIB, Some(50 * GIB)), size).is_ok());
        assert!(matches!(check_room(&vol(11 * GIB, None), size), Err(Error::InsufficientSpace { .. })));
        assert!(matches!(check_room(&vol(100 * GIB, Some(GIB)), size), Err(Error::InsufficientSpace { .. })));
        assert!(matches!(check_room(&vol(100 * GIB, None), 40 * GIB), Err(Error::Unsupported(_))));
    }

    #[test]
    fn totals_add_up_and_each_slot_obeys_fat32() {
        let a = partition_size(3 * GIB);
        let b = partition_size(2 * GIB);
        assert_eq!(total_size(&[a, b]), a + b);
        // Each fits alone, together they break the 10 GiB reserve.
        let free = a + b + KEEP_FREE - MIB;
        assert!(check_room(&vol(free, None), a).is_ok());
        assert!(check_room(&vol(free, None), b).is_ok());
        assert!(matches!(check_room_all(&vol(free, None), &[a, b]), Err(Error::InsufficientSpace { .. })));
        assert!(check_room_all(&vol(free + MIB, None), &[a, b]).is_ok());
        // Windows can shrink less than the total.
        assert!(matches!(check_room_all(&vol(100 * GIB, Some(a)), &[a, b]), Err(Error::InsufficientSpace { .. })));
        // One slot over 32 GiB is refused even with room for the total.
        assert!(matches!(check_room_all(&vol(500 * GIB, None), &[a, 33 * GIB]), Err(Error::Unsupported(_))));
        // Two slots of 20 GiB are fine individually and in total.
        assert!(check_room_all(&vol(500 * GIB, None), &[20 * GIB, 20 * GIB]).is_ok());
    }
}
