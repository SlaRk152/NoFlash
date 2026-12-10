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

/// How an image is put on the NoFlash partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BootMethod {
    /// Every file is unpacked onto the partition.
    #[default]
    Unpack,
    /// NixOS installer: everything except `nix-store.squashfs` is unpacked and the `.iso`
    /// file itself is copied as `/nixos.iso`; its initrd loop-mounts that file, so the
    /// image finds its own volume label. `unpacked_bytes` is what the unpacked part takes.
    NixosIsoFile { unpacked_bytes: u64 },
    /// A live image with a file of 4 GiB or more, which FAT32 cannot store (Ubuntu-style
    /// casper, Fedora-style dracut). Everything is unpacked onto the FAT32 partition except
    /// the big files, which go to a second NTFS partition together with `/.disk`.
    /// `data_bytes` is what the NTFS partition holds.
    SplitLive { flavor: LiveFlavor, data_bytes: u64 },
}

/// The kind of live system that can find its big file on a second partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveFlavor {
    /// Ubuntu and flavours: the initrd scans every block device for `/casper/*.squashfs`.
    Casper,
    /// Fedora and derivatives: dracut looks for `/LiveOS/squashfs.img` on `root=live:LABEL=...`.
    Dracut,
}

impl BootMethod {
    pub fn is_nixos(&self) -> bool {
        matches!(self, BootMethod::NixosIsoFile { .. })
    }

    /// The flavor of a split image, or `None`.
    pub fn split_flavor(&self) -> Option<LiveFlavor> {
        match self {
            BootMethod::SplitLive { flavor, .. } => Some(*flavor),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsoImage {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub volume_label: Option<String>,
    pub kind: IsoKind,
    /// Whether the image contains `EFI/BOOT/BOOTX64.EFI`.
    pub uefi_bootable: bool,
    /// Size of the largest file that has to be stored on the FAT32 partition. FAT32 cannot
    /// hold files of 4 GiB or more; with [`BootMethod::SplitLive`] the bigger files go to the
    /// NTFS partition and do not count here.
    pub largest_file_bytes: u64,
    pub boot_method: BootMethod,
    /// The image starts an Ubuntu-style live system (it has a `/casper` directory), which
    /// finds its files by scanning for them rather than by volume label.
    pub casper: bool,
}

impl IsoImage {
    /// Bytes the files of this image take on the (FAT32) partition (before FAT slack).
    pub fn payload_bytes(&self) -> u64 {
        match self.boot_method {
            BootMethod::Unpack => self.size_bytes,
            BootMethod::NixosIsoFile { unpacked_bytes } => self.size_bytes + unpacked_bytes,
            BootMethod::SplitLive { data_bytes, .. } => self.size_bytes.saturating_sub(data_bytes),
        }
    }

    /// Bytes that go to the second (NTFS) partition, when the image needs one.
    pub fn data_bytes(&self) -> Option<u64> {
        match self.boot_method {
            BootMethod::SplitLive { data_bytes, .. } => Some(data_bytes),
            _ => None,
        }
    }
}

/// The second partition of a split image, mounted for copying.
#[derive(Debug, Clone, Copy)]
pub struct DataTarget<'a> {
    pub root: &'a Path,
    pub label: &'a str,
}

/// Reads and unpacks ISO images.
pub trait IsoExtractor: Send + Sync {
    fn inspect(&self, path: &Path) -> Result<IsoImage>;

    /// Copies every file of the image into `target_root` (the new partition, labelled
    /// `target_label`) and points the boot loader configs at that label.
    /// An image with [`BootMethod::SplitLive`] puts its big files (and a copy of `/.disk`)
    /// on `data` instead, and its boot configs point the live system at `data.label`.
    /// In `DryRun` it reads the image and reports progress but writes nothing.
    fn extract(
        &self,
        iso: &IsoImage,
        target_root: &Path,
        target_label: &str,
        data: Option<DataTarget<'_>>,
        mode: ExecutionMode,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<()>;
}
