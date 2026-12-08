//! ISO images chosen by the user or downloaded by NoFlash.

use std::path::{Path, PathBuf};

use crate::progress::{CancelToken, ProgressSink};
use crate::{ExecutionMode, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsoKind {
    Linux,
    Windows,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsoImage {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub volume_label: Option<String>,
    pub kind: IsoKind,
    /// Whether the image contains `EFI/BOOT/BOOTX64.EFI`.
    pub uefi_bootable: bool,
    /// Size of the largest file. FAT32 cannot hold files of 4 GiB or more.
    pub largest_file_bytes: u64,
}

/// Reads and unpacks ISO images.
pub trait IsoExtractor: Send + Sync {
    fn inspect(&self, path: &Path) -> Result<IsoImage>;

    /// Copies every file of the image into `target_root` (the new partition, labelled
    /// `target_label`) and points the boot loader configs at that label.
    /// In `DryRun` it reads the image and reports progress but writes nothing.
    fn extract(
        &self,
        iso: &IsoImage,
        target_root: &Path,
        target_label: &str,
        mode: ExecutionMode,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<()>;
}
