//! The install pipeline with fake services: order of steps and rollback.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use noflash_core::boot::{BootEntry, BootManager, BootMenuGuard, BootMenuSnapshot, MissingEntry, SecureBootState};
use noflash_core::disk::{DataPlan, DiskManager, InstallPlan, IsoSlot, PartitionStyle, PreparedPartition, VolumeInfo};
use noflash_core::iso::{DataTarget, IsoExtractor, IsoImage, IsoKind};
use noflash_core::pipeline::{Services, remove_installed, run_install};
use noflash_core::progress::{CancelToken, NoProgress, ProgressSink};
use noflash_core::{Error, ExecutionMode, Result};

#[derive(Default)]
struct Log(Mutex<Vec<String>>);
impl Log {
    fn push(&self, s: impl Into<String>) {
        self.0.lock().unwrap().push(s.into());
    }
    fn get(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

struct FakeDisk<'a> {
    log: &'a Log,
    /// Slot whose prepare fails.
    fail_prepare: Option<usize>,
    fail_suspend: bool,
    /// Partition number whose removal fails.
    fail_remove: Option<u32>,
    /// Slot whose data partition cannot be created.
    fail_prepare_data: Option<usize>,
}

/// Partition numbers of data partitions start here (FAT32 ones are 5 + slot).
const DATA_BASE: u32 = 50;

/// "0" for the FAT32 partition of slot 0, "D0" for its data partition.
fn short(p: &PreparedPartition) -> String {
    if p.partition_number >= DATA_BASE { format!("D{}", p.partition_number - DATA_BASE) } else { format!("{}", p.partition_number - 5) }
}
struct FakeIso<'a> {
    log: &'a Log,
    /// Index of the extract call that fails.
    fail_extract: Option<usize>,
    calls: Mutex<usize>,
}
struct FakeBoot<'a> {
    log: &'a Log,
    fail_next: bool,
    next_id: Mutex<u16>,
}

fn disk(log: &Log) -> FakeDisk<'_> {
    FakeDisk { log, fail_prepare: None, fail_suspend: false, fail_remove: None, fail_prepare_data: None }
}
fn iso_fake(log: &Log) -> FakeIso<'_> {
    FakeIso { log, fail_extract: None, calls: Mutex::new(0) }
}
fn boot(log: &Log) -> FakeBoot<'_> {
    FakeBoot { log, fail_next: false, next_id: Mutex::new(7) }
}

impl DiskManager for FakeDisk<'_> {
    fn system_volume(&self) -> Result<VolumeInfo> {
        unreachable!()
    }
    fn plan(&self, _: &[IsoImage], _: ExecutionMode) -> Result<InstallPlan> {
        unreachable!()
    }
    fn prepare(&self, plan: &InstallPlan, slot: usize, _: &dyn ProgressSink, _: &CancelToken) -> Result<PreparedPartition> {
        self.log.push(format!("prepare{slot}"));
        if self.fail_prepare == Some(slot) {
            return Err(Error::Disk("prepare failed".into()));
        }
        Ok(PreparedPartition {
            disk_number: 0,
            partition_number: 5 + slot as u32,
            mount_path: PathBuf::from(format!("X{slot}")),
            partition_guid: None,
            label: plan.slots[slot].label.clone(),
            // Later slots sit lower on the disk, like the real run creates them.
            offset_bytes: (100 - slot as u64) << 30,
            size_bytes: 1 << 30,
            sector_size: 512,
            mode: ExecutionMode::DryRun,
        })
    }
    fn prepare_data(&self, plan: &InstallPlan, slot: usize, _: &dyn ProgressSink, _: &CancelToken) -> Result<PreparedPartition> {
        self.log.push(format!("prepare_data{slot}"));
        if self.fail_prepare_data == Some(slot) {
            return Err(Error::Disk("prepare_data failed".into()));
        }
        let data = plan.slots[slot].data.as_ref().expect("a slot with data");
        Ok(PreparedPartition {
            disk_number: 0,
            partition_number: DATA_BASE + slot as u32,
            mount_path: PathBuf::from(format!("D{slot}")),
            partition_guid: None,
            label: data.label.clone(),
            // Right below the FAT32 partition of the same slot.
            offset_bytes: ((100 - slot as u64) << 30) - (1 << 29),
            size_bytes: 1 << 29,
            sector_size: 512,
            mode: ExecutionMode::DryRun,
        })
    }
    fn suspend_bitlocker_once(&self, _: ExecutionMode) -> Result<()> {
        self.log.push("suspend");
        if self.fail_suspend { Err(Error::Disk("suspend failed".into())) } else { Ok(()) }
    }
    fn finish_partition(&self, p: &PreparedPartition, _: ExecutionMode) -> Result<()> {
        self.log.push(format!("finish{}", short(p)));
        Ok(())
    }
    fn remove(&self, p: &PreparedPartition, _: ExecutionMode) -> Result<()> {
        self.log.push(format!("remove{}", short(p)));
        if self.fail_remove == Some(p.partition_number) { Err(Error::Disk("busy".into())) } else { Ok(()) }
    }
}

impl IsoExtractor for FakeIso<'_> {
    fn inspect(&self, _: &Path) -> Result<IsoImage> {
        unreachable!()
    }
    fn extract(
        &self,
        _: &IsoImage,
        root: &Path,
        label: &str,
        data: Option<DataTarget<'_>>,
        _: ExecutionMode,
        _: &dyn ProgressSink,
        _: &CancelToken,
    ) -> Result<()> {
        let mut calls = self.calls.lock().unwrap();
        let n = *calls;
        *calls += 1;
        let data = data.map_or(String::new(), |d| format!("+{}:{}", d.root.display(), d.label));
        self.log.push(format!("extract{n}@{}:{label}{data}", root.display()));
        if self.fail_extract == Some(n) { Err(Error::InvalidIso("broken".into())) } else { Ok(()) }
    }
}

impl BootMenuGuard for FakeBoot<'_> {
    fn snapshot(&self) -> Result<BootMenuSnapshot> {
        self.log.push("snapshot");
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
    fn add_entry(&self, _: &PreparedPartition, d: &str, _: ExecutionMode) -> Result<BootEntry> {
        let mut id = self.next_id.lock().unwrap();
        self.log.push(format!("add_entry{}:{d}", *id));
        let entry = BootEntry { id: *id, description: d.into(), loader_path: r"\EFI\BOOT\BOOTX64.EFI".into() };
        *id += 1;
        Ok(entry)
    }
    fn set_boot_next(&self, e: &BootEntry, _: ExecutionMode) -> Result<()> {
        self.log.push(format!("set_boot_next{}", e.id));
        if self.fail_next { Err(Error::Boot("boot next failed".into())) } else { Ok(()) }
    }
    fn remove_entry(&self, e: &BootEntry, _: ExecutionMode) -> Result<()> {
        self.log.push(format!("remove_entry{}", e.id));
        Ok(())
    }
}

fn iso(name: &str, label: Option<&str>) -> IsoImage {
    IsoImage {
        path: name.into(),
        size_bytes: 1,
        volume_label: label.map(str::to_owned),
        kind: IsoKind::Linux,
        uefi_bootable: true,
        largest_file_bytes: 1,
        boot_method: Default::default(),
        casper: false,
    }
}

/// Every image has the ISO label "SAME"; the plan gives them distinct partition labels.
fn plan_of(names: &[&str]) -> InstallPlan {
    InstallPlan {
        slots: names
            .iter()
            .enumerate()
            .map(|(i, n)| IsoSlot {
                iso: iso(&format!("{n}.iso"), Some("SAME")),
                name: (*n).to_owned(),
                partition_bytes: 10,
                data: None,
                label: if names.len() == 1 { "NOFLASH".into() } else { format!("NOFLASH{}", i + 1) },
            })
            .collect(),
        boot_first: 0,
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
        suspend_bitlocker: false,
        mode: ExecutionMode::DryRun,
    }
}

fn plan() -> InstallPlan {
    plan_of(&["ubuntu"])
}

macro_rules! services {
    ($d:expr, $i:expr, $b:expr) => {
        Services { disk: &$d, iso: &$i, boot: &$b, boot_guard: &$b }
    };
}

fn run(d: &FakeDisk, i: &FakeIso, b: &FakeBoot, p: &InstallPlan) -> Result<noflash_core::pipeline::InstallOutcome> {
    run_install(&services!(*d, *i, *b), p, &NoProgress, &CancelToken::new())
}

#[test]
fn runs_steps_in_order() {
    let log = Log::default();
    let (d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let out = run(&d, &i, &b, &plan()).unwrap();
    assert_eq!(log.get(), ["snapshot", "prepare0", "extract0@X0:NOFLASH", "finish0", "add_entry7:NoFlash: ubuntu", "set_boot_next7"]);
    assert_eq!(out.slots.len(), 1);
    assert_eq!(out.boot_next, 0);
    assert_eq!(out.slots[0].boot_entry.as_ref().unwrap().id, 7);
}

#[test]
fn removes_partition_when_extract_fails() {
    let log = Log::default();
    let (d, mut i, b) = (disk(&log), iso_fake(&log), boot(&log));
    i.fail_extract = Some(0);
    assert!(run(&d, &i, &b, &plan()).is_err());
    assert_eq!(log.get(), ["snapshot", "prepare0", "extract0@X0:NOFLASH", "remove0"]);
}

#[test]
fn suspends_bitlocker_after_extract_before_boot() {
    let log = Log::default();
    let (d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let mut p = plan();
    p.suspend_bitlocker = true;
    run(&d, &i, &b, &p).unwrap();
    assert_eq!(
        log.get(),
        ["snapshot", "prepare0", "extract0@X0:NOFLASH", "suspend", "finish0", "add_entry7:NoFlash: ubuntu", "set_boot_next7"]
    );
}

#[test]
fn removes_partition_when_suspend_fails() {
    let log = Log::default();
    let (mut d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    d.fail_suspend = true;
    let mut p = plan();
    p.suspend_bitlocker = true;
    assert!(run(&d, &i, &b, &p).is_err());
    assert_eq!(log.get(), ["snapshot", "prepare0", "extract0@X0:NOFLASH", "suspend", "remove0"]);
}

#[test]
fn two_slots_happy_path_call_order() {
    let log = Log::default();
    let (d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let mut p = plan_of(&["ubuntu", "fedora"]);
    p.boot_first = 1;
    let out = run(&d, &i, &b, &p).unwrap();
    assert_eq!(
        log.get(),
        [
            "snapshot",
            "prepare0",
            "prepare1",
            "extract0@X0:NOFLASH1",
            "extract1@X1:NOFLASH2",
            "finish0",
            "finish1",
            "add_entry7:NoFlash: ubuntu",
            "add_entry8:NoFlash: fedora",
            "set_boot_next8",
        ]
    );
    assert_eq!(out.slots.iter().map(|s| s.boot_entry.as_ref().unwrap().id).collect::<Vec<_>>(), [7, 8]);
    assert_eq!(out.slots.iter().map(|s| s.partition.as_ref().unwrap().partition_number).collect::<Vec<_>>(), [5, 6]);
    assert_eq!(out.boot_next, 1);
}

#[test]
fn second_extract_failure_removes_both_partitions_last_first() {
    let log = Log::default();
    let (d, mut i, b) = (disk(&log), iso_fake(&log), boot(&log));
    i.fail_extract = Some(1);
    assert!(run(&d, &i, &b, &plan_of(&["ubuntu", "fedora"])).is_err());
    assert_eq!(
        log.get(),
        [
            "snapshot",
            "prepare0",
            "prepare1",
            "extract0@X0:NOFLASH1",
            "extract1@X1:NOFLASH2",
            "remove1",
            "remove0",
        ]
    );
}

#[test]
fn second_prepare_failure_removes_the_first_partition() {
    let log = Log::default();
    let (mut d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    d.fail_prepare = Some(1);
    assert!(run(&d, &i, &b, &plan_of(&["ubuntu", "fedora"])).is_err());
    assert_eq!(log.get(), ["snapshot", "prepare0", "prepare1", "remove0"]);
}

#[test]
fn boot_next_failure_removes_all_entries_then_all_partitions() {
    let log = Log::default();
    let (d, i, mut b) = (disk(&log), iso_fake(&log), boot(&log));
    b.fail_next = true;
    assert!(run(&d, &i, &b, &plan_of(&["ubuntu", "fedora", "mint"])).is_err());
    let all = log.get();
    let tail: Vec<_> = all.iter().skip_while(|l| !l.starts_with("set_boot_next")).cloned().collect();
    assert_eq!(tail, ["set_boot_next7", "remove_entry9", "remove_entry8", "remove_entry7", "remove2", "remove1", "remove0"]);
}

#[test]
fn rejects_bad_slot_counts() {
    let log = Log::default();
    let (d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let none = InstallPlan { slots: vec![], ..plan() };
    assert!(run(&d, &i, &b, &none).is_err());
    assert!(run(&d, &i, &b, &plan_of(&["a", "b", "c", "d", "e"])).is_err());
    let mut bad_first = plan_of(&["a", "b"]);
    bad_first.boot_first = 2;
    assert!(run(&d, &i, &b, &bad_first).is_err());
    assert!(log.get().is_empty());
}

#[test]
fn same_iso_label_extracts_with_distinct_partition_labels() {
    let log = Log::default();
    let (d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let p = plan_of(&["ubuntu-25", "ubuntu-26"]);
    assert_eq!(p.slots[0].iso.volume_label, p.slots[1].iso.volume_label);
    assert_ne!(p.slots[0].label, p.slots[1].label);
    run(&d, &i, &b, &p).unwrap();
    let all = log.get();
    assert!(all.iter().any(|l| l.ends_with(":NOFLASH1")) && all.iter().any(|l| l.ends_with(":NOFLASH2")));
}

#[test]
fn cleanup_removes_everything_nearest_partition_first() {
    let log = Log::default();
    let (d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let out = run(&d, &i, &b, &plan_of(&["ubuntu", "fedora", "mint"])).unwrap();
    let before = log.get().len();
    let report = remove_installed(&b, &d, &out.slots, ExecutionMode::DryRun);
    assert!(report.error.is_none());
    assert_eq!(report.removed.len(), 3);
    // Slot 2 was created last, right after the system volume (lowest offset): it goes first
    // so the system volume can grow into each freed gap.
    assert_eq!(log.get()[before..], ["remove_entry9", "remove2", "remove_entry8", "remove1", "remove_entry7", "remove0"]);
}

#[test]
fn cleanup_stops_at_first_error_and_reports_what_is_gone() {
    let log = Log::default();
    let (mut d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let out = run(&d, &i, &b, &plan_of(&["ubuntu", "fedora"])).unwrap();
    d.fail_remove = Some(6);
    let report = remove_installed(&b, &d, &out.slots, ExecutionMode::DryRun);
    // Slot 1 (next to the system volume) goes first and fails; nothing was removed.
    assert!(report.error.is_some());
    assert!(report.removed.is_empty());
}

#[test]
fn partitions_are_released_after_all_copies_and_before_boot_entries() {
    let log = Log::default();
    let (d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    run(&d, &i, &b, &plan_of(&["ubuntu", "fedora"])).unwrap();
    let all = log.get();
    let pos = |needle: &str| all.iter().position(|l| l.starts_with(needle)).unwrap();
    assert!(pos("extract1") < pos("finish0"));
    assert!(pos("finish0") < pos("finish1"));
    assert!(pos("finish1") < pos("add_entry"));
}

/// Like `plan_of`, with an NTFS data partition for the slots in `with_data`.
fn plan_with_data(names: &[&str], with_data: &[usize]) -> InstallPlan {
    let mut p = plan_of(names);
    for &i in with_data {
        p.slots[i].data = Some(DataPlan {
            bytes: 7,
            label: if i == with_data[0] { "NOFLASH-DATA".into() } else { format!("NOFLASH-DATA{}", i + 1) },
        });
    }
    p
}

#[test]
fn slot_with_data_partition_creates_it_right_after_the_fat32_one_and_copies_to_both() {
    let log = Log::default();
    let (d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let p = plan_with_data(&["kubuntu", "fedora"], &[0]);
    assert_eq!(p.total_bytes(), 10 + 7 + 10);
    assert_eq!(p.slots[0].total_bytes(), 17);
    let out = run(&d, &i, &b, &p).unwrap();
    assert_eq!(
        log.get(),
        [
            "snapshot",
            "prepare0",
            "prepare_data0",
            "prepare1",
            "extract0@X0:NOFLASH1+D0:NOFLASH-DATA",
            "extract1@X1:NOFLASH2",
            "finish0",
            "finishD0",
            "finish1",
            "add_entry7:NoFlash: kubuntu",
            "add_entry8:NoFlash: fedora",
            "set_boot_next7",
        ]
    );
    assert_eq!(out.slots[0].data_partition.as_ref().unwrap().label, "NOFLASH-DATA");
    assert!(out.slots[1].data_partition.is_none());
}

#[test]
fn data_prepare_failure_rolls_back_the_fat32_partitions_made_so_far() {
    let log = Log::default();
    let (mut d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    d.fail_prepare_data = Some(1);
    assert!(run(&d, &i, &b, &plan_with_data(&["a", "b"], &[0, 1])).is_err());
    assert_eq!(log.get(), ["snapshot", "prepare0", "prepare_data0", "prepare1", "prepare_data1", "remove1", "removeD0", "remove0"]);
}

#[test]
fn extract_failure_removes_data_partitions_before_their_fat32_ones_last_slot_first() {
    let log = Log::default();
    let (d, mut i, b) = (disk(&log), iso_fake(&log), boot(&log));
    i.fail_extract = Some(1);
    assert!(run(&d, &i, &b, &plan_with_data(&["a", "b"], &[0, 1])).is_err());
    let all = log.get();
    let tail: Vec<_> = all.iter().skip_while(|l| !l.starts_with("remove")).cloned().collect();
    assert_eq!(tail, ["removeD1", "remove1", "removeD0", "remove0"]);
}

#[test]
fn cleanup_with_two_partitions_per_slot_goes_nearest_the_system_volume_first() {
    let log = Log::default();
    let (d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let out = run(&d, &i, &b, &plan_with_data(&["ubuntu", "fedora", "mint"], &[0, 2])).unwrap();
    let before = log.get().len();
    let report = remove_installed(&b, &d, &out.slots, ExecutionMode::DryRun);
    assert!(report.error.is_none());
    assert_eq!(report.removed.len(), 3);
    // Slot 2 is lowest on the disk; inside a slot the data partition lies below the FAT32 one.
    assert_eq!(
        log.get()[before..],
        ["remove_entry9", "removeD2", "remove2", "remove_entry8", "remove1", "remove_entry7", "removeD0", "remove0"]
    );
}

#[test]
fn cleanup_stops_when_a_data_partition_cannot_be_removed() {
    let log = Log::default();
    let (mut d, i, b) = (disk(&log), iso_fake(&log), boot(&log));
    let out = run(&d, &i, &b, &plan_with_data(&["ubuntu", "fedora"], &[1])).unwrap();
    d.fail_remove = Some(DATA_BASE + 1);
    let before = log.get().len();
    let report = remove_installed(&b, &d, &out.slots, ExecutionMode::DryRun);
    assert!(report.error.is_some() && report.removed.is_empty());
    // The data partition is the first one on the disk: the FAT32 partition above it stays.
    assert_eq!(log.get()[before..], ["remove_entry8", "removeD1"]);
}
