//! The install pipeline with fake services: order of steps and rollback.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use noflash_core::boot::{BootEntry, BootManager, BootMenuGuard, BootMenuSnapshot, MissingEntry, SecureBootState};
use noflash_core::disk::{DiskManager, InstallPlan, PartitionStyle, PreparedPartition, VolumeInfo};
use noflash_core::iso::{IsoExtractor, IsoImage, IsoKind};
use noflash_core::pipeline::{Services, run_install};
use noflash_core::progress::{CancelToken, NoProgress, ProgressSink};
use noflash_core::{Error, ExecutionMode, Result};

#[derive(Default)]
struct Log(Mutex<Vec<&'static str>>);
impl Log {
    fn push(&self, s: &'static str) {
        self.0.lock().unwrap().push(s);
    }
}

struct FakeDisk<'a>(&'a Log, bool);
struct FakeIso<'a>(&'a Log, bool);
struct FakeBoot<'a>(&'a Log);

fn partition() -> PreparedPartition {
    PreparedPartition {
        disk_number: 0,
        partition_number: 5,
        mount_path: PathBuf::from("X:\\"),
        partition_guid: None,
        label: "NOFLASH".into(),
        offset_bytes: 1 << 30,
        size_bytes: 1 << 30,
        sector_size: 512,
        mode: ExecutionMode::DryRun,
    }
}

impl DiskManager for FakeDisk<'_> {
    fn system_volume(&self) -> Result<VolumeInfo> {
        unreachable!()
    }
    fn plan(&self, _: &IsoImage, _: ExecutionMode) -> Result<InstallPlan> {
        unreachable!()
    }
    fn prepare(&self, _: &InstallPlan, _: &dyn ProgressSink, _: &CancelToken) -> Result<PreparedPartition> {
        self.0.push("prepare");
        Ok(partition())
    }
    fn suspend_bitlocker_once(&self, _: ExecutionMode) -> Result<()> {
        self.0.push("suspend");
        if self.1 { Err(Error::Disk("suspend failed".into())) } else { Ok(()) }
    }
    fn remove(&self, _: &PreparedPartition, _: ExecutionMode) -> Result<()> {
        self.0.push("remove");
        Ok(())
    }
}

impl IsoExtractor for FakeIso<'_> {
    fn inspect(&self, _: &Path) -> Result<IsoImage> {
        unreachable!()
    }
    fn extract(&self, _: &IsoImage, _: &Path, _: ExecutionMode, _: &dyn ProgressSink, _: &CancelToken) -> Result<()> {
        self.0.push("extract");
        if self.1 { Err(Error::InvalidIso("broken".into())) } else { Ok(()) }
    }
}

impl BootMenuGuard for FakeBoot<'_> {
    fn snapshot(&self) -> Result<BootMenuSnapshot> {
        self.0.push("snapshot");
        Ok(BootMenuSnapshot::default())
    }
    fn save_snapshot(&self, _: &BootMenuSnapshot, _: ExecutionMode) -> Result<()> {
        Ok(())
    }
    fn missing_entries(&self) -> Result<Vec<MissingEntry>> {
        Ok(Vec::new())
    }
    fn restore_missing(&self, _: ExecutionMode) -> Result<Vec<MissingEntry>> {
        Ok(Vec::new())
    }
}

impl BootManager for FakeBoot<'_> {
    fn is_uefi(&self) -> Result<bool> {
        Ok(true)
    }
    fn secure_boot(&self) -> Result<SecureBootState> {
        Ok(SecureBootState::Unknown)
    }
    fn boot_once(&self, _: &PreparedPartition, d: &str, _: ExecutionMode) -> Result<BootEntry> {
        self.0.push("boot_once");
        Ok(BootEntry { id: 7, description: d.into(), loader_path: r"\EFI\BOOT\BOOTX64.EFI".into() })
    }
    fn remove_entry(&self, _: &BootEntry, _: ExecutionMode) -> Result<()> {
        Ok(())
    }
}

fn plan() -> InstallPlan {
    InstallPlan {
        iso: IsoImage {
            path: "test.iso".into(),
            size_bytes: 1,
            volume_label: None,
            kind: IsoKind::Linux,
            uefi_bootable: true,
            largest_file_bytes: 1,
        },
        source_volume: VolumeInfo {
            disk_number: 0,
            partition_number: 3,
            drive_letter: Some('C'),
            label: None,
            filesystem: Some("NTFS".into()),
            size_bytes: 100,
            free_bytes: 50,
            max_shrink_bytes: Some(40),
            bitlocker_on: false,
            is_system: true,
        },
        partition_style: PartitionStyle::Gpt,
        new_partition_bytes: 10,
        label: "NOFLASH".into(),
        suspend_bitlocker: false,
        mode: ExecutionMode::DryRun,
    }
}

#[test]
fn runs_steps_in_order() {
    let log = Log::default();
    let (d, i, b) = (FakeDisk(&log, false), FakeIso(&log, false), FakeBoot(&log));
    let services = Services { disk: &d, iso: &i, boot: &b, boot_guard: &b };
    run_install(&services, &plan(), &NoProgress, &CancelToken::new()).unwrap();
    assert_eq!(*log.0.lock().unwrap(), ["snapshot", "prepare", "extract", "boot_once"]);
}

#[test]
fn removes_partition_when_extract_fails() {
    let log = Log::default();
    let (d, i, b) = (FakeDisk(&log, false), FakeIso(&log, true), FakeBoot(&log));
    let services = Services { disk: &d, iso: &i, boot: &b, boot_guard: &b };
    assert!(run_install(&services, &plan(), &NoProgress, &CancelToken::new()).is_err());
    assert_eq!(*log.0.lock().unwrap(), ["snapshot", "prepare", "extract", "remove"]);
}

#[test]
fn suspends_bitlocker_after_extract_before_boot() {
    let log = Log::default();
    let (d, i, b) = (FakeDisk(&log, false), FakeIso(&log, false), FakeBoot(&log));
    let services = Services { disk: &d, iso: &i, boot: &b, boot_guard: &b };
    let mut p = plan();
    p.suspend_bitlocker = true;
    run_install(&services, &p, &NoProgress, &CancelToken::new()).unwrap();
    assert_eq!(*log.0.lock().unwrap(), ["snapshot", "prepare", "extract", "suspend", "boot_once"]);
}

#[test]
fn removes_partition_when_suspend_fails() {
    let log = Log::default();
    let (d, i, b) = (FakeDisk(&log, true), FakeIso(&log, false), FakeBoot(&log));
    let services = Services { disk: &d, iso: &i, boot: &b, boot_guard: &b };
    let mut p = plan();
    p.suspend_bitlocker = true;
    assert!(run_install(&services, &p, &NoProgress, &CancelToken::new()).is_err());
    assert_eq!(*log.0.lock().unwrap(), ["snapshot", "prepare", "extract", "suspend", "remove"]);
}
