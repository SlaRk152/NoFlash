//! A cheap, `'static` bundle of the services for background threads.

use std::sync::Arc;

use noflash_core::boot::BootManager;
use noflash_core::disk::DiskManager;
use noflash_core::distro::{DistroCatalog, Downloader, Verifier};
use noflash_core::iso::IsoExtractor;
use noflash_core::ExecutionMode;

use crate::services::AppServices;

#[derive(Clone)]
pub struct Services {
    pub catalog: Arc<dyn DistroCatalog>,
    pub downloader: Arc<dyn Downloader>,
    pub verifier: Arc<dyn Verifier>,
    pub disk: Arc<dyn DiskManager>,
    pub iso: Arc<dyn IsoExtractor>,
    pub boot: Arc<dyn BootManager>,
    pub mode: ExecutionMode,
}

impl From<AppServices> for Services {
    fn from(s: AppServices) -> Self {
        Self {
            catalog: s.catalog,
            downloader: s.downloader,
            verifier: s.verifier,
            disk: s.disk,
            iso: s.iso,
            boot: s.boot,
            mode: s.mode,
        }
    }
}
