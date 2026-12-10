//! After unpacking: point boot loader configs at the new partition's label.
//!
//! Live images often find their files by volume label (`archisolabel=ARCH_202612`,
//! `root=live:CDLABEL=Fedora-WS-Live-45`, `misolabel=...`, `search --label ...`).
//! FAT32 labels are at most 11 upper-case characters, so when the ISO label does
//! not fit, the partition gets another label and these references must follow.

use std::fs;
use std::path::{Path, PathBuf};

use noflash_core::Result;

/// Config files larger than this are not boot loader configs.
const MAX_CONFIG: u64 = 1024 * 1024;
const MAX_DEPTH: usize = 8;

fn is_config(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    let in_entries = path.parent().and_then(Path::file_name).is_some_and(|n| n.eq_ignore_ascii_case("entries"));
    matches!(ext.as_deref(), Some("cfg" | "conf")) || in_entries
}

fn replace_all(hay: &[u8], from: &[u8], to: &[u8]) -> Option<Vec<u8>> {
    if from.is_empty() || !hay.windows(from.len()).any(|w| w == from) {
        return None;
    }
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if hay[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    Some(out)
}

/// Replaces `iso_label` (also in its `\x20`-escaped form) with `new_label` in
/// boot loader config files under `root`. Returns the files changed.
pub fn retarget_labels(root: &Path, iso_label: &str, new_label: &str) -> Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    if iso_label.is_empty() || iso_label == new_label {
        return Ok(changed);
    }
    // GRUB configs spell a space in a label as the four characters `\x20`.
    let escaped = iso_label.replace(' ', "\\x20");
    let pairs: Vec<(&[u8], &[u8])> = if escaped != iso_label {
        vec![(escaped.as_bytes(), new_label.as_bytes()), (iso_label.as_bytes(), new_label.as_bytes())]
    } else {
        vec![(iso_label.as_bytes(), new_label.as_bytes())]
    };
    walk(root, 0, &pairs, &mut changed)?;
    Ok(changed)
}

/// Split dracut live images (Fedora, Nobara): the squashfs sits on the NTFS data partition,
/// so the kernel's `root=live:CDLABEL=<iso label>` and `root=live:LABEL=<iso label>` become
/// `root=live:LABEL=<data_label>`. Only those kernel parameters change: GRUB's
/// `search --label <iso label>` must keep finding the FAT32 partition (see
/// [`retarget_labels`], which has to run afterwards). Returns the files changed.
pub fn point_live_root_at(root: &Path, iso_label: Option<&str>, data_label: &str) -> Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    let Some(iso_label) = iso_label.filter(|l| !l.is_empty()) else { return Ok(changed) };
    let to = format!("root=live:LABEL={data_label}");
    // GRUB configs spell a space in a label as the four characters `\x20`.
    let escaped = iso_label.replace(' ', "\\x20");
    let mut from: Vec<String> = Vec::new();
    for spelled in [escaped.as_str(), iso_label] {
        for key in ["root=live:CDLABEL=", "root=live:LABEL="] {
            let candidate = format!("{key}{spelled}");
            if !from.contains(&candidate) {
                from.push(candidate);
            }
        }
    }
    let pairs: Vec<(&[u8], &[u8])> = from.iter().map(|f| (f.as_bytes(), to.as_bytes())).collect();
    walk(root, 0, &pairs, &mut changed)?;
    Ok(changed)
}

/// Whether a boot config line starts a casper (Ubuntu-style) live system.
fn is_casper_kernel_line(line: &str) -> bool {
    let first = line.split_whitespace().next().unwrap_or("");
    matches!(first, "linux" | "linuxefi" | "linux16" | "append" | "options" | "kernel")
        && (line.contains("/casper/") || line.contains("boot=casper"))
}

/// Appends `nopersistent` to the kernel line when it lacks it: without it, casper creates a
/// "writable" partition in any unallocated space of the disk it starts from. The word goes
/// before the `---` that ends the installer's own parameters, else at the end.
fn with_nopersistent(line: &str) -> Option<String> {
    let (body, eol) = match line.strip_suffix("\r\n") {
        Some(b) => (b, "\r\n"),
        None => match line.strip_suffix('\n') {
            Some(b) => (b, "\n"),
            None => (line, ""),
        },
    };
    if !is_casper_kernel_line(body) || body.split_whitespace().any(|w| w == "nopersistent") {
        return None;
    }
    let sep = body.match_indices(" ---").map(|(i, _)| i).find(|&i| body[i + 4..].is_empty() || body[i + 4..].starts_with(' '));
    let mut out = String::from(body);
    match sep {
        Some(i) => out.insert_str(i, " nopersistent"),
        None => out.push_str(" nopersistent"),
    }
    out.push_str(eol);
    Some(out)
}

/// Adds `nopersistent` to every casper kernel line of the boot loader configs under `root`,
/// so the live system never partitions the user's disk by itself. Returns the files changed.
pub fn add_nopersistent(root: &Path) -> Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    walk_casper(root, 0, &mut changed)?;
    Ok(changed)
}

fn walk_casper(dir: &Path, depth: usize, changed: &mut Vec<PathBuf>) -> Result<()> {
    if depth > MAX_DEPTH {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            walk_casper(&path, depth + 1, changed)?;
        } else if meta.is_file() && meta.len() <= MAX_CONFIG && is_config(&path) {
            let Ok(text) = String::from_utf8(fs::read(&path)?) else { continue };
            let mut touched = false;
            let new: String = text
                .split_inclusive('\n')
                .map(|l| match with_nopersistent(l) {
                    Some(n) => {
                        touched = true;
                        n
                    }
                    None => l.to_owned(),
                })
                .collect();
            if touched {
                fs::write(&path, new)?;
                changed.push(path);
            }
        }
    }
    Ok(())
}

/// The kernel parameters that make the NixOS initrd loop-mount `/nixos.iso` from the
/// NoFlash partition (labelled `label`), so udev creates the by-label link the image
/// waits for. Replaces `${isoboot}` in NixOS boot configs.
pub fn nixos_isoboot(label: &str) -> String {
    format!(
        "rd.systemd.mount-extra=LABEL={label}:/sysroot/noflash:vfat:ro rd.systemd.mount-extra=/sysroot/noflash/nixos.iso:/sysroot/noflash-iso:iso9660:ro,loop,x-systemd.requires-mounts-for=/sysroot/noflash"
    )
}

/// Replaces `${isoboot}` in the boot loader configs under `root`. Returns the files changed.
pub fn set_nixos_isoboot(root: &Path, label: &str) -> Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    let value = nixos_isoboot(label);
    let pairs: Vec<(&[u8], &[u8])> = vec![(b"${isoboot}", value.as_bytes())];
    walk(root, 0, &pairs, &mut changed)?;
    Ok(changed)
}

fn walk(dir: &Path, depth: usize, pairs: &[(&[u8], &[u8])], changed: &mut Vec<PathBuf>) -> Result<()> {
    if depth > MAX_DEPTH {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        let path = entry.path();
        if meta.is_dir() {
            walk(&path, depth + 1, pairs, changed)?;
        } else if meta.is_file() && meta.len() <= MAX_CONFIG && is_config(&path) {
            let mut data = fs::read(&path)?;
            let mut touched = false;
            for (from, to) in pairs {
                if let Some(new) = replace_all(&data, from, to) {
                    data = new;
                    touched = true;
                }
            }
            if touched {
                fs::write(&path, &data)?;
                changed.push(path);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_in_nixos_isoboot() {
        let dir = std::env::temp_dir().join(format!("noflash-isoboot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("EFI/BOOT")).unwrap();
        fs::write(dir.join("EFI/BOOT/grub.cfg"), "linux /boot/bzImage init=/x ${isoboot} quiet\n").unwrap();
        let changed = set_nixos_isoboot(&dir, "NIXOS_ISO").unwrap();
        assert_eq!(changed.len(), 1);
        let text = fs::read_to_string(dir.join("EFI/BOOT/grub.cfg")).unwrap();
        assert_eq!(
            text,
            "linux /boot/bzImage init=/x rd.systemd.mount-extra=LABEL=NIXOS_ISO:/sysroot/noflash:vfat:ro rd.systemd.mount-extra=/sysroot/noflash/nixos.iso:/sysroot/noflash-iso:iso9660:ro,loop,x-systemd.requires-mounts-for=/sysroot/noflash quiet\n"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dracut_cmdline_goes_to_the_data_partition_and_search_stays_on_fat32() {
        let dir = std::env::temp_dir().join(format!("noflash-split-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("EFI/BOOT")).unwrap();
        fs::create_dir_all(dir.join("boot/grub2")).unwrap();
        fs::create_dir_all(dir.join("loader/entries")).unwrap();
        let grub = "search --no-floppy --set=root -l 'Nobara-44'\n\
                    menuentry 'Start Nobara-44' --class fedora {\n\
                    \tlinux /images/pxeboot/vmlinuz root=live:CDLABEL=Nobara-44 rd.live.image quiet\n\
                    \tinitrd /images/pxeboot/initrd.img\n}\n\
                    menuentry 'Test' {\n\tlinux /images/pxeboot/vmlinuz root=live:LABEL=Nobara-44 rd.live.check\n}\n";
        fs::write(dir.join("EFI/BOOT/grub.cfg"), grub).unwrap();
        fs::write(dir.join("boot/grub2/grub.cfg"), grub).unwrap();
        fs::write(dir.join("loader/entries/nobara.conf"), "options root=live:CDLABEL=Nobara-44 rd.live.image\n").unwrap();
        fs::write(dir.join("notes.txt"), "root=live:CDLABEL=Nobara-44").unwrap();

        // Kernel parameters first (as the extractor does), then the usual label retargeting.
        let changed = point_live_root_at(&dir, Some("Nobara-44"), "NOFLASH-DATA").unwrap();
        assert_eq!(changed.len(), 3);
        retarget_labels(&dir, "Nobara-44", "NOFLASH").unwrap();

        let want = "search --no-floppy --set=root -l 'NOFLASH'\n\
                    menuentry 'Start NOFLASH' --class fedora {\n\
                    \tlinux /images/pxeboot/vmlinuz root=live:LABEL=NOFLASH-DATA rd.live.image quiet\n\
                    \tinitrd /images/pxeboot/initrd.img\n}\n\
                    menuentry 'Test' {\n\tlinux /images/pxeboot/vmlinuz root=live:LABEL=NOFLASH-DATA rd.live.check\n}\n";
        assert_eq!(fs::read_to_string(dir.join("EFI/BOOT/grub.cfg")).unwrap(), want);
        assert_eq!(fs::read_to_string(dir.join("boot/grub2/grub.cfg")).unwrap(), want);
        assert_eq!(
            fs::read_to_string(dir.join("loader/entries/nobara.conf")).unwrap(),
            "options root=live:LABEL=NOFLASH-DATA rd.live.image\n"
        );
        // Not a boot config: untouched.
        assert_eq!(fs::read_to_string(dir.join("notes.txt")).unwrap(), "root=live:CDLABEL=Nobara-44");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dracut_cmdline_handles_escaped_spaces_and_a_label_that_already_fits() {
        let dir = std::env::temp_dir().join(format!("noflash-split2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("grub.cfg"), "search -l 'Fedora WS 45'\nlinux /vmlinuz root=live:CDLABEL=Fedora\\x20WS\\x2045 rd.live.image\n").unwrap();
        // The `\x20` spelling of the label is found; the plain `search -l` line is not touched.
        point_live_root_at(&dir, Some("Fedora WS 45"), "NOFLASH-DATA").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("grub.cfg")).unwrap(),
            "search -l 'Fedora WS 45'\nlinux /vmlinuz root=live:LABEL=NOFLASH-DATA rd.live.image\n"
        );
        // Same label for FAT32 and ISO: retargeting does nothing, the cmdline already moved.
        assert!(retarget_labels(&dir, "Fedora WS 45", "Fedora WS 45").unwrap().is_empty());
        // Without an ISO label there is nothing to find.
        assert!(point_live_root_at(&dir, None, "NOFLASH-DATA").unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn casper_kernel_lines_get_nopersistent() {
        let dir = std::env::temp_dir().join(format!("noflash-nopersist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("boot/grub")).unwrap();
        fs::create_dir_all(dir.join("isolinux")).unwrap();
        fs::write(
            dir.join("boot/grub/grub.cfg"),
            "menuentry \"Try\" {\n\tlinux\t/casper/vmlinuz  quiet splash ---\n\tinitrd\t/casper/initrd\n}\nmenuentry \"Safe\" {\n  linux /casper/vmlinuz boot=casper nomodeset\n}\nmenuentry \"Done\" {\n  linux /casper/vmlinuz nopersistent ---\n}\nlinux /vmlinuz root=/dev/sda1\n",
        )
        .unwrap();
        fs::write(dir.join("isolinux/txt.cfg"), "label live\r\n  append initrd=/casper/initrd.lz boot=casper quiet splash ---\r\n").unwrap();
        fs::write(dir.join("data.cfg.bin"), "linux /casper/vmlinuz\n").unwrap();
        let changed = add_nopersistent(&dir).unwrap();
        assert_eq!(changed.len(), 2, "{changed:?}");
        assert_eq!(
            fs::read_to_string(dir.join("boot/grub/grub.cfg")).unwrap(),
            "menuentry \"Try\" {\n\tlinux\t/casper/vmlinuz  quiet splash nopersistent ---\n\tinitrd\t/casper/initrd\n}\nmenuentry \"Safe\" {\n  linux /casper/vmlinuz boot=casper nomodeset nopersistent\n}\nmenuentry \"Done\" {\n  linux /casper/vmlinuz nopersistent ---\n}\nlinux /vmlinuz root=/dev/sda1\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join("isolinux/txt.cfg")).unwrap(),
            "label live\r\n  append initrd=/casper/initrd.lz boot=casper quiet splash nopersistent ---\r\n"
        );
        assert_eq!(fs::read_to_string(dir.join("data.cfg.bin")).unwrap(), "linux /casper/vmlinuz\n");
        // A second run changes nothing.
        assert!(add_nopersistent(&dir).unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rewrites_only_boot_configs() {
        let dir = std::env::temp_dir().join(format!("noflash-fixup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("loader/entries")).unwrap();
        fs::create_dir_all(dir.join("boot/grub")).unwrap();
        fs::write(dir.join("loader/entries/01-omarchy.conf"), "options archisolabel=OMARCHY_202612 quiet\n").unwrap();
        fs::write(dir.join("boot/grub/grub.cfg"), "search --label 'Fedora WS 45'\nroot=live:CDLABEL=Fedora\\x20WS\\x2045\n").unwrap();
        fs::write(dir.join("data.bin"), "OMARCHY_202612").unwrap();

        let a = retarget_labels(&dir, "OMARCHY_202612", "NOFLASH").unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(fs::read_to_string(dir.join("loader/entries/01-omarchy.conf")).unwrap(), "options archisolabel=NOFLASH quiet\n");
        assert_eq!(fs::read_to_string(dir.join("data.bin")).unwrap(), "OMARCHY_202612");

        retarget_labels(&dir, "Fedora WS 45", "NOFLASH").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("boot/grub/grub.cfg")).unwrap(),
            "search --label 'NOFLASH'\nroot=live:CDLABEL=NOFLASH\n"
        );
        assert!(retarget_labels(&dir, "NOFLASH", "NOFLASH").unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }
}
