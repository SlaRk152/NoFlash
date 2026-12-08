//! Shrinks the system volume, creates the FAT32 partition and unpacks the ISO onto it.
//! Owner: disk/boot agent. Touch only files under `crates/disk/`.
//!
//! Safety rules for everyone working here:
//! - every changing call honours `ExecutionMode::DryRun`;
//! - nothing runs against real disks in tests or CI;
//! - a failed step leaves the disk as it was, or says exactly what is left.

pub mod iso;
pub mod fixup;
pub mod iso9660;
mod ps;
pub mod sizing;
pub mod windows;

pub use iso::IsoUnpacker;
pub use windows::WindowsDiskManager;
