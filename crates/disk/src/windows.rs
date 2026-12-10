//! Volume and partition operations through the Windows Storage cmdlets.
//!
//! Reading (`system_volume`, `plan`) is safe anywhere. Everything that changes
//! the disk runs only in `ExecutionMode::Real`, only with administrator rights,
//! and must be tested in a virtual machine first.

use std::path::PathBuf;

use noflash_core::disk::{
    DataPlan, DiskManager, InstallPlan, IsoSlot, PartitionStyle, PreparedPartition, VolumeInfo, DATA_LABEL_PREFIX, MAX_SLOTS,
};
use noflash_core::iso::IsoImage;
use noflash_core::progress::{CancelToken, ProgressEvent, ProgressSink, Stage};
use noflash_core::{Error, ExecutionMode, Result};

use crate::ps::{self, Kv};
use crate::sizing::{self, FAT32_MAX_FILE, MIB};

pub const LABEL: &str = "NOFLASH";
/// GPT type "Microsoft basic data".
const BASIC_DATA: &str = "{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}";

#[derive(Debug, Default)]
pub struct WindowsDiskManager;

pub fn is_elevated() -> bool {
    #[cfg(windows)]
    {
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn IsUserAnAdmin() -> i32;
        }
        // SAFETY: no arguments, no side effects.
        unsafe { IsUserAnAdmin() != 0 }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// What `system_volume` learns, including fields core's `VolumeInfo` does not carry.
#[derive(Debug, Clone)]
pub(crate) struct SystemVolume {
    pub info: VolumeInfo,
    pub style: PartitionStyle,
    pub offset_bytes: u64,
    pub sector_size: u32,
}

/// Read-only query. BitLocker state comes from the shell property
/// `System.Volume.BitLockerProtection`, which needs no administrator rights:
/// 1 on, 2 off, 3 encrypting, 4 decrypting, 5 suspended, 6 on and locked, 0/empty none.
const QUERY: &str = r#"
$d = $env:SystemDrive.Substring(0,1)
$p = Get-Partition -DriveLetter $d
$v = Get-Volume -DriveLetter $d
$disk = Get-Disk -Number $p.DiskNumber
$min = try { (Get-PartitionSupportedSize -DriveLetter $d).SizeMin } catch { '' }
$bl = try { (New-Object -ComObject Shell.Application).NameSpace("$($d):").Self.ExtendedProperty('System.Volume.BitLockerProtection') } catch { '' }
"letter=$d"
"disk=$($p.DiskNumber)"
"partition=$($p.PartitionNumber)"
"offset=$($p.Offset)"
"size=$($p.Size)"
"fs=$($v.FileSystem)"
"label=$($v.FileSystemLabel)"
"free=$($v.SizeRemaining)"
"minsize=$min"
"style=$($disk.PartitionStyle)"
"sector=$($disk.LogicalSectorSize)"
"bitlocker=$bl"
"#;

pub(crate) fn parse_system_volume(kv: &Kv) -> Result<SystemVolume> {
    let size: u64 = kv.num("size")?;
    let min: Option<u64> = kv.num("minsize").ok();
    // Shell values: 1 on, 3 encrypting, 5 suspended, 6 on and locked. 2 is off; 8 is
    // "waiting for activation" (Windows device encryption with a clear key and no TPM
    // protector, seen on a fresh Windows 11 in a VM): nothing asks for a recovery key then.
    let bitlocker = matches!(kv.str("bitlocker"), Some("1" | "3" | "5" | "6"));
    let style = match kv.str("style") {
        Some("GPT") => PartitionStyle::Gpt,
        Some("MBR") => PartitionStyle::Mbr,
        other => return Err(Error::Disk(format!("unknown partition style: {other:?}"))),
    };
    Ok(SystemVolume {
        info: VolumeInfo {
            disk_number: kv.num("disk")?,
            partition_number: kv.num("partition")?,
            drive_letter: kv.str("letter").and_then(|s| s.chars().next()),
            label: kv.str("label").map(str::to_owned),
            filesystem: kv.str("fs").map(str::to_owned),
            size_bytes: size,
            free_bytes: kv.num("free")?,
            max_shrink_bytes: min.map(|m| size.saturating_sub(m)),
            bitlocker_on: bitlocker,
            is_system: true,
        },
        style,
        offset_bytes: kv.num("offset")?,
        sector_size: kv.num("sector").unwrap_or(512),
    })
}

impl WindowsDiskManager {
    pub(crate) fn query(&self) -> Result<SystemVolume> {
        parse_system_volume(&Kv(ps::parse_kv(&ps::run(QUERY)?)))
    }

    /// Creates the FAT32 or the NTFS partition of `plan.slots[slot]`.
    fn prepare_part(
        &self,
        plan: &InstallPlan,
        slot: usize,
        part: Part,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        let sys = self.query()?;
        let this = plan.slots.get(slot).ok_or_else(|| Error::Disk("no such image slot".into()))?;
        if sys.style != PartitionStyle::Gpt {
            return Err(Error::Unsupported("only GPT disks are supported".into()));
        }
        let (size, label) = part.of(this)?;
        // Re-check against the current state: free space may have changed since the plan.
        // In a real run the earlier partitions are already taken from the volume, so only this
        // one is checked; a dry run has shrunk nothing and checks this and all later ones together.
        let (fat, data) = still_needed(plan, slot, part);
        sizing::check_room_split(&sys.info, &fat, &data)?;
        let letter = sys.info.drive_letter.unwrap_or('C');
        let fs = part.file_system();

        if plan.mode == ExecutionMode::DryRun {
            step(progress, Stage::ShrinkingVolume, format!("Dry run: would shrink {letter}: by {} MiB", size / MIB));
            cancel.check()?;
            step(progress, Stage::CreatingPartition, format!("Dry run: would create a {} MiB partition", size / MIB));
            cancel.check()?;
            step(progress, Stage::Formatting, format!("Dry run: would format it as {fs} \"{label}\""));
            return Ok(dry_run_part(&sys, plan, slot, part));
        }

        if !is_elevated() {
            return Err(Error::NotElevated);
        }
        real::prepare(&sys, size, label, part, progress, cancel)
    }
}

/// FAT32 and NTFS sizes that must still fit on the system volume when `part` of `slot` is
/// about to be created (see `prepare_part`).
pub(crate) fn still_needed(plan: &InstallPlan, slot: usize, part: Part) -> (Vec<u64>, Vec<u64>) {
    let this = &plan.slots[slot];
    let data_of = |s: &IsoSlot| s.data.as_ref().map(|d| d.bytes);
    match (plan.mode, part) {
        (ExecutionMode::Real, Part::Fat32) => (vec![this.partition_bytes], vec![]),
        (ExecutionMode::Real, Part::Data) => (vec![], data_of(this).into_iter().collect()),
        (ExecutionMode::DryRun, _) => {
            let later = &plan.slots[slot + 1..];
            let mut fat: Vec<u64> = later.iter().map(|s| s.partition_bytes).collect();
            let mut data: Vec<u64> = later.iter().filter_map(data_of).collect();
            if part == Part::Fat32 {
                fat.push(this.partition_bytes);
            }
            data.extend(data_of(this));
            (fat, data)
        }
    }
}

/// Checks that need no disk access. Shared by `plan` and the tests.
pub(crate) fn build_plan(sys: &SystemVolume, isos: &[IsoImage], mode: ExecutionMode) -> Result<InstallPlan> {
    if sys.style != PartitionStyle::Gpt {
        return Err(Error::Unsupported("only GPT disks are supported".into()));
    }
    if isos.is_empty() || isos.len() > MAX_SLOTS {
        return Err(Error::Unsupported(format!("an install takes 1 to {MAX_SLOTS} images")));
    }
    for iso in isos {
        if !iso.uefi_bootable {
            return Err(Error::InvalidIso("the image cannot boot in UEFI mode".into()));
        }
        if iso.largest_file_bytes > FAT32_MAX_FILE {
            return Err(Error::Unsupported(sizing::too_big_for_fat32(iso.largest_file_bytes)));
        }
    }
    let sizes: Vec<u64> = isos.iter().map(|i| sizing::partition_size(i.payload_bytes())).collect();
    let data = assign_data_plans(isos);
    let data_sizes: Vec<u64> = data.iter().flatten().map(|d| d.bytes).collect();
    sizing::check_room_split(&sys.info, &sizes, &data_sizes)?;
    let labels = assign_labels(isos);
    let slots = isos
        .iter()
        .zip(sizes)
        .zip(labels)
        .zip(data)
        .map(|(((iso, partition_bytes), label), data)| IsoSlot {
            name: slot_name(iso),
            iso: iso.clone(),
            partition_bytes,
            label,
            data,
        })
        .collect();
    Ok(InstallPlan {
        slots,
        boot_first: 0,
        source_volume: sys.info.clone(),
        partition_style: sys.style.clone(),
        // Resizing works with protection on; only the boot change needs it suspended.
        suspend_bitlocker: sys.info.bitlocker_on,
        mode,
    })
}

/// The ISO's own label when it is a valid FAT label: at most 11 characters,
/// upper-case letters, digits, `_` or `-`. Linux live images find their files by
/// volume label (for example Arch uses `archisolabel=ARCH_202612`).
fn valid_iso_label(iso: &IsoImage) -> Option<&str> {
    iso.volume_label.as_deref().filter(|l| fits_fat_label(l))
}

/// Whether a volume label can be used as is for a NoFlash partition.
pub fn fits_fat_label(l: &str) -> bool {
    !l.is_empty() && l.len() <= 11 && l.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Label for a single image: its own when valid, otherwise "NOFLASH".
pub(crate) fn partition_label(iso: &IsoImage) -> String {
    valid_iso_label(iso).map_or_else(|| LABEL.to_owned(), str::to_owned)
}

/// One label per image, unique within the install. An image keeps its own label when
/// it is valid and not taken by an earlier image; otherwise it gets "NOFLASH" (alone)
/// or "NOFLASH1", "NOFLASH2"... (the first free number from its position on).
/// Two images with the same label therefore get distinct labels, and the config
/// files of the second are retargeted to its new label.
pub(crate) fn assign_labels(isos: &[IsoImage]) -> Vec<String> {
    if let [one] = isos {
        return vec![partition_label(one)];
    }
    let own: Vec<Option<&str>> = isos.iter().map(valid_iso_label).collect();
    let mut labels: Vec<String> = Vec::with_capacity(isos.len());
    let taken = |labels: &[String], cand: &str| labels.iter().any(|l| l.eq_ignore_ascii_case(cand));
    for (i, own_label) in own.iter().enumerate() {
        let keep = own_label.filter(|l| !taken(&labels, l));
        let label = keep.map(str::to_owned).unwrap_or_else(|| {
            // A generated name must not steal the own label of a later image.
            (i + 1..)
                .map(|n| format!("{LABEL}{n}"))
                .find(|c| !taken(&labels, c) && !own[i + 1..].iter().flatten().any(|o| o.eq_ignore_ascii_case(c)))
                .expect("endless range")
        });
        labels.push(label);
    }
    labels
}

/// The NTFS data partition of every image that needs one (files of 4 GiB or more): labelled
/// "NOFLASH-DATA", "NOFLASH-DATA2"... in order, so labels are unique within the install.
pub(crate) fn assign_data_plans(isos: &[IsoImage]) -> Vec<Option<DataPlan>> {
    let mut n = 0;
    isos.iter()
        .map(|iso| {
            let bytes = sizing::data_partition_size(iso.data_bytes()?);
            n += 1;
            let label = if n == 1 { DATA_LABEL_PREFIX.to_owned() } else { format!("{DATA_LABEL_PREFIX}{n}") };
            Some(DataPlan { bytes, label })
        })
        .collect()
}

/// A short name for the boot menu: the file name without ".iso", else the label.
pub(crate) fn slot_name(iso: &IsoImage) -> String {
    let stem = iso.path.file_stem().map(|s| s.to_string_lossy().trim().to_owned()).filter(|s| !s.is_empty());
    let name = stem.or_else(|| iso.volume_label.clone()).unwrap_or_else(|| "installer".to_owned());
    name.chars().take(48).collect()
}

/// The partition a dry run pretends to create for `slot`: after the shrunk volume,
/// below the partitions of the slots before it (as the real run creates them).
#[cfg(test)]
pub(crate) fn dry_run_partition(sys: &SystemVolume, plan: &InstallPlan, slot: usize) -> PreparedPartition {
    dry_run_part(sys, plan, slot, Part::Fat32)
}

/// The data partition a dry run pretends to create for `slot`: right below its FAT32 partition.
#[cfg(test)]
pub(crate) fn dry_run_data_partition(sys: &SystemVolume, plan: &InstallPlan, slot: usize) -> PreparedPartition {
    dry_run_part(sys, plan, slot, Part::Data)
}

fn dry_run_part(sys: &SystemVolume, plan: &InstallPlan, slot: usize, part: Part) -> PreparedPartition {
    let this = &plan.slots[slot];
    let before: u64 = plan.slots[..slot].iter().map(IsoSlot::total_bytes).sum();
    let numbers_before: u32 = plan.slots[..slot].iter().map(|s| 1 + u32::from(s.data.is_some())).sum();
    let (size, label, used, number) = match part {
        Part::Fat32 => (this.partition_bytes, this.label.clone(), before + this.partition_bytes, numbers_before),
        Part::Data => {
            let d = this.data.as_ref().expect("a slot with a data partition");
            (d.bytes, d.label.clone(), before + this.total_bytes(), numbers_before + 1)
        }
    };
    PreparedPartition {
        disk_number: sys.info.disk_number,
        partition_number: sys.info.partition_number + 1 + number,
        mount_path: PathBuf::from(r"\\?\NoFlash-dry-run\"),
        partition_guid: Some("{00000000-0000-0000-0000-000000000000}".into()),
        label,
        offset_bytes: (sys.offset_bytes + sys.info.size_bytes - used) / MIB * MIB,
        size_bytes: size,
        sector_size: sys.sector_size,
        mode: ExecutionMode::DryRun,
    }
}

/// Which of the two partitions of a slot is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// The FAT32 partition the firmware boots from.
    Fat32,
    /// The NTFS partition for files of 4 GiB or more.
    Data,
}

impl Part {
    fn file_system(self) -> &'static str {
        match self {
            Part::Fat32 => "FAT32",
            Part::Data => "NTFS",
        }
    }

    /// Size and label of this partition of `slot`.
    fn of(self, slot: &IsoSlot) -> Result<(u64, &str)> {
        match self {
            Part::Fat32 => Ok((slot.partition_bytes, slot.label.as_str())),
            Part::Data => slot
                .data
                .as_ref()
                .map(|d| (d.bytes, d.label.as_str()))
                .ok_or_else(|| Error::Disk("this image has no data partition".into())),
        }
    }
}

fn step(progress: &dyn ProgressSink, stage: Stage, msg: String) {
    progress.report(ProgressEvent::new(stage).with_message(msg));
}

impl DiskManager for WindowsDiskManager {
    fn system_volume(&self) -> Result<VolumeInfo> {
        Ok(self.query()?.info)
    }

    fn plan(&self, isos: &[IsoImage], mode: ExecutionMode) -> Result<InstallPlan> {
        build_plan(&self.query()?, isos, mode)
    }

    fn prepare(
        &self,
        plan: &InstallPlan,
        slot: usize,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        self.prepare_part(plan, slot, Part::Fat32, progress, cancel)
    }

    fn prepare_data(
        &self,
        plan: &InstallPlan,
        slot: usize,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        self.prepare_part(plan, slot, Part::Data, progress, cancel)
    }

    /// Flushes and dismounts the copied volume and takes its drive letter away, so the file
    /// system is clean on disk before the restart. Without this a hard reset can leave NTFS
    /// "unsafe" and casper's ntfs-3g then fails to loop-mount the squashfs (seen in a VM).
    fn finish_partition(&self, partition: &PreparedPartition, mode: ExecutionMode) -> Result<()> {
        if mode == ExecutionMode::DryRun || partition.mode == ExecutionMode::DryRun {
            return Ok(());
        }
        if !is_elevated() {
            return Err(Error::NotElevated);
        }
        real::release(partition);
        Ok(())
    }

    fn suspend_bitlocker_once(&self, mode: ExecutionMode) -> Result<()> {
        if mode == ExecutionMode::DryRun {
            return Ok(());
        }
        if !is_elevated() {
            return Err(Error::NotElevated);
        }
        real::suspend_bitlocker_once()
    }

    fn remove(&self, partition: &PreparedPartition, mode: ExecutionMode) -> Result<()> {
        if mode == ExecutionMode::DryRun || partition.mode == ExecutionMode::DryRun {
            return Ok(());
        }
        if !is_elevated() {
            return Err(Error::NotElevated);
        }
        real::remove(partition)
    }

    fn find_partition(&self, guid: &str) -> Result<Option<PreparedPartition>> {
        let braced = format!("{{{}}}", guid.trim().trim_start_matches('{').trim_end_matches('}'));
        let out = ps::run(&format!(
            "$g = {}\n\
             $p = Get-Partition | Where-Object {{ $_.Guid -eq $g }} | Select-Object -First 1\n\
             if ($p) {{\n\
               $d = Get-Disk -Number $p.DiskNumber\n\
               $v = try {{ $p | Get-Volume }} catch {{ $null }}\n\
               \"type=$($p.GptType)\"\n\"fs=$($v.FileSystem)\"\n\"found=1\"\n\"disk=$($p.DiskNumber)\"\n\"partition=$($p.PartitionNumber)\"\n\"offset=$($p.Offset)\"\n\"size=$($p.Size)\"\n\
               \"guid=$($p.Guid)\"\n\"letter=$($p.DriveLetter)\"\n\"label=$($v.FileSystemLabel)\"\n\"sector=$($d.LogicalSectorSize)\"\n\
             }}",
            ps::quote(&braced)
        ))?;
        Ok(parse_found_partition(&Kv(ps::parse_kv(&out))))
    }

    /// The NTFS data partition of a slot lies right below its FAT32 partition: it ends where
    /// `fat` begins (a gap under 16 MiB is tolerated) and carries a "NOFLASH-DATA" label.
    fn find_data_partition(&self, fat: &PreparedPartition) -> Result<Option<PreparedPartition>> {
        let (disk, start) = (fat.disk_number, fat.offset_bytes);
        let out = ps::run(&format!(
            "$p = Get-Partition -DiskNumber {disk} | Where-Object {{ $_.Offset -lt {start} -and ({start} - ($_.Offset + $_.Size)) -ge 0 -and ({start} - ($_.Offset + $_.Size)) -lt {GAP_TOLERANCE} }} | Select-Object -First 1\n\
             if ($p) {{\n\
               $d = Get-Disk -Number $p.DiskNumber\n\
               $v = try {{ $p | Get-Volume }} catch {{ $null }}\n\
               \"type=$($p.GptType)\"\n\"fs=$($v.FileSystem)\"\n\"found=1\"\n\"disk=$($p.DiskNumber)\"\n\"partition=$($p.PartitionNumber)\"\n\"offset=$($p.Offset)\"\n\"size=$($p.Size)\"\n\
               \"guid=$($p.Guid)\"\n\"letter=$($p.DriveLetter)\"\n\"label=$($v.FileSystemLabel)\"\n\"sector=$($d.LogicalSectorSize)\"\n\
             }}"
        ))?;
        Ok(parse_found_data_partition(&Kv(ps::parse_kv(&out))))
    }
}

/// Gap allowed between the end of a data partition and the start of its FAT32 partition.
const GAP_TOLERANCE: u64 = 16 * MIB;

/// Reads the output of the lookup script. `None` when the partition was not found.
pub(crate) fn parse_found_partition(kv: &Kv) -> Option<PreparedPartition> {
    parse_found_with(kv, "FAT32")
}

/// Like [`parse_found_partition`] for the NTFS data partition: its label must be NoFlash's.
pub(crate) fn parse_found_data_partition(kv: &Kv) -> Option<PreparedPartition> {
    parse_found_with(kv, "NTFS").filter(|p| p.label.starts_with(DATA_LABEL_PREFIX))
}

fn parse_found_with(kv: &Kv, filesystem: &str) -> Option<PreparedPartition> {
    kv.str("found")?;
    // Only a basic data partition with the right file system looks like NoFlash's (not the ESP, recovery or system).
    let basic = kv.str("type").is_some_and(|t| t.trim_matches(['{', '}']).eq_ignore_ascii_case(BASIC_DATA.trim_matches(['{', '}'])));
    if !basic || !kv.str("fs").is_some_and(|f| f.eq_ignore_ascii_case(filesystem)) {
        return None;
    }
    Some(PreparedPartition {
        disk_number: kv.num("disk").ok()?,
        partition_number: kv.num("partition").ok()?,
        mount_path: kv.str("letter").map(|l| PathBuf::from(format!("{l}:\\"))).unwrap_or_default(),
        partition_guid: kv.str("guid").map(str::to_owned),
        label: kv.str("label").unwrap_or("").to_owned(),
        offset_bytes: kv.num("offset").ok()?,
        size_bytes: kv.num("size").ok()?,
        sector_size: kv.num("sector").unwrap_or(512),
        mode: ExecutionMode::Real,
    })
}

/// The only code in this crate that changes disks. Never run it outside a VM until reviewed.
mod real {
    use super::*;

    pub fn prepare(
        sys: &SystemVolume,
        size: u64,
        label: &str,
        part_kind: Part,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        // `sys` was queried just now, so after an earlier partition the volume already ends
        // where that partition begins, and this one goes right below it.
        let fs = part_kind.file_system();
        let disk = sys.info.disk_number;
        let part = sys.info.partition_number;
        let new_size = sys.info.size_bytes - size;
        let offset = sys.offset_bytes + new_size;
        if offset % MIB != 0 {
            return Err(Error::Disk("the system partition is not 1 MiB aligned".into()));
        }

        step(progress, Stage::ShrinkingVolume, format!("Shrinking the system volume by {} MiB", size / MIB));
        ps::run(&format!("Resize-Partition -DiskNumber {disk} -PartitionNumber {part} -Size {new_size}"))?;

        let created = (|| -> Result<PreparedPartition> {
            cancel.check()?;
            step(progress, Stage::CreatingPartition, "Creating the NoFlash partition".into());
            let quoted = ps::quote(label);
            let out = ps::run(&format!(
                "$p = New-Partition -DiskNumber {disk} -Offset {offset} -Size {size} -GptType '{BASIC_DATA}' -AssignDriveLetter\n\
                 \"partition=$($p.PartitionNumber)\"\n\
                 Format-Volume -Partition $p -FileSystem {fs} -NewFileSystemLabel {quoted} -Confirm:$false | Out-Null\n\
                 $p = Get-Partition -DiskNumber {disk} -PartitionNumber $p.PartitionNumber\n\
                 \"offset=$($p.Offset)\"\n\"size=$($p.Size)\"\n\"guid=$($p.Guid)\"\n\"letter=$($p.DriveLetter)\""
            ));
            step(progress, Stage::Formatting, format!("Formatted as {fs}"));
            let kv = Kv(ps::parse_kv(&out.map_err(|e| {
                // The partition may exist without a file system; remove it by offset.
                let _ = ps::run(&format!(
                    "Get-Partition -DiskNumber {disk} | Where-Object Offset -eq {offset} | Remove-Partition -Confirm:$false"
                ));
                e
            })?));
            let letter = kv.str("letter").ok_or_else(|| Error::Disk("no drive letter was assigned".into()))?;
            Ok(PreparedPartition {
                disk_number: disk,
                partition_number: kv.num("partition")?,
                mount_path: PathBuf::from(format!("{letter}:\\")),
                partition_guid: kv.str("guid").map(str::to_owned),
                label: label.to_owned(),
                offset_bytes: kv.num("offset")?,
                size_bytes: kv.num("size")?,
                sector_size: sys.sector_size,
                mode: ExecutionMode::Real,
            })
        })();

        if created.is_err() {
            let _ = grow_back(disk, part);
        }
        created
    }

    /// Best effort: a failure here only means the volume stays mounted until the restart.
    pub fn release(p: &PreparedPartition) {
        let (disk, num) = (p.disk_number, p.partition_number);
        let _ = ps::run(&format!(
            "$p = Get-Partition -DiskNumber {disk} -PartitionNumber {num}\n\
             $v = $p | Get-Volume\n\
             if ($v.DriveLetter) {{ Write-VolumeCache -DriveLetter $v.DriveLetter -ErrorAction SilentlyContinue }}\n\
             $path = $v.Path\n\
             foreach ($a in @($p.AccessPaths)) {{ if ($a -match '^[A-Z]:\\\\$') {{ Remove-PartitionAccessPath -DiskNumber {disk} -PartitionNumber {num} -AccessPath $a -ErrorAction SilentlyContinue }} }}\n\
             if ($path) {{ fsutil volume dismount $path.TrimEnd('\\') | Out-Null }}"
        ));
    }

    /// Suspends protection on the system drive for one restart and checks that it is off.
    pub fn suspend_bitlocker_once() -> Result<()> {
        let out = ps::run(
            "$d = $env:SystemDrive\n\
             Suspend-BitLocker -MountPoint $d -RebootCount 1 | Out-Null\n\
             \"status=$((Get-BitLockerVolume -MountPoint $d).ProtectionStatus)\"",
        )?;
        match Kv(ps::parse_kv(&out)).str("status") {
            Some("Off") | Some("0") => Ok(()),
            other => Err(Error::Disk(format!("BitLocker is still on after suspending it (status: {other:?})"))),
        }
    }

    fn grow_back(disk: u32, part: u32) -> Result<()> {
        ps::run(&format!(
            "$max = (Get-PartitionSupportedSize -DiskNumber {disk} -PartitionNumber {part}).SizeMax\n\
             $cur = (Get-Partition -DiskNumber {disk} -PartitionNumber {part}).Size\n\
             if ($max -gt $cur) {{ Resize-Partition -DiskNumber {disk} -PartitionNumber {part} -Size $max }}"
        ))
        .map(|_| ())
    }

    pub fn remove(p: &PreparedPartition) -> Result<()> {
        let guid = p.partition_guid.as_deref().ok_or_else(|| Error::Disk("partition GUID unknown".into()))?;
        let (disk, num) = (p.disk_number, p.partition_number);
        // Only delete a partition whose GUID, size and label all match ours.
        let out = ps::run(&format!(
            "$p = Get-Partition -DiskNumber {disk} -PartitionNumber {num}\n\
             $v = $p | Get-Volume\n\
             \"guid=$($p.Guid)\"\n\"size=$($p.Size)\"\n\"label=$($v.FileSystemLabel)\""
        ))?;
        let kv = Kv(ps::parse_kv(&out));
        let same = kv.str("guid").is_some_and(|g| g.eq_ignore_ascii_case(guid))
            && kv.num::<u64>("size").ok() == Some(p.size_bytes)
            && kv.str("label").unwrap_or("") == p.label;
        if !same {
            return Err(Error::Disk("the partition does not match the NoFlash partition; not touching it".into()));
        }
        ps::run(&format!("Remove-Partition -DiskNumber {disk} -PartitionNumber {num} -Confirm:$false"))?;
        // Give the space back to the partition right before it (the system volume).
        let sys = ps::run("\"partition=$((Get-Partition -DriveLetter $env:SystemDrive.Substring(0,1)).PartitionNumber)\"")?;
        let sys_part: u32 = Kv(ps::parse_kv(&sys)).num("partition")?;
        grow_back(disk, sys_part)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sizing::GIB;
    use noflash_core::iso::IsoKind;

    fn kv(style: &str, bitlocker: &str) -> Kv {
        Kv(ps::parse_kv(&format!(
            "letter=C\ndisk=0\npartition=3\noffset=290455552\nsize={}\nfs=NTFS\nlabel=\nfree={}\nminsize={}\nstyle={style}\nsector=512\nbitlocker={bitlocker}\n",
            400 * GIB,
            150 * GIB,
            200 * GIB
        )))
    }

    fn iso() -> IsoImage {
        IsoImage {
            path: "arch.iso".into(),
            size_bytes: GIB + 300 * MIB,
            volume_label: Some("ARCH".into()),
            kind: IsoKind::Linux,
            uefi_bootable: true,
            largest_file_bytes: 900 * MIB,
            boot_method: Default::default(),
            casper: false,
        }
    }

    #[test]
    fn parses_found_partition() {
        let kv = Kv(ps::parse_kv("found=1\ntype={EBD0A0A2-B9E5-4433-87C0-68B6B72699C7}\nfs=FAT32\ndisk=0\npartition=5\noffset=1048576\nsize=2097152\nguid={AAAA}\nletter=E\nlabel=ARCH\nsector=512\n"));
        let p = parse_found_partition(&kv).unwrap();
        assert_eq!((p.partition_number, p.offset_bytes, p.size_bytes), (5, 1_048_576, 2_097_152));
        assert_eq!(p.mount_path, PathBuf::from("E:\\"));
        assert_eq!(p.label, "ARCH");
        assert_eq!(p.mode, ExecutionMode::Real);
        // No letter, no volume: still found, with empty label and path.
        let kv = Kv(ps::parse_kv("found=1\ntype={EBD0A0A2-B9E5-4433-87C0-68B6B72699C7}\nfs=FAT32\ndisk=0\npartition=5\noffset=1\nsize=2\nguid={A}\nletter=\nlabel=\nsector=4096\n"));
        let p = parse_found_partition(&kv).unwrap();
        assert_eq!((p.label.as_str(), p.sector_size), ("", 4096));
        assert!(p.mount_path.as_os_str().is_empty());
        assert!(parse_found_partition(&Kv(ps::parse_kv("noise\n"))).is_none());
        // The EFI system partition (FAT32, but another type) and NTFS data are not ours.
        let esp = "found=1\ntype={c12a7328-f81f-11d2-ba4b-00a0c93ec93b}\nfs=FAT32\ndisk=0\npartition=1\noffset=1\nsize=2\nguid={A}\n";
        assert!(parse_found_partition(&Kv(ps::parse_kv(esp))).is_none());
        let ntfs = "found=1\ntype={ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}\nfs=NTFS\ndisk=0\npartition=1\noffset=1\nsize=2\nguid={A}\n";
        assert!(parse_found_partition(&Kv(ps::parse_kv(ntfs))).is_none());
    }

    #[test]
    fn parses_volume() {
        let s = parse_system_volume(&kv("GPT", "2")).unwrap();
        assert_eq!(s.info.drive_letter, Some('C'));
        assert_eq!(s.info.max_shrink_bytes, Some(200 * GIB));
        assert!(!s.info.bitlocker_on);
        assert_eq!(s.style, PartitionStyle::Gpt);
        assert!(parse_system_volume(&kv("GPT", "1")).unwrap().info.bitlocker_on);
        assert!(!parse_system_volume(&kv("GPT", "")).unwrap().info.bitlocker_on);
        assert!(!parse_system_volume(&kv("GPT", "8")).unwrap().info.bitlocker_on);
        assert!(parse_system_volume(&kv("GPT", "5")).unwrap().info.bitlocker_on);
    }

    fn labelled(path: &str, label: Option<&str>) -> IsoImage {
        IsoImage { path: path.into(), volume_label: label.map(str::to_owned), ..iso() }
    }

    #[test]
    fn plan_rules() {
        let gpt = parse_system_volume(&kv("GPT", "2")).unwrap();
        let p = build_plan(&gpt, &[iso()], ExecutionMode::DryRun).unwrap();
        assert_eq!(p.slots.len(), 1);
        assert_eq!(p.boot_first, 0);
        assert_eq!(p.slots[0].label, "ARCH");
        assert_eq!(p.slots[0].name, "arch");
        let mut long = iso();
        long.volume_label = Some("Fedora-WS-Live-45".into());
        assert_eq!(partition_label(&long), LABEL);
        long.volume_label = Some("ARCH_202612".into());
        assert_eq!(partition_label(&long), "ARCH_202612");
        assert_eq!(p.slots[0].partition_bytes % MIB, 0);

        let mbr = parse_system_volume(&kv("MBR", "2")).unwrap();
        assert!(matches!(build_plan(&mbr, &[iso()], ExecutionMode::DryRun), Err(Error::Unsupported(_))));
        let bl = parse_system_volume(&kv("GPT", "1")).unwrap();
        assert!(build_plan(&bl, &[iso()], ExecutionMode::DryRun).unwrap().suspend_bitlocker);
        assert!(!p.suspend_bitlocker);
        let mut big = iso();
        big.largest_file_bytes = 5 * GIB;
        assert!(build_plan(&gpt, &[big], ExecutionMode::DryRun).is_err());
        let mut nouefi = iso();
        nouefi.uefi_bootable = false;
        assert!(matches!(build_plan(&gpt, &[nouefi], ExecutionMode::DryRun), Err(Error::InvalidIso(_))));
        assert!(matches!(build_plan(&gpt, &[], ExecutionMode::DryRun), Err(Error::Unsupported(_))));
        let five = vec![iso(); MAX_SLOTS + 1];
        assert!(matches!(build_plan(&gpt, &five, ExecutionMode::DryRun), Err(Error::Unsupported(_))));
    }

    #[test]
    fn nixos_partition_holds_the_image_file_and_the_unpacked_rest() {
        let gpt = parse_system_volume(&kv("GPT", "2")).unwrap();
        let mut nixos = iso();
        nixos.size_bytes = 3 * GIB;
        nixos.largest_file_bytes = 3 * GIB;
        nixos.boot_method = noflash_core::iso::BootMethod::NixosIsoFile { unpacked_bytes: 100 * MIB };
        let p = build_plan(&gpt, &[nixos.clone()], ExecutionMode::DryRun).unwrap();
        assert_eq!(p.slots[0].partition_bytes, sizing::partition_size(3 * GIB + 100 * MIB));
        // The image file itself must stay under the FAT32 file limit.
        nixos.size_bytes = 5 * GIB;
        nixos.largest_file_bytes = 5 * GIB;
        assert!(build_plan(&gpt, &[nixos], ExecutionMode::DryRun).is_err());
    }

    #[test]
    fn multi_plan_totals_and_labels() {
        let gpt = parse_system_volume(&kv("GPT", "2")).unwrap();
        let isos = [labelled("a.iso", Some("ARCH")), labelled("b.iso", Some("ARCH")), labelled("c.iso", Some("Too Long Label 1"))];
        let p = build_plan(&gpt, &isos, ExecutionMode::DryRun).unwrap();
        assert_eq!(p.slots.len(), 3);
        assert_eq!(p.total_bytes(), p.slots.iter().map(|s| s.partition_bytes).sum::<u64>());
        assert_eq!(p.total_bytes(), 3 * sizing::partition_size(iso().size_bytes));
        let labels: Vec<_> = p.slots.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, ["ARCH", "NOFLASH2", "NOFLASH3"]);

        // Too much in total although each fits: the total is checked against C:.
        let mut huge = iso();
        huge.size_bytes = 30 * GIB;
        let four = vec![huge; 4];
        let mut tight = gpt;
        tight.info.free_bytes = 100 * GIB;
        assert!(matches!(build_plan(&tight, &four, ExecutionMode::DryRun), Err(Error::InsufficientSpace { .. })));
    }

    #[test]
    fn labels_are_unique_and_valid() {
        let l = |isos: &[IsoImage]| assign_labels(isos);
        // One image: unchanged behaviour.
        assert_eq!(l(&[labelled("a.iso", None)]), ["NOFLASH"]);
        assert_eq!(l(&[labelled("a.iso", Some("UBUNTU_26"))]), ["UBUNTU_26"]);
        // Same label twice (two Ubuntu versions): distinct.
        assert_eq!(l(&[labelled("a.iso", Some("UBUNTU")), labelled("b.iso", Some("UBUNTU"))]), ["UBUNTU", "NOFLASH2"]);
        // Invalid labels get numbered by position.
        assert_eq!(l(&[labelled("a.iso", None), labelled("b.iso", Some("lower"))]), ["NOFLASH1", "NOFLASH2"]);
        // A generated name never takes a later image's own valid label.
        assert_eq!(
            l(&[labelled("a.iso", None), labelled("b.iso", Some("NOFLASH1"))]),
            ["NOFLASH2", "NOFLASH1"]
        );
        // Case-insensitive uniqueness, always valid FAT labels.
        for set in [
            vec![labelled("a", Some("X")), labelled("b", Some("X")), labelled("c", Some("X")), labelled("d", Some("X"))],
            vec![labelled("a", None), labelled("b", None), labelled("c", None), labelled("d", None)],
        ] {
            let got = l(&set);
            let mut seen: Vec<String> = got.iter().map(|s| s.to_ascii_uppercase()).collect();
            seen.sort();
            seen.dedup();
            assert_eq!(seen.len(), got.len());
            assert!(got.iter().all(|s| s.len() <= 11));
        }
    }

    fn split(label: &str, size: u64, data: u64) -> IsoImage {
        use noflash_core::iso::{BootMethod, LiveFlavor};
        IsoImage {
            size_bytes: size,
            largest_file_bytes: 900 * MIB,
            boot_method: BootMethod::SplitLive { flavor: LiveFlavor::Dracut, data_bytes: data },
            casper: false,
            ..labelled(&format!("{label}.iso"), Some(label))
        }
    }

    #[test]
    fn split_image_gets_an_ntfs_data_partition_sized_to_its_big_files() {
        let gpt = parse_system_volume(&kv("GPT", "2")).unwrap();
        let nobara = split("Nobara-44", 8 * GIB + 300 * MIB, 7 * GIB + 600 * MIB);
        let p = build_plan(&gpt, &[nobara.clone()], ExecutionMode::DryRun).unwrap();
        let slot = &p.slots[0];
        // FAT32 holds what stays (image minus the big file); NTFS holds the big file plus 64 MiB and 1%.
        assert_eq!(slot.partition_bytes, sizing::partition_size(GIB - 300 * MIB));
        let data = slot.data.as_ref().unwrap();
        assert_eq!(data.label, "NOFLASH-DATA");
        assert_eq!(data.bytes, sizing::data_partition_size(7 * GIB + 600 * MIB));
        assert!(data.bytes > 7 * GIB + 600 * MIB + 64 * MIB && data.bytes % MIB == 0);
        assert_eq!(slot.total_bytes(), slot.partition_bytes + data.bytes);
        assert_eq!(p.total_bytes(), slot.total_bytes());
        // The FAT32 label rules are unchanged.
        assert_eq!(slot.label, "NOFLASH");
        // An ordinary image has none.
        assert!(build_plan(&gpt, &[iso()], ExecutionMode::DryRun).unwrap().slots[0].data.is_none());
    }

    #[test]
    fn data_labels_are_unique_and_only_split_images_count() {
        let gpt = parse_system_volume(&kv("GPT", "2")).unwrap();
        let isos = [split("A", 5 * GIB, 4 * GIB), iso(), split("B", 6 * GIB, 5 * GIB)];
        let p = build_plan(&gpt, &isos, ExecutionMode::DryRun).unwrap();
        let labels: Vec<_> = p.slots.iter().map(|s| s.data.as_ref().map(|d| d.label.as_str())).collect();
        assert_eq!(labels, [Some("NOFLASH-DATA"), None, Some("NOFLASH-DATA2")]);
        assert!(labels.iter().flatten().all(|l| l.len() <= 32 && l.starts_with(DATA_LABEL_PREFIX)));
    }

    #[test]
    fn room_check_counts_the_data_partition() {
        let mut tight = parse_system_volume(&kv("GPT", "2")).unwrap();
        let img = split("Nobara-44", 8 * GIB, 7 * GIB);
        let fat = sizing::partition_size(GIB);
        let total = fat + sizing::data_partition_size(7 * GIB);
        // Room for the FAT32 partition and the reserve, but not for both partitions.
        tight.info.free_bytes = fat + sizing::KEEP_FREE + GIB;
        assert!(matches!(build_plan(&tight, &[img.clone()], ExecutionMode::DryRun), Err(Error::InsufficientSpace { .. })));
        tight.info.free_bytes = total + sizing::KEEP_FREE;
        assert!(build_plan(&tight, &[img.clone()], ExecutionMode::DryRun).is_ok());
        // The NTFS partition is not held to the 32 GiB limit of FAT32.
        let huge = split("Big", 50 * GIB, 45 * GIB);
        tight.info.free_bytes = 500 * GIB;
        assert!(build_plan(&tight, &[huge], ExecutionMode::DryRun).is_ok());
    }

    #[test]
    fn split_slots_stack_data_below_fat32_and_each_slot_below_the_one_before() {
        let sys = parse_system_volume(&kv("GPT", "2")).unwrap();
        let plan = build_plan(&sys, &[split("Nobara-44", 8 * GIB, 7 * GIB), iso(), split("K", 6 * GIB, 5 * GIB)], ExecutionMode::DryRun).unwrap();
        let (f0, d0) = (dry_run_partition(&sys, &plan, 0), dry_run_data_partition(&sys, &plan, 0));
        let f1 = dry_run_partition(&sys, &plan, 1);
        let (f2, d2) = (dry_run_partition(&sys, &plan, 2), dry_run_data_partition(&sys, &plan, 2));
        assert_eq!(d0.label, "NOFLASH-DATA");
        assert_eq!(d2.label, "NOFLASH-DATA2");
        assert_eq!(d0.offset_bytes + d0.size_bytes, f0.offset_bytes);
        assert_eq!(f1.offset_bytes + f1.size_bytes, d0.offset_bytes);
        assert_eq!(f2.offset_bytes + f2.size_bytes, f1.offset_bytes);
        assert_eq!(d2.offset_bytes + d2.size_bytes, f2.offset_bytes);
        let mut numbers = [f0.partition_number, d0.partition_number, f1.partition_number, f2.partition_number, d2.partition_number];
        numbers.sort_unstable();
        assert!(numbers.windows(2).all(|w| w[0] < w[1]));
        assert!([&f0, &d0, &f1, &f2, &d2].iter().all(|p| p.mode == ExecutionMode::DryRun && p.offset_bytes % MIB == 0));
        // Everything together is what C: gives up.
        assert_eq!(d2.offset_bytes, (sys.offset_bytes + sys.info.size_bytes - plan.total_bytes()) / MIB * MIB);
    }

    #[test]
    fn still_needed_lists_what_is_left_to_create() {
        let sys = parse_system_volume(&kv("GPT", "2")).unwrap();
        let mut plan = build_plan(&sys, &[split("A", 8 * GIB, 7 * GIB), iso()], ExecutionMode::DryRun).unwrap();
        let (fat0, data0, fat1) = (plan.slots[0].partition_bytes, plan.slots[0].data.as_ref().unwrap().bytes, plan.slots[1].partition_bytes);
        // Dry run: nothing is shrunk, so everything from this partition on is still needed.
        assert_eq!(still_needed(&plan, 0, Part::Fat32), (vec![fat1, fat0], vec![data0]));
        assert_eq!(still_needed(&plan, 0, Part::Data), (vec![fat1], vec![data0]));
        // Real run: earlier partitions are already taken, so only this one counts.
        plan.mode = ExecutionMode::Real;
        assert_eq!(still_needed(&plan, 0, Part::Fat32), (vec![fat0], vec![]));
        assert_eq!(still_needed(&plan, 0, Part::Data), (vec![], vec![data0]));
    }

    #[test]
    fn finds_only_ntfs_partitions_with_a_noflash_data_label() {
        let found = |fs: &str, label: &str| {
            Kv(ps::parse_kv(&format!(
                "found=1\ntype={{EBD0A0A2-B9E5-4433-87C0-68B6B72699C7}}\nfs={fs}\ndisk=0\npartition=6\noffset=1048576\nsize=2097152\nguid={{AAAA}}\nletter=F\nlabel={label}\nsector=512\n"
            )))
        };
        let p = parse_found_data_partition(&found("NTFS", "NOFLASH-DATA2")).unwrap();
        assert_eq!((p.partition_number, p.label.as_str(), p.mount_path.clone()), (6, "NOFLASH-DATA2", PathBuf::from("F:\\")));
        // The system volume (NTFS, another label) and a FAT32 partition are not data partitions.
        assert!(parse_found_data_partition(&found("NTFS", "")).is_none());
        assert!(parse_found_data_partition(&found("NTFS", "Windows")).is_none());
        assert!(parse_found_data_partition(&found("FAT32", "NOFLASH-DATA")).is_none());
        // And a data partition is not mistaken for a FAT32 slot partition.
        assert!(parse_found_partition(&found("NTFS", "NOFLASH-DATA")).is_none());
    }

    #[test]
    fn dry_run_partitions_are_aligned_marked_and_stacked() {
        let sys = parse_system_volume(&kv("GPT", "2")).unwrap();
        let plan = build_plan(&sys, &[iso(), labelled("b.iso", Some("B"))], ExecutionMode::DryRun).unwrap();
        let p0 = dry_run_partition(&sys, &plan, 0);
        let p1 = dry_run_partition(&sys, &plan, 1);
        assert_eq!(p0.mode, ExecutionMode::DryRun);
        assert_eq!(p0.offset_bytes % MIB, 0);
        assert_eq!(p0.size_bytes, plan.slots[0].partition_bytes);
        assert_eq!(p0.label, "ARCH");
        assert_eq!(p1.label, "B");
        // The second partition sits right below the first.
        assert_eq!(p1.offset_bytes + p1.size_bytes, p0.offset_bytes);
        assert_ne!(p0.partition_number, p1.partition_number);
    }
}
