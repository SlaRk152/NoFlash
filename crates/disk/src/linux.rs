//! Disk space on Linux through util-linux, dosfstools and btrfs-progs.
//!
//! Where the space comes from, in this order:
//! 1. unallocated space on the disk that holds the root filesystem (nothing shrinks);
//! 2. else, if root is a single-device btrfs directly on a GPT partition: the btrfs is
//!    shrunk online, then its partition, and the new partition is created in the gap
//!    (each next one right below the previous, as on Windows);
//! 3. else `plan` refuses with a plain explanation. No offline shrinking is attempted.
//!
//! The GPT name of a partition tells `remove` what to do: `NoFlash` (made from free space)
//! is only deleted, `NoFlash+root` (made from root) is deleted and root grows back.
//!
//! Everything that changes a disk runs only in `ExecutionMode::Real`, only as root, and
//! must be tested in a virtual machine first. All parsing and arithmetic is in `layout.rs`.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use noflash_core::disk::{DiskManager, InstallPlan, PreparedPartition, VolumeInfo};
use noflash_core::iso::IsoImage;
use noflash_core::progress::{CancelToken, ProgressEvent, ProgressSink, Stage};
use noflash_core::{Error, ExecutionMode, Result};

use crate::layout::{self, DiskLayout, Part, Probe, Source};
use crate::sizing::MIB;

#[derive(Debug, Default)]
pub struct LinuxDiskManager;

/// True when the process runs as root (effective user id 0).
pub fn is_elevated() -> bool {
    std::fs::read_to_string("/proc/self/status").ok().and_then(|s| layout::parse_euid(&s)) == Some(0)
}

// ---------------------------------------------------------------- running tools

/// The package that provides a tool, for the error message.
fn package_for(tool: &str) -> &'static str {
    match tool {
        "mkfs.vfat" => "dosfstools",
        "mkfs.ntfs" | "mkntfs" | "ntfs-3g" => "ntfs-3g (called ntfsprogs on Fedora and Arch)",
        "btrfs" => "btrfs-progs",
        "udevadm" => "systemd (udev)",
        _ => "util-linux",
    }
}

/// Finds a tool in PATH and in the usual system directories (a normal user often
/// has no `sbin` in PATH).
fn find_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for d in ["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"] {
        dirs.push(PathBuf::from(d));
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn tool(name: &str) -> Result<PathBuf> {
    find_tool(name).ok_or_else(|| {
        Error::Unsupported(format!(
            "the command \"{name}\" is not installed. Install the package {} and try again",
            package_for(name)
        ))
    })
}

/// The tool that creates NTFS, under either of its names.
fn ntfs_formatter() -> Result<&'static str> {
    ["mkfs.ntfs", "mkntfs"].into_iter().find(|n| find_tool(n).is_some()).ok_or_else(|| {
        Error::Unsupported(format!(
            "the command \"mkfs.ntfs\" is not installed. Install the package {} (it creates the NTFS partition that an image with a file of 4 GiB or more needs) and try again",
            package_for("mkfs.ntfs")
        ))
    })
}

fn require(names: &[&str]) -> Result<()> {
    names.iter().try_for_each(|n| tool(n).map(|_| ()))
}

/// Runs a tool and returns its standard output. A non-zero exit is an error that
/// carries the first lines of its standard error.
fn run_in(name: &str, args: &[&OsStr], stdin: Option<&str>) -> Result<String> {
    let path = tool(name)?;
    let mut cmd = Command::new(path);
    cmd.args(args).env("LC_ALL", "C").env("LANG", "C").stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = cmd.spawn()?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // A tool that fails early may close the pipe; its exit status tells the story.
        let _ = pipe.write_all(text.as_bytes());
    }
    let out = child.wait_with_output()?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let shown: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let mut why: String = String::from_utf8_lossy(&out.stderr).lines().filter(|l| !l.trim().is_empty()).take(3).collect::<Vec<_>>().join(" ");
    if why.is_empty() {
        why = String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.trim().is_empty()).take(3).collect::<Vec<_>>().join(" ");
    }
    if why.is_empty() {
        why = format!("exit status {}", out.status.code().map_or_else(|| "unknown".into(), |c| c.to_string()));
    }
    Err(Error::Disk(format!("`{name} {}` failed: {why}", shown.join(" "))))
}

fn run(name: &str, args: &[&str]) -> Result<String> {
    let os: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    run_in(name, &os, None)
}

fn run_stdin(name: &str, args: &[&str], stdin: &str) -> Result<String> {
    let os: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    run_in(name, &os, Some(stdin))
}

fn step(progress: &dyn ProgressSink, stage: Stage, msg: String) {
    progress.report(ProgressEvent::new(stage).with_message(msg));
}

fn settle() {
    if tool("udevadm").is_ok() {
        let _ = run("udevadm", &["settle", "--timeout=15"]);
    }
}

// ---------------------------------------------------------------- reading

impl LinuxDiskManager {
    /// Read-only look at root, its disk and the partition table. Works without root
    /// (the table then comes from `lsblk`, and btrfs numbers from the mount statistics).
    pub fn probe(&self) -> Result<Probe> {
        require(&["lsblk", "findmnt"])?;
        let mount = layout::parse_findmnt(&run("findmnt", &["-J", "-b", "-v", "-o", "SOURCE,FSTYPE,TARGET,SIZE,AVAIL,USED", "-T", "/"])?)?;
        let root = layout::parse_lsblk_chain(&run(
            "lsblk",
            &["-J", "-b", "-s", "-o", "NAME,PATH,TYPE,FSTYPE,LABEL,UUID,SIZE,LOG-SEC,PARTN", &mount.source],
        )?)?;
        let from_lsblk = || -> Result<DiskLayout> {
            layout::parse_lsblk_disk(&run(
                "lsblk",
                &["-J", "-b", "-o", "PATH,TYPE,SIZE,LOG-SEC,PTTYPE,PARTN,START,PARTTYPE,PARTUUID,PARTLABEL", &root.disk],
            )?)
        };
        let table = if is_elevated() && tool("sfdisk").is_ok() {
            match run("sfdisk", &["-J", &root.disk]).and_then(|t| layout::parse_sfdisk(&t, root.sector_size)) {
                Ok(l) => l,
                Err(_) => from_lsblk()?,
            }
        } else {
            from_lsblk()?
        };
        let (btrfs, btrfs_devices) = if mount.fstype == "btrfs" {
            let usage = tool("btrfs").ok().and_then(|_| run("btrfs", &["filesystem", "usage", "-b", "/"]).ok()).and_then(|t| layout::parse_btrfs_usage(&t));
            let devices = root
                .fs_uuid
                .as_deref()
                .and_then(|u| std::fs::read_dir(Path::new("/sys/fs/btrfs").join(u).join("devices")).ok())
                .map(|d| d.filter_map(|e| e.ok()).count());
            (usage, devices)
        } else {
            (None, None)
        };
        Ok(Probe { mount, root, layout: table, btrfs, btrfs_devices })
    }

    /// Tools the chosen way of getting space needs, checked before anything changes.
    fn require_for(source: &Source, needs_ntfs: bool) -> Result<()> {
        require(&["sfdisk", "partx", "wipefs", "mkfs.vfat", "mount", "umount"])?;
        if needs_ntfs {
            ntfs_formatter()?;
        }
        if matches!(source, Source::ShrinkRoot) {
            require(&["btrfs", "resizepart"])?;
        }
        Ok(())
    }
}

/// File system label and type of a device. `blkid -p` reads the device itself, so it sees a
/// file system the moment `mkfs` has written it; the udev database that `lsblk` reads lags
/// behind (a race that made a fresh partition look unformatted). Without root `blkid -p`
/// cannot open the device, and `lsblk` answers from the udev database instead.
fn probe_field(node: &str, tag: &str, lsblk_column: &str) -> String {
    if is_elevated() && tool("blkid").is_ok() {
        // Exit status 2 means "nothing found": an empty answer, not a failure.
        return run("blkid", &["-p", "-s", tag, "-o", "value", node]).map(|o| o.trim().to_owned()).unwrap_or_default();
    }
    run("lsblk", &["-n", "-o", lsblk_column, node]).map(|o| o.lines().next().unwrap_or("").trim().to_owned()).unwrap_or_default()
}

fn fs_label(node: &str) -> String {
    probe_field(node, "LABEL", "LABEL")
}

fn fs_type(node: &str) -> String {
    probe_field(node, "TYPE", "FSTYPE")
}

/// An NTFS file system with a NoFlash data label.
fn is_data_volume(node: &str) -> bool {
    fs_type(node) == "ntfs" && fs_label(node).starts_with(noflash_core::disk::DATA_LABEL_PREFIX)
}

/// The FAT32 partition NoFlash made for a slot labelled `label`: NoFlash's GPT name and a FAT file system.
fn fat_partition(p: &Probe, label: &str) -> Result<Part> {
    // The partition was formatted a moment ago: give udev a few seconds to catch up.
    let mut last = Error::Disk(format!("the NoFlash partition {label} was not found"));
    for attempt in 0..10 {
        if attempt > 0 {
            settle();
            std::thread::sleep(Duration::from_millis(500));
        }
        let mut found =
            p.layout.parts.iter().filter(|x| layout::is_fat_name(x.name.as_deref()) && fs_type(&x.node) == "vfat" && fs_label(&x.node) == label);
        match (found.next(), found.next()) {
            (Some(part), None) => return Ok(part.clone()),
            (None, _) => {}
            _ => last = Error::Disk(format!("more than one NoFlash partition is labelled {label}")),
        }
    }
    Err(last)
}

/// What a dry run says it would do for one partition.
fn dry_run_steps(
    p: &Probe,
    plan: &InstallPlan,
    size: u64,
    fs: &str,
    label: &str,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    let (fat, data) = layout::plan_sizes(&plan.slots);
    let (source, _) = layout::decide(p, &fat, &data)?;
    match source {
        Source::ShrinkRoot => {
            step(progress, Stage::ShrinkingVolume, format!("Dry run: would shrink the root btrfs and its partition by {} MiB", size / MIB))
        }
        Source::Unallocated(_) => step(
            progress,
            Stage::ShrinkingVolume,
            format!("Dry run: would use {} MiB of unallocated space (nothing is shrunk)", size / MIB),
        ),
    }
    cancel.check()?;
    step(progress, Stage::CreatingPartition, format!("Dry run: would create a {} MiB partition", size / MIB));
    cancel.check()?;
    step(progress, Stage::Formatting, format!("Dry run: would format it as {fs} \"{label}\""));
    Ok(())
}

// ---------------------------------------------------------------- the trait

impl DiskManager for LinuxDiskManager {
    fn system_volume(&self) -> Result<VolumeInfo> {
        let p = self.probe()?;
        Ok(p.volume_info(p.shrinkable()))
    }

    fn plan(&self, isos: &[IsoImage], mode: ExecutionMode) -> Result<InstallPlan> {
        let p = self.probe()?;
        let plan = layout::build_plan(&p, isos, mode)?;
        let (fat, data) = layout::plan_sizes(&plan.slots);
        let (source, _) = layout::decide(&p, &fat, &data)?;
        Self::require_for(&source, !data.is_empty())?;
        Ok(plan)
    }

    fn prepare(
        &self,
        plan: &InstallPlan,
        slot: usize,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        let this = plan.slots.get(slot).ok_or_else(|| Error::Disk("no such image slot".into()))?;
        let p = self.probe()?;
        let size = this.partition_bytes;

        if plan.mode == ExecutionMode::DryRun {
            dry_run_steps(&p, plan, size, "FAT32", &this.label, progress, cancel)?;
            return layout::dry_run_partition(&p, plan, slot);
        }

        if !is_elevated() {
            return Err(Error::NotElevated);
        }
        // Earlier slots already took their space; what is left must hold this and the later slots.
        let (fat, data) = layout::plan_sizes(&plan.slots[slot..]);
        let (source, _) = layout::decide(&p, &fat, &data)?;
        Self::require_for(&source, plan.slots[slot..].iter().any(|s| s.data.is_some()))?;
        // With a data partition of its own, the FAT32 partition leaves room for it right below.
        let gap = this.data.as_ref().map_or(0, |d| d.bytes);
        let start = match &source {
            Source::Unallocated(r) => r.start + gap,
            Source::ShrinkRoot => 0,
        };
        let spec = real::Spec { label: &this.label, size, ntfs: false, start };
        real::prepare(&p, &source, &spec, progress, cancel)
    }

    fn prepare_data(
        &self,
        plan: &InstallPlan,
        slot: usize,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        let this = plan.slots.get(slot).ok_or_else(|| Error::Disk("no such image slot".into()))?;
        let data = this.data.as_ref().ok_or_else(|| Error::Disk("this image has no data partition".into()))?;
        let p = self.probe()?;

        if plan.mode == ExecutionMode::DryRun {
            dry_run_steps(&p, plan, data.bytes, "NTFS", &data.label, progress, cancel)?;
            return layout::dry_run_data_partition(&p, plan, slot);
        }

        if !is_elevated() {
            return Err(Error::NotElevated);
        }
        // The FAT32 partition of this slot is already there; the data partition goes right below it
        // and comes from the same place (its GPT name says where that was).
        let fat = fat_partition(&p, &this.label)?;
        let source = if fat.name.as_deref() == Some(layout::NAME_ROOT) {
            // What is still to be shrunk: this data partition and everything of the later slots.
            if p.root_part().map(Part::end) != Some(fat.start) {
                return Err(Error::Disk("the root partition does not end where the new FAT32 partition begins".into()));
            }
            let (later_fat, mut later_data) = layout::plan_sizes(&plan.slots[slot + 1..]);
            later_data.insert(0, data.bytes);
            layout::decide(&p, &later_fat, &later_data)?;
            Source::ShrinkRoot
        } else {
            if !layout::range_is_free(&p.layout, fat.start.saturating_sub(data.bytes), fat.start) || fat.start < data.bytes {
                return Err(Error::Disk("the space right below the new FAT32 partition is not free any more".into()));
            }
            Source::Unallocated(layout::Region { start: fat.start - data.bytes, end: fat.start })
        };
        Self::require_for(&source, true)?;
        let start = match &source {
            Source::Unallocated(r) => r.start,
            Source::ShrinkRoot => 0,
        };
        let spec = real::Spec { label: &data.label, size: data.bytes, ntfs: true, start };
        real::prepare(&p, &source, &spec, progress, cancel)
    }

    /// The NTFS partition that ends where `fat` begins and is NoFlash's: data GPT name, NTFS
    /// file system and a "NOFLASH-DATA" label.
    fn find_data_partition(&self, fat: &PreparedPartition) -> Result<Option<PreparedPartition>> {
        let p = self.probe()?;
        let found = layout::data_candidates(&p.layout, fat.offset_bytes)
            .into_iter()
            .filter(|part| is_data_volume(&part.node))
            .max_by_key(|part| part.end())
            .map(|part| layout::prepared_from_part(&p.layout, part, &fs_label(&part.node)));
        Ok(found)
    }

    fn find_partition(&self, guid: &str) -> Result<Option<PreparedPartition>> {
        let guid = guid.trim().trim_start_matches('{').trim_end_matches('}');
        let p = self.probe()?;
        let Some(part) = p.layout.parts.iter().find(|x| x.uuid.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(guid))) else {
            return Ok(None);
        };
        // Only a partition that looks like NoFlash's: our GPT name and a FAT file system.
        if !layout::is_fat_name(part.name.as_deref()) || fs_type(&part.node) != "vfat" {
            return Ok(None);
        }
        Ok(Some(layout::prepared_from_part(&p.layout, part, &fs_label(&part.node))))
    }

    /// Partitions named `NoFlash` or `NoFlash+root` that hold a FAT file system, and data partitions
    /// (`NoFlash-data`, `NoFlash-data+root`, NTFS, a "NOFLASH-DATA" label), that no boot entry in
    /// `known` accounts for. A data partition ending where a known partition begins is accounted for.
    fn find_orphans(&self, known: &[PreparedPartition]) -> Result<Vec<PreparedPartition>> {
        let p = self.probe()?;
        let mut out = Vec::new();
        for part in &p.layout.parts {
            let claimed = known.iter().any(|k| {
                k.partition_guid.as_deref().zip(part.uuid.as_deref()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            });
            if claimed {
                continue;
            }
            let name = part.name.as_deref();
            if layout::is_fat_name(name) && fs_type(&part.node) == "vfat" {
                out.push(layout::prepared_from_part(&p.layout, part, &fs_label(&part.node)));
            } else if layout::is_data_name(name)
                && !known.iter().any(|k| layout::ends_at(part.end(), k.offset_bytes))
                && is_data_volume(&part.node)
            {
                out.push(layout::prepared_from_part(&p.layout, part, &fs_label(&part.node)));
            }
        }
        Ok(out)
    }

    /// Syncs and unmounts the partition; the data stays on the disk.
    fn finish_partition(&self, partition: &PreparedPartition, mode: ExecutionMode) -> Result<()> {
        if mode == ExecutionMode::DryRun || partition.mode == ExecutionMode::DryRun {
            return Ok(());
        }
        real::release(&partition.mount_path)
    }

    /// There is no BitLocker on Linux.
    fn suspend_bitlocker_once(&self, _mode: ExecutionMode) -> Result<()> {
        Ok(())
    }

    fn remove(&self, partition: &PreparedPartition, mode: ExecutionMode) -> Result<()> {
        if mode == ExecutionMode::DryRun || partition.mode == ExecutionMode::DryRun {
            return Ok(());
        }
        if !is_elevated() {
            return Err(Error::NotElevated);
        }
        require(&["sfdisk", "partx", "umount", "blkid"])?;
        let p = self.probe()?;
        real::remove(&p, partition)
    }
}

// ---------------------------------------------------------------- changing the disk

/// The only code in this crate that changes Linux disks. Never run it outside a VM until reviewed.
mod real {
    use super::*;

    fn num(n: u32) -> String {
        n.to_string()
    }

    /// Unmounts every mount of a device node.
    fn unmount_all(node: &str) -> Result<()> {
        for _ in 0..8 {
            let out = run("findmnt", &["-rn", "-S", node, "-o", "TARGET"]).unwrap_or_default();
            let targets: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            if targets.is_empty() {
                return Ok(());
            }
            for t in targets {
                run("umount", &[t])?;
            }
        }
        Err(Error::Disk(format!("{node} is still mounted")))
    }

    /// Writes pending data and unmounts what is mounted at `dir`, then removes the empty directory.
    pub fn release(dir: &Path) -> Result<()> {
        let _ = run("sync", &[]);
        let point = dir.to_string_lossy().into_owned();
        if run("findmnt", &["-rn", "-M", &point]).is_ok() {
            run("umount", &[&point])?;
        }
        let _ = std::fs::remove_dir(dir);
        Ok(())
    }

    fn read_table(disk: &str, ss: u64) -> Result<DiskLayout> {
        layout::parse_sfdisk(&run("sfdisk", &["-J", disk])?, ss)
    }

    /// Writes the partition table without asking the kernel (the root partition is in use).
    fn sfdisk(extra: &[&str], disk: &str, script: &str) -> Result<()> {
        let mut args = vec!["--no-reread", "--no-tell-kernel"];
        args.extend_from_slice(extra);
        args.push(disk);
        run_stdin("sfdisk", &args, script).map(|_| ())
    }

    /// Removes one entry from the partition table, without asking the kernel.
    fn delete_entry(disk: &str, number: u32) -> Result<()> {
        run("sfdisk", &["--no-reread", "--no-tell-kernel", "--delete", disk, &num(number)]).map(|_| ())
    }

    /// Changes the size of the root partition in the table and in the kernel.
    fn resize_root_partition(disk: &str, root: &Part, new_size: u64, ss: u64) -> Result<()> {
        let script = layout::resize_script(root, new_size, ss)?;
        sfdisk(&["-N", &num(root.number)], disk, &script)?;
        run("resizepart", &[disk, &num(root.number), &layout::resizepart_length(new_size).to_string()]).map(|_| ())
    }

    /// Reports a failed clean-up step on standard error instead of dropping it silently.
    fn log<T>(what: &str, result: Result<T>) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("noflash: {what}: {e}");
                None
            }
        }
    }

    /// Removes a partition from the kernel's view. udev may still hold the device for a moment
    /// after `mkfs` or `wipefs`, which makes `partx --delete` fail with "busy", so it retries.
    /// A kernel partition that stays behind would also stop root from growing back over it.
    fn drop_kernel_partition(disk: &str, node: &str, number: u32) -> Result<()> {
        settle();
        let mut last = None;
        for _ in 0..10 {
            if !Path::new(node).exists() {
                return Ok(());
            }
            match run("partx", &["--delete", "--nr", &num(number), disk]) {
                Ok(_) => return Ok(()),
                Err(e) => last = Some(e),
            }
            std::thread::sleep(Duration::from_millis(400));
            settle();
        }
        if !Path::new(node).exists() {
            return Ok(());
        }
        Err(last.unwrap_or_else(|| Error::Disk(format!("{node} is still known to the kernel"))))
    }

    /// Takes a partition away completely: unmount, table entry, kernel entry. Every step is
    /// tried even when an earlier one failed; failures are logged and the first is returned.
    fn discard_partition(disk: &str, part: &Part) -> Result<()> {
        let mut first: Option<Error> = None;
        let mut keep = |what: &str, r: Result<()>| {
            if let Err(e) = r {
                eprintln!("noflash: {what}: {e}");
                first.get_or_insert(e);
            }
        };
        let unmounted = unmount_all(&part.node);
        let unmount_failed = unmounted.is_err();
        keep(&format!("unmounting {}", part.node), unmounted);
        if unmount_failed {
            // Still in use: do not pull the partition away from under whoever has it.
            return Err(first.unwrap_or_else(|| Error::Disk(format!("{} is in use", part.node))));
        }
        keep(&format!("removing partition {} from the table", part.number), delete_entry(disk, part.number));
        keep(&format!("removing partition {} from the kernel", part.number), drop_kernel_partition(disk, &part.node, part.number));
        first.map_or(Ok(()), Err)
    }

    /// Puts root back to its old size after a failed step: partition first, then the file system.
    fn undo_shrink(disk: &str, root: &Part, ss: u64) {
        log("giving the root partition its size back", resize_root_partition(disk, root, root.size, ss));
        log("growing the root file system back", run("btrfs", &["filesystem", "resize", "max", "/"]));
    }

    /// One partition to create.
    pub struct Spec<'a> {
        pub label: &'a str,
        pub size: u64,
        /// NTFS data partition instead of FAT32.
        pub ntfs: bool,
        /// Where it starts when the space is unallocated (a root shrink works it out itself).
        pub start: u64,
    }

    /// Mounts NTFS: the kernel driver first, then ntfs-3g if the kernel has none.
    fn mount_ntfs(node: &str, dir: &str) -> Result<()> {
        let first = match run("mount", &["-t", "ntfs3", "-o", "noatime", node, dir]) {
            Ok(_) => return Ok(()),
            Err(e) => e,
        };
        if run("mount", &["-t", "ntfs-3g", "-o", "noatime", node, dir]).is_ok() {
            return Ok(());
        }
        if tool("ntfs-3g").is_ok() && run("ntfs-3g", &["-o", "noatime", node, dir]).is_ok() {
            return Ok(());
        }
        Err(Error::Disk(format!(
            "the NTFS partition could not be mounted: {first}. Install the package {} or use a kernel with the ntfs3 driver",
            package_for("ntfs-3g")
        )))
    }

    pub fn prepare(
        p: &Probe,
        source: &Source,
        spec: &Spec<'_>,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        let (label, size) = (spec.label, spec.size);
        let name = if spec.ntfs { source.data_partition_name() } else { source.partition_name() };
        let fs_name = if spec.ntfs { "NTFS" } else { "FAT32" };
        let disk = p.layout.device.as_str();
        let ss = p.layout.sector_size;
        let root = p.root_part().cloned();

        let (start, shrunk_root) = match source {
            Source::Unallocated(_) => {
                step(progress, Stage::ShrinkingVolume, format!("Using {} MiB of unallocated space; nothing is shrunk", size / MIB));
                (spec.start, None)
            }
            Source::ShrinkRoot => {
                let root = root.ok_or_else(|| Error::Disk("the root partition was not found".into()))?;
                let start = layout::shrink_start(root.end(), root.start, size)?;
                let new_root = start - root.start;
                step(progress, Stage::ShrinkingVolume, format!("Shrinking the root btrfs by {} MiB", size / MIB));
                // Shrink the file system first: it moves data out of the part that goes away.
                run("btrfs", &["filesystem", "resize", &new_root.to_string(), "/"])?;
                step(progress, Stage::ShrinkingVolume, "Shrinking the root partition".into());
                if let Err(e) = resize_root_partition(disk, &root, new_root, ss) {
                    undo_shrink(disk, &root, ss);
                    return Err(e);
                }
                (start, Some(root))
            }
        };

        let undo = |created: Option<&Part>| {
            if let Some(c) = created {
                let _ = discard_partition(disk, c);
            }
            if let Some(r) = &shrunk_root {
                undo_shrink(disk, r, ss);
            }
        };

        let mut created: Option<Part> = None;
        let result = (|| -> Result<PreparedPartition> {
            cancel.check()?;
            step(progress, Stage::CreatingPartition, "Creating the NoFlash partition".into());
            let script = layout::new_partition_script(start, size, ss, name)?;
            sfdisk(&["--append"], disk, &script)?;
            let table = read_table(disk, ss)?;
            let part = table
                .parts
                .iter()
                .find(|x| x.start == start && x.size == size)
                .cloned()
                .ok_or_else(|| Error::Disk("the new partition did not show up in the partition table".into()))?;
            created = Some(part.clone());

            if run("partx", &["--add", "--nr", &num(part.number), disk]).is_err() && !Path::new(&part.node).exists() {
                return Err(Error::Disk(format!("the kernel did not accept the new partition {}", part.node)));
            }
            settle();
            wait_for_node(&part.node)?;
            cancel.check()?;

            step(progress, Stage::Formatting, format!("Formatting {} as {fs_name} \"{label}\"", part.node));
            run("wipefs", &["--all", &part.node])?;
            if spec.ntfs {
                run(ntfs_formatter()?, &["--fast", "--quiet", "-L", label, &part.node])?;
            } else {
                run("mkfs.vfat", &["-F", "32", "-n", label, &part.node])?;
            }
            settle();

            // A desktop may have mounted the new volume by itself; use our own place instead.
            unmount_all(&part.node)?;
            let mount = layout::mount_point(label);
            std::fs::create_dir_all(&mount)?;
            if spec.ntfs {
                mount_ntfs(&part.node, &mount.to_string_lossy())?;
            } else {
                run("mount", &["-t", "vfat", "-o", "noatime", &part.node, &mount.to_string_lossy()])?;
            }

            Ok(PreparedPartition {
                disk_number: layout::disk_index(disk),
                partition_number: part.number,
                mount_path: mount,
                partition_guid: part.uuid.as_deref().map(str::to_ascii_lowercase),
                label: label.to_owned(),
                offset_bytes: part.start,
                size_bytes: part.size,
                sector_size: u32::try_from(ss).unwrap_or(512),
                mode: ExecutionMode::Real,
            })
        })();

        if result.is_err() {
            undo(created.as_ref());
        }
        result
    }

    fn wait_for_node(node: &str) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            if Path::new(node).exists() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err(Error::Disk(format!("the device {node} did not appear")))
    }

    pub fn remove(p: &Probe, ours: &PreparedPartition) -> Result<()> {
        let guid = ours.partition_guid.as_deref().ok_or_else(|| Error::Disk("partition GUID unknown".into()))?;
        let disk = p.layout.device.as_str();
        let ss = p.layout.sector_size;
        // Only delete a partition whose GUID, size, name and label all match ours.
        let part = p
            .layout
            .parts
            .iter()
            .find(|x| x.uuid.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(guid)))
            .cloned()
            .ok_or_else(|| Error::Disk("the NoFlash partition was not found on the disk that holds the root filesystem".into()))?;
        let label = run("blkid", &["-p", "-s", "LABEL", "-o", "value", &part.node]).unwrap_or_default();
        // A FAT32 partition has a FAT name and file system, a data partition a data name and NTFS.
        let kind = run("blkid", &["-p", "-s", "TYPE", "-o", "value", &part.node]).unwrap_or_default();
        let fs_matches = match kind.trim() {
            "vfat" => layout::is_fat_name(part.name.as_deref()),
            "ntfs" => layout::is_data_name(part.name.as_deref()) && ours.label.starts_with(noflash_core::disk::DATA_LABEL_PREFIX),
            _ => false,
        };
        let same = part.size == ours.size_bytes && fs_matches && label.trim() == ours.label;
        if !same {
            return Err(Error::Disk("the partition does not match the NoFlash partition; not touching it".into()));
        }
        unmount_all(&part.node)?;
        let _ = std::fs::remove_dir(layout::mount_point(&ours.label));

        // The root partition and its file system, as they are now (before the delete).
        let grow = if layout::grows_root_back(part.name.as_deref()) {
            match (p.root.partition.as_ref(), p.mount.fstype.as_str(), &p.root.kind) {
                (Some(rp), "btrfs", layout::RootKind::Plain) => {
                    layout::grow_target(&p.layout, rp.number, &part).and_then(|size| p.layout.parts.iter().find(|x| x.number == rp.number).cloned().map(|root| (root, size)))
                }
                _ => None,
            }
        } else {
            None
        };

        // The kernel's entry goes whatever happened to the table entry, so no stale partition
        // is left behind; a table entry that could not be deleted stops everything else.
        let deleted = delete_entry(disk, part.number);
        let dropped = drop_kernel_partition(disk, &part.node, part.number);
        log("removing the partition from the kernel", dropped.as_ref().map(|_| ()).map_err(|e| Error::Disk(e.to_string())));
        deleted?;

        let grown = match grow {
            Some((root, new_size)) => {
                // Partition first, then the file system, which grows into the new room.
                resize_root_partition(disk, &root, new_size, ss).and_then(|()| run("btrfs", &["filesystem", "resize", "max", "/"]).map(|_| ()))
            }
            None if layout::grows_root_back(part.name.as_deref()) => {
                eprintln!("noflash: the freed space is not next to the root partition, so it stays unallocated");
                Ok(())
            }
            None => Ok(()),
        };
        let grown = grown.map_err(|e| {
            eprintln!("noflash: giving the space back to root failed: {e}");
            e
        });
        dropped?;
        grown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_named() {
        assert_eq!(package_for("mkfs.vfat"), "dosfstools");
        assert_eq!(package_for("btrfs"), "btrfs-progs");
        assert_eq!(package_for("sfdisk"), "util-linux");
        assert!(package_for("mkfs.ntfs").contains("ntfs-3g") && package_for("mkfs.ntfs").contains("ntfsprogs"));
    }

    #[test]
    fn missing_tool_names_the_package() {
        let Err(Error::Unsupported(msg)) = tool("noflash-no-such-tool") else { panic!("expected an error") };
        assert!(msg.contains("util-linux") && msg.contains("noflash-no-such-tool"));
    }

    #[test]
    fn dry_run_never_needs_root_and_changes_nothing() {
        // `remove` in a dry run returns before it touches anything.
        let p = PreparedPartition {
            disk_number: 0,
            partition_number: 9,
            mount_path: "/nonexistent".into(),
            partition_guid: None,
            label: "X".into(),
            offset_bytes: 0,
            size_bytes: 0,
            sector_size: 512,
            mode: ExecutionMode::DryRun,
        };
        assert!(LinuxDiskManager.remove(&p, ExecutionMode::Real).is_ok());
        assert!(LinuxDiskManager.suspend_bitlocker_once(ExecutionMode::Real).is_ok());
    }
}
