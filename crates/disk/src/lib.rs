//! Shrinks the system volume, creates the FAT32 partition and unpacks the ISO onto it.
//! Owner: disk/boot agent. Touch only files under `crates/disk/`.
//!
//! Safety rules for everyone working here:
//! - every changing call honours `ExecutionMode::DryRun`;
//! - nothing runs against real disks in tests or CI;
//! - a failed step leaves the disk as it was, or says exactly what is left.

pub mod iso;
pub mod fixup;
pub mod grubfix;
pub mod iso9660;
pub mod layout;
#[cfg(target_os = "linux")]
pub mod linux;
mod ps;
pub mod sizing;
pub mod windows;

pub use iso::IsoUnpacker;
pub use windows::WindowsDiskManager;
#[cfg(target_os = "linux")]
pub use linux::LinuxDiskManager;

/// The disk manager of the platform the program runs on.
#[cfg(target_os = "linux")]
pub type PlatformDiskManager = LinuxDiskManager;
/// The disk manager of the platform the program runs on.
#[cfg(not(target_os = "linux"))]
pub type PlatformDiskManager = WindowsDiskManager;
