//! UEFI boot entries. Implementations live in `noflash-boot`.

use crate::disk::PreparedPartition;
use crate::{ExecutionMode, Result};

/// Every NoFlash boot entry description starts with this.
pub const ENTRY_PREFIX: &str = "NoFlash";

/// "NoFlash: <name>".
pub fn entry_description(name: &str) -> String {
    format!("{ENTRY_PREFIX}: {name}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootEntry {
    /// The `Boot####` number.
    pub id: u16,
    pub description: String,
    /// Loader path on the partition, such as `\EFI\BOOT\BOOTX64.EFI`.
    pub loader_path: String,
}

/// The partition a boot entry points at, read back from its `HD()` device path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryTarget {
    /// GPT partition GUID in canonical lower-case text, without braces.
    pub partition_guid: String,
    pub partition_number: u32,
    pub start_lba: u64,
    pub size_lba: u64,
}

/// A NoFlash boot entry found in the firmware, and where it points (when that is readable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundEntry {
    pub entry: BootEntry,
    pub target: Option<EntryTarget>,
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

    /// Creates a boot entry for the partition. Changes neither `BootOrder` nor `BootNext`.
    fn add_entry(
        &self,
        partition: &PreparedPartition,
        description: &str,
        mode: ExecutionMode,
    ) -> Result<BootEntry>;

    /// Sets `BootNext` to an existing NoFlash entry, so the computer starts it once at
    /// the next restart and then returns to Windows. Refuses entries that are not NoFlash's.
    /// Can be called again later to pick another NoFlash entry.
    fn set_boot_next(&self, entry: &BootEntry, mode: ExecutionMode) -> Result<()>;

    /// Removes the entry and clears `BootNext` if it still points at it.
    fn remove_entry(&self, entry: &BootEntry, mode: ExecutionMode) -> Result<()>;

    /// Every boot entry whose description starts with [`ENTRY_PREFIX`], with the partition
    /// it points at. Read-only; used to find what an earlier run left behind.
    fn list_noflash_entries(&self) -> Result<Vec<FoundEntry>> {
        Ok(Vec::new())
    }
}

/// The firmware boot menu at one moment: every `Boot####` variable and `BootOrder`.
///
/// Some firmware (seen on an Acer Predator) drops or rewrites other boot entries
/// when a new one is added or booted. NoFlash saves a snapshot before touching
/// the menu, so entries that vanish can be put back later.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BootMenuSnapshot {
    /// `(number, raw EFI_LOAD_OPTION bytes)`.
    pub entries: Vec<(u16, Vec<u8>)>,
    pub boot_order: Vec<u16>,
}

/// An entry that is in the saved snapshot but no longer in the firmware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingEntry {
    pub id: u16,
    pub description: String,
}

/// Protection of the existing boot menu. Separate from [`BootManager`] so that
/// implementations can be tested on their own.
pub trait BootMenuGuard: Send + Sync {
    /// Reads the current boot menu. Changes nothing.
    fn snapshot(&self) -> Result<BootMenuSnapshot>;

    /// Stores the snapshot where a later run of NoFlash finds it. `DryRun` stores nothing.
    fn save_snapshot(&self, snapshot: &BootMenuSnapshot, mode: ExecutionMode) -> Result<()>;

    /// Entries from the saved snapshot that are gone now. Empty when nothing was saved.
    fn missing_entries(&self) -> Result<Vec<MissingEntry>>;

    /// Writes the missing entries back and puts them into `BootOrder` where they were.
    /// Never overwrites an entry that exists. Returns what was (or in `DryRun`, would be) restored.
    fn restore_missing(&self, mode: ExecutionMode) -> Result<Vec<MissingEntry>>;
}
