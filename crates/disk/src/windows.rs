use noflash_core::disk::{DiskManager, InstallPlan, PreparedPartition, VolumeInfo};
use noflash_core::iso::IsoImage;
use noflash_core::progress::{CancelToken, ProgressSink};
use noflash_core::{Error, ExecutionMode, Result};

/// Disk operations on Windows (planned: Windows storage APIs / WMI `MSFT_Partition`).
#[derive(Debug, Default)]
pub struct WindowsDiskManager;

impl DiskManager for WindowsDiskManager {
    fn system_volume(&self) -> Result<VolumeInfo> {
        Err(Error::NotImplemented("WindowsDiskManager::system_volume"))
    }

    fn plan(&self, _iso: &IsoImage, _mode: ExecutionMode) -> Result<InstallPlan> {
        Err(Error::NotImplemented("WindowsDiskManager::plan"))
    }

    fn prepare(
        &self,
        _plan: &InstallPlan,
        _progress: &dyn ProgressSink,
        _cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        Err(Error::NotImplemented("WindowsDiskManager::prepare"))
    }

    fn remove(&self, _partition: &PreparedPartition, _mode: ExecutionMode) -> Result<()> {
        Err(Error::NotImplemented("WindowsDiskManager::remove"))
    }
}
