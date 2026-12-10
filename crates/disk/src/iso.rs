use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use noflash_core::iso::{BootMethod, DataTarget, IsoExtractor, IsoImage, IsoKind, LiveFlavor};
use noflash_core::progress::{CancelToken, ProgressEvent, ProgressSink, Stage};
use noflash_core::{Error, ExecutionMode, Result};

use crate::iso9660::{self, Volume};
use crate::sizing::{self, FAT32_MAX_FILE};

const UEFI_LOADER: &str = "efi/boot/bootx64.efi";
const LINUX_HINTS: &[&str] = &["boot/grub", "isolinux", "casper", "live", "arch", "liveos", "images/pxeboot"];
/// The big read-only store of a NixOS installer; the loop-mounted `.iso` file replaces it.
const NIX_STORE: &str = "nix-store.squashfs";
const NIXOS_MARKER: &str = "efi/nixos-installer-image";
/// Name of the copied image on the partition.
pub(crate) const NIXOS_ISO_NAME: &str = "nixos.iso";
const WINDOWS_HINTS: &[&str] = &["sources/install.wim", "sources/install.esd", "bootmgr"];

/// Reads ISO images and copies their files to the NoFlash partition.
#[derive(Debug, Default)]
pub struct IsoUnpacker;

pub(crate) fn describe(path: &Path, size_bytes: u64, vol: &Volume) -> IsoImage {
    let has = |p: &str| vol.entries.iter().any(|e| e.path.eq_ignore_ascii_case(p));
    let has_prefix = |p: &str| {
        vol.entries.iter().any(|e| {
            let lower = e.path.to_ascii_lowercase();
            lower == p || lower.starts_with(&format!("{p}/"))
        })
    };
    let files_only_readme = vol.entries.iter().all(|e| e.path.to_ascii_lowercase().starts_with("readme"));

    let windows = WINDOWS_HINTS.iter().any(|p| has(p)) || (vol.has_udf && files_only_readme);
    let kind = if windows {
        IsoKind::Windows
    } else if LINUX_HINTS.iter().any(|p| has_prefix(p)) {
        IsoKind::Linux
    } else {
        IsoKind::Unknown
    };

    let nixos = has_prefix(NIXOS_MARKER) || has(NIX_STORE);
    let kind = if nixos && kind != IsoKind::Windows { IsoKind::Linux } else { kind };
    let is_store = |e: &&iso9660::Entry| e.path.eq_ignore_ascii_case(NIX_STORE);

    // A UDF-only image hides its files from the ISO 9660 view. Windows x64 images are
    // UEFI-bootable, but we cannot see the size of install.wim, so assume the worst.
    let udf_only = vol.has_udf && files_only_readme;
    // An image with a file FAT32 cannot hold: casper and dracut live images can find it on a second partition.
    let flavor = (!udf_only && !nixos && kind == IsoKind::Linux && vol.entries.iter().any(|e| !e.is_dir && e.size > FAT32_MAX_FILE))
        .then(|| live_flavor(vol))
        .flatten();
    let largest = if udf_only {
        size_bytes
    } else if let Some(flavor) = flavor {
        vol.entries.iter().filter(|e| !e.is_dir && !goes_to_data(flavor, &e.path, e.size)).map(|e| e.size).max().unwrap_or(0)
    } else if nixos {
        // The store is not unpacked, but the whole image is copied as one file.
        let rest = vol.entries.iter().filter(|e| !e.is_dir && !is_store(e)).map(|e| e.size).max().unwrap_or(0);
        rest.max(size_bytes)
    } else {
        vol.entries.iter().filter(|e| !e.is_dir).map(|e| e.size).max().unwrap_or(0)
    };
    let boot_method = if let Some(flavor) = flavor {
        let data_bytes = vol
            .entries
            .iter()
            .filter(|e| !e.is_dir && (goes_to_data(flavor, &e.path, e.size) || is_disk_path(&e.path)))
            .map(|e| e.size)
            .sum();
        BootMethod::SplitLive { flavor, data_bytes }
    } else if nixos {
        let unpacked_bytes = vol.entries.iter().filter(|e| !e.is_dir && !is_store(e)).map(|e| e.size).sum();
        BootMethod::NixosIsoFile { unpacked_bytes }
    } else {
        BootMethod::Unpack
    };

    IsoImage {
        path: path.to_owned(),
        size_bytes,
        volume_label: vol.label.clone(),
        kind,
        uefi_bootable: has(UEFI_LOADER) || udf_only,
        largest_file_bytes: largest,
        boot_method,
        casper: has_prefix("casper"),
    }
}

/// The kind of live system whose big file can sit on another partition: an Ubuntu-style
/// image (`/casper/*.squashfs`) or a Fedora-style one (`/LiveOS/squashfs.img`).
fn live_flavor(vol: &Volume) -> Option<LiveFlavor> {
    let lower = |e: &iso9660::Entry| e.path.to_ascii_lowercase();
    if vol.entries.iter().any(|e| !e.is_dir && is_casper_squashfs(&lower(e))) {
        Some(LiveFlavor::Casper)
    } else if vol.entries.iter().any(|e| !e.is_dir && matches!(lower(e).as_str(), "liveos/squashfs.img" | "liveos/rootfs.img")) {
        Some(LiveFlavor::Dracut)
    } else {
        None
    }
}

/// `casper/<name>.squashfs` (any case): casper accepts a device that has one.
fn is_casper_squashfs(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.strip_prefix("casper/").is_some_and(|name| !name.contains('/') && name.ends_with(".squashfs"))
}

/// Whether a file of a split image goes to the NTFS partition: every file of 4 GiB or
/// more and, for casper, every `casper/*.squashfs` (so only the NTFS partition looks like
/// a casper medium, and layered squashfs files stay together).
pub(crate) fn goes_to_data(flavor: LiveFlavor, path: &str, size: u64) -> bool {
    goes_to_data_over(flavor, path, size, FAT32_MAX_FILE)
}

/// [`goes_to_data`] with the file size limit as a parameter (tests use a small one).
fn goes_to_data_over(flavor: LiveFlavor, path: &str, size: u64, limit: u64) -> bool {
    size > limit || (flavor == LiveFlavor::Casper && is_casper_squashfs(path))
}

/// `/.disk` and everything in it: copied to both partitions, because casper checks
/// `.disk/casper-uuid-*` on the device that holds the squashfs.
pub(crate) fn is_disk_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == ".disk" || lower.starts_with(".disk/")
}

impl IsoExtractor for IsoUnpacker {
    fn inspect(&self, path: &Path) -> Result<IsoImage> {
        let size = fs::metadata(path)?.len();
        let vol = iso9660::read_file(path)?;
        Ok(describe(path, size, &vol))
    }

    fn extract(
        &self,
        iso: &IsoImage,
        target_root: &Path,
        target_label: &str,
        data: Option<DataTarget<'_>>,
        mode: ExecutionMode,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<()> {
        if iso.largest_file_bytes > FAT32_MAX_FILE {
            return Err(Error::Unsupported(sizing::too_big_for_fat32(iso.largest_file_bytes)));
        }
        if iso.data_bytes().is_some() != data.is_some() {
            return Err(Error::Disk(match data {
                Some(_) => "this image has no files for a data partition".into(),
                None => "this image needs the NTFS data partition for its big files, but there is none".into(),
            }));
        }
        match mode {
            ExecutionMode::DryRun => dry_run(iso, target_label, data, progress, cancel),
            ExecutionMode::Real => real::extract(iso, target_root, target_label, data, progress, cancel),
        }
    }
}

/// Walks the image and reports what would be copied. Writes nothing.
fn dry_run(
    iso: &IsoImage,
    new_label: &str,
    data: Option<DataTarget<'_>>,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    let vol = iso9660::read_file(&iso.path)?;
    let nixos = iso.boot_method.is_nixos();
    let flavor = iso.boot_method.split_flavor();
    if let (Some(flavor), Some(data)) = (flavor, data) {
        let what = match flavor {
            LiveFlavor::Casper => format!("Would put the files of 4 GiB or more and casper/*.squashfs on the NTFS partition {}", data.label),
            LiveFlavor::Dracut => format!(
                "Would put the files of 4 GiB or more on the NTFS partition {} and point root=live: at it",
                data.label
            ),
        };
        progress.report(ProgressEvent::new(Stage::Extracting).with_message(what));
    }
    let skip = |e: &&iso9660::Entry| nixos && e.path.eq_ignore_ascii_case(NIX_STORE);
    let total = if nixos { iso.payload_bytes() } else { vol.entries.iter().map(|e| e.size).sum() };
    if nixos {
        progress.report(ProgressEvent::new(Stage::Extracting).with_message(format!(
            "Would copy the image as {NIXOS_ISO_NAME} and point its boot config at label {new_label}"
        )));
    } else if let Some(label) = iso.volume_label.as_deref() {
        if label != new_label {
            progress.report(ProgressEvent::new(Stage::Extracting).with_message(format!(
                "Would point boot configs from label {label} to {new_label}"
            )));
        }
    }
    let mut done = 0;
    for e in vol.entries.iter().filter(|e| !e.is_dir && !skip(e)) {
        cancel.check()?;
        done += e.size;
        progress.report(
            ProgressEvent::new(Stage::Extracting)
                .with_progress(done, Some(total))
                .with_message(match flavor {
                    Some(f) if goes_to_data(f, &e.path, e.size) => format!("Would copy {} to the data partition", e.path),
                    _ => format!("Would copy {}", e.path),
                }),
        );
    }
    if nixos {
        done += iso.size_bytes;
        progress.report(
            ProgressEvent::new(Stage::Extracting)
                .with_progress(done, Some(total))
                .with_message(format!("Would copy {}", NIXOS_ISO_NAME)),
        );
    }
    Ok(())
}

/// Copies one directory tree with progress. Directory links are never followed. A link
/// to a file inside the same tree (which only appears if an image is mounted with Rock
/// Ridge or UDF links) is copied as the file it points to; anything else is skipped.
pub(crate) fn copy_tree(
    from: &Path,
    to: &Path,
    total: u64,
    done: &mut u64,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    copy_tree_skipping(from, to, None, total, done, progress, cancel)
}

/// Like [`copy_tree`], leaving out a top-level file called `skip`.
pub(crate) fn copy_tree_skipping(
    from: &Path,
    to: &Path,
    skip: Option<&str>,
    total: u64,
    done: &mut u64,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    let root = fs::canonicalize(from)?;
    copy_dir(&root, from, to, skip, None, total, done, progress, cancel)
}

/// Where the files of a split image go: the big ones to `data_root`, the rest to `fat_root`.
#[derive(Clone, Copy)]
pub(crate) struct Route<'a> {
    pub fat_root: &'a Path,
    pub data_root: &'a Path,
    pub flavor: LiveFlavor,
    /// Files bigger than this go to the data partition (FAT32's limit).
    pub limit: u64,
}

impl Route<'_> {
    /// `dst` (a path under `fat_root`) as a `/`-separated path relative to the partition root.
    fn relative(&self, dst: &Path) -> Option<String> {
        let rel = dst.strip_prefix(self.fat_root).ok()?;
        Some(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
    }
}

/// Like [`copy_tree`] for a split image: files of 4 GiB or more (and, for casper, the
/// squashfs files) are written to the data partition at the same relative path, and
/// `/.disk` is written to both partitions (its copy on the data partition is not counted
/// in the progress).
pub(crate) fn copy_tree_routed(
    from: &Path,
    route: &Route<'_>,
    total: u64,
    done: &mut u64,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    let root = fs::canonicalize(from)?;
    copy_dir(&root, from, route.fat_root, None, Some(route), total, done, progress, cancel)
}

/// What `extract` does once the image's files are readable at `src`: unpack them and, for
/// a NixOS image, add the image itself and the boot parameters that use it; for a split
/// image, put the big files on the data partition and point the live system at it.
fn install_files(
    iso: &IsoImage,
    src: &Path,
    target: &Path,
    label: &str,
    data: Option<DataTarget<'_>>,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    unpack_files(iso, src, target, label, data, progress, cancel)?;
    if !iso.boot_method.is_nixos() {
        // Ubuntu-style live systems create a "writable" partition in free disk space unless told not to.
        let changed = crate::fixup::add_nopersistent(target)?;
        if !changed.is_empty() {
            progress.report(ProgressEvent::new(Stage::Extracting).with_message(format!(
                "Added nopersistent to the casper boot entries in {} file(s), so the live system does not partition the disk",
                changed.len()
            )));
        }
    }
    Ok(())
}

fn unpack_files(
    iso: &IsoImage,
    src: &Path,
    target: &Path,
    label: &str,
    data: Option<DataTarget<'_>>,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    let mut done = 0;
    if let (Some(flavor), Some(data)) = (iso.boot_method.split_flavor(), data) {
        let route = Route { fat_root: target, data_root: data.root, flavor, limit: FAT32_MAX_FILE };
        copy_tree_routed(src, &route, iso.size_bytes, &mut done, progress, cancel)?;
        let added = crate::grubfix::add_filesystem_modules(target)?;
        if !added.is_empty() {
            progress.report(ProgressEvent::new(Stage::Extracting).with_message(format!(
                "Added the GRUB modules {} to the boot loader so it can read the partition",
                added.join(", ")
            )));
        }
        if flavor == LiveFlavor::Dracut {
            // The kernel looks for the squashfs by label: that is the data partition now.
            // Done before `retarget`, which would turn the ISO label into the FAT32 label.
            let changed = crate::fixup::point_live_root_at(target, iso.volume_label.as_deref(), data.label)?;
            if changed.is_empty() {
                return Err(Error::InvalidIso(
                    "the image has no boot config with root=live:CDLABEL=... that can be pointed at the data partition".into(),
                ));
            }
            progress.report(ProgressEvent::new(Stage::Extracting).with_message(format!(
                "Pointed root=live: in {} boot config file(s) at the data partition {}",
                changed.len(),
                data.label
            )));
        }
        // GRUB's `search -l` and everything else that names the image keeps pointing at the FAT32 partition.
        retarget(iso, target, label, progress)
    } else if iso.boot_method.split_flavor().is_some() {
        Err(Error::Disk("this image needs the NTFS data partition for its big files, but there is none".into()))
    } else if iso.boot_method.is_nixos() {
        let total = iso.payload_bytes();
        copy_tree_skipping(src, target, Some(NIX_STORE), total, &mut done, progress, cancel)?;
        copy_file(&iso.path, &target.join(NIXOS_ISO_NAME), total, &mut done, progress, cancel)?;
        let changed = crate::fixup::set_nixos_isoboot(target, label)?;
        if changed.is_empty() {
            return Err(Error::InvalidIso("the NixOS image has no boot config that can be pointed at the partition".into()));
        }
        progress.report(
            ProgressEvent::new(Stage::Extracting)
                .with_message(format!("Set the NixOS boot parameters in {} file(s)", changed.len())),
        );
        Ok(())
    } else {
        copy_tree(src, target, iso.size_bytes, &mut done, progress, cancel)?;
        // manjaro-tools images: a GRUB core that reads only ISO 9660 cannot start from FAT32.
        let added = crate::grubfix::add_filesystem_modules(target)?;
        if !added.is_empty() {
            progress.report(ProgressEvent::new(Stage::Extracting).with_message(format!(
                "Added the GRUB modules {} to the boot loader so it can read the partition",
                added.join(", ")
            )));
        }
        retarget(iso, target, label, progress)
    }
}

fn copy_file(src: &Path, dst: &Path, total: u64, done: &mut u64, progress: &dyn ProgressSink, cancel: &CancelToken) -> Result<()> {
    let mut input = fs::File::open(src)?;
    let mut output = fs::File::create(dst)?;
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    loop {
        cancel.check()?;
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
        *done += n as u64;
        progress.report(
            ProgressEvent::new(Stage::Extracting).with_progress(*done, Some(total)).with_message(dst.display().to_string()),
        );
    }
    output.sync_all()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn copy_dir(
    root: &Path,
    from: &Path,
    to: &Path,
    skip: Option<&str>,
    route: Option<&Route<'_>>,
    total: u64,
    done: &mut u64,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    fs::create_dir_all(to)?;
    let mut entries: Vec<PathBuf> = fs::read_dir(from)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>()?;
    entries.sort();
    for src in entries {
        cancel.check()?;
        let meta = fs::symlink_metadata(&src)?;
        let name = src.file_name().ok_or_else(|| Error::InvalidIso("file without a name".into()))?;
        let dst = to.join(name);
        if skip.is_some_and(|s| name.to_string_lossy().eq_ignore_ascii_case(s)) {
            continue;
        }
        let rel = route.and_then(|r| r.relative(&dst));
        // Where a file of `size` bytes goes: the data partition for the big ones of a split image.
        let place = |size: u64| -> Result<PathBuf> {
            match (route, &rel) {
                (Some(r), Some(rel)) if goes_to_data_over(r.flavor, rel, size, r.limit) => {
                    let out = r.data_root.join(rel);
                    if let Some(parent) = out.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    Ok(out)
                }
                _ => Ok(dst.clone()),
            }
        };
        if meta.is_dir() {
            match (route, &rel) {
                (Some(r), Some(rel)) if is_disk_path(rel) => {
                    // Both partitions get /.disk; the second copy is not part of the progress.
                    copy_dir(root, &src, &dst, None, None, total, done, progress, cancel)?;
                    let (mut ignored, quiet) = (0, noflash_core::progress::NoProgress);
                    copy_dir(root, &src, &r.data_root.join(rel), None, None, 0, &mut ignored, &quiet, cancel)?;
                }
                _ => copy_dir(root, &src, &dst, None, route, total, done, progress, cancel)?,
            }
        } else if meta.is_file() {
            copy_file(&src, &place(meta.len())?, total, done, progress, cancel)?;
        } else if meta.file_type().is_symlink() {
            // Follow only links to regular files that stay inside the image.
            let inside = fs::canonicalize(&src).ok().filter(|t| t.starts_with(root));
            if let Some(target) = inside.filter(|t| t.is_file()) {
                let size = fs::metadata(&target)?.len();
                copy_file(&target, &place(size)?, total, done, progress, cancel)?;
            }
        }
    }
    Ok(())
}

/// Points boot configs at the partition label when it differs from the ISO label.
fn retarget(iso: &IsoImage, target: &Path, new_label: &str, progress: &dyn ProgressSink) -> Result<()> {
    let Some(iso_label) = iso.volume_label.as_deref() else { return Ok(()) };
    let changed = crate::fixup::retarget_labels(target, iso_label, new_label)?;
    progress.report(
        ProgressEvent::new(Stage::Extracting)
            .with_message(format!("Pointed {} boot config file(s) at label {new_label}", changed.len())),
    );
    Ok(())
}

#[cfg(windows)]
mod real {
    use super::*;
    use crate::ps;

    /// Mounts the image with Windows' own driver (handles ISO 9660, Joliet and UDF),
    /// copies everything and always unmounts again.
    pub fn extract(iso: &IsoImage, target: &Path, label: &str, data: Option<DataTarget<'_>>, progress: &dyn ProgressSink, cancel: &CancelToken) -> Result<()> {
        if !crate::windows::is_elevated() {
            return Err(Error::NotElevated);
        }
        let path = ps::quote(&iso.path.display().to_string());
        let out = ps::run(&format!(
            "$i = Mount-DiskImage -ImagePath {path} -StorageType ISO -Access ReadOnly -PassThru\n\
             $l = $null\n\
             for ($n = 0; $n -lt 20 -and -not $l; $n++) {{ $l = ($i | Get-Volume).DriveLetter; if (-not $l) {{ Start-Sleep -Milliseconds 500 }} }}\n\
             \"letter=$l\""
        ))?;
        let unmount = || ps::run(&format!("Dismount-DiskImage -ImagePath {path} | Out-Null"));
        let letter = ps::Kv(ps::parse_kv(&out)).str("letter").map(str::to_owned);
        let result = match letter {
            Some(l) => {
                install_files(iso, Path::new(&format!("{l}:\\")), target, label, data, progress, cancel)
            }
            None => Err(Error::InvalidIso("Windows could not mount the image".into())),
        };
        let unmounted = unmount();
        result.and(unmounted.map(|_| ()))
    }
}

#[cfg(target_os = "linux")]
mod real {
    use std::process::Command;

    use super::*;

    fn mount_dir() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        PathBuf::from("/run/noflash").join(format!("iso-{}-{n}", std::process::id()))
    }

    fn mount(args: &[&str]) -> std::result::Result<(), String> {
        let out = Command::new("mount").args(args).env("LC_ALL", "C").output().map_err(|e| format!("cannot run mount: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().find(|l| !l.trim().is_empty()).unwrap_or("mount failed").trim().to_owned())
    }

    /// Loop-mounts the image read-only as plain ISO 9660 (`norock`: no Rock Ridge, so the
    /// tree is the same one Windows sees), copies everything and always unmounts again.
    /// An image that has only UDF is mounted as UDF instead.
    pub fn extract(iso: &IsoImage, target: &Path, label: &str, data: Option<DataTarget<'_>>, progress: &dyn ProgressSink, cancel: &CancelToken) -> Result<()> {
        if !crate::linux::is_elevated() {
            return Err(Error::NotElevated);
        }
        let dir = mount_dir();
        fs::create_dir_all(&dir)?;
        let image = iso.path.to_string_lossy().into_owned();
        let point = dir.to_string_lossy().into_owned();
        let mounted = mount(&["-t", "iso9660", "-o", "loop,ro,norock", &image, &point])
            .or_else(|first| mount(&["-o", "loop,ro", &image, &point]).map_err(|_| first));
        if let Err(why) = mounted {
            let _ = fs::remove_dir(&dir);
            return Err(Error::InvalidIso(format!("the image could not be mounted ({why}). Is the loop device module available?")));
        }
        let result = install_files(iso, &dir, target, label, data, progress, cancel)
            .map(|()| {
                // Push the data out before the boot entry is created.
                let _ = Command::new("sync").status();
            });
        let unmounted = unmount(&dir);
        let _ = fs::remove_dir(&dir);
        result.and(unmounted)
    }

    fn unmount(dir: &Path) -> Result<()> {
        let point = dir.to_string_lossy().into_owned();
        let mut last = String::new();
        for _ in 0..5 {
            match Command::new("umount").arg(&point).output() {
                Ok(o) if o.status.success() => return Ok(()),
                Ok(o) => last = String::from_utf8_lossy(&o.stderr).trim().to_owned(),
                Err(e) => last = e.to_string(),
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        // Detach lazily as a last resort, so the image does not stay mounted forever.
        let _ = Command::new("umount").args(["-l", &point]).status();
        Err(Error::Disk(format!("could not unmount the image: {last}")))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod real {
    use super::*;

    pub fn extract(_: &IsoImage, _: &Path, _: &str, _: Option<DataTarget<'_>>, _: &dyn ProgressSink, _: &CancelToken) -> Result<()> {
        Err(Error::Unsupported("extracting is only implemented on Windows and Linux".into()))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::Mutex;

    use noflash_core::progress::NoProgress;

    use super::*;
    use crate::iso9660::{read, testing};

    fn describe_img(img: Vec<u8>) -> IsoImage {
        let vol = read(Cursor::new(&img), img.len() as u64).unwrap();
        describe(Path::new("x.iso"), img.len() as u64, &vol)
    }

    #[test]
    fn linux_like_image() {
        let iso = describe_img(testing::image("FEDORA", true, false));
        assert!(iso.uefi_bootable);
        assert_eq!(iso.largest_file_bytes, 5);
        assert_eq!(iso.volume_label.as_deref(), Some("FEDORA"));
    }

    fn nixos_volume() -> Volume {
        let e = |path: &str, size: u64, is_dir: bool| iso9660::Entry { path: path.into(), size, is_dir };
        Volume {
            label: Some("nixos-minimal-26.11-x86_64".into()),
            has_udf: false,
            joliet: true,
            entries: vec![
                e("EFI", 0, true),
                e("EFI/BOOT", 0, true),
                e("EFI/BOOT/BOOTX64.EFI", 900, false),
                e("EFI/BOOT/grub.cfg", 100, false),
                e("EFI/nixos-installer-image", 0, false),
                e("boot", 0, true),
                e("boot/bzImage", 2000, false),
                e("nix-store.squashfs", 3_900_000_000, false),
            ],
        }
    }

    #[test]
    fn nixos_image_is_copied_as_a_file() {
        let size = 4_000_000_000;
        let iso = describe(Path::new("n.iso"), size, &nixos_volume());
        assert_eq!(iso.kind, IsoKind::Linux);
        assert_eq!(iso.boot_method, BootMethod::NixosIsoFile { unpacked_bytes: 3000 });
        // The store is not unpacked, so it does not count; the .iso file itself does.
        assert_eq!(iso.largest_file_bytes, size);
        assert_eq!(iso.payload_bytes(), size + 3000);

        let big = describe(Path::new("n.iso"), 4_500_000_000, &nixos_volume());
        assert!(big.largest_file_bytes > FAT32_MAX_FILE);
    }

    #[test]
    fn other_images_stay_unpacked() {
        let iso = describe_img(testing::image("FEDORA", true, false));
        assert_eq!(iso.boot_method, BootMethod::Unpack);
        assert_eq!(iso.payload_bytes(), iso.size_bytes);
    }

    #[test]
    fn nixos_files_land_on_the_partition() {
        let dir = std::env::temp_dir().join(format!("noflash-nixos-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = dir.join("src");
        fs::create_dir_all(src.join("EFI/BOOT")).unwrap();
        fs::write(src.join("EFI/BOOT/grub.cfg"), "linux /bzImage ${isoboot}
").unwrap();
        fs::write(src.join("nix-store.squashfs"), "STORE").unwrap();
        fs::write(src.join("README"), "hi").unwrap();
        let image = dir.join("nixos.iso");
        fs::write(&image, "WHOLE-IMAGE").unwrap();
        let iso = IsoImage {
            path: image,
            size_bytes: 11,
            volume_label: Some("nixos-minimal-26.11-x86_64".into()),
            kind: IsoKind::Linux,
            uefi_bootable: true,
            largest_file_bytes: 11,
            boot_method: BootMethod::NixosIsoFile { unpacked_bytes: 50 },
            casper: false,
        };
        let target = dir.join("target");
        install_files(&iso, &src, &target, "NIXOS", None, &noflash_core::progress::NoProgress, &CancelToken::new()).unwrap();
        assert!(!target.join("nix-store.squashfs").exists());
        assert_eq!(fs::read_to_string(target.join("README")).unwrap(), "hi");
        assert_eq!(fs::read_to_string(target.join(NIXOS_ISO_NAME)).unwrap(), "WHOLE-IMAGE");
        let cfg = fs::read_to_string(target.join("EFI/BOOT/grub.cfg")).unwrap();
        assert!(cfg.contains("rd.systemd.mount-extra=LABEL=NIXOS:/sysroot/noflash:vfat:ro"));
        assert!(!cfg.contains("${isoboot}") && !cfg.contains("nixos-minimal"));
        fs::remove_dir_all(&dir).unwrap();
    }

    fn volume(label: &str, files: &[(&str, u64)]) -> Volume {
        let mut entries = Vec::new();
        for (path, size) in files {
            let mut dir = String::new();
            for part in path.split('/').take(path.split('/').count() - 1) {
                dir = if dir.is_empty() { part.to_owned() } else { format!("{dir}/{part}") };
                if !entries.iter().any(|e: &iso9660::Entry| e.path == dir) {
                    entries.push(iso9660::Entry { path: dir.clone(), size: 0, is_dir: true });
                }
            }
            entries.push(iso9660::Entry { path: (*path).to_owned(), size: *size, is_dir: false });
        }
        Volume { label: Some(label.into()), has_udf: false, joliet: true, entries }
    }

    const KUBUNTU_SQUASHFS: u64 = 4_380_000_000;

    fn kubuntu_volume() -> Volume {
        volume(
            "Kubuntu 26.04.1 LTS amd64",
            &[
                (".disk/casper-uuid-generic", 37),
                (".disk/info", 100),
                ("EFI/boot/bootx64.efi", 900),
                ("boot/grub/grub.cfg", 400),
                ("casper/vmlinuz", 15_000_000),
                ("casper/initrd", 80_000_000),
                ("casper/filesystem.squashfs", KUBUNTU_SQUASHFS),
                ("casper/filesystem.size", 10),
            ],
        )
    }

    #[test]
    fn casper_image_with_a_big_squashfs_is_split() {
        let iso = describe(Path::new("k.iso"), 4_600_000_000, &kubuntu_volume());
        assert_eq!(iso.kind, IsoKind::Linux);
        assert_eq!(iso.boot_method, BootMethod::SplitLive { flavor: LiveFlavor::Casper, data_bytes: KUBUNTU_SQUASHFS + 137 });
        // The squashfs is not on FAT32 any more: the largest FAT32 file is the initrd.
        assert_eq!(iso.largest_file_bytes, 80_000_000);
        assert!(iso.largest_file_bytes <= FAT32_MAX_FILE);
        assert_eq!(iso.data_bytes(), Some(KUBUNTU_SQUASHFS + 137));
        assert_eq!(iso.payload_bytes(), 4_600_000_000 - KUBUNTU_SQUASHFS - 137);
    }

    #[test]
    fn dracut_image_with_a_big_squashfs_is_split() {
        let big = 8_100_000_000;
        let vol = volume(
            "Nobara-44",
            &[
                ("EFI/BOOT/BOOTX64.EFI", 900),
                ("EFI/BOOT/grub.cfg", 600),
                ("images/pxeboot/vmlinuz", 15_000_000),
                ("images/pxeboot/initrd.img", 120_000_000),
                ("LiveOS/squashfs.img", big),
            ],
        );
        let iso = describe(Path::new("n.iso"), big + 140_000_000, &vol);
        assert_eq!(iso.boot_method, BootMethod::SplitLive { flavor: LiveFlavor::Dracut, data_bytes: big });
        assert_eq!(iso.largest_file_bytes, 120_000_000);
        assert_eq!(iso.payload_bytes(), 140_000_000);
        assert!(iso.uefi_bootable);
    }

    #[test]
    fn small_images_and_unsupported_big_ones_are_not_split() {
        // Below 4 GiB nothing changes, even with a casper layout.
        let small = kubuntu_volume();
        let mut small = small;
        small.entries.iter_mut().for_each(|e| e.size = e.size.min(3_000_000_000));
        let iso = describe(Path::new("k.iso"), 3_100_000_000, &small);
        assert_eq!(iso.boot_method, BootMethod::Unpack);
        // A big file in an image that is neither casper nor dracut: still refused.
        let arch = volume("ARCH_202612", &[("EFI/BOOT/BOOTX64.EFI", 900), ("arch/boot/vmlinuz", 1000), ("arch/x86_64/airootfs.sfs", 5_000_000_000)]);
        let iso = describe(Path::new("a.iso"), 5_100_000_000, &arch);
        assert_eq!(iso.boot_method, BootMethod::Unpack);
        assert_eq!(iso.largest_file_bytes, 5_000_000_000);
        assert!(iso.largest_file_bytes > FAT32_MAX_FILE);
        // A Windows image: same.
        let win = volume("CCCOMA", &[("bootmgr", 1000), ("sources/install.wim", 5_000_000_000)]);
        let iso = describe(Path::new("w.iso"), 5_100_000_000, &win);
        assert_eq!(iso.kind, IsoKind::Windows);
        assert_eq!(iso.boot_method, BootMethod::Unpack);
        assert!(iso.largest_file_bytes > FAT32_MAX_FILE);
    }

    #[test]
    fn extract_refuses_a_split_image_without_a_data_partition_and_the_reverse() {
        let iso = describe(Path::new("k.iso"), 4_600_000_000, &kubuntu_volume());
        let dir = Path::new("x");
        let err = IsoUnpacker.extract(&iso, dir, "NOFLASH", None, ExecutionMode::DryRun, &NoProgress, &CancelToken::new());
        assert!(matches!(err, Err(Error::Disk(_))));
        let plain = describe_img(testing::image("ARCH", true, false));
        let data = DataTarget { root: dir, label: "NOFLASH-DATA" };
        let err = IsoUnpacker.extract(&plain, dir, "ARCH", Some(data), ExecutionMode::DryRun, &NoProgress, &CancelToken::new());
        assert!(matches!(err, Err(Error::Disk(_))));
        // An image that is too big and cannot be split keeps the old refusal.
        let mut big = plain;
        big.largest_file_bytes = 5_000_000_000;
        let err = IsoUnpacker.extract(&big, dir, "ARCH", None, ExecutionMode::DryRun, &NoProgress, &CancelToken::new());
        assert!(matches!(err, Err(Error::Unsupported(_))));
    }

    fn tree(root: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let p = root.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
    }

    #[test]
    fn casper_files_are_split_between_the_partitions() {
        let dir = std::env::temp_dir().join(format!("noflash-casper-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = dir.join("src");
        tree(
            &src,
            &[
                (".disk/casper-uuid-generic", "uuid"),
                (".disk/info", "Kubuntu"),
                ("boot/grub/grub.cfg", "linux /casper/vmlinuz --- quiet splash\n"),
                ("casper/vmlinuz", "KERNEL"),
                ("casper/initrd", "INITRD"),
                ("casper/filesystem.squashfs", "SQUASH"),
                ("casper/minimal.squashfs", "LAYER"),
                ("casper/filesystem.manifest", "list"),
            ],
        );
        let iso = IsoImage {
            path: dir.join("k.iso"),
            size_bytes: 100,
            volume_label: Some("Kubuntu 26.04.1 LTS amd64".into()),
            kind: IsoKind::Linux,
            uefi_bootable: true,
            largest_file_bytes: 6,
            boot_method: BootMethod::SplitLive { flavor: LiveFlavor::Casper, data_bytes: 20 },
            casper: false,
        };
        let (fat, data) = (dir.join("fat"), dir.join("data"));
        fs::create_dir_all(&data).unwrap();
        let target = DataTarget { root: &data, label: "NOFLASH-DATA" };
        install_files(&iso, &src, &fat, "NOFLASH", Some(target), &NoProgress, &CancelToken::new()).unwrap();

        // The squashfs files (and only they) are on the NTFS side, at the same relative path.
        assert_eq!(fs::read_to_string(data.join("casper/filesystem.squashfs")).unwrap(), "SQUASH");
        assert_eq!(fs::read_to_string(data.join("casper/minimal.squashfs")).unwrap(), "LAYER");
        assert!(!fat.join("casper/filesystem.squashfs").exists() && !fat.join("casper/minimal.squashfs").exists());
        assert!(!data.join("casper/vmlinuz").exists() && !data.join("boot").exists());
        // The kernel, initrd, small files and the boot config stay on FAT32.
        assert_eq!(fs::read_to_string(fat.join("casper/vmlinuz")).unwrap(), "KERNEL");
        assert_eq!(fs::read_to_string(fat.join("casper/initrd")).unwrap(), "INITRD");
        assert_eq!(fs::read_to_string(fat.join("casper/filesystem.manifest")).unwrap(), "list");
        // /.disk is on both, complete.
        for root in [&fat, &data] {
            assert_eq!(fs::read_to_string(root.join(".disk/casper-uuid-generic")).unwrap(), "uuid");
            assert_eq!(fs::read_to_string(root.join(".disk/info")).unwrap(), "Kubuntu");
        }
        // Casper scans devices, so the label stays; it must not create a "writable" partition, though.
        assert_eq!(
            fs::read_to_string(fat.join("boot/grub/grub.cfg")).unwrap(),
            "linux /casper/vmlinuz nopersistent --- quiet splash\n"
        );
        // A split image without a data partition is an error, not a silent FAT32 copy.
        assert!(install_files(&iso, &src, &dir.join("fat2"), "NOFLASH", None, &NoProgress, &CancelToken::new()).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn files_over_the_limit_go_to_the_data_partition_and_progress_counts_them_once() {
        let dir = std::env::temp_dir().join(format!("noflash-route-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = dir.join("src");
        tree(
            &src,
            &[
                (".disk/info", "12345"),
                ("EFI/BOOT/grub.cfg", "abc"),
                ("images/pxeboot/vmlinuz", "KERNEL"),
                ("LiveOS/squashfs.img", "0123456789"),
            ],
        );
        let (fat, data) = (dir.join("fat"), dir.join("data"));
        fs::create_dir_all(&data).unwrap();
        // Pretend that 8 bytes is the FAT32 file limit.
        let route = Route { fat_root: &fat, data_root: &data, flavor: LiveFlavor::Dracut, limit: 8 };
        let mut done = 0;
        copy_tree_routed(&src, &route, 24, &mut done, &NoProgress, &CancelToken::new()).unwrap();
        assert_eq!(fs::read_to_string(data.join("LiveOS/squashfs.img")).unwrap(), "0123456789");
        assert!(!fat.join("LiveOS/squashfs.img").exists());
        assert_eq!(fs::read_to_string(fat.join("images/pxeboot/vmlinuz")).unwrap(), "KERNEL");
        assert_eq!(fs::read_to_string(fat.join(".disk/info")).unwrap(), "12345");
        assert_eq!(fs::read_to_string(data.join(".disk/info")).unwrap(), "12345");
        assert!(!data.join("images").exists() && !data.join("EFI").exists());
        // 5 + 3 + 6 + 10: the copy of .disk on the data partition is not counted.
        assert_eq!(done, 24);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn split_decision_per_file() {
        assert!(goes_to_data(LiveFlavor::Casper, "casper/filesystem.squashfs", 1));
        assert!(goes_to_data(LiveFlavor::Casper, "CASPER/Minimal.Squashfs", 1));
        assert!(!goes_to_data(LiveFlavor::Casper, "casper/vmlinuz", 1));
        assert!(!goes_to_data(LiveFlavor::Casper, "casper/sub/x.squashfs", 1));
        assert!(goes_to_data(LiveFlavor::Dracut, "LiveOS/squashfs.img", FAT32_MAX_FILE + 1));
        assert!(!goes_to_data(LiveFlavor::Dracut, "LiveOS/squashfs.img", FAT32_MAX_FILE));
        assert!(!goes_to_data(LiveFlavor::Dracut, "casper/filesystem.squashfs", 1));
        assert!(is_disk_path(".disk") && is_disk_path(".DISK/info") && !is_disk_path("casper/.disk/info") && !is_disk_path(".diskx"));
    }

    #[test]
    fn not_bootable_without_loader() {
        let iso = describe_img(testing::image("DATA", false, false));
        assert!(!iso.uefi_bootable);
        assert_eq!(iso.kind, IsoKind::Unknown);
    }

    #[test]
    fn udf_only_counts_as_windows_and_too_big_for_fat32_check() {
        let iso = describe_img(testing::image("CCCOMA", false, true));
        assert_eq!(iso.kind, IsoKind::Windows);
        assert_eq!(iso.largest_file_bytes, iso.size_bytes);
    }

    #[test]
    fn dry_run_reports_and_writes_nothing() {
        let dir = std::env::temp_dir().join(format!("noflash-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let iso_path = dir.join("t.iso");
        fs::write(&iso_path, testing::image("ARCH", true, false)).unwrap();
        let target = dir.join("target");

        let iso = IsoUnpacker.inspect(&iso_path).unwrap();
        let events = Mutex::new(Vec::new());
        let sink = |e: ProgressEvent| events.lock().unwrap().push(e);
        IsoUnpacker.extract(&iso, &target, "ARCH", None, ExecutionMode::DryRun, &sink, &CancelToken::new()).unwrap();

        assert!(!target.exists());
        let events = events.into_inner().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events.last().unwrap().done, 10);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copy_tree_copies_into_temp_dir() {
        let dir = std::env::temp_dir().join(format!("noflash-copy-{}", std::process::id()));
        let src = dir.join("src");
        fs::create_dir_all(src.join("EFI/BOOT")).unwrap();
        fs::write(src.join("EFI/BOOT/BOOTX64.EFI"), b"abc").unwrap();
        let mut done = 0;
        copy_tree(&src, &dir.join("dst"), 3, &mut done, &noflash_core::progress::NoProgress, &CancelToken::new())
            .unwrap();
        assert_eq!(fs::read(dir.join("dst/EFI/BOOT/BOOTX64.EFI")).unwrap(), b"abc");
        assert_eq!(done, 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copy_tree_follows_only_file_links_inside_the_tree() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("noflash-links-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = dir.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("real.txt"), b"abc").unwrap();
        fs::write(dir.join("outside.txt"), b"secret").unwrap();
        symlink("real.txt", src.join("link.txt")).unwrap();
        symlink("sub", src.join("dirlink")).unwrap();
        symlink("missing", src.join("dangling")).unwrap();
        symlink(dir.join("outside.txt"), src.join("escape.txt")).unwrap();
        let mut done = 0;
        copy_tree(&src, &dir.join("dst"), 3, &mut done, &noflash_core::progress::NoProgress, &CancelToken::new()).unwrap();
        assert_eq!(fs::read(dir.join("dst/link.txt")).unwrap(), b"abc");
        assert_eq!(fs::read(dir.join("dst/real.txt")).unwrap(), b"abc");
        assert!(!dir.join("dst/dirlink").exists());
        assert!(!dir.join("dst/dangling").exists());
        assert!(!dir.join("dst/escape.txt").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
