use noflash_core::boot::{BootEntry, BootManager, SecureBootState};
use noflash_core::disk::PreparedPartition;
use noflash_core::{Error, ExecutionMode, Result};

/// UEFI variables on Windows (planned: `GetFirmwareEnvironmentVariableExW` /
/// `SetFirmwareEnvironmentVariableExW`).
#[derive(Debug, Default)]
pub struct UefiBootManager;

impl BootManager for UefiBootManager {
    fn is_uefi(&self) -> Result<bool> {
        Err(Error::NotImplemented("UefiBootManager::is_uefi"))
    }

    fn secure_boot(&self) -> Result<SecureBootState> {
        Ok(SecureBootState::Unknown)
    }

    fn boot_once(
        &self,
        _partition: &PreparedPartition,
        _description: &str,
        _mode: ExecutionMode,
    ) -> Result<BootEntry> {
        Err(Error::NotImplemented("UefiBootManager::boot_once"))
    }

    fn remove_entry(&self, _entry: &BootEntry, _mode: ExecutionMode) -> Result<()> {
        Err(Error::NotImplemented("UefiBootManager::remove_entry"))
    }
}
