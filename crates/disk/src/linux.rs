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
    fn require_for(source: &Source) -> Result<()> {
        require(&["sfdisk", "partx", "wipefs", "mkfs.vfat", "mount", "umount"])?;
        if matches!(source, Source::ShrinkRoot) {
            require(&["btrfs", "resizepart"])?;
        }
        Ok(())
    }
}

/// File system label and type of a device, from the udev database (no rights needed).
fn lsblk_field(node: &str, column: &str) -> String {
    run("lsblk", &["-n", "-o", column, node]).map(|o| o.lines().next().unwrap_or("").trim().to_owned()).unwrap_or_default()
}

fn fs_label(node: &str) -> String {
    lsblk_field(node, "LABEL")
}

fn fs_type(node: &str) -> String {
    lsblk_field(node, "FSTYPE")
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
        let sizes: Vec<u64> = plan.slots.iter().map(|s| s.partition_bytes).collect();
        let (source, _) = layout::decide(&p, &sizes)?;
        Self::require_for(&source)?;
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
            let all: Vec<u64> = plan.slots.iter().map(|s| s.partition_bytes).collect();
            let (source, _) = layout::decide(&p, &all)?;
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
            step(progress, Stage::Formatting, format!("Dry run: would format it as FAT32 \"{}\"", this.label));
            return layout::dry_run_partition(&p, plan, slot);
        }

        if !is_elevated() {
            return Err(Error::NotElevated);
        }
        // Earlier slots already took their space; what is left must hold this and the later slots.
        let remaining: Vec<u64> = plan.slots[slot..].iter().map(|s| s.partition_bytes).collect();
        let (source, _) = layout::decide(&p, &remaining)?;
        Self::require_for(&source)?;
        real::prepare(&p, &source, &this.label, size, progress, cancel)
    }

    fn find_partition(&self, guid: &str) -> Result<Option<PreparedPartition>> {
        let guid = guid.trim().trim_start_matches('{').trim_end_matches('}');
        let p = self.probe()?;
        let Some(part) = p.layout.parts.iter().find(|x| x.uuid.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(guid))) else {
            return Ok(None);
        };
        // Only a partition that looks like NoFlash's: our GPT name and a FAT file system.
        if !layout::is_noflash_name(part.name.as_deref()) || fs_type(&part.node) != "vfat" {
            return Ok(None);
        }
        Ok(Some(layout::prepared_from_part(&p.layout, part, &fs_label(&part.node))))
    }

    /// Partitions named `NoFlash` or `NoFlash+root` that hold a FAT file system and that no
    /// boot entry in `known` accounts for.
    fn find_orphans(&self, known: &[PreparedPartition]) -> Result<Vec<PreparedPartition>> {
        let p = self.probe()?;
        let mut out = Vec::new();
        for part in &p.layout.parts {
            let mine = layout::is_noflash_name(part.name.as_deref());
            let claimed = known.iter().any(|k| {
                k.partition_guid.as_deref().zip(part.uuid.as_deref()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            });
            if mine && !claimed && fs_type(&part.node) == "vfat" {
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

    /// Puts root back to its old size after a failed step: partition first, then the file system.
    fn undo_shrink(disk: &str, root: &Part, ss: u64) {
        let _ = resize_root_partition(disk, root, root.size, ss);
        let _ = run("btrfs", &["filesystem", "resize", "max", "/"]);
    }

    pub fn prepare(
        p: &Probe,
        source: &Source,
        label: &str,
        size: u64,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PreparedPartition> {
        let disk = p.layout.device.as_str();
        let ss = p.layout.sector_size;
        let root = p.root_part().cloned();

        let (start, shrunk_root) = match source {
            Source::Unallocated(region) => {
                step(progress, Stage::ShrinkingVolume, format!("Using {} MiB of unallocated space; nothing is shrunk", size / MIB));
                (region.start, None)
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
                let _ = unmount_all(&c.node);
                let _ = run("partx", &["--delete", "--nr", &num(c.number), disk]);
                let _ = delete_entry(disk, c.number);
            }
            if let Some(r) = &shrunk_root {
                undo_shrink(disk, r, ss);
            }
        };

        let mut created: Option<Part> = None;
        let result = (|| -> Result<PreparedPartition> {
            cancel.check()?;
            step(progress, Stage::CreatingPartition, "Creating the NoFlash partition".into());
            let script = layout::new_partition_script(start, size, ss, source.partition_name())?;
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

            step(progress, Stage::Formatting, format!("Formatting {} as FAT32 \"{label}\"", part.node));
            run("wipefs", &["--all", &part.node])?;
            run("mkfs.vfat", &["-F", "32", "-n", label, &part.node])?;
            settle();

            // A desktop may have mounted the new volume by itself; use our own place instead.
            unmount_all(&part.node)?;
            let mount = layout::mount_point(label);
            std::fs::create_dir_all(&mount)?;
            run("mount", &["-t", "vfat", "-o", "noatime", &part.node, &mount.to_string_lossy()])?;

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
        let same = part.size == ours.size_bytes && layout::is_noflash_name(part.name.as_deref()) && label.trim() == ours.label;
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

        delete_entry(disk, part.number)?;
        run("partx", &["--delete", "--nr", &num(part.number), disk])?;

        match grow {
            Some((root, new_size)) => {
                // Partition first, then the file system, which grows into the new room.
                resize_root_partition(disk, &root, new_size, ss)?;
                run("btrfs", &["filesystem", "resize", "max", "/"])?;
            }
            None if layout::grows_root_back(part.name.as_deref()) => {
                eprintln!("noflash: the freed space is not next to the root partition, so it stays unallocated");
            }
            None => {}
        }
        Ok(())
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
