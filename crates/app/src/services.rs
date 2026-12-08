//! The real implementations behind the core traits, in one place.

use std::sync::Arc;

use noflash_core::boot::BootManager;
use noflash_core::disk::DiskManager;
use noflash_core::distro::{DistroCatalog, Downloader, Verifier};
use noflash_core::iso::IsoExtractor;
use noflash_core::ExecutionMode;

// Fields are used as the UI grows; remove this allow then.
#[allow(dead_code)]
#[derive(Clone)]
pub struct AppServices {
    pub catalog: Arc<dyn DistroCatalog>,
    pub downloader: Arc<dyn Downloader>,
    pub verifier: Arc<dyn Verifier>,
    pub disk: Arc<dyn DiskManager>,
    pub iso: Arc<dyn IsoExtractor>,
    pub boot: Arc<dyn BootManager>,
    /// DryRun until disk and boot code is reviewed and tested.
    pub mode: ExecutionMode,
}

impl AppServices {
    pub fn new() -> Self {
        Self {
            catalog: Arc::new(noflash_downloader::BuiltinCatalog::online()),
            downloader: Arc::new(noflash_downloader::HttpDownloader),
            verifier: Arc::new(noflash_downloader::ChecksumVerifier),
            disk: Arc::new(noflash_disk::WindowsDiskManager),
            iso: Arc::new(noflash_disk::IsoUnpacker),
            boot: Arc::new(noflash_boot::UefiBootManager::default()),
            mode: mode_from_args(),
        }
    }
}

/// Dry run unless started with `--real`. Real mode changes disks and firmware:
/// it is experimental and meant for testing on a machine with a backup.
fn mode_from_args() -> ExecutionMode {
    if std::env::args().any(|a| a == "--real") {
        ExecutionMode::Real
    } else {
        ExecutionMode::DryRun
    }
}
