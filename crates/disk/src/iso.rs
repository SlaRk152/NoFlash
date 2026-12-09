use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use noflash_core::iso::{BootMethod, IsoExtractor, IsoImage, IsoKind};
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
    let largest = if udf_only {
        size_bytes
    } else if nixos {
        // The store is not unpacked, but the whole image is copied as one file.
        let rest = vol.entries.iter().filter(|e| !e.is_dir && !is_store(e)).map(|e| e.size).max().unwrap_or(0);
        rest.max(size_bytes)
    } else {
        vol.entries.iter().filter(|e| !e.is_dir).map(|e| e.size).max().unwrap_or(0)
    };
    let boot_method = if nixos {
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
    }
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
        mode: ExecutionMode,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<()> {
        if iso.largest_file_bytes > FAT32_MAX_FILE {
            return Err(Error::Unsupported(sizing::too_big_for_fat32(iso.largest_file_bytes)));
        }
        match mode {
            ExecutionMode::DryRun => dry_run(iso, target_label, progress, cancel),
            ExecutionMode::Real => real::extract(iso, target_root, target_label, progress, cancel),
        }
    }
}

/// Walks the image and reports what would be copied. Writes nothing.
fn dry_run(iso: &IsoImage, new_label: &str, progress: &dyn ProgressSink, cancel: &CancelToken) -> Result<()> {
    let vol = iso9660::read_file(&iso.path)?;
    let nixos = iso.boot_method.is_nixos();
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
                .with_message(format!("Would copy {}", e.path)),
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
    copy_dir(&root, from, to, skip, total, done, progress, cancel)
}

/// What `extract` does once the image's files are readable at `src`: unpack them and, for
/// a NixOS image, add the image itself and the boot parameters that use it.
fn install_files(
    iso: &IsoImage,
    src: &Path,
    target: &Path,
    label: &str,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<()> {
    let mut done = 0;
    if iso.boot_method.is_nixos() {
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
        if meta.is_dir() {
            copy_dir(root, &src, &dst, None, total, done, progress, cancel)?;
        } else if meta.is_file() {
            copy_file(&src, &dst, total, done, progress, cancel)?;
        } else if meta.file_type().is_symlink() {
            // Follow only links to regular files that stay inside the image.
            let inside = fs::canonicalize(&src).ok().filter(|t| t.starts_with(root));
            if let Some(target) = inside.filter(|t| t.is_file()) {
                copy_file(&target, &dst, total, done, progress, cancel)?;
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
    pub fn extract(iso: &IsoImage, target: &Path, label: &str, progress: &dyn ProgressSink, cancel: &CancelToken) -> Result<()> {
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
                install_files(iso, Path::new(&format!("{l}:\\")), target, label, progress, cancel)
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
    pub fn extract(iso: &IsoImage, target: &Path, label: &str, progress: &dyn ProgressSink, cancel: &CancelToken) -> Result<()> {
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
        let result = install_files(iso, &dir, target, label, progress, cancel)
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

    pub fn extract(_: &IsoImage, _: &Path, _: &str, _: &dyn ProgressSink, _: &CancelToken) -> Result<()> {
        Err(Error::Unsupported("extracting is only implemented on Windows and Linux".into()))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::Mutex;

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
        };
        let target = dir.join("target");
        install_files(&iso, &src, &target, "NIXOS", &noflash_core::progress::NoProgress, &CancelToken::new()).unwrap();
        assert!(!target.join("nix-store.squashfs").exists());
        assert_eq!(fs::read_to_string(target.join("README")).unwrap(), "hi");
        assert_eq!(fs::read_to_string(target.join(NIXOS_ISO_NAME)).unwrap(), "WHOLE-IMAGE");
        let cfg = fs::read_to_string(target.join("EFI/BOOT/grub.cfg")).unwrap();
        assert!(cfg.contains("rd.systemd.mount-extra=LABEL=NIXOS:/sysroot/noflash:vfat:ro"));
        assert!(!cfg.contains("${isoboot}") && !cfg.contains("nixos-minimal"));
        fs::remove_dir_all(&dir).unwrap();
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
        IsoUnpacker.extract(&iso, &target, "ARCH", ExecutionMode::DryRun, &sink, &CancelToken::new()).unwrap();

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
