//! Access to UEFI global variables, behind a trait so that dry runs and tests
//! never touch the firmware.

use std::collections::BTreeMap;
use std::sync::Mutex;

use noflash_core::Result;

/// `EFI_GLOBAL_VARIABLE`.
pub const EFI_GLOBAL_GUID: &str = "{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}";

/// Non-volatile + boot service + runtime access.
pub const ATTR_NV_BS_RT: u32 = 0x7;

pub trait FirmwareVars: Send + Sync {
    /// `Ok(None)` when the variable does not exist.
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>>;
    fn set(&self, name: &str, value: &[u8]) -> Result<()>;
    fn delete(&self, name: &str) -> Result<()>;
}

/// Variables kept in memory. Used by tests.
#[derive(Debug, Default)]
pub struct MemoryVars(pub Mutex<BTreeMap<String, Vec<u8>>>);

impl FirmwareVars for MemoryVars {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().get(name).cloned())
    }
    fn set(&self, name: &str, value: &[u8]) -> Result<()> {
        self.0.lock().unwrap().insert(name.to_owned(), value.to_vec());
        Ok(())
    }
    fn delete(&self, name: &str) -> Result<()> {
        self.0.lock().unwrap().remove(name);
        Ok(())
    }
}

/// A write that a dry run would have made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedWrite {
    Set { name: String, value: Vec<u8> },
    Delete { name: String },
}

/// Reads from the inner store (if reading is possible) and only records writes.
/// Reads that fail (for example without administrator rights) count as "missing".
pub struct DryRunVars<'a> {
    inner: &'a dyn FirmwareVars,
    pub writes: Mutex<Vec<PlannedWrite>>,
}

impl<'a> DryRunVars<'a> {
    pub fn new(inner: &'a dyn FirmwareVars) -> Self {
        Self { inner, writes: Mutex::new(Vec::new()) }
    }
}

impl FirmwareVars for DryRunVars<'_> {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.inner.get(name).unwrap_or(None))
    }
    fn set(&self, name: &str, value: &[u8]) -> Result<()> {
        let w = PlannedWrite::Set { name: name.to_owned(), value: value.to_vec() };
        self.writes.lock().unwrap().push(w);
        Ok(())
    }
    fn delete(&self, name: &str) -> Result<()> {
        self.writes.lock().unwrap().push(PlannedWrite::Delete { name: name.to_owned() });
        Ok(())
    }
}

/// The real firmware through the Windows API. Requires administrator rights
/// (SeSystemEnvironmentPrivilege), also for reading.
#[derive(Debug, Default)]
pub struct SystemVars;

impl FirmwareVars for SystemVars {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        crate::sys::get_firmware_var(name, EFI_GLOBAL_GUID)
    }
    fn set(&self, name: &str, value: &[u8]) -> Result<()> {
        crate::sys::set_firmware_var(name, EFI_GLOBAL_GUID, value, ATTR_NV_BS_RT)
    }
    fn delete(&self, name: &str) -> Result<()> {
        crate::sys::set_firmware_var(name, EFI_GLOBAL_GUID, &[], ATTR_NV_BS_RT)
    }
}
