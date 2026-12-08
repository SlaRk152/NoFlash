//! Volume and partition operations through the Windows Storage cmdlets.
//!
//! Reading (`system_volume`, `plan`) is safe anywhere. Everything that changes
//! the disk runs only in `ExecutionMode::Real`, only with administrator rights,
//! and must be tested in a virtual machine first.

use std::path::PathBuf;

use noflash_core::disk::{DiskManager, InstallPlan, PartitionStyle, PreparedPartition, VolumeInfo};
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
    let bitlocker = !matches!(kv.str("bitlocker"), None | Some("0") | Some("2"));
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
}

/// Checks that need no disk access. Shared by `plan` and the tests.
pub(crate) fn build_plan(sys: &SystemVolume, iso: &IsoImage, mode: ExecutionMode) -> Result<InstallPlan> {
    if sys.style != PartitionStyle::Gpt {
        return Err(Error::Unsupported("only GPT disks are supported".into()));
    }
    if !iso.uefi_bootable {
        return Err(Error::InvalidIso("the image cannot boot in UEFI mode".into()));
    }
    if iso.largest_file_bytes > FAT32_MAX_FILE {
        return Err(Error::Unsupported("the image has a file of 4 GiB or more, which FAT32 cannot hold".into()));
    }
    let size = sizing::partition_size(iso.size_bytes);
    sizing::check_room(&sys.info, size)?;
    Ok(InstallPlan {
        iso: iso.clone(),
        source_volume: sys.info.clone(),
        partition_style: sys.style.clone(),
        new_partition_bytes: size,
        label: partition_label(iso),
        // Resizing works with protection on; only the boot change needs it suspended.
        suspend_bitlocker: sys.info.bitlocker_on,
        mode,
    })
}

/// Linux live images find their files by volume label (for example Arch uses
/// `archisolabel=ARCH_202612`), so the FAT32 partition takes the ISO label when
/// it is a valid FAT label: at most 11 characters, upper-case letters, digits, `_` or `-`.
pub(crate) fn partition_label(iso: &IsoImage) -> String {
    match iso.volume_label.as_deref() {
        Some(l) if !l.is_empty() && l.len() <= 11 && l.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b'-') => l.to_owned(),
        _ => LABEL.to_owned(),
    }
}

/// The partition a dry run pretends to create: right after the shrunk volume.
pub(crate) fn dry_run_partition(sys: &SystemVolume, plan: &InstallPlan) -> PreparedPartition {
    let size = plan.new_partition_bytes;
    PreparedPartition {
        disk_number: sys.info.disk_number,
        partition_number: sys.info.partition_number + 1,
        mount_path: PathBuf::from(r"\\?\NoFlash-dry-run\"),
        partition_guid: Some("{00000000-0000-0000-0000-000000000000}".into()),
        label: plan.label.clone(),
        offset_bytes: (sys.offset_bytes + sys.info.size_bytes - size) / MIB * MIB,
        size_bytes: size,
        sector_size: sys.sector_size,
        mode: ExecutionMode::DryRun,
    }
}

fn step(progress: &dyn ProgressSink, stage: Stage, msg: String) {
    progress.report(ProgressEvent::new(stage).with_message(msg));
}

impl DiskManager for WindowsDiskManager {
    fn system_volume(&self) -> Result<VolumeInfo> {
        Ok(self.query()?.info)
    }

    fn plan(&self, iso: &IsoImage, mode: ExecutionMode) -> Result<InstallPlan> {
        build_plan(&self.query()?, iso, mode)
    }

    fn prepare(
        &self,
        plan: &InstallPlan,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        let sys = self.query()?;
        // Re-check against the current state: free space may have changed since the plan.
        build_plan(&sys, &plan.iso, plan.mode)?;
        let size = plan.new_partition_bytes;
        let letter = sys.info.drive_letter.unwrap_or('C');

        if plan.mode == ExecutionMode::DryRun {
            step(progress, Stage::ShrinkingVolume, format!("Dry run: would shrink {letter}: by {} MiB", size / MIB));
            cancel.check()?;
            step(progress, Stage::CreatingPartition, format!("Dry run: would create a {} MiB partition", size / MIB));
            cancel.check()?;
            step(progress, Stage::Formatting, format!("Dry run: would format it as FAT32 \"{}\"", plan.label));
            return Ok(dry_run_partition(&sys, plan));
        }

        if !is_elevated() {
            return Err(Error::NotElevated);
        }
        real::prepare(&sys, plan, progress, cancel)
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
}

/// The only code in this crate that changes disks. Never run it outside a VM until reviewed.
mod real {
    use super::*;

    pub fn prepare(
        sys: &SystemVolume,
        plan: &InstallPlan,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        let size = plan.new_partition_bytes;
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
            let label = ps::quote(&plan.label);
            let out = ps::run(&format!(
                "$p = New-Partition -DiskNumber {disk} -Offset {offset} -Size {size} -GptType '{BASIC_DATA}' -AssignDriveLetter\n\
                 \"partition=$($p.PartitionNumber)\"\n\
                 Format-Volume -Partition $p -FileSystem FAT32 -NewFileSystemLabel {label} -Confirm:$false | Out-Null\n\
                 $p = Get-Partition -DiskNumber {disk} -PartitionNumber $p.PartitionNumber\n\
                 \"offset=$($p.Offset)\"\n\"size=$($p.Size)\"\n\"guid=$($p.Guid)\"\n\"letter=$($p.DriveLetter)\""
            ));
            step(progress, Stage::Formatting, "Formatted as FAT32".into());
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
                label: plan.label.clone(),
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
             Resize-Partition -DiskNumber {disk} -PartitionNumber {part} -Size $max"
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
            && kv.str("label") == Some(p.label.as_str());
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
        }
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
    }

    #[test]
    fn plan_rules() {
        let gpt = parse_system_volume(&kv("GPT", "2")).unwrap();
        let p = build_plan(&gpt, &iso(), ExecutionMode::DryRun).unwrap();
        assert_eq!(p.label, "ARCH");
        let mut long = iso();
        long.volume_label = Some("Fedora-WS-Live-45".into());
        assert_eq!(partition_label(&long), LABEL);
        long.volume_label = Some("ARCH_202612".into());
        assert_eq!(partition_label(&long), "ARCH_202612");
        assert_eq!(p.new_partition_bytes % MIB, 0);

        let mbr = parse_system_volume(&kv("MBR", "2")).unwrap();
        assert!(matches!(build_plan(&mbr, &iso(), ExecutionMode::DryRun), Err(Error::Unsupported(_))));
        let bl = parse_system_volume(&kv("GPT", "1")).unwrap();
        assert!(build_plan(&bl, &iso(), ExecutionMode::DryRun).unwrap().suspend_bitlocker);
        assert!(!p.suspend_bitlocker);
        let mut big = iso();
        big.largest_file_bytes = 5 * GIB;
        assert!(build_plan(&gpt, &big, ExecutionMode::DryRun).is_err());
        let mut nouefi = iso();
        nouefi.uefi_bootable = false;
        assert!(matches!(build_plan(&gpt, &nouefi, ExecutionMode::DryRun), Err(Error::InvalidIso(_))));
    }

    #[test]
    fn dry_run_partition_is_aligned_and_marked() {
        let sys = parse_system_volume(&kv("GPT", "2")).unwrap();
        let plan = build_plan(&sys, &iso(), ExecutionMode::DryRun).unwrap();
        let p = dry_run_partition(&sys, &plan);
        assert_eq!(p.mode, ExecutionMode::DryRun);
        assert_eq!(p.offset_bytes % MIB, 0);
        assert_eq!(p.size_bytes, plan.new_partition_bytes);
    }
}
