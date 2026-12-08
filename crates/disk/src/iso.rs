use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use noflash_core::iso::{IsoExtractor, IsoImage, IsoKind};
use noflash_core::progress::{CancelToken, ProgressEvent, ProgressSink, Stage};
use noflash_core::{Error, ExecutionMode, Result};

use crate::iso9660::{self, Volume};
use crate::sizing::FAT32_MAX_FILE;

const UEFI_LOADER: &str = "efi/boot/bootx64.efi";
const LINUX_HINTS: &[&str] = &["boot/grub", "isolinux", "casper", "live", "arch", "liveos", "images/pxeboot"];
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

    // A UDF-only image hides its files from the ISO 9660 view. Windows x64 images are
    // UEFI-bootable, but we cannot see the size of install.wim, so assume the worst.
    let udf_only = vol.has_udf && files_only_readme;
    let largest = if udf_only {
        size_bytes
    } else {
        vol.entries.iter().filter(|e| !e.is_dir).map(|e| e.size).max().unwrap_or(0)
    };

    IsoImage {
        path: path.to_owned(),
        size_bytes,
        volume_label: vol.label.clone(),
        kind,
        uefi_bootable: has(UEFI_LOADER) || udf_only,
        largest_file_bytes: largest,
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
            return Err(Error::Unsupported(
                "the image has a file of 4 GiB or more, which FAT32 cannot hold".into(),
            ));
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
    let total: u64 = vol.entries.iter().map(|e| e.size).sum();
    if let Some(label) = iso.volume_label.as_deref() {
        if label != new_label {
            progress.report(ProgressEvent::new(Stage::Extracting).with_message(format!(
                "Would point boot configs from label {label} to {new_label}"
            )));
        }
    }
    let mut done = 0;
    for e in vol.entries.iter().filter(|e| !e.is_dir) {
        cancel.check()?;
        done += e.size;
        progress.report(
            ProgressEvent::new(Stage::Extracting)
                .with_progress(done, Some(total))
                .with_message(format!("Would copy {}", e.path)),
        );
    }
    Ok(())
}

/// Copies one directory tree with progress. Refuses to follow links.
pub(crate) fn copy_tree(
    from: &Path,
    to: &Path,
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
        if meta.is_dir() {
            copy_tree(&src, &dst, total, done, progress, cancel)?;
        } else if meta.is_file() {
            let mut input = fs::File::open(&src)?;
            let mut output = fs::File::create(&dst)?;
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
                    ProgressEvent::new(Stage::Extracting)
                        .with_progress(*done, Some(total))
                        .with_message(dst.display().to_string()),
                );
            }
            output.sync_all()?;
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
                let mut done = 0;
                copy_tree(Path::new(&format!("{l}:\\")), target, iso.size_bytes, &mut done, progress, cancel)
                    .and_then(|()| retarget(iso, target, label, progress))
            }
            None => Err(Error::InvalidIso("Windows could not mount the image".into())),
        };
        let unmounted = unmount();
        result.and(unmounted.map(|_| ()))
    }
}

#[cfg(not(windows))]
mod real {
    use super::*;

    pub fn extract(_: &IsoImage, _: &Path, _: &str, _: &dyn ProgressSink, _: &CancelToken) -> Result<()> {
        Err(Error::Unsupported("extracting is only implemented on Windows for now".into()))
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
}
