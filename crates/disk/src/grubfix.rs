//! GRUB core images that cannot read FAT.
//!
//! Images built with manjaro-tools ("miso": Manjaro, Garuda, ...) boot UEFI from a
//! small GRUB core image, `/EFI/boot/bootx64.efi`, that has only the `iso9660` module
//! (and `fshelp`) built in. From a CD that is enough: GRUB reads `/boot/grub` from the
//! ISO 9660 volume it was started from. On the NoFlash partition the boot volume is
//! FAT32 (and a GPT partition), the core cannot read it, and the user lands in
//! `grub rescue>` with "unknown filesystem". The El Torito `efi.img` holds the very
//! same binary, so it offers no alternative.
//!
//! The ISO itself ships GRUB's loadable modules (`/boot/grub/x86_64-efi/*.mod`), so the
//! fix is to embed `fat`, `part_gpt` and `part_msdos` (and what they depend on) into the
//! core image's module area, which is what `grub-mkimage` would have done. The core
//! image is a PE file with a dedicated `mods` section that holds a `mimg` header and a
//! list of objects (ELF modules, the prefix, a config). The section is the last one
//! before `.reloc`, so the change is: append objects, grow the section, shift what
//! follows, fix the headers. Nothing is shipped by NoFlash; only files of the image are
//! used, and an image whose core already reads FAT is not touched.

use std::fs;
use std::path::{Path, PathBuf};

use noflash_core::Result;

/// The UEFI loader, relative to the root of the partition.
const LOADER: &str = "EFI/boot/bootx64.efi";
/// Where GRUB keeps its loadable modules, relative to the root of the partition.
const MODULE_DIR: &str = "boot/grub/x86_64-efi";
/// Modules the core image needs to read the NoFlash partition. The first two are
/// essential, the rest are added when the image has them.
const ESSENTIAL: &[&str] = &["fat", "part_gpt"];
const OPTIONAL: &[&str] = &["part_msdos"];

const MODS_MAGIC: u32 = 0x676d_696d; // "mimg"
const OBJ_ELF: u8 = 0;
const HEADER_LEN: usize = 24; // struct grub_module_info64
const OBJ_HEADER_LEN: usize = 8; // struct grub_module_header
const OBJ_ALIGN: usize = 8;

// ---------------------------------------------------------------- byte helpers

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}
fn put_u32(d: &mut [u8], o: usize, v: u32) {
    d[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put_u64(d: &mut [u8], o: usize, v: u64) {
    d[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn align_up(v: usize, a: usize) -> usize {
    v.div_ceil(a) * a
}

// ---------------------------------------------------------------- ELF modules

/// The NUL-separated strings of an ELF64 section of a GRUB module (`.modname`, `.moddeps`).
fn elf_strings(m: &[u8], wanted: &str) -> Option<Vec<String>> {
    if m.get(..4)? != b"\x7fELF" || *m.get(4)? != 2 || *m.get(5)? != 1 {
        return None;
    }
    let shoff = usize::try_from(u64_at(m, 0x28)?).ok()?;
    let entsize = usize::from(u16_at(m, 0x3A)?);
    let num = usize::from(u16_at(m, 0x3C)?);
    let strndx = usize::from(u16_at(m, 0x3E)?);
    if entsize < 0x40 || strndx >= num {
        return None;
    }
    let header = |i: usize| -> Option<(u32, usize, usize)> {
        let b = shoff.checked_add(i.checked_mul(entsize)?)?;
        Some((u32_at(m, b)?, usize::try_from(u64_at(m, b + 0x18)?).ok()?, usize::try_from(u64_at(m, b + 0x20)?).ok()?))
    };
    let (_, str_off, str_len) = header(strndx)?;
    let names = m.get(str_off..str_off.checked_add(str_len)?)?;
    for i in 0..num {
        let (name, off, len) = header(i)?;
        let n = names.get(name as usize..)?;
        let n = &n[..n.iter().position(|&c| c == 0)?];
        if n == wanted.as_bytes() {
            let body = m.get(off..off.checked_add(len)?)?;
            return Some(
                body.split(|&c| c == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect(),
            );
        }
    }
    Some(Vec::new())
}

fn module_name(m: &[u8]) -> Option<String> {
    elf_strings(m, ".modname")?.into_iter().next()
}

// ---------------------------------------------------------------- the PE core image

struct Section {
    header: usize,
    va: usize,
    virt: usize,
    raw_ptr: usize,
    raw_len: usize,
}

struct Pe {
    sections: Vec<Section>,
    /// Offset of the optional header.
    opt: usize,
    file_align: usize,
    sect_align: usize,
}

fn parse_pe(d: &[u8]) -> Option<Pe> {
    if d.get(..2)? != b"MZ" {
        return None;
    }
    let pe = usize::try_from(u32_at(d, 0x3c)?).ok()?;
    if d.get(pe..pe + 4)? != b"PE\0\0" || u16_at(d, pe + 4)? != 0x8664 {
        return None;
    }
    let count = usize::from(u16_at(d, pe + 6)?);
    let opt_size = usize::from(u16_at(d, pe + 20)?);
    let opt = pe + 24;
    if u16_at(d, opt)? != 0x20b {
        return None;
    }
    let sect_align = usize::try_from(u32_at(d, opt + 32)?).ok()?;
    let file_align = usize::try_from(u32_at(d, opt + 36)?).ok()?;
    if sect_align == 0 || file_align == 0 {
        return None;
    }
    // A signed image would be invalidated by any change.
    if u32_at(d, opt + 112 + 4 * 8 + 4)? != 0 {
        return None;
    }
    let table = opt + opt_size;
    let mut sections = Vec::new();
    for i in 0..count {
        let h = table + 40 * i;
        d.get(h..h + 40)?;
        sections.push(Section {
            header: h,
            va: usize::try_from(u32_at(d, h + 12)?).ok()?,
            virt: usize::try_from(u32_at(d, h + 8)?).ok()?,
            raw_ptr: usize::try_from(u32_at(d, h + 20)?).ok()?,
            raw_len: usize::try_from(u32_at(d, h + 16)?).ok()?,
        });
    }
    Some(Pe { sections, opt, file_align, sect_align })
}

fn section_name(d: &[u8], s: &Section) -> Vec<u8> {
    let n = &d[s.header..s.header + 8];
    n[..n.iter().position(|&c| c == 0).unwrap_or(8)].to_vec()
}

/// The embedded objects of a `mods` section: (type, offset in the section, length).
fn objects(mods: &[u8]) -> Option<Vec<(u8, usize, usize)>> {
    if u32_at(mods, 0)? != MODS_MAGIC {
        return None;
    }
    let offset = usize::try_from(u64_at(mods, 8)?).ok()?;
    let size = usize::try_from(u64_at(mods, 16)?).ok()?;
    if offset != HEADER_LEN || size < offset || size > mods.len() {
        return None;
    }
    let mut out = Vec::new();
    let mut at = offset;
    while at < size {
        let len = usize::try_from(u32_at(mods, at + 4)?).ok()?;
        if len < OBJ_HEADER_LEN || at + len > size {
            return None;
        }
        out.push((*mods.get(at)?, at, len));
        at += len;
    }
    Some(out)
}

/// Embeds `new_modules` (ELF module files, dependencies first) into the core image.
/// `None` if the image is not a GRUB core image with a `mods` section followed only by
/// ordinary sections.
fn embed(image: &[u8], new_modules: &[Vec<u8>]) -> Option<Vec<u8>> {
    let pe = parse_pe(image)?;
    let mods_idx = pe.sections.iter().position(|s| section_name(image, s) == b"mods")?;
    let mods = &pe.sections[mods_idx];
    let old_mods = image.get(mods.raw_ptr..mods.raw_ptr.checked_add(mods.raw_len)?)?;
    objects(old_mods)?;
    let used = usize::try_from(u64_at(old_mods, 16)?).ok()?;

    // Everything after `mods` must be sections that can simply move.
    let after: Vec<&Section> = pe.sections.iter().filter(|s| s.va > mods.va).collect();
    let tail_start = mods.raw_ptr + mods.raw_len;
    if after.iter().any(|s| s.raw_len > 0 && s.raw_ptr < tail_start) || pe.sections.iter().any(|s| s.raw_ptr > mods.raw_ptr && s.va < mods.va) {
        return None;
    }

    let mut blob = old_mods[..used].to_vec();
    for m in new_modules {
        let len = align_up(OBJ_HEADER_LEN + m.len(), OBJ_ALIGN);
        let at = blob.len();
        blob.resize(at + len, 0);
        blob[at] = OBJ_ELF;
        put_u32(&mut blob, at + 4, u32::try_from(len).ok()?);
        blob[at + OBJ_HEADER_LEN..at + OBJ_HEADER_LEN + m.len()].copy_from_slice(m);
    }
    let total = blob.len() as u64;
    put_u64(&mut blob, 16, total);

    let new_raw = align_up(blob.len(), pe.file_align).max(mods.raw_len);
    let new_virt = align_up(blob.len(), pe.sect_align).max(align_up(mods.virt, pe.sect_align));
    let d_raw = new_raw - mods.raw_len;
    let d_va = new_virt - align_up(mods.virt, pe.sect_align);
    blob.resize(new_raw, 0);

    let mut out = Vec::with_capacity(image.len() + d_raw);
    out.extend_from_slice(&image[..mods.raw_ptr]);
    out.extend_from_slice(&blob);
    out.extend_from_slice(&image[tail_start..]);

    // The `mods` section itself.
    let h = mods.header;
    put_u32(&mut out, h + 8, u32::try_from(new_virt).ok()?);
    put_u32(&mut out, h + 16, u32::try_from(new_raw).ok()?);
    // Sections behind it move.
    let old_end_va = mods.va + align_up(mods.virt, pe.sect_align);
    for s in &after {
        put_u32(&mut out, s.header + 12, u32::try_from(s.va + d_va).ok()?);
        if s.raw_len > 0 {
            put_u32(&mut out, s.header + 20, u32::try_from(s.raw_ptr + d_raw).ok()?);
        }
    }
    // Data directories that point behind it (the base relocations).
    let dirs = usize::try_from(u32_at(image, pe.opt + 108)?).ok()?.min(16);
    for i in 0..dirs {
        let at = pe.opt + 112 + 8 * i;
        let rva = usize::try_from(u32_at(image, at)?).ok()?;
        if rva >= old_end_va {
            put_u32(&mut out, at, u32::try_from(rva + d_va).ok()?);
        }
    }
    // SizeOfInitializedData, SizeOfImage; the checksum is not checked by UEFI.
    let init = usize::try_from(u32_at(image, pe.opt + 8)?).ok()?;
    put_u32(&mut out, pe.opt + 8, u32::try_from(init + d_raw).ok()?);
    let size_of_image = usize::try_from(u32_at(image, pe.opt + 56)?).ok()?;
    put_u32(&mut out, pe.opt + 56, u32::try_from(size_of_image + d_va).ok()?);
    put_u32(&mut out, pe.opt + 64, 0);
    Some(out)
}

/// Names of the ELF modules already embedded in the core image.
fn embedded_modules(image: &[u8]) -> Option<Vec<String>> {
    let pe = parse_pe(image)?;
    let s = pe.sections.iter().find(|s| section_name(image, s) == b"mods")?;
    let mods = image.get(s.raw_ptr..s.raw_ptr.checked_add(s.raw_len)?)?;
    let mut names = Vec::new();
    for (kind, at, len) in objects(mods)? {
        if kind == OBJ_ELF {
            names.extend(module_name(&mods[at + OBJ_HEADER_LEN..at + len]));
        }
    }
    Some(names)
}

/// What [`patch`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Patched {
    /// Not a GRUB core image, or it can read FAT already, or the image lacks the modules.
    NotNeeded,
    /// The new image and the names of the modules that were embedded.
    Yes(Vec<u8>, Vec<String>),
}

/// Embeds the FAT and partition modules that the core image lacks. `load` returns the
/// bytes of a module file by name.
pub fn patch(image: &[u8], load: &dyn Fn(&str) -> Option<Vec<u8>>) -> Patched {
    let Some(have) = embedded_modules(image) else { return Patched::NotNeeded };
    // Only a core image that carries a file system module and reads no FAT is a case.
    if have.iter().any(|n| n == "fat") || !have.iter().any(|n| n == "iso9660") {
        return Patched::NotNeeded;
    }
    let mut order: Vec<String> = Vec::new();
    let mut bytes: Vec<Vec<u8>> = Vec::new();
    // Adds a module after the modules it depends on; false if one cannot be found.
    fn add(name: &str, have: &[String], load: &dyn Fn(&str) -> Option<Vec<u8>>, order: &mut Vec<String>, bytes: &mut Vec<Vec<u8>>, depth: usize) -> bool {
        if have.iter().chain(order.iter()).any(|n| n == name) {
            return true;
        }
        let Some(m) = load(name) else { return false };
        if depth > 8 || module_name(&m).as_deref() != Some(name) {
            return false;
        }
        for dep in elf_strings(&m, ".moddeps").unwrap_or_default() {
            if !add(&dep, have, load, order, bytes, depth + 1) {
                return false;
            }
        }
        order.push(name.to_owned());
        bytes.push(m);
        true
    }
    for name in ESSENTIAL {
        if !add(name, &have, load, &mut order, &mut bytes, 0) {
            return Patched::NotNeeded;
        }
    }
    for name in OPTIONAL {
        let (mut o, mut b) = (order.clone(), bytes.clone());
        if add(name, &have, load, &mut o, &mut b, 0) {
            order = o;
            bytes = b;
        }
    }
    match embed(image, &bytes) {
        Some(new) => Patched::Yes(new, order),
        None => Patched::NotNeeded,
    }
}

// ---------------------------------------------------------------- on the partition

/// Finds `rel` (`/`-separated) under `root`, ignoring the case of each component.
fn find_ci(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for part in rel.split('/') {
        let hit = fs::read_dir(&cur).ok()?.filter_map(|e| e.ok()).find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?;
        cur = hit.path();
    }
    Some(cur)
}

/// If the unpacked image's `bootx64.efi` is a GRUB core image that cannot read FAT, embeds
/// the file system modules from the image's own module directory. Returns the names of
/// the embedded modules (empty when nothing was changed).
pub fn add_filesystem_modules(root: &Path) -> Result<Vec<String>> {
    let Some(loader) = find_ci(root, LOADER) else { return Ok(Vec::new()) };
    let Some(dir) = find_ci(root, MODULE_DIR) else { return Ok(Vec::new()) };
    let image = fs::read(&loader)?;
    let load = |name: &str| fs::read(dir.join(format!("{name}.mod"))).ok();
    match patch(&image, &load) {
        Patched::Yes(new, names) => {
            fs::write(&loader, new)?;
            Ok(names)
        }
        Patched::NotNeeded => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal ELF64 "module" with `.modname` and optionally `.moddeps`.
    pub(crate) fn elf_module(name: &str, deps: &[&str]) -> Vec<u8> {
        let mut names = b"\0.shstrtab\0.modname\0.moddeps\0".to_vec();
        let (n_shstr, n_modname, n_moddeps) = (1u32, 11u32, 20u32);
        let modname = format!("{name}\0").into_bytes();
        let moddeps: Vec<u8> = deps.iter().flat_map(|d| format!("{d}\0").into_bytes()).collect();
        let mut body = vec![0u8; 0x40];
        body[..4].copy_from_slice(b"\x7fELF");
        body[4] = 2;
        body[5] = 1;
        let off_modname = body.len();
        body.extend_from_slice(&modname);
        let off_moddeps = body.len();
        body.extend_from_slice(&moddeps);
        let off_names = body.len();
        body.append(&mut names);
        while body.len() % 8 != 0 {
            body.push(0);
        }
        let shoff = body.len();
        let sh = |name: u32, off: usize, len: usize| {
            let mut h = vec![0u8; 0x40];
            h[0..4].copy_from_slice(&name.to_le_bytes());
            h[0x18..0x20].copy_from_slice(&(off as u64).to_le_bytes());
            h[0x20..0x28].copy_from_slice(&(len as u64).to_le_bytes());
            h
        };
        body.extend(vec![0u8; 0x40]);
        body.extend(sh(n_shstr, off_names, 30));
        body.extend(sh(n_modname, off_modname, modname.len()));
        body.extend(sh(n_moddeps, off_moddeps, moddeps.len()));
        body[0x28..0x30].copy_from_slice(&(shoff as u64).to_le_bytes());
        body[0x3A..0x3C].copy_from_slice(&0x40u16.to_le_bytes());
        body[0x3C..0x3E].copy_from_slice(&4u16.to_le_bytes());
        body[0x3E..0x40].copy_from_slice(&1u16.to_le_bytes());
        body
    }

    fn put16(d: &mut [u8], o: usize, v: u16) {
        d[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }

    /// A PE image shaped like a `grub-mkimage` core: .text, .data, mods, .reloc.
    pub(crate) fn core_image(modules: &[Vec<u8>]) -> Vec<u8> {
        let mut mods = vec![0u8; HEADER_LEN];
        for m in modules {
            let len = align_up(OBJ_HEADER_LEN + m.len(), OBJ_ALIGN);
            let at = mods.len();
            mods.resize(at + len, 0);
            put_u32(&mut mods, at + 4, len as u32);
            mods[at + 8..at + 8 + m.len()].copy_from_slice(m);
        }
        let at = mods.len();
        mods.resize(at + 24, 0);
        mods[at] = 3;
        put_u32(&mut mods, at + 4, 24);
        mods[at + 8..at + 18].copy_from_slice(b"/boot/grub");
        put_u32(&mut mods, 0, MODS_MAGIC);
        put_u64(&mut mods, 8, HEADER_LEN as u64);
        let total = mods.len() as u64;
        put_u64(&mut mods, 16, total);
        let mods_len = align_up(mods.len(), 0x1000);

        let mut d = vec![0u8; 0x1000];
        d[..2].copy_from_slice(b"MZ");
        put_u32(&mut d, 0x3c, 0x80);
        d[0x80..0x84].copy_from_slice(b"PE\0\0");
        put16(&mut d, 0x84, 0x8664);
        put16(&mut d, 0x86, 4);
        put16(&mut d, 0x94, 240);
        let opt = 0x98;
        put16(&mut d, opt, 0x20b);
        put_u32(&mut d, opt + 32, 0x1000);
        put_u32(&mut d, opt + 36, 0x1000);
        put_u32(&mut d, opt + 108, 16);
        let text = 0x2000;
        let data = 0x2000;
        let reloc = 0x1000;
        put_u32(&mut d, opt + 8, (data + mods_len + reloc) as u32);
        put_u32(&mut d, opt + 56, (0x1000 + text + data + mods_len + reloc) as u32);
        put_u32(&mut d, opt + 112 + 8 * 5, (0x1000 + text + data + mods_len) as u32);
        put_u32(&mut d, opt + 112 + 8 * 5 + 4, reloc as u32);
        let table = opt + 240;
        let mut va = 0x1000;
        for (i, (name, len)) in [(&b".text"[..], text), (b".data", data), (b"mods", mods_len), (b".reloc", reloc)].iter().enumerate() {
            let h = table + 40 * i;
            d[h..h + name.len()].copy_from_slice(name);
            put_u32(&mut d, h + 8, *len as u32);
            put_u32(&mut d, h + 12, va as u32);
            put_u32(&mut d, h + 16, *len as u32);
            put_u32(&mut d, h + 20, va as u32);
            va += len;
        }
        d.extend(vec![0x11u8; text]);
        d.extend(vec![0x22u8; data]);
        let mut m = mods;
        m.resize(mods_len, 0);
        d.extend(m);
        d.extend(vec![0x33u8; reloc]);
        d
    }

    fn base_modules() -> Vec<Vec<u8>> {
        vec![elf_module("fshelp", &[]), elf_module("iso9660", &["fshelp"])]
    }

    fn source(name: &str) -> Option<Vec<u8>> {
        match name {
            "fat" => Some(elf_module("fat", &["fshelp"])),
            "part_gpt" => Some(elf_module("part_gpt", &[])),
            "part_msdos" => Some(elf_module("part_msdos", &[])),
            "exfat" => Some(elf_module("exfat", &[])),
            _ => None,
        }
    }

    #[test]
    fn reads_module_names_and_deps() {
        let m = elf_module("fat", &["fshelp", "other"]);
        assert_eq!(module_name(&m).as_deref(), Some("fat"));
        assert_eq!(elf_strings(&m, ".moddeps").unwrap(), vec!["fshelp", "other"]);
        assert_eq!(module_name(b"not an elf"), None);
    }

    #[test]
    fn embeds_fat_and_partition_modules() {
        let img = core_image(&base_modules());
        assert_eq!(embedded_modules(&img).unwrap(), vec!["fshelp", "iso9660"]);
        let Patched::Yes(new, names) = patch(&img, &source) else { panic!("not patched") };
        assert_eq!(names, vec!["fat", "part_gpt", "part_msdos"]);
        assert_eq!(embedded_modules(&new).unwrap(), vec!["fshelp", "iso9660", "fat", "part_gpt", "part_msdos"]);

        // Headers stay consistent and the sections behind `mods` moved with their data.
        let pe = parse_pe(&new).unwrap();
        let names: Vec<Vec<u8>> = pe.sections.iter().map(|s| section_name(&new, s)).collect();
        assert_eq!(names, vec![b".text".to_vec(), b".data".to_vec(), b"mods".to_vec(), b".reloc".to_vec()]);
        let (mods, reloc) = (&pe.sections[2], &pe.sections[3]);
        assert_eq!(mods.va % 0x1000, 0);
        assert_eq!(reloc.va, mods.va + mods.virt);
        assert_eq!(reloc.raw_ptr, mods.raw_ptr + mods.raw_len);
        assert_eq!(&new[reloc.raw_ptr..reloc.raw_ptr + reloc.raw_len], &vec![0x33u8; 0x1000][..]);
        assert_eq!(new.len(), reloc.raw_ptr + reloc.raw_len);
        assert_eq!(u32_at(&new, pe.opt + 112 + 8 * 5).unwrap() as usize, reloc.va);
        assert_eq!(u32_at(&new, pe.opt + 56).unwrap() as usize, reloc.va + reloc.virt);
        // The header's size covers every object; the prefix object is still there.
        let m = &new[mods.raw_ptr..mods.raw_ptr + mods.raw_len];
        let kinds: Vec<u8> = objects(m).unwrap().iter().map(|o| o.0).collect();
        assert_eq!(kinds, vec![0, 0, 3, 0, 0, 0]);
        assert!(new.windows(10).any(|w| w == b"/boot/grub"));
    }

    #[test]
    fn missing_dependency_means_no_change() {
        let img = core_image(&[elf_module("iso9660", &[])]);
        assert_eq!(patch(&img, &source), Patched::NotNeeded);
    }

    #[test]
    fn leaves_other_images_alone() {
        // Already reads FAT.
        let mut with_fat = base_modules();
        with_fat.push(elf_module("fat", &[]));
        assert_eq!(patch(&core_image(&with_fat), &source), Patched::NotNeeded);
        // Not a PE file, or a PE file without a mods section.
        assert_eq!(patch(b"MZ not a pe", &source), Patched::NotNeeded);
        assert_eq!(patch(&[0u8; 64], &source), Patched::NotNeeded);
        // The ISO does not ship the modules.
        assert_eq!(patch(&core_image(&base_modules()), &|_| None), Patched::NotNeeded);
        // Without the optional partition module the patch still applies.
        let only_essential = |n: &str| if n == "part_msdos" { None } else { source(n) };
        let Patched::Yes(_, names) = patch(&core_image(&base_modules()), &only_essential) else { panic!() };
        assert_eq!(names, vec!["fat", "part_gpt"]);
    }

    #[test]
    fn rejects_signed_images() {
        let mut img = core_image(&base_modules());
        let pe = parse_pe(&img).unwrap();
        put_u32(&mut img, pe.opt + 112 + 4 * 8, 0x5000);
        put_u32(&mut img, pe.opt + 112 + 4 * 8 + 4, 0x100);
        assert_eq!(patch(&img, &source), Patched::NotNeeded);
    }

    #[test]
    fn patches_the_loader_on_the_partition() {
        let dir = std::env::temp_dir().join(format!("noflash-grubfix-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("EFI/boot")).unwrap();
        fs::create_dir_all(dir.join("boot/grub/x86_64-efi")).unwrap();
        let before = core_image(&base_modules());
        fs::write(dir.join("EFI/boot/bootx64.efi"), &before).unwrap();
        for n in ["fat", "part_gpt", "part_msdos"] {
            fs::write(dir.join(format!("boot/grub/x86_64-efi/{n}.mod")), source(n).unwrap()).unwrap();
        }
        let names = add_filesystem_modules(&dir).unwrap();
        assert_eq!(names, vec!["fat", "part_gpt", "part_msdos"]);
        let after = fs::read(dir.join("EFI/boot/bootx64.efi")).unwrap();
        assert_ne!(after, before);
        // A second run finds nothing to do.
        assert!(add_filesystem_modules(&dir).unwrap().is_empty());
        assert_eq!(fs::read(dir.join("EFI/boot/bootx64.efi")).unwrap(), after);
        // An image without a loader is fine too.
        let empty = dir.join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(add_filesystem_modules(&empty).unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Manual check against a real image: `NOFLASH_GRUB_ROOT=<unpacked ISO root> NOFLASH_GRUB_OUT=<file>`.
    #[test]
    #[ignore]
    fn real_core_image() {
        let root = PathBuf::from(std::env::var("NOFLASH_GRUB_ROOT").unwrap());
        let out = std::env::var("NOFLASH_GRUB_OUT").unwrap();
        let loader = find_ci(&root, LOADER).unwrap();
        let dir = find_ci(&root, MODULE_DIR).unwrap();
        let image = fs::read(loader).unwrap();
        let load = |n: &str| fs::read(dir.join(format!("{n}.mod"))).ok();
        let Patched::Yes(new, names) = patch(&image, &load) else { panic!("not patched") };
        println!("embedded {names:?}");
        fs::write(out, new).unwrap();
    }
}
