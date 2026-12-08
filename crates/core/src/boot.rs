//! UEFI boot entries. Implementations live in `noflash-boot`.

use crate::disk::PreparedPartition;
use crate::{ExecutionMode, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootEntry {
    /// The `Boot####` number.
    pub id: u16,
    pub description: String,
    /// Loader path on the partition, such as `\EFI\BOOT\BOOTX64.EFI`.
    pub loader_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecureBootState {
    On,
    Off,
    Unknown,
}

/// Talks to UEFI firmware. Every changing method must honour `ExecutionMode::DryRun`.
pub trait BootManager: Send + Sync {
    fn is_uefi(&self) -> Result<bool>;

    fn secure_boot(&self) -> Result<SecureBootState>;

    /// Creates a boot entry for the partition and sets `BootNext` to it,
    /// so the computer starts the installer once and then returns to Windows.
    fn boot_once(
        &self,
        partition: &PreparedPartition,
        description: &str,
        mode: ExecutionMode,
    ) -> Result<BootEntry>;

    /// Removes the entry and clears `BootNext` if it still points at it.
    fn remove_entry(&self, entry: &BootEntry, mode: ExecutionMode) -> Result<()>;
}
