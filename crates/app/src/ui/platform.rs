//! Text and small facts that differ between Windows and Linux, in one place.
//! Both variants are always compiled (`cfg!`, not `#[cfg]`), so a typo shows up on any
//! host. Every Windows text is exactly what it was before Linux support existed.

/// True when built for Linux. Everything else uses the Windows wording.
pub const LINUX: bool = cfg!(target_os = "linux");

/// The first argument on Windows, the second on Linux.
pub const fn pick<T: Copy>(windows: T, linux: T) -> T {
    if LINUX { linux } else { windows }
}

/// Title of the check item and notice about elevated rights.
pub const ADMIN_TITLE: &str = pick("Administrator rights", "Root rights");

pub const RESTART_ELEVATED: &str = pick("Restart as administrator", "Restart with root rights");

/// "administrator rights" / "root rights", for sentences.
pub const RIGHTS: &str = pick("administrator rights", "root rights");

/// What the user sees for the volume NoFlash takes room from.
pub const SYSTEM_VOLUME: &str = pick("System drive", "Root filesystem");

/// Placeholder in the ISO path box.
pub const ISO_PATH_HINT: &str = pick("C:\\Users\\you\\Downloads\\linux.iso", "/home/you/Downloads/linux.iso");

/// Name of the label used for the unchanged part of the system volume in the plan bars.
pub fn volume_name(drive_letter: Option<char>) -> String {
    match drive_letter {
        Some(c) => format!("{c}:"),
        None if LINUX => "Root (/)".into(),
        None => "System drive".into(),
    }
}

/// Where the partition goes, in the review ("on disk 0 (GPT)").
pub fn disk_phrase(disk_number: u32, style: &str) -> String {
    if LINUX { format!("on the disk that holds the root filesystem ({style})") } else { format!("on disk {disk_number} ({style})") }
}

/// Whether the plan shrinks the system volume. Always true on Windows; on Linux the plan
/// says "not shrinking" by `max_shrink_bytes == Some(0)` (unallocated space is used).
pub fn plan_shrinks_volume(v: &noflash_core::disk::VolumeInfo) -> bool {
    !LINUX || noflash_disk::layout::plan_shrinks_root(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(volume_name(Some('C')), "C:");
        assert_eq!(volume_name(None), if LINUX { "Root (/)" } else { "System drive" });
        assert!(disk_phrase(1, "GPT").contains("GPT"));
    }

    #[test]
    fn pick_follows_the_platform() {
        assert_eq!(pick(1, 2), if LINUX { 2 } else { 1 });
    }
}
