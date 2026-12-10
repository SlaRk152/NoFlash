//! The system check: turns answers from the core services into plain-English items.

use noflash_core::boot::SecureBootState;
use noflash_core::iso::{IsoImage, IsoKind};
use noflash_core::Error;

use super::platform;
use super::services_ref::Services;
use super::util::{describe_error, format_bytes};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Warn,
    Fail,
    Unknown,
    /// The module behind this check is not implemented yet.
    NotAvailable,
}

#[derive(Debug, Clone)]
pub struct CheckItem {
    pub title: &'static str,
    pub status: Status,
    pub detail: String,
}

impl CheckItem {
    fn new(title: &'static str, status: Status, detail: impl Into<String>) -> Self {
        Self { title, status, detail: detail.into() }
    }

    /// Maps an error from a service into an item.
    fn from_error(title: &'static str, err: &Error) -> Self {
        match err {
            Error::NotImplemented(_) => Self::new(
                title,
                Status::NotAvailable,
                "Not available yet. This check is not part of this build, so NoFlash cannot tell.",
            ),
            other => Self::new(title, Status::Unknown, describe_error(other)),
        }
    }
}

/// True when nothing blocks the install.
pub fn can_continue(items: &[CheckItem]) -> bool {
    !items.is_empty() && items.iter().all(|i| i.status != Status::Fail)
}

/// True when the administrator check failed (real mode without rights).
pub fn needs_admin(items: &[CheckItem]) -> bool {
    items.iter().any(|i| i.title == platform::ADMIN_TITLE && i.status == Status::Fail)
}

const FAT32_LIMIT: u64 = 4 * 1024 * 1024 * 1024;
const SPACE_MARGIN: u64 = 512 * 1024 * 1024;

pub fn run(s: &Services, isos: &[IsoImage]) -> Vec<CheckItem> {
    let mut items = Vec::new();

    items.push(if crate::elevate::is_elevated() {
        CheckItem::new(
            platform::ADMIN_TITLE,
            Status::Pass,
            platform::pick("NoFlash runs with administrator rights.", "NoFlash runs with root rights."),
        )
    } else if s.mode == noflash_core::ExecutionMode::Real {
        CheckItem::new(
            platform::ADMIN_TITLE,
            Status::Fail,
            platform::pick(
                "Real mode changes disks and the boot menu, which needs administrator rights.",
                "Real mode changes disks and the boot menu, which needs root rights.",
            ),
        )
    } else {
        CheckItem::new(
            platform::ADMIN_TITLE,
            Status::Warn,
            platform::pick(
                "Not needed for practice mode. Real mode needs administrator rights.",
                "Not needed for practice mode. Real mode needs root rights.",
            ),
        )
    });

    items.push(match s.boot.is_uefi() {
        Ok(true) => CheckItem::new("UEFI boot mode", Status::Pass, "This computer starts in UEFI mode, which NoFlash needs."),
        Ok(false) => CheckItem::new(
            "UEFI boot mode",
            Status::Fail,
            "This computer starts in legacy BIOS mode. NoFlash can only set a one-time UEFI boot entry.",
        ),
        Err(e) => CheckItem::from_error("UEFI boot mode", &e),
    });

    items.push(match s.boot.secure_boot() {
        Ok(SecureBootState::Off) => CheckItem::new("Secure Boot", Status::Pass, "Secure Boot is off, any installer can start."),
        Ok(SecureBootState::On) => CheckItem::new(
            "Secure Boot",
            Status::Warn,
            "Secure Boot is on. Most mainstream Linux installers support it, but some will refuse to start. You can turn it off in firmware settings if that happens.",
        ),
        Ok(SecureBootState::Unknown) => CheckItem::new(
            "Secure Boot",
            Status::Unknown,
            "NoFlash could not read the Secure Boot state. The installer may or may not start.",
        ),
        Err(e) => CheckItem::from_error("Secure Boot", &e),
    });

    if platform::LINUX {
        linux_volume_items(s, isos, &mut items);
    } else {
        windows_volume_items(s, isos, &mut items);
    }

    items.push(image_type(isos));
    items.push(uefi_check(isos));
    items.push(fat32_check(isos));
    items.extend(label_check(isos));

    items
}

fn windows_volume_items(s: &Services, isos: &[IsoImage], items: &mut Vec<CheckItem>) {
    match s.disk.system_volume() {
        Ok(v) => {
            let name = v.drive_letter.map(|c| format!("{c}:")).unwrap_or_else(|| "System drive".into());
            let fs = v.filesystem.clone().unwrap_or_else(|| "unknown file system".into());
            let fs_status = if fs.eq_ignore_ascii_case("ntfs") { Status::Pass } else { Status::Warn };
            items.push(CheckItem::new(
                "System drive",
                fs_status,
                format!(
                    "Windows runs from {name} ({fs}), {} in total, {} free. NoFlash shrinks this drive to make room.",
                    format_bytes(v.size_bytes),
                    format_bytes(v.free_bytes)
                ),
            ));
            items.push(if v.bitlocker_on {
                CheckItem::new(
                    "BitLocker",
                    Status::Warn,
                    "BitLocker is on. NoFlash will suspend it for one restart so Windows does not ask for the recovery key. It turns back on automatically.",
                )
            } else {
                CheckItem::new("BitLocker", Status::Pass, "The system drive is not encrypted with BitLocker.")
            });
            let available = v.max_shrink_bytes.unwrap_or(v.free_bytes);
            let needed: u64 = isos.iter().map(|i| i.size_bytes + SPACE_MARGIN).sum();
            items.push(if available >= needed {
                CheckItem::new(
                    "Free space",
                    Status::Pass,
                    format!("Windows can free {} and the installer needs about {}.", format_bytes(available), format_bytes(needed)),
                )
            } else {
                CheckItem::new(
                    "Free space",
                    Status::Fail,
                    format!(
                        "Windows can free only {}, but about {} is needed. Delete files or run Disk Cleanup, then check again.",
                        format_bytes(available),
                        format_bytes(needed)
                    ),
                )
            });
        }
        Err(e) => {
            items.push(CheckItem::from_error("System drive", &e));
            items.push(CheckItem::from_error("BitLocker", &e));
            items.push(CheckItem::from_error("Free space", &e));
        }
    }
}

/// Linux: what root is made of, and where the room for the partitions comes from.
fn linux_volume_items(s: &Services, isos: &[IsoImage], items: &mut Vec<CheckItem>) {
    match s.disk.system_volume() {
        Ok(v) => {
            let fs = v.filesystem.clone().unwrap_or_else(|| "unknown file system".into());
            let btrfs = fs.eq_ignore_ascii_case("btrfs");
            items.push(CheckItem::new(
                platform::SYSTEM_VOLUME,
                if btrfs { Status::Pass } else { Status::Warn },
                format!(
                    "Linux runs from / ({fs}), {} in total, {} free. {}",
                    format_bytes(v.size_bytes),
                    format_bytes(v.free_bytes),
                    if btrfs {
                        "A btrfs root can be shrunk while it runs, if the disk has no room left."
                    } else {
                        "This filesystem cannot be shrunk while it runs, so NoFlash needs unallocated space on the disk."
                    }
                ),
            ));
        }
        Err(e) => items.push(CheckItem::from_error(platform::SYSTEM_VOLUME, &e)),
    }
    items.push(match s.disk.plan(isos, s.mode) {
        Ok(plan) => {
            let total = plan.total_bytes();
            let v = &plan.source_volume;
            if platform::plan_shrinks_volume(v) {
                CheckItem::new(
                    "Free space",
                    Status::Pass,
                    format!(
                        "No unallocated space is big enough, so NoFlash will shrink the root btrfs (it can give up {}). The installer needs about {}.",
                        format_bytes(v.max_shrink_bytes.unwrap_or(0)),
                        format_bytes(total)
                    ),
                )
            } else {
                CheckItem::new(
                    "Free space",
                    Status::Pass,
                    format!(
                        "The disk has enough unallocated space. NoFlash will use about {} of it and shrink nothing.",
                        format_bytes(total)
                    ),
                )
            }
        }
        Err(e @ (Error::Unsupported(_) | Error::InsufficientSpace { .. } | Error::InvalidIso(_))) => {
            CheckItem::new("Free space", Status::Fail, describe_error(&e))
        }
        Err(e) => CheckItem::from_error("Free space", &e),
    });
}

fn names(isos: &[&IsoImage]) -> String {
    isos.iter().map(|i| super::util::file_name(&i.path)).collect::<Vec<_>>().join(", ")
}

fn image_type(isos: &[IsoImage]) -> CheckItem {
    let odd: Vec<&IsoImage> = isos.iter().filter(|i| i.kind != IsoKind::Linux).collect();
    if odd.is_empty() {
        return CheckItem::new(
            "Image type",
            Status::Pass,
            if isos.len() == 1 { "This looks like a Linux installer image." } else { "These look like Linux installer images." },
        );
    }
    let single = isos.len() == 1;
    let prefix = if single { String::new() } else { format!("{}: ", names(&odd)) };
    let windows = odd.iter().any(|i| i.kind == IsoKind::Windows);
    let detail = if windows {
        "This looks like a Windows image. It can work as a source, but Windows images often hold a file over 4 GiB."
    } else {
        "NoFlash does not recognise this image. It may still work if it can start in UEFI mode."
    };
    CheckItem::new("Image type", Status::Warn, format!("{prefix}{detail}"))
}

fn uefi_check(isos: &[IsoImage]) -> CheckItem {
    let bad: Vec<&IsoImage> = isos.iter().filter(|i| !i.uefi_bootable).collect();
    if bad.is_empty() {
        CheckItem::new("Image is UEFI-bootable", Status::Pass, "The image contains a UEFI boot loader (EFI/BOOT/BOOTX64.EFI).")
    } else {
        let prefix = if isos.len() == 1 { String::new() } else { format!("{}: ", names(&bad)) };
        CheckItem::new(
            "Image is UEFI-bootable",
            Status::Fail,
            format!("{prefix}The image has no UEFI boot loader, so the firmware could not start it from the new partition."),
        )
    }
}

/// A warning for images whose volume label FAT32 cannot hold: the boot menu is pointed at the
/// new label, but an image that looks for its own label from inside (NixOS) will not start.
fn label_check(isos: &[IsoImage]) -> Option<CheckItem> {
    let bad: Vec<&IsoImage> = isos
        .iter()
        // NixOS is started from a copy of the image; casper scans for its files; split images point
        // dracut at the data partition. None of them depends on the original label.
        .filter(|i| !i.boot_method.is_nixos() && !i.casper && i.data_bytes().is_none())
        .filter(|i| i.volume_label.as_deref().is_some_and(|l| !noflash_disk::windows::fits_fat_label(l)))
        .collect();
    let first = bad.first()?;
    let label = first.volume_label.as_deref().unwrap_or_default();
    let prefix = if isos.len() == 1 { String::new() } else { format!("{}: ", names(&bad)) };
    Some(CheckItem::new(
        "Volume label",
        Status::Warn,
        format!(
            "{prefix}This image is labelled {label}, which FAT32 cannot hold. NoFlash points the boot menu at the new label, but an image that looks for its own label from inside may not start."
        ),
    ))
}

fn fat32_check(isos: &[IsoImage]) -> CheckItem {
    let bad: Vec<&IsoImage> = isos.iter().filter(|i| i.largest_file_bytes >= FAT32_LIMIT).collect();
    let split: Vec<&IsoImage> = isos.iter().filter(|i| i.data_bytes().is_some()).collect();
    if bad.is_empty() && !split.is_empty() {
        let prefix = if isos.len() == 1 { String::new() } else { format!("{}: ", names(&split)) };
        let big = format_bytes(split.iter().filter_map(|i| i.data_bytes()).max().unwrap_or(0));
        CheckItem::new(
            "Fits on FAT32",
            Status::Pass,
            format!(
                "{prefix}The image holds files of 4 GiB or more, which FAT32 cannot store. NoFlash puts them on a second NTFS partition (about {big}) next to the FAT32 one."
            ),
        )
    } else if bad.is_empty() {
        let largest = isos.iter().map(|i| i.largest_file_bytes).max().unwrap_or(0);
        CheckItem::new(
            "Fits on FAT32",
            Status::Pass,
            format!("The largest file is {}, below the 4 GiB limit of FAT32.", format_bytes(largest)),
        )
    } else {
        let prefix = if isos.len() == 1 { String::new() } else { format!("{}: ", names(&bad)) };
        CheckItem::new(
            "Fits on FAT32",
            Status::Fail,
            format!(
                "{prefix}The image holds a file of {}. FAT32, which UEFI firmware can read, cannot store files of 4 GiB or more.",
                format_bytes(bad.iter().map(|i| i.largest_file_bytes).max().unwrap_or(0))
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(label: Option<&str>) -> IsoImage {
        IsoImage {
            path: "x.iso".into(),
            size_bytes: 1,
            volume_label: label.map(str::to_owned),
            kind: IsoKind::Linux,
            uefi_bootable: true,
            largest_file_bytes: 1,
            boot_method: Default::default(),
            casper: false,
        }
    }

    #[test]
    fn long_or_odd_labels_warn() {
        assert!(label_check(&[iso(Some("ARCH_202612")), iso(None)]).is_none());
        let w = label_check(&[iso(Some("some-long-label-26.11-x86_64"))]).unwrap();
        assert_eq!(w.status, Status::Warn);
        assert!(w.detail.contains("some-long-label-26.11-x86_64") && w.detail.contains("FAT32 cannot hold"));
        assert!(label_check(&[iso(Some("lower"))]).is_some());
        let mut ubuntu = iso(Some("Kubuntu 26.04.1 LTS amd64"));
        ubuntu.casper = true;
        assert!(label_check(&[ubuntu]).is_none());
        let mut split = iso(Some("Nobara-44-KDE"));
        split.boot_method = noflash_core::iso::BootMethod::SplitLive { flavor: noflash_core::iso::LiveFlavor::Dracut, data_bytes: 1 };
        assert!(label_check(&[split]).is_none());
        let mut nixos = iso(Some("nixos-minimal-26.11-x86_64"));
        nixos.boot_method = noflash_core::iso::BootMethod::NixosIsoFile { unpacked_bytes: 1 };
        assert!(label_check(&[nixos]).is_none());
    }
}
