//! Linux disk logic that needs no disk access: parsing the output of `findmnt`,
//! `lsblk`, `sfdisk` and `btrfs`, finding free space, and the sector arithmetic for
//! shrinking the root partition. Compiled on every OS so the unit tests run anywhere;
//! the commands themselves live in `linux.rs`.
//!
//! All sizes and offsets in this module are in bytes. Conversions to sectors happen
//! only where a command line or a script is built.

use serde_json::Value;

use std::path::PathBuf;

use noflash_core::disk::{DataPlan, InstallPlan, IsoSlot, PartitionStyle, PreparedPartition, VolumeInfo, MAX_SLOTS};
use noflash_core::iso::IsoImage;
use noflash_core::{Error, ExecutionMode, Result};

use crate::sizing::{self, FAT32_MAX_FILE, FAT32_MAX_VOLUME, GIB, MIB};
use crate::windows::{assign_data_plans, assign_labels, slot_name};

/// GPT name of a partition made from unallocated space.
pub const NAME_FREE: &str = "NoFlash";
/// GPT name of a partition made by shrinking the root partition. Removing it grows root back.
pub const NAME_ROOT: &str = "NoFlash+root";
/// GPT name of the NTFS data partition made from unallocated space.
pub const NAME_DATA_FREE: &str = "NoFlash-data";
/// GPT name of the NTFS data partition made by shrinking the root partition.
pub const NAME_DATA_ROOT: &str = "NoFlash-data+root";
/// GPT type "Microsoft basic data".
pub const BASIC_DATA_GUID: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
/// Kept free on top of what btrfs reports as used, so relocating chunks cannot run out of room.
pub const BTRFS_SPARE: u64 = 2 * GIB;

// ---------------------------------------------------------------- JSON helpers

fn parse_json(text: &str, what: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|e| Error::Disk(format!("could not read the output of {what}: {e}")))
}

/// A number, or a number written as text (older util-linux prints sizes as strings).
fn as_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn as_text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        _ => None,
    }
}

pub fn align_up(v: u64) -> u64 {
    v.div_ceil(MIB) * MIB
}

pub fn align_down(v: u64) -> u64 {
    v / MIB * MIB
}

/// "2.5 GiB", for error messages.
pub fn fmt_gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / GIB as f64)
}

// ---------------------------------------------------------------- findmnt

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FsStats {
    pub size: u64,
    pub used: u64,
    pub avail: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootMount {
    /// Device node, such as `/dev/nvme0n1p2` (any `[/subvolume]` suffix removed).
    pub source: String,
    pub fstype: String,
    pub fs: FsStats,
}

/// `findmnt -J -b -v -o SOURCE,FSTYPE,TARGET,SIZE,AVAIL,USED -T /`
pub fn parse_findmnt(text: &str) -> Result<RootMount> {
    let v = parse_json(text, "findmnt")?;
    let fs = v.get("filesystems").and_then(|f| f.get(0)).ok_or_else(|| Error::Disk("findmnt found no root filesystem".into()))?;
    let raw = as_text(fs.get("source")).ok_or_else(|| Error::Disk("findmnt did not name the root device".into()))?;
    let source = match raw.find('[') {
        Some(i) => raw[..i].to_owned(),
        None => raw,
    };
    let fstype = as_text(fs.get("fstype")).unwrap_or_default();
    if !source.starts_with("/dev/") {
        return Err(Error::Unsupported(format!(
            "the root filesystem is not on a disk partition (the source is \"{source}\"), so there is no disk to work on"
        )));
    }
    Ok(RootMount {
        source,
        fstype,
        fs: FsStats {
            size: as_u64(fs.get("size")).unwrap_or(0),
            used: as_u64(fs.get("used")).unwrap_or(0),
            avail: as_u64(fs.get("avail")).unwrap_or(0),
        },
    })
}

// ---------------------------------------------------------------- lsblk: what is root made of

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootKind {
    /// The filesystem is directly on a partition.
    Plain,
    /// The filesystem is on a whole disk without a partition.
    WholeDisk,
    Luks,
    Lvm,
    Md,
    Other(String),
}

impl RootKind {
    pub fn describe(&self) -> String {
        match self {
            RootKind::Plain => "it is on a plain partition".into(),
            RootKind::WholeDisk => "it is on a whole disk without a partition table".into(),
            RootKind::Luks => "it is inside an encrypted (LUKS) volume".into(),
            RootKind::Lvm => "it is on LVM".into(),
            RootKind::Md => "it is on software RAID".into(),
            RootKind::Other(t) => format!("it is on a device of type {t}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootPart {
    pub path: String,
    pub number: u32,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootDevice {
    pub top_path: String,
    pub kind: RootKind,
    pub fstype: Option<String>,
    pub fs_label: Option<String>,
    pub fs_uuid: Option<String>,
    /// The partition (the one nearest the disk) the root device sits on.
    pub partition: Option<RootPart>,
    /// The whole disk, such as `/dev/sda`.
    pub disk: String,
    pub disk_size: u64,
    pub sector_size: u64,
}

fn node_type(n: &Value) -> String {
    as_text(n.get("type")).unwrap_or_default()
}

fn kind_of(top_type: &str, chain_types: &[String]) -> RootKind {
    if chain_types.iter().any(|t| t == "crypt") {
        RootKind::Luks
    } else if chain_types.iter().any(|t| t == "lvm") {
        RootKind::Lvm
    } else if chain_types.iter().any(|t| t == "md" || t.starts_with("raid")) {
        RootKind::Md
    } else {
        match top_type {
            "part" => RootKind::Plain,
            "disk" => RootKind::WholeDisk,
            other => RootKind::Other(other.to_owned()),
        }
    }
}

/// `lsblk -J -b -s -o NAME,PATH,TYPE,FSTYPE,LABEL,UUID,SIZE,LOG-SEC,PARTN <root device>`.
/// With `-s` the children of a node are the devices it is made of, so the chain runs
/// from the root device down to the disk.
pub fn parse_lsblk_chain(text: &str) -> Result<RootDevice> {
    let v = parse_json(text, "lsblk")?;
    let top = v
        .get("blockdevices")
        .and_then(|b| b.get(0))
        .ok_or_else(|| Error::Disk("lsblk did not list the root device".into()))?;
    let mut chain: Vec<&Value> = vec![top];
    let mut cur = top;
    while let Some(next) = cur.get("children").and_then(|c| c.get(0)) {
        chain.push(next);
        cur = next;
    }
    let types: Vec<String> = chain.iter().map(|n| node_type(n)).collect();
    let top_type = types[0].clone();
    let disk_node = chain
        .iter()
        .zip(&types)
        .find(|(_, t)| t.as_str() == "disk")
        .map(|(n, _)| *n)
        .ok_or_else(|| Error::Unsupported("the root filesystem is not on a physical disk".into()))?;
    let partition = chain.iter().zip(&types).filter(|(_, t)| t.as_str() == "part").map(|(n, _)| *n).next_back().and_then(|n| {
        Some(RootPart {
            path: as_text(n.get("path"))?,
            number: u32::try_from(as_u64(n.get("partn"))?).ok()?,
            size_bytes: as_u64(n.get("size"))?,
        })
    });
    Ok(RootDevice {
        top_path: as_text(top.get("path")).unwrap_or_default(),
        kind: kind_of(&top_type, &types),
        fstype: as_text(top.get("fstype")),
        fs_label: as_text(top.get("label")),
        fs_uuid: as_text(top.get("uuid")),
        partition,
        disk: as_text(disk_node.get("path")).ok_or_else(|| Error::Disk("lsblk did not name the disk".into()))?,
        disk_size: as_u64(disk_node.get("size")).unwrap_or(0),
        sector_size: as_u64(disk_node.get("log-sec")).filter(|s| *s > 0).unwrap_or(512),
    })
}

// ---------------------------------------------------------------- partition tables

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub node: String,
    pub number: u32,
    pub start: u64,
    pub size: u64,
    pub type_guid: Option<String>,
    pub uuid: Option<String>,
    pub name: Option<String>,
    pub attrs: Option<String>,
}

impl Part {
    pub fn end(&self) -> u64 {
        self.start + self.size
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskLayout {
    pub device: String,
    /// "gpt" or "dos".
    pub label: Option<String>,
    pub sector_size: u64,
    /// Where the first partition may start.
    pub first_usable: u64,
    /// End (exclusive) of the usable area.
    pub last_usable_end: u64,
    /// Sorted by start.
    pub parts: Vec<Part>,
}

/// The number in a node name: `/dev/sda3` -> 3, `/dev/nvme0n1p2` -> 2.
pub fn part_number(disk: &str, node: &str) -> Option<u32> {
    let rest = node.strip_prefix(disk)?;
    let rest = rest.strip_prefix('p').unwrap_or(rest);
    if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        return rest.parse().ok();
    }
    None
}

/// Where a GPT with 128 entries ends: the backup header takes the last sector and the
/// entry array (16 KiB) the sectors before it.
pub fn gpt_last_usable_end(disk_size: u64, sector_size: u64) -> u64 {
    let entries = (16 * 1024u64).div_ceil(sector_size);
    disk_size.saturating_sub((1 + entries) * sector_size)
}

/// `sfdisk -J <disk>`. Needs read access to the disk. `fallback_sector` is used when this
/// sfdisk does not print the sector size.
pub fn parse_sfdisk(text: &str, fallback_sector: u64) -> Result<DiskLayout> {
    let v = parse_json(text, "sfdisk")?;
    let t = v.get("partitiontable").ok_or_else(|| Error::Disk("sfdisk printed no partition table".into()))?;
    let device = as_text(t.get("device")).ok_or_else(|| Error::Disk("sfdisk did not name the disk".into()))?;
    let ss = as_u64(t.get("sectorsize")).filter(|s| *s > 0).unwrap_or(fallback_sector);
    let first = as_u64(t.get("firstlba")).unwrap_or(2048);
    let last = as_u64(t.get("lastlba"));
    let mut parts = Vec::new();
    if let Some(list) = t.get("partitions").and_then(Value::as_array) {
        for p in list {
            let node = as_text(p.get("node")).ok_or_else(|| Error::Disk("sfdisk listed a partition without a name".into()))?;
            let number = part_number(&device, &node).ok_or_else(|| Error::Disk(format!("cannot tell the number of {node}")))?;
            parts.push(Part {
                number,
                node,
                start: as_u64(p.get("start")).ok_or_else(|| Error::Disk("sfdisk listed a partition without a start".into()))? * ss,
                size: as_u64(p.get("size")).ok_or_else(|| Error::Disk("sfdisk listed a partition without a size".into()))? * ss,
                type_guid: as_text(p.get("type")),
                uuid: as_text(p.get("uuid")),
                name: as_text(p.get("name")),
                attrs: as_text(p.get("attrs")),
            });
        }
    }
    parts.sort_by_key(|p| p.start);
    Ok(DiskLayout {
        device,
        label: as_text(t.get("label")),
        sector_size: ss,
        first_usable: first * ss,
        // `lastlba` is the last usable sector, inclusive.
        last_usable_end: last.map_or(0, |l| (l + 1) * ss),
        parts,
    })
}

/// `lsblk -J -b -o PATH,TYPE,SIZE,LOG-SEC,PTTYPE,PARTN,START,PARTTYPE,PARTUUID,PARTLABEL <disk>`.
/// Needs no rights; the first and last usable sector are estimated for a default GPT.
pub fn parse_lsblk_disk(text: &str) -> Result<DiskLayout> {
    let v = parse_json(text, "lsblk")?;
    let disk = v.get("blockdevices").and_then(|b| b.get(0)).ok_or_else(|| Error::Disk("lsblk did not list the disk".into()))?;
    let device = as_text(disk.get("path")).ok_or_else(|| Error::Disk("lsblk did not name the disk".into()))?;
    let ss = as_u64(disk.get("log-sec")).filter(|s| *s > 0).unwrap_or(512);
    let size = as_u64(disk.get("size")).unwrap_or(0);
    let mut parts = Vec::new();
    // Partitions are the disk's children in tree output, but lsblk prints a flat list
    // (siblings after the disk) when the NAME column is not asked for, as here.
    let children = disk.get("children").and_then(Value::as_array).map(|c| c.as_slice());
    let siblings = v.get("blockdevices").and_then(Value::as_array).map(|b| b.get(1..).unwrap_or_default());
    for p in children.or(siblings).into_iter().flatten() {
        if node_type(p) != "part" {
            continue;
        }
        let Some(node) = as_text(p.get("path")) else { continue };
        let (Some(start), Some(psize)) = (as_u64(p.get("start")), as_u64(p.get("size"))) else { continue };
        parts.push(Part {
            number: as_u64(p.get("partn")).and_then(|n| u32::try_from(n).ok()).or_else(|| part_number(&device, &node)).unwrap_or(0),
            node,
            // The START column is always in units of 512 bytes.
            start: start * 512,
            size: psize,
            type_guid: as_text(p.get("parttype")),
            uuid: as_text(p.get("partuuid")),
            name: as_text(p.get("partlabel")),
            attrs: None,
        });
    }
    parts.sort_by_key(|p| p.start);
    Ok(DiskLayout {
        device,
        label: as_text(disk.get("pttype")),
        sector_size: ss,
        first_usable: MIB,
        last_usable_end: gpt_last_usable_end(size, ss),
        parts,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub start: u64,
    pub end: u64,
}

impl Region {
    pub fn len(&self) -> u64 {
        self.end - self.start
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }
}

/// Unallocated areas of at least 1 MiB, with both ends aligned to 1 MiB.
pub fn free_regions(l: &DiskLayout) -> Vec<Region> {
    let limit = align_down(l.last_usable_end);
    let mut cursor = align_up(l.first_usable);
    let mut out = Vec::new();
    for p in &l.parts {
        let gap_end = align_down(p.start);
        if gap_end > cursor && gap_end - cursor >= MIB {
            out.push(Region { start: cursor, end: gap_end });
        }
        cursor = cursor.max(align_up(p.end()));
    }
    if limit > cursor && limit - cursor >= MIB {
        out.push(Region { start: cursor, end: limit });
    }
    out
}

/// The smallest free region of at least `need` bytes (lowest first on a tie).
pub fn pick_region(l: &DiskLayout, need: u64) -> Option<Region> {
    free_regions(l).into_iter().filter(|r| r.len() >= need).min_by_key(|r| (r.len(), r.start))
}

pub fn largest_region(l: &DiskLayout) -> u64 {
    free_regions(l).iter().map(Region::len).max().unwrap_or(0)
}

// ---------------------------------------------------------------- btrfs

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BtrfsUsage {
    pub device_size: u64,
    pub allocated: u64,
    /// Raw bytes in use (counting duplicated metadata twice).
    pub used: u64,
}

/// `btrfs filesystem usage -b /`. `None` when the numbers are missing (run without root).
pub fn parse_btrfs_usage(text: &str) -> Option<BtrfsUsage> {
    let mut size = None;
    let mut alloc = None;
    let mut used = None;
    for line in text.lines() {
        let line = line.trim();
        let value = |key: &str| -> Option<u64> { line.strip_prefix(key)?.split_whitespace().next()?.parse().ok() };
        if size.is_none() {
            size = value("Device size:");
        }
        if alloc.is_none() {
            alloc = value("Device allocated:");
        }
        if used.is_none() {
            used = value("Used:");
        }
    }
    Some(BtrfsUsage { device_size: size?, allocated: alloc.unwrap_or(0), used: used? })
}

/// How far the root partition may shrink: everything above what btrfs holds plus a spare,
/// rounded down to whole MiB.
pub fn max_shrink(size: u64, used: u64) -> u64 {
    align_down(size.saturating_sub(used.saturating_add(BTRFS_SPARE)))
}

// ---------------------------------------------------------------- what can be done

/// Everything learned about the system, without changing anything.
#[derive(Debug, Clone)]
pub struct Probe {
    pub mount: RootMount,
    pub root: RootDevice,
    pub layout: DiskLayout,
    pub btrfs: Option<BtrfsUsage>,
    /// Number of devices of the root btrfs (None when it is not btrfs or unknown).
    pub btrfs_devices: Option<usize>,
}

impl Probe {
    pub fn root_part(&self) -> Option<&Part> {
        let n = self.root.partition.as_ref()?.number;
        self.layout.parts.iter().find(|p| p.number == n)
    }

    /// Reasons why root cannot be shrunk. Empty when it can.
    pub fn shrink_blockers(&self) -> Vec<String> {
        let mut why = Vec::new();
        if self.mount.fstype != "btrfs" {
            let name = if self.mount.fstype.is_empty() { "unknown" } else { &self.mount.fstype };
            why.push(format!("only btrfs can be shrunk while it is mounted, and this is {name}"));
        }
        if self.root.kind != RootKind::Plain {
            why.push(self.root.kind.describe());
        }
        if self.layout.label.as_deref() != Some("gpt") {
            why.push("the disk does not use a GPT partition table".into());
        }
        if self.root.kind == RootKind::Plain && self.root_part().is_none() {
            why.push("the root partition was not found in the partition table".into());
        }
        if self.mount.fstype == "btrfs" && self.btrfs_devices != Some(1) {
            why.push("the btrfs filesystem is not on exactly one device".into());
        }
        why
    }

    /// The room the root btrfs can give up; `None` when it cannot be shrunk.
    pub fn shrinkable(&self) -> Option<u64> {
        if !self.shrink_blockers().is_empty() {
            return None;
        }
        let (size, used) = match &self.btrfs {
            Some(u) => (u.device_size, u.used),
            None => (self.mount.fs.size, self.mount.fs.used),
        };
        Some(max_shrink(size, used))
    }

    /// What core's `VolumeInfo` says about root. `max_shrink` is chosen by the caller.
    pub fn volume_info(&self, max_shrink: Option<u64>) -> VolumeInfo {
        let size = match (&self.root.kind, &self.root.partition) {
            (RootKind::Plain, Some(p)) => p.size_bytes,
            _ => self.mount.fs.size,
        };
        VolumeInfo {
            disk_number: disk_index(&self.root.disk),
            partition_number: self.root.partition.as_ref().map_or(0, |p| p.number),
            drive_letter: None,
            label: self.root.fs_label.clone(),
            filesystem: self.root.fstype.clone().or_else(|| Some(self.mount.fstype.clone()).filter(|f| !f.is_empty())),
            size_bytes: size,
            free_bytes: self.mount.fs.avail,
            max_shrink_bytes: max_shrink,
            bitlocker_on: false,
            is_system: true,
        }
    }
}

/// Where the partitions of a plan come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Unallocated space on the disk. Root stays as it is.
    Unallocated(Region),
    /// The root btrfs and its partition shrink.
    ShrinkRoot,
}

impl Source {
    /// GPT name of partitions made this way.
    pub fn partition_name(&self) -> &'static str {
        match self {
            Source::Unallocated(_) => NAME_FREE,
            Source::ShrinkRoot => NAME_ROOT,
        }
    }

    /// GPT name of the NTFS data partition made this way.
    pub fn data_partition_name(&self) -> &'static str {
        match self {
            Source::Unallocated(_) => NAME_DATA_FREE,
            Source::ShrinkRoot => NAME_DATA_ROOT,
        }
    }
}

/// Convention for `VolumeInfo::max_shrink_bytes` in an `InstallPlan` on Linux:
/// `Some(0)` means root is not shrunk because unallocated space is used.
pub fn plan_shrinks_root(v: &VolumeInfo) -> bool {
    v.max_shrink_bytes != Some(0)
}

/// Decides where the partitions of `sizes` come from, or says why that is impossible.
/// Returns the source and the `VolumeInfo` for the plan.
/// `fat` are the sizes of the FAT32 partitions, `data` those of the NTFS data partitions
/// (no 32 GiB limit); everything has to come from one source.
pub fn decide(p: &Probe, fat: &[u64], data: &[u64]) -> Result<(Source, VolumeInfo)> {
    if p.layout.label.as_deref() != Some("gpt") {
        return Err(Error::Unsupported("only GPT disks are supported".into()));
    }
    if fat.iter().any(|&s| s > FAT32_MAX_VOLUME) {
        return Err(Error::Unsupported("the image is too large for a FAT32 partition (over 32 GiB)".into()));
    }
    let need = sizing::total_size(fat) + sizing::total_size(data);
    if let Some(region) = pick_region(&p.layout, need) {
        return Ok((Source::Unallocated(region), p.volume_info(Some(0))));
    }
    let blockers = p.shrink_blockers();
    if blockers.is_empty() {
        let info = p.volume_info(p.shrinkable());
        sizing::check_room_split(&info, fat, data)?;
        return Ok((Source::ShrinkRoot, info));
    }
    let fs = if p.mount.fstype.is_empty() { "root".to_owned() } else { p.mount.fstype.clone() };
    Err(Error::Unsupported(format!(
        "the root filesystem ({fs}) cannot be shrunk while Linux runs from it ({}). \
         The largest block of unallocated space on {} is {}, but {} is needed. \
         Make that much unallocated space on the disk (for example from another system or a live USB stick), then try again",
        blockers.join("; "),
        p.layout.device,
        fmt_gib(largest_region(&p.layout)),
        fmt_gib(need)
    )))
}

/// A plain-English line for the system check about the space.
pub fn describe_space(source: &Source, total: u64, info: &VolumeInfo) -> String {
    match source {
        Source::Unallocated(r) => format!(
            "{} of unallocated disk space is free (largest block). NoFlash needs about {} and will use it without shrinking anything.",
            fmt_gib(r.len()),
            fmt_gib(total)
        ),
        Source::ShrinkRoot => format!(
            "The root filesystem is btrfs and can be shrunk by up to {} while it runs. NoFlash needs about {}.",
            fmt_gib(info.max_shrink_bytes.unwrap_or(0)),
            fmt_gib(total)
        ),
    }
}

/// Checks that need no disk access, then decides where the space comes from.
/// Shared by `plan` and the tests.
pub fn build_plan(p: &Probe, isos: &[IsoImage], mode: ExecutionMode) -> Result<InstallPlan> {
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
    let (_, info) = decide(p, &sizes, &data_sizes)?;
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
        source_volume: info,
        partition_style: PartitionStyle::Gpt,
        suspend_bitlocker: false,
        mode,
    })
}

/// An existing partition as core's `PreparedPartition`, for lookups after a restart.
/// The mount path is where `prepare` would have mounted it (it may not be mounted now).
pub fn prepared_from_part(l: &DiskLayout, part: &Part, label: &str) -> PreparedPartition {
    PreparedPartition {
        disk_number: disk_index(&l.device),
        partition_number: part.number,
        mount_path: mount_point(label),
        partition_guid: part.uuid.as_deref().map(str::to_ascii_lowercase),
        label: label.to_owned(),
        offset_bytes: part.start,
        size_bytes: part.size,
        sector_size: u32::try_from(l.sector_size).unwrap_or(512),
        mode: ExecutionMode::Real,
    }
}

/// Where the partition of a slot is mounted: `/run/noflash/<label>`.
pub fn mount_point(label: &str) -> PathBuf {
    let safe: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    PathBuf::from("/run/noflash").join(safe)
}

/// Sizes of the FAT32 and the NTFS partitions of the slots in `plan`.
pub fn plan_sizes(slots: &[IsoSlot]) -> (Vec<u64>, Vec<u64>) {
    (slots.iter().map(|s| s.partition_bytes).collect(), slots.iter().filter_map(|s| s.data.as_ref().map(|d| d.bytes)).collect())
}

/// The FAT32 partition a dry run pretends to create for `slot`.
pub fn dry_run_partition(p: &Probe, plan: &InstallPlan, slot: usize) -> Result<PreparedPartition> {
    dry_run_part(p, plan, slot, false)
}

/// The data partition a dry run pretends to create for `slot` (which must have one).
pub fn dry_run_data_partition(p: &Probe, plan: &InstallPlan, slot: usize) -> Result<PreparedPartition> {
    dry_run_part(p, plan, slot, true)
}

fn dry_run_part(p: &Probe, plan: &InstallPlan, slot: usize, data: bool) -> Result<PreparedPartition> {
    let (fat, ntfs) = plan_sizes(&plan.slots);
    let (source, info) = decide(p, &fat, &ntfs)?;
    let (root_start, root_end) = p.root_part().map_or((0, 0), |r| (r.start, r.end()));
    let spans: Vec<(u64, u64)> = plan.slots.iter().map(|s| (s.partition_bytes, s.data.as_ref().map_or(0, |d| d.bytes))).collect();
    let starts = placements(root_end, root_start, &source, &spans)?;
    let this = &plan.slots[slot];
    let next_number = p.layout.parts.iter().map(|x| x.number).max().unwrap_or(0) + 1;
    let numbers_before: u32 = plan.slots[..slot].iter().map(|s| 1 + u32::from(s.data.is_some())).sum();
    let (label, size, offset, number) = if data {
        let d: &DataPlan = this.data.as_ref().ok_or_else(|| Error::Disk("this image has no data partition".into()))?;
        let at = starts[slot].data.ok_or_else(|| Error::Disk("this image has no data partition".into()))?;
        (d.label.clone(), d.bytes, at, numbers_before + 1)
    } else {
        (this.label.clone(), this.partition_bytes, starts[slot].fat, numbers_before)
    };
    Ok(PreparedPartition {
        disk_number: info.disk_number,
        partition_number: next_number + number,
        mount_path: PathBuf::from("/nonexistent/noflash-dry-run"),
        partition_guid: Some("00000000-0000-0000-0000-000000000000".into()),
        label,
        offset_bytes: offset,
        size_bytes: size,
        sector_size: u32::try_from(p.layout.sector_size).unwrap_or(512),
        mode: ExecutionMode::DryRun,
    })
}

// ---------------------------------------------------------------- placement and sector math

/// Where the partitions of one slot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub fat: u64,
    /// The NTFS data partition: always ends where the FAT32 partition starts.
    pub data: Option<u64>,
}

/// Starts of the partitions of the slots `(fat size, data size or 0)`, in creation order, as a
/// dry run pretends to create them. Root shrink: stacked below the end of the root partition,
/// each next one right below the previous (a slot's data partition below its FAT32 one).
/// Unallocated: one after the other from the start of the region, a slot's data partition
/// first so that it also ends where its FAT32 partition starts.
pub fn placements(root_end: u64, root_start: u64, source: &Source, slots: &[(u64, u64)]) -> Result<Vec<Placement>> {
    let mut out = Vec::new();
    match source {
        Source::Unallocated(r) => {
            let mut at = r.start;
            for &(fat, data) in slots {
                if at + data + fat > r.end {
                    return Err(Error::Disk("the unallocated block is too small".into()));
                }
                out.push(Placement { fat: at + data, data: (data > 0).then_some(at) });
                at += data + fat;
            }
        }
        Source::ShrinkRoot => {
            let mut end = root_end;
            for &(fat, data) in slots {
                let fat_start = shrink_start(end, root_start, fat)?;
                end = fat_start;
                let data_start = if data > 0 {
                    let d = shrink_start(end, root_start, data)?;
                    end = d;
                    Some(d)
                } else {
                    None
                };
                out.push(Placement { fat: fat_start, data: data_start });
            }
        }
    }
    Ok(out)
}

/// Where a partition of `size` goes when the root partition ending at `root_end` gives it up.
pub fn shrink_start(root_end: u64, root_start: u64, size: u64) -> Result<u64> {
    let start = align_down(
        root_end.checked_sub(size).ok_or_else(|| Error::Disk("the root partition is smaller than the new partition".into()))?,
    );
    if start <= root_start {
        return Err(Error::Disk("the root partition is too small to give up that much".into()));
    }
    Ok(start)
}

fn sectors(bytes: u64, ss: u64) -> Result<u64> {
    if ss == 0 || bytes % ss != 0 {
        return Err(Error::Disk(format!("{bytes} bytes is not a whole number of {ss}-byte sectors")));
    }
    Ok(bytes / ss)
}

fn quoted(s: &str) -> Result<String> {
    if s.contains(['"', '\\', '\n']) {
        return Err(Error::Disk("a partition name has characters NoFlash cannot write back safely".into()));
    }
    Ok(format!("\"{s}\""))
}

/// Script line for `sfdisk -N <n>` that changes only the size of an existing partition
/// and repeats every other field (so the PARTUUID, type, name and attributes stay).
pub fn resize_script(p: &Part, new_size: u64, ss: u64) -> Result<String> {
    let ty = p.type_guid.as_deref().ok_or_else(|| Error::Disk("the root partition has no type".into()))?;
    let uuid = p.uuid.as_deref().ok_or_else(|| Error::Disk("the root partition has no PARTUUID".into()))?;
    let mut line = format!("start={}, size={}, type={ty}, uuid={uuid}", sectors(p.start, ss)?, sectors(new_size, ss)?);
    if let Some(name) = &p.name {
        line.push_str(&format!(", name={}", quoted(name)?));
    }
    if let Some(attrs) = &p.attrs {
        line.push_str(&format!(", attrs={}", quoted(attrs)?));
    }
    line.push('\n');
    Ok(line)
}

/// Script line for `sfdisk --append`.
pub fn new_partition_script(start: u64, size: u64, ss: u64, name: &str) -> Result<String> {
    Ok(format!("start={}, size={}, type={BASIC_DATA_GUID}, name={}\n", sectors(start, ss)?, sectors(size, ss)?, quoted(name)?))
}

/// `resizepart` takes the length in units of 512 bytes, whatever the sector size of the disk.
pub fn resizepart_length(bytes: u64) -> u64 {
    bytes / 512
}

/// When a NoFlash partition that was made from the root partition is removed:
/// the new size of the root partition, so that it takes the freed space back.
/// `l` still lists the partition to be removed. `None` when it is not behind root,
/// or another partition lies in between.
///
/// Root grows over the whole free run behind it: up to the start of the next partition
/// (or the real end of the usable area), not just over the removed partition. That also
/// takes back a gap left by a failed step (for example below a FAT32 partition whose data
/// partition could not be created) and the bytes lost to alignment.
pub fn grow_target(l: &DiskLayout, root_number: u32, removed: &Part) -> Option<u64> {
    let root = l.parts.iter().find(|p| p.number == root_number)?;
    if removed.number == root_number || removed.start < root.end() {
        return None;
    }
    let others = || l.parts.iter().filter(|p| p.number != root_number && p.number != removed.number);
    // Something between root and the removed partition: the space is not contiguous.
    if others().any(|p| p.start < removed.start && p.end() > root.end()) {
        return None;
    }
    // A table read without a usable end (0) still gives back the removed partition.
    let usable = l.last_usable_end.max(removed.end());
    let end = others().filter(|p| p.start >= removed.end()).map(|p| p.start).min().unwrap_or(usable);
    Some(end - root.start)
}

/// Whether removing a partition with this GPT name gives space back to root.
pub fn grows_root_back(name: Option<&str>) -> bool {
    matches!(name, Some(NAME_ROOT) | Some(NAME_DATA_ROOT))
}

/// Only partitions NoFlash named itself are ever deleted: a FAT32 or a data partition name.
pub fn is_noflash_name(name: Option<&str>) -> bool {
    is_fat_name(name) || is_data_name(name)
}

/// The GPT name of a FAT32 partition of NoFlash.
pub fn is_fat_name(name: Option<&str>) -> bool {
    matches!(name, Some(NAME_FREE) | Some(NAME_ROOT))
}

/// The GPT name of an NTFS data partition of NoFlash.
pub fn is_data_name(name: Option<&str>) -> bool {
    matches!(name, Some(NAME_DATA_FREE) | Some(NAME_DATA_ROOT))
}

/// Gap allowed between the end of a data partition and the start of its FAT32 partition.
const DATA_GAP: u64 = 16 * MIB;

/// Partitions that could be the data partition of the FAT32 partition starting at `fat_start`:
/// a data name and ending where the FAT32 partition begins (a gap under 16 MiB is tolerated).
/// The caller still checks file system and label.
pub fn data_candidates(l: &DiskLayout, fat_start: u64) -> Vec<&Part> {
    l.parts.iter().filter(|p| is_data_name(p.name.as_deref()) && ends_at(p.end(), fat_start)).collect()
}

/// Whether a partition ending at `end` lies right below one that starts at `fat_start`.
pub fn ends_at(end: u64, fat_start: u64) -> bool {
    end <= fat_start && fat_start - end < DATA_GAP
}

/// Whether no partition overlaps the bytes `start..end`.
pub fn range_is_free(l: &DiskLayout, start: u64, end: u64) -> bool {
    l.parts.iter().all(|p| p.end() <= start || p.start >= end)
}

/// A number for a disk node, for the places where core wants one:
/// sda -> 0, sdb -> 1, vdc -> 2, nvme1n1 -> 1, mmcblk0 -> 0.
pub fn disk_index(path: &str) -> u32 {
    let name = path.rsplit('/').next().unwrap_or(path);
    for prefix in ["sd", "vd", "xvd", "hd"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase()) {
                return rest.bytes().fold(0u32, |acc, b| acc * 26 + u32::from(b - b'a') + 1) - 1;
            }
        }
    }
    let digits: String = name.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(0)
}

/// Effective user id from the text of `/proc/self/status`.
pub fn parse_euid(status: &str) -> Option<u32> {
    let line = status.lines().find(|l| l.starts_with("Uid:"))?;
    line.split_whitespace().nth(2)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FINDMNT: &str = r#"{"filesystems":[{"source":"/dev/nvme0n1p2[/@]","fstype":"btrfs","target":"/","size":107374182400,"avail":88000000000,"used":19000000000}]}"#;

    const LSBLK_PLAIN: &str = r#"{"blockdevices":[
      {"name":"nvme0n1p2","path":"/dev/nvme0n1p2","type":"part","fstype":"btrfs","label":null,"uuid":"5e1a0e0a-1111-2222-3333-444455556666","size":107374182400,"log-sec":512,"partn":2,
       "children":[{"name":"nvme0n1","path":"/dev/nvme0n1","type":"disk","fstype":null,"label":null,"uuid":null,"size":512110190592,"log-sec":512,"partn":null}]}]}"#;

    const LSBLK_LUKS: &str = r#"{"blockdevices":[
      {"name":"cryptroot","path":"/dev/mapper/cryptroot","type":"crypt","fstype":"ext4","size":"100000000000","log-sec":"512","partn":null,
       "children":[{"name":"sda3","path":"/dev/sda3","type":"part","fstype":"crypto_LUKS","size":"100001000000","log-sec":"512","partn":"3",
         "children":[{"name":"sda","path":"/dev/sda","type":"disk","size":"256060514304","log-sec":"512","partn":null}]}]}]}"#;

    const LSBLK_DISK: &str = r#"{"blockdevices":[
      {"path":"/dev/nvme0n1","type":"disk","size":512110190592,"log-sec":512,"pttype":"gpt","partn":null,"start":null,"parttype":null,"partuuid":null,"partlabel":null,
       "children":[
         {"path":"/dev/nvme0n1p2","type":"part","size":107374182400,"log-sec":512,"pttype":"gpt","partn":2,"start":1230848,"parttype":"0fc63daf-8483-4772-8e79-3d69d8477de4","partuuid":"aaaaaaaa-0002-0002-0002-aaaaaaaaaaaa","partlabel":"root"},
         {"path":"/dev/nvme0n1p1","type":"part","size":536870912,"log-sec":512,"pttype":"gpt","partn":1,"start":2048,"parttype":"c12a7328-f81f-11d2-ba4b-00a0c93ec93b","partuuid":"aaaaaaaa-0001-0001-0001-aaaaaaaaaaaa","partlabel":"EFI System Partition"}]}]}"#;

    const SFDISK: &str = r#"{
   "partitiontable": {
      "label": "gpt",
      "id": "11111111-2222-3333-4444-555555555555",
      "device": "/dev/nvme0n1",
      "unit": "sectors",
      "firstlba": 2048,
      "lastlba": 1000215182,
      "sectorsize": 512,
      "partitions": [
         {"node": "/dev/nvme0n1p1", "start": 2048, "size": 1048576, "type": "C12A7328-F81F-11D2-BA4B-00A0C93EC93B", "uuid": "AAAAAAAA-0001-0001-0001-AAAAAAAAAAAA", "name": "EFI System Partition"},
         {"node": "/dev/nvme0n1p2", "start": 1230848, "size": 209715200, "type": "0FC63DAF-8483-4772-8E79-3D69D8477DE4", "uuid": "AAAAAAAA-0002-0002-0002-AAAAAAAAAAAA", "name": "root", "attrs": "RequiredPartition"}
      ]
   }
}"#;

    fn probe(fstype: &str, devices: Option<usize>, sfdisk: &str) -> Probe {
        let mount = parse_findmnt(&FINDMNT.replace("btrfs", fstype)).unwrap();
        let root = parse_lsblk_chain(LSBLK_PLAIN).unwrap();
        Probe { mount, root, layout: parse_sfdisk(sfdisk, 512).unwrap(), btrfs: None, btrfs_devices: devices }
    }

    #[test]
    fn findmnt_strips_subvolume_and_rejects_non_devices() {
        let m = parse_findmnt(FINDMNT).unwrap();
        assert_eq!(m.source, "/dev/nvme0n1p2");
        assert_eq!(m.fstype, "btrfs");
        assert_eq!(m.fs.avail, 88_000_000_000);
        assert!(matches!(parse_findmnt(r#"{"filesystems":[{"source":"overlay","fstype":"overlay"}]}"#), Err(Error::Unsupported(_))));
        assert!(parse_findmnt("not json").is_err());
    }

    #[test]
    fn lsblk_chain_plain_and_luks() {
        let r = parse_lsblk_chain(LSBLK_PLAIN).unwrap();
        assert_eq!(r.kind, RootKind::Plain);
        assert_eq!(r.disk, "/dev/nvme0n1");
        assert_eq!(r.partition, Some(RootPart { path: "/dev/nvme0n1p2".into(), number: 2, size_bytes: 107_374_182_400 }));
        assert_eq!(r.fs_uuid.as_deref(), Some("5e1a0e0a-1111-2222-3333-444455556666"));
        // Older lsblk prints numbers as strings.
        let l = parse_lsblk_chain(LSBLK_LUKS).unwrap();
        assert_eq!(l.kind, RootKind::Luks);
        assert_eq!(l.disk, "/dev/sda");
        assert_eq!(l.partition.as_ref().map(|p| p.number), Some(3));
        assert_eq!(l.disk_size, 256_060_514_304);
        assert_eq!(l.fstype.as_deref(), Some("ext4"));
    }

    #[test]
    fn root_kinds() {
        assert_eq!(kind_of("lvm", &["lvm".into(), "part".into(), "disk".into()]), RootKind::Lvm);
        assert_eq!(kind_of("raid1", &["raid1".into(), "part".into(), "disk".into()]), RootKind::Md);
        assert_eq!(kind_of("disk", &["disk".into()]), RootKind::WholeDisk);
        assert_eq!(kind_of("loop", &["loop".into()]), RootKind::Other("loop".into()));
    }

    #[test]
    fn sfdisk_layout_in_bytes() {
        let l = parse_sfdisk(SFDISK, 512).unwrap();
        assert_eq!(l.label.as_deref(), Some("gpt"));
        assert_eq!(l.first_usable, MIB);
        assert_eq!(l.last_usable_end, 1_000_215_183 * 512);
        assert_eq!(l.parts.len(), 2);
        let root = &l.parts[1];
        assert_eq!(root.number, 2);
        assert_eq!(root.start, 1_230_848 * 512);
        assert_eq!(root.size, 107_374_182_400);
        assert_eq!(root.attrs.as_deref(), Some("RequiredPartition"));
        // 4096-byte sectors scale everything.
        let l4 = parse_sfdisk(&SFDISK.replace("\"sectorsize\": 512", "\"sectorsize\": 4096"), 512).unwrap();
        assert_eq!(l4.parts[0].start, 2048 * 4096);
    }

    #[test]
    fn lsblk_layout_matches_sfdisk() {
        let a = parse_lsblk_disk(LSBLK_DISK).unwrap();
        let b = parse_sfdisk(SFDISK, 512).unwrap();
        assert_eq!(a.parts.len(), 2);
        // Sorted by start even though lsblk listed the second partition first.
        assert_eq!(a.parts[0].number, 1);
        for (x, y) in a.parts.iter().zip(&b.parts) {
            assert_eq!((x.number, x.start, x.size), (y.number, y.start, y.size));
        }
        assert_eq!(a.parts[0].type_guid.as_deref(), Some("c12a7328-f81f-11d2-ba4b-00a0c93ec93b"));
        // 512110190592 / 512 = 1000215216 sectors, so the last usable sector is 1000215182, as sfdisk says.
        assert_eq!(a.last_usable_end, b.last_usable_end);
    }

    #[test]
    fn gpt_end_for_4k_disks() {
        assert_eq!(gpt_last_usable_end(1000 * 4096, 4096), 995 * 4096);
        assert_eq!(gpt_last_usable_end(1000 * 512, 512), 967 * 512);
    }

    #[test]
    fn numbers_from_node_names() {
        assert_eq!(part_number("/dev/sda", "/dev/sda3"), Some(3));
        assert_eq!(part_number("/dev/nvme0n1", "/dev/nvme0n1p12"), Some(12));
        assert_eq!(part_number("/dev/mmcblk0", "/dev/mmcblk0p1"), Some(1));
        assert_eq!(part_number("/dev/x", "/dev/sda"), None);
    }

    #[test]
    fn disk_numbers() {
        assert_eq!(disk_index("/dev/sda"), 0);
        assert_eq!(disk_index("/dev/sdb"), 1);
        assert_eq!(disk_index("/dev/sdaa"), 26);
        assert_eq!(disk_index("/dev/vdc"), 2);
        assert_eq!(disk_index("/dev/nvme1n1"), 1);
        assert_eq!(disk_index("/dev/nvme0n1"), 0);
        assert_eq!(disk_index("/dev/mmcblk0"), 0);
    }

    fn layout_with(parts: &[(u64, u64)]) -> DiskLayout {
        DiskLayout {
            device: "/dev/sda".into(),
            label: Some("gpt".into()),
            sector_size: 512,
            first_usable: MIB,
            last_usable_end: 500 * GIB,
            parts: parts
                .iter()
                .enumerate()
                .map(|(i, &(s, z))| Part {
                    node: format!("/dev/sda{}", i + 1),
                    number: i as u32 + 1,
                    start: s,
                    size: z,
                    type_guid: None,
                    uuid: None,
                    name: None,
                    attrs: None,
                })
                .collect(),
        }
    }

    #[test]
    fn free_regions_are_aligned_and_sorted() {
        let l = layout_with(&[(MIB, 512 * MIB), (100 * GIB, 100 * GIB)]);
        let r = free_regions(&l);
        assert_eq!(r, vec![Region { start: 513 * MIB, end: 100 * GIB }, Region { start: 200 * GIB, end: 500 * GIB }]);
        // An unaligned partition end rounds the start of the gap up, an unaligned start rounds the end down.
        let l = layout_with(&[(MIB, 10 * MIB + 5), (50 * MIB + 7, MIB)]);
        assert_eq!(free_regions(&l)[0], Region { start: 12 * MIB, end: 50 * MIB });
        // Tiny gaps do not count.
        let l = layout_with(&[(MIB, 10 * MIB), (11 * MIB + 100, 10 * MIB)]);
        assert!(free_regions(&l).iter().all(|r| r.start >= 21 * MIB));
        // Nothing on the disk.
        assert_eq!(free_regions(&layout_with(&[])), vec![Region { start: MIB, end: 500 * GIB }]);
    }

    #[test]
    fn region_choice_is_best_fit() {
        let l = layout_with(&[(MIB, 10 * GIB), (20 * GIB, 100 * GIB)]);
        // Gaps: ~10 GiB in the middle, ~380 GiB at the end.
        let mid = pick_region(&l, 5 * GIB).unwrap();
        assert!(mid.start < 20 * GIB);
        assert!(pick_region(&l, 50 * GIB).unwrap().start > 100 * GIB);
        assert!(pick_region(&l, 450 * GIB).is_none());
        assert_eq!(largest_region(&l), align_down(500 * GIB) - align_up(120 * GIB));
    }

    #[test]
    fn btrfs_usage_output() {
        let text = "Overall:\n    Device size:\t\t  107374182400\n    Device allocated:\t\t   21474836480\n    Device unallocated:\t\t   85899345920\n    Device missing:\t\t              0\n    Used:\t\t\t   12884901888\n    Free (estimated):\t\t   92341796864\t(min: 49392123904)\n\nData,single: Size:19327352832, Used:11811160064 (61.11%)\n   /dev/sda3\t   19327352832\n";
        let u = parse_btrfs_usage(text).unwrap();
        assert_eq!(u, BtrfsUsage { device_size: 107_374_182_400, allocated: 21_474_836_480, used: 12_884_901_888 });
        assert!(parse_btrfs_usage("WARNING: cannot read detailed chunk info, run as root\nOverall:\n    Used:  5\n").is_none());
        // Keeps a spare and rounds to MiB.
        assert_eq!(max_shrink(100 * GIB, 12 * GIB), 86 * GIB);
        assert_eq!(max_shrink(10 * GIB, 9 * GIB), 0);
        assert_eq!(max_shrink(100 * GIB + 5, 12 * GIB) % MIB, 0);
    }

    const ROOT_END: u64 = (1_230_848 + 209_715_200) * 512;

    #[test]
    fn decision_prefers_unallocated_space() {
        let p = probe("btrfs", Some(1), SFDISK);
        // The sample disk has ~400 GB unallocated after root.
        let (src, info) = decide(&p, &[sizing::partition_size(4 * GIB)], &[]).unwrap();
        let Source::Unallocated(r) = src else { panic!("expected unallocated space") };
        assert_eq!(r.start, align_up(ROOT_END));
        assert_eq!(info.max_shrink_bytes, Some(0));
        assert!(!plan_shrinks_root(&info));
        assert_eq!(info.partition_number, 2);
        assert_eq!(info.disk_number, 0);
        assert!(info.is_system && !info.bitlocker_on && info.drive_letter.is_none());
        // The slots must fit one block together.
        assert!(matches!(decide(&p, &[300 * GIB, 300 * GIB], &[]), Err(Error::Unsupported(_)) | Err(Error::InsufficientSpace { .. })));
    }

    fn full_disk_layout() -> String {
        // Root takes everything up to the end: lastlba right after root.
        SFDISK.replace("1000215182", &(1_230_848 + 209_715_200 + 100).to_string())
    }

    #[test]
    fn decision_shrinks_btrfs_when_disk_is_full() {
        let mut p = probe("btrfs", Some(1), &full_disk_layout());
        p.btrfs = Some(BtrfsUsage { device_size: 107_374_182_400, allocated: 0, used: 20 * GIB });
        let (src, info) = decide(&p, &[sizing::partition_size(4 * GIB)], &[]).unwrap();
        assert_eq!(src, Source::ShrinkRoot);
        assert_eq!(info.max_shrink_bytes, Some(align_down(107_374_182_400 - 22 * GIB)));
        assert!(plan_shrinks_root(&info));
        // Not enough room to shrink.
        p.btrfs = Some(BtrfsUsage { device_size: 107_374_182_400, allocated: 0, used: 100 * GIB });
        assert!(matches!(decide(&p, &[4 * GIB], &[]), Err(Error::InsufficientSpace { .. })));
    }

    #[test]
    fn decision_refuses_other_filesystems_with_numbers() {
        let p = probe("ext4", None, &full_disk_layout());
        let Err(Error::Unsupported(msg)) = decide(&p, &[sizing::partition_size(4 * GIB)], &[]) else { panic!("expected refusal") };
        assert!(msg.contains("ext4"), "{msg}");
        assert!(msg.contains("only btrfs"), "{msg}");
        assert!(msg.contains("GiB is needed"), "{msg}");
        // btrfs on several devices is refused too.
        let p = probe("btrfs", Some(2), &full_disk_layout());
        assert!(p.shrink_blockers().iter().any(|w| w.contains("one device")));
        assert!(decide(&p, &[4 * GIB], &[]).is_err());
    }

    #[test]
    fn luks_and_non_gpt_are_blockers() {
        let mut p = probe("btrfs", Some(1), &full_disk_layout());
        p.root = parse_lsblk_chain(LSBLK_LUKS).unwrap();
        assert!(p.shrink_blockers().iter().any(|w| w.contains("LUKS")));
        let mut p = probe("btrfs", Some(1), &full_disk_layout());
        p.layout.label = Some("dos".into());
        assert!(p.shrink_blockers().iter().any(|w| w.contains("GPT")));
        assert_eq!(p.shrinkable(), None);
    }

    #[test]
    fn fat32_size_limit_is_enforced() {
        let p = probe("btrfs", Some(1), SFDISK);
        assert!(matches!(decide(&p, &[33 * GIB], &[]), Err(Error::Unsupported(_))));
    }

    #[test]
    fn stacked_placement_matches_windows_scheme() {
        let root_start = 1_230_848 * 512;
        let sizes = [1000 * MIB, 500 * MIB];
        let slots = [(sizes[0], 0), (sizes[1], 0)];
        let at: Vec<u64> = placements(ROOT_END, root_start, &Source::ShrinkRoot, &slots).unwrap().iter().map(|x| x.fat).collect();
        assert_eq!(at[0] % MIB, 0);
        assert!(at[0] + sizes[0] <= ROOT_END && ROOT_END - (at[0] + sizes[0]) < MIB);
        // The second one ends exactly where the first starts.
        assert_eq!(at[1] + sizes[1], at[0]);
        assert!(placements(ROOT_END, root_start, &Source::ShrinkRoot, &[(ROOT_END, 0)]).is_err());
        let free = Source::Unallocated(Region { start: 100 * MIB, end: 2000 * MIB });
        let starts: Vec<u64> = placements(0, 0, &free, &slots).unwrap().iter().map(|x| x.fat).collect();
        assert_eq!(starts, vec![100 * MIB, 1100 * MIB]);
        assert!(placements(0, 0, &free, &[(2000 * MIB, 0)]).is_err());
        assert_eq!(Source::ShrinkRoot.partition_name(), "NoFlash+root");
        assert_eq!(free.partition_name(), "NoFlash");
        assert_eq!(Source::ShrinkRoot.data_partition_name(), "NoFlash-data+root");
        assert_eq!(free.data_partition_name(), "NoFlash-data");
    }

    #[test]
    fn data_partitions_sit_right_below_their_fat32_partition() {
        let root_start = 1_230_848 * 512;
        let slots = [(1000 * MIB, 5000 * MIB), (300 * MIB, 0), (400 * MIB, 6000 * MIB)];
        // Root shrink: [root][slot2 data][slot2 fat][slot1 fat][slot0 data][slot0 fat]
        let at = placements(ROOT_END, root_start, &Source::ShrinkRoot, &slots).unwrap();
        assert_eq!(at[0].data.unwrap() + 5000 * MIB, at[0].fat);
        assert!(at[0].fat + 1000 * MIB <= ROOT_END && ROOT_END - (at[0].fat + 1000 * MIB) < MIB);
        assert_eq!(at[1].fat + 300 * MIB, at[0].data.unwrap());
        assert_eq!(at[1].data, None);
        assert_eq!(at[2].fat + 400 * MIB, at[1].fat);
        assert_eq!(at[2].data.unwrap() + 6000 * MIB, at[2].fat);
        assert!(at.iter().all(|x| x.fat % MIB == 0 && x.data.is_none_or(|d| d % MIB == 0)));
        // Unallocated: ascending, each data partition in front of its FAT32 partition.
        let free = Source::Unallocated(Region { start: 100 * MIB, end: 20_000 * MIB });
        let at = placements(0, 0, &free, &slots).unwrap();
        assert_eq!(at[0].data, Some(100 * MIB));
        assert_eq!(at[0].fat, 100 * MIB + 5000 * MIB);
        assert_eq!(at[1].fat, at[0].fat + 1000 * MIB);
        assert_eq!(at[2].data.unwrap(), at[1].fat + 300 * MIB);
        assert_eq!(at[2].data.unwrap() + 6000 * MIB, at[2].fat);
        let small = Source::Unallocated(Region { start: 100 * MIB, end: 6000 * MIB });
        assert!(placements(0, 0, &small, &slots).is_err());
    }

    #[test]
    fn scripts_repeat_every_field() {
        let l = parse_sfdisk(SFDISK, 512).unwrap();
        let line = resize_script(&l.parts[1], 50 * GIB, 512).unwrap();
        assert_eq!(
            line,
            "start=1230848, size=104857600, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, uuid=AAAAAAAA-0002-0002-0002-AAAAAAAAAAAA, name=\"root\", attrs=\"RequiredPartition\"\n"
        );
        let mut odd = l.parts[1].clone();
        odd.name = Some("ro\"ot".into());
        assert!(resize_script(&odd, 50 * GIB, 512).is_err());
        odd.name = None;
        odd.attrs = None;
        assert!(!resize_script(&odd, 50 * GIB, 512).unwrap().contains("name="));
        let new = new_partition_script(2048 * 512, 1000 * MIB, 512, NAME_ROOT).unwrap();
        assert_eq!(new, "start=2048, size=2048000, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=\"NoFlash+root\"\n");
        // 4K sectors: sectors are not 512 bytes.
        assert_eq!(
            new_partition_script(MIB, MIB, 4096, "NoFlash").unwrap(),
            "start=256, size=256, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=\"NoFlash\"\n"
        );
        assert!(new_partition_script(512, MIB, 4096, "NoFlash").is_err());
        assert_eq!(resizepart_length(MIB), 2048);
    }

    #[test]
    fn root_grows_over_a_gap_below_the_removed_partition_and_to_the_real_end() {
        // root 1..101 MiB, a free gap 101..131 (the data partition that was never made), FAT32 131..181.
        let mut l = layout_with(&[(MIB, 100 * MIB), (131 * MIB, 50 * MIB)]);
        let fat = l.parts[1].clone();
        // Nothing follows: root grows to the real end of the usable area, which is not aligned.
        l.last_usable_end = 500 * GIB - 17 * 512;
        assert_eq!(grow_target(&l, 1, &fat), Some(l.last_usable_end - MIB));
        // Another partition behind it limits the growth to its start.
        l.parts.push(Part { number: 3, node: "/dev/sda3".into(), start: 400 * MIB, size: 10 * MIB, ..fat.clone() });
        assert_eq!(grow_target(&l, 1, &fat), Some(399 * MIB));
        // A partition inside the gap blocks it.
        l.parts.push(Part { number: 4, node: "/dev/sda4".into(), start: 110 * MIB, size: 5 * MIB, ..fat.clone() });
        l.parts.sort_by_key(|p| p.start);
        assert_eq!(grow_target(&l, 1, &fat), None);
    }

    #[test]
    fn root_grows_back_over_adjacent_removed_partition() {
        // root 1 MiB..101 MiB, noflash2 101..151, noflash1 151..201, other 300..400.
        let mut l = layout_with(&[(MIB, 100 * MIB), (101 * MIB, 50 * MIB), (151 * MIB, 50 * MIB), (300 * MIB, 100 * MIB)]);
        let (second, first) = (l.parts[1].clone(), l.parts[2].clone());
        // The partition next to root goes first and root takes its space.
        assert_eq!(grow_target(&l, 1, &second), Some(150 * MIB));
        // The one behind it cannot be given to root while another partition is in between.
        assert_eq!(grow_target(&l, 1, &first), None);
        // After the first removal root is 150 MiB and the next one is adjacent. Root also takes
        // the free run behind it, up to the next partition.
        l.parts[0].size = 150 * MIB;
        l.parts.remove(1);
        let first = l.parts[1].clone();
        assert_eq!(grow_target(&l, 1, &first), Some(299 * MIB));
        // A partition in front of root, or root itself, gives nothing back.
        let other = Part { number: 9, start: 0, size: MIB, ..first.clone() };
        assert_eq!(grow_target(&l, 1, &other), None);
        assert_eq!(grow_target(&l, 1, &l.parts[0].clone()), None);
        // Unknown root number.
        assert_eq!(grow_target(&l, 7, &first), None);
    }

    #[test]
    fn names_decide_what_remove_does() {
        assert!(grows_root_back(Some("NoFlash+root")));
        assert!(!grows_root_back(Some("NoFlash")));
        assert!(!grows_root_back(None));
        assert!(is_noflash_name(Some("NoFlash")) && is_noflash_name(Some("NoFlash+root")));
        assert!(!is_noflash_name(Some("root")) && !is_noflash_name(None));
    }

    #[test]
    fn euid_from_proc_status() {
        assert_eq!(parse_euid("Name:\tx\nUid:\t1000\t0\t1000\t1000\nGid:\t1\n"), Some(0));
        assert_eq!(parse_euid("Uid:\t1000\t1000\t1000\t1000"), Some(1000));
        assert_eq!(parse_euid("nothing"), None);
    }

    #[test]
    fn space_description() {
        let info = probe("btrfs", Some(1), SFDISK).volume_info(Some(0));
        let t = describe_space(&Source::Unallocated(Region { start: 0, end: 10 * GIB }), 4 * GIB, &info);
        assert!(t.contains("10.0 GiB") && t.contains("4.0 GiB"));
    }

    fn iso(size: u64, label: &str) -> IsoImage {
        IsoImage {
            path: format!("{label}.iso").into(),
            size_bytes: size,
            volume_label: Some(label.into()),
            kind: noflash_core::iso::IsoKind::Linux,
            uefi_bootable: true,
            largest_file_bytes: 900 * MIB,
            boot_method: Default::default(),
            casper: false,
        }
    }

    #[test]
    fn plan_and_dry_run_partitions() {
        let p = probe("btrfs", Some(1), SFDISK);
        let isos = [iso(GIB, "ARCH"), iso(2 * GIB, "FEDORA")];
        let plan = build_plan(&p, &isos, ExecutionMode::DryRun).unwrap();
        assert_eq!(plan.slots.len(), 2);
        assert_eq!(plan.slots[0].label, "ARCH");
        assert!(!plan.suspend_bitlocker);
        assert!(!plan_shrinks_root(&plan.source_volume));
        let a = dry_run_partition(&p, &plan, 0).unwrap();
        let b = dry_run_partition(&p, &plan, 1).unwrap();
        assert_eq!(a.mode, ExecutionMode::DryRun);
        assert_eq!(a.offset_bytes % MIB, 0);
        assert_eq!(a.offset_bytes, align_up(ROOT_END));
        assert_eq!(b.offset_bytes, a.offset_bytes + a.size_bytes);
        assert_eq!((a.partition_number, b.partition_number), (3, 4));
        assert_eq!(a.sector_size, 512);

        // Shrinking root: stacked below the end of root, the second right below the first.
        let full = probe("btrfs", Some(1), &full_disk_layout());
        let plan = build_plan(&full, &isos, ExecutionMode::DryRun).unwrap();
        assert!(plan_shrinks_root(&plan.source_volume));
        let a = dry_run_partition(&full, &plan, 0).unwrap();
        let b = dry_run_partition(&full, &plan, 1).unwrap();
        assert_eq!(b.offset_bytes + b.size_bytes, a.offset_bytes);
        assert!(a.offset_bytes + a.size_bytes <= ROOT_END);
        assert_eq!(a.partition_number, 3);
    }

    #[test]
    fn plan_rejects_bad_input() {
        let p = probe("btrfs", Some(1), SFDISK);
        assert!(matches!(build_plan(&p, &[], ExecutionMode::DryRun), Err(Error::Unsupported(_))));
        let mut bad = iso(GIB, "X");
        bad.uefi_bootable = false;
        assert!(matches!(build_plan(&p, &[bad], ExecutionMode::DryRun), Err(Error::InvalidIso(_))));
        let mut big = iso(GIB, "X");
        big.largest_file_bytes = 5 * GIB;
        assert!(build_plan(&p, &[big], ExecutionMode::DryRun).is_err());
        let mut dos = probe("btrfs", Some(1), SFDISK);
        dos.layout.label = Some("dos".into());
        assert!(matches!(build_plan(&dos, &[iso(GIB, "X")], ExecutionMode::DryRun), Err(Error::Unsupported(_))));
    }

    fn split_iso(label: &str, data: u64) -> IsoImage {
        let mut i = iso(GIB + data, label);
        i.boot_method = noflash_core::iso::BootMethod::SplitLive { flavor: noflash_core::iso::LiveFlavor::Casper, data_bytes: data };
        i
    }

    #[test]
    fn split_image_gets_a_data_partition_below_its_fat32_one_in_unallocated_space() {
        let p = probe("btrfs", Some(1), SFDISK);
        let isos = [split_iso("KUBUNTU", 5 * GIB), iso(GIB, "ARCH"), split_iso("NOBARA", 7 * GIB)];
        let plan = build_plan(&p, &isos, ExecutionMode::DryRun).unwrap();
        let data: Vec<_> = plan.slots.iter().map(|s| s.data.as_ref().map(|d| (d.label.as_str(), d.bytes))).collect();
        assert_eq!(data[0], Some(("NOFLASH-DATA", sizing::data_partition_size(5 * GIB))));
        assert_eq!(data[1], None);
        assert_eq!(data[2], Some(("NOFLASH-DATA2", sizing::data_partition_size(7 * GIB))));
        assert_eq!(plan.slots[0].partition_bytes, sizing::partition_size(GIB));
        assert!(!plan_shrinks_root(&plan.source_volume));

        let (f0, d0) = (dry_run_partition(&p, &plan, 0).unwrap(), dry_run_data_partition(&p, &plan, 0).unwrap());
        let f1 = dry_run_partition(&p, &plan, 1).unwrap();
        let (f2, d2) = (dry_run_partition(&p, &plan, 2).unwrap(), dry_run_data_partition(&p, &plan, 2).unwrap());
        assert_eq!(d0.offset_bytes + d0.size_bytes, f0.offset_bytes);
        assert_eq!(f0.offset_bytes + f0.size_bytes, f1.offset_bytes);
        assert_eq!(d2.offset_bytes, f1.offset_bytes + f1.size_bytes);
        assert_eq!(d2.offset_bytes + d2.size_bytes, f2.offset_bytes);
        assert_eq!(d0.offset_bytes, align_up(ROOT_END));
        assert_eq!((d0.partition_number, f0.partition_number, f1.partition_number, d2.partition_number, f2.partition_number), (4, 3, 5, 7, 6));
        assert_eq!((d0.label.as_str(), d2.label.as_str()), ("NOFLASH-DATA", "NOFLASH-DATA2"));
        // A slot without a data partition has no dry-run data partition.
        assert!(dry_run_data_partition(&p, &plan, 1).is_err());
    }

    #[test]
    fn split_image_shrinking_root_takes_both_partitions_and_stacks_data_below() {
        let mut p = probe("btrfs", Some(1), &full_disk_layout());
        p.btrfs = Some(BtrfsUsage { device_size: 107_374_182_400, allocated: 0, used: 20 * GIB });
        let isos = [split_iso("KUBUNTU", 5 * GIB), iso(GIB, "ARCH")];
        let plan = build_plan(&p, &isos, ExecutionMode::DryRun).unwrap();
        assert!(plan_shrinks_root(&plan.source_volume));
        let total = plan.total_bytes();
        assert_eq!(total, plan.slots[0].partition_bytes + plan.slots[0].data.as_ref().unwrap().bytes + plan.slots[1].partition_bytes);
        let (f0, d0) = (dry_run_partition(&p, &plan, 0).unwrap(), dry_run_data_partition(&p, &plan, 0).unwrap());
        let f1 = dry_run_partition(&p, &plan, 1).unwrap();
        assert!(f0.offset_bytes + f0.size_bytes <= ROOT_END && ROOT_END - (f0.offset_bytes + f0.size_bytes) < MIB);
        assert_eq!(d0.offset_bytes + d0.size_bytes, f0.offset_bytes);
        assert_eq!(f1.offset_bytes + f1.size_bytes, d0.offset_bytes);
        // The shrink must hold both partitions: 78 GiB can be shrunk, a 90 GiB data partition does not fit.
        let huge = [split_iso("BIG", 90 * GIB)];
        assert!(matches!(build_plan(&p, &huge, ExecutionMode::DryRun), Err(Error::InsufficientSpace { .. })));
        // A data partition has no 32 GiB limit, a FAT32 one has.
        let mut roomy = probe("btrfs", Some(1), SFDISK);
        roomy.layout.parts.truncate(2);
        assert!(build_plan(&roomy, &[split_iso("BIG", 40 * GIB)], ExecutionMode::DryRun).is_ok());
        assert!(build_plan(&roomy, &[iso(40 * GIB, "BIG")], ExecutionMode::DryRun).is_err());
    }

    #[test]
    fn data_partition_names_decide_what_remove_does() {
        assert!(is_noflash_name(Some("NoFlash-data")) && is_noflash_name(Some("NoFlash-data+root")));
        assert!(is_data_name(Some("NoFlash-data")) && !is_data_name(Some("NoFlash")) && !is_data_name(Some("NoFlash-data2")));
        assert!(is_fat_name(Some("NoFlash+root")) && !is_fat_name(Some("NoFlash-data")) && !is_fat_name(None));
        assert!(grows_root_back(Some("NoFlash-data+root")));
        assert!(!grows_root_back(Some("NoFlash-data")));
    }

    #[test]
    fn root_grows_back_over_data_then_fat32_partition_in_remove_order() {
        // root | data | fat32 (a root shrink); remove_installed deletes lowest offset first.
        let mut l = parse_sfdisk(SFDISK, 512).unwrap();
        let root = l.parts[1].clone();
        let end = root.end() / 512;
        let mk = |n: u32, start: u64, size: u64, name: &str, uuid: &str| Part {
            node: format!("/dev/nvme0n1p{n}"),
            number: n,
            start: start * 512,
            size: size * 512,
            type_guid: Some(BASIC_DATA_GUID.into()),
            uuid: Some(uuid.into()),
            name: Some(name.into()),
            attrs: None,
        };
        l.parts[1].size -= 3000 * MIB;
        let root = l.parts[1].clone();
        let data_start = root.end() / 512;
        let data = mk(3, data_start, 2000 * MIB / 512, "NoFlash-data+root", "d");
        let fat = mk(4, data_start + 2000 * MIB / 512, 1000 * MIB / 512, "NoFlash+root", "f");
        assert_eq!(fat.end(), end * 512);
        l.parts.push(data.clone());
        l.parts.push(fat.clone());
        // Data first: root can grow over it only, up to the data partition's end ...
        assert_eq!(grow_target(&l, 2, &data), Some(data.end() - root.start));
        // ... the FAT32 partition is blocked by the data partition until that is gone.
        assert_eq!(grow_target(&l, 2, &fat), None);
        l.parts.retain(|x| x.number != 3);
        l.parts[1].size = data.end() - root.start;
        assert_eq!(grow_target(&l, 2, &fat), Some(l.last_usable_end - root.start));
    }

    #[test]
    fn data_partition_is_found_by_where_it_ends_and_its_name() {
        let sfdisk = r#"{"partitiontable": {"label": "gpt", "id": "1", "device": "/dev/vda", "unit": "sectors", "firstlba": 2048, "lastlba": 20000000, "sectorsize": 512,
          "partitions": [
            {"node": "/dev/vda1", "start": 2048, "size": 1048576, "type": "C12A7328-F81F-11D2-BA4B-00A0C93EC93B", "uuid": "AAAAAAAA-0001-0001-0001-AAAAAAAAAAAA", "name": "EFI System Partition"},
            {"node": "/dev/vda2", "start": 1050624, "size": 8388608, "type": "0FC63DAF-8483-4772-8E79-3D69D8477DE4", "uuid": "AAAAAAAA-0002-0002-0002-AAAAAAAAAAAA", "name": "root"},
            {"node": "/dev/vda3", "start": 9439232, "size": 4194304, "type": "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "uuid": "AAAAAAAA-0003-0003-0003-AAAAAAAAAAAA", "name": "NoFlash-data+root"},
            {"node": "/dev/vda4", "start": 13633536, "size": 2097152, "type": "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "uuid": "AAAAAAAA-0004-0004-0004-AAAAAAAAAAAA", "name": "NoFlash+root"},
            {"node": "/dev/vda5", "start": 16000000, "size": 100000, "type": "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "uuid": "AAAAAAAA-0005-0005-0005-AAAAAAAAAAAA", "name": "NoFlash-data"},
            {"node": "/dev/vda6", "start": 17000000, "size": 100000, "type": "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "uuid": "AAAAAAAA-0006-0006-0006-AAAAAAAAAAAA", "name": "data"}
          ]}}"#;
        let l = parse_sfdisk(sfdisk, 512).unwrap();
        let fat = &l.parts[3];
        let found = data_candidates(&l, fat.start);
        assert_eq!(found.iter().map(|p| p.number).collect::<Vec<_>>(), vec![3]);
        // A data partition elsewhere (not ending where the FAT32 one begins) is not its data partition,
        // and neither is one with another name.
        assert!(data_candidates(&l, 17_000_000 * 512).is_empty());
        assert!(data_candidates(&l, 18_000_000 * 512).is_empty());
        // The partition itself becomes a PreparedPartition that ends where the FAT32 one starts.
        let prepared = prepared_from_part(&l, found[0], "NOFLASH-DATA");
        assert_eq!(prepared.offset_bytes + prepared.size_bytes, fat.start);
        assert_eq!(prepared.label, "NOFLASH-DATA");
        assert_eq!(prepared.mount_path, mount_point("NOFLASH-DATA"));
        assert!(ends_at(found[0].end(), fat.start) && !ends_at(found[0].end() + 17 * MIB, fat.start));
        // Free space check used before creating a partition in a gap.
        assert!(range_is_free(&l, 15_800_000 * 512, 16_000_000 * 512));
        assert!(!range_is_free(&l, 15_000_000 * 512, 15_900_000 * 512));
    }

    #[test]
    fn existing_partition_as_prepared() {
        let l = parse_sfdisk(SFDISK, 512).unwrap();
        let p = prepared_from_part(&l, &l.parts[1], "ROOTLBL");
        assert_eq!(p.partition_number, 2);
        assert_eq!(p.offset_bytes, 1_230_848 * 512);
        assert_eq!(p.partition_guid.as_deref(), Some("aaaaaaaa-0002-0002-0002-aaaaaaaaaaaa"));
        assert_eq!(p.mode, ExecutionMode::Real);
        assert_eq!(p.mount_path, mount_point("ROOTLBL"));
    }

    #[test]
    fn mount_points_are_safe() {
        assert_eq!(mount_point("ARCH_2026"), PathBuf::from("/run/noflash/ARCH_2026"));
        assert_eq!(mount_point("../x y"), PathBuf::from("/run/noflash/___x_y"));
    }

    /// Real output captured as root on a Fedora 45 Cloud VM (60 GiB disk, btrfs root on sda3).
    mod fedora45 {
        use super::*;

        const FINDMNT: &str = include_str!("../testdata/fedora45/findmnt.json");
        const CHAIN: &str = include_str!("../testdata/fedora45/lsblk-chain.json");
        const SFDISK: &str = include_str!("../testdata/fedora45/sfdisk.json");
        const DISK: &str = include_str!("../testdata/fedora45/lsblk-disk.json");
        const BTRFS: &str = include_str!("../testdata/fedora45/btrfs-usage.txt");

        #[test]
        fn root_mount_and_chain() {
            let m = parse_findmnt(FINDMNT).unwrap();
            assert_eq!((m.source.as_str(), m.fstype.as_str()), ("/dev/sda3", "btrfs"));
            assert_eq!(m.fs.size, 51_431_604_224);
            let d = parse_lsblk_chain(CHAIN).unwrap();
            assert_eq!(d.kind, RootKind::Plain);
            assert_eq!(d.disk, "/dev/sda");
            assert_eq!(d.sector_size, 512);
            assert_eq!(d.partition.as_ref().map(|p| p.number), Some(3));
        }

        #[test]
        fn tables_agree() {
            let a = parse_sfdisk(SFDISK, 512).unwrap();
            let b = parse_lsblk_disk(DISK).unwrap();
            assert_eq!(a.parts.len(), 3);
            assert_eq!(a.parts.len(), b.parts.len());
            for (x, y) in a.parts.iter().zip(&b.parts) {
                assert_eq!((x.number, x.start, x.size), (y.number, y.start, y.size));
                assert!(x.uuid.as_deref().unwrap().eq_ignore_ascii_case(y.uuid.as_deref().unwrap()));
            }
            let root = a.parts.iter().find(|p| p.number == 3).unwrap();
            assert_eq!(root.start, 210_944 * 512);
            // About 12 GiB was left unallocated at the end of the disk.
            let free = largest_region(&a);
            assert!(free > 11 * GIB && free < 13 * GIB, "{free}");
        }

        #[test]
        fn btrfs_usage() {
            let u = parse_btrfs_usage(BTRFS).unwrap();
            assert_eq!(u.device_size, 51_431_604_224);
            assert_eq!(u.allocated, 5_393_874_944);
            assert_eq!(u.used, 3_262_668_800);
        }
    }
}
