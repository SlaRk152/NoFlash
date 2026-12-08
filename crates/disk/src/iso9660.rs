//! A small read-only ISO 9660 reader (with Joliet names) used to inspect images
//! and to walk them in dry runs. It does not read UDF; Windows ISOs are UDF-only
//! and are recognised by their UDF descriptors.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use noflash_core::{Error, Result};

pub const SECTOR: u64 = 2048;
const MAX_DEPTH: usize = 32;
const MAX_ENTRIES: usize = 500_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Path inside the image, `/`-separated, no leading slash.
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub label: Option<String>,
    /// UDF descriptors (BEA01/NSR02/NSR03) are present.
    pub has_udf: bool,
    pub joliet: bool,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Copy)]
struct DirRef {
    lba: u32,
    len: u32,
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::InvalidIso(msg.into())
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

struct Reader<R> {
    inner: R,
    len: u64,
}

impl<R: Read + Seek> Reader<R> {
    fn read_at(&mut self, lba: u32, len: usize) -> Result<Vec<u8>> {
        let start = u64::from(lba) * SECTOR;
        if start + len as u64 > self.len {
            return Err(invalid("structure points past the end of the image"));
        }
        self.inner.seek(SeekFrom::Start(start))?;
        let mut buf = vec![0u8; len];
        self.inner.read_exact(&mut buf)?;
        Ok(buf)
    }
}

pub fn read_file(path: &Path) -> Result<Volume> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    read(file, len)
}

pub fn read<R: Read + Seek>(inner: R, len: u64) -> Result<Volume> {
    let mut r = Reader { inner, len };
    let mut primary: Option<(Option<String>, DirRef)> = None;
    let mut joliet: Option<DirRef> = None;
    let mut has_udf = false;
    let mut terminated = false;

    for lba in 16..64u32 {
        if (u64::from(lba) + 1) * SECTOR > len {
            break;
        }
        let d = r.read_at(lba, SECTOR as usize)?;
        if terminated && !matches!(&d[1..6], b"BEA01" | b"NSR02" | b"NSR03" | b"TEA01") {
            break;
        }
        match &d[1..6] {
            b"CD001" if terminated => break,
            b"CD001" => match d[0] {
                1 if primary.is_none() => {
                    let label = String::from_utf8_lossy(&d[40..72]).trim().to_owned();
                    let root = DirRef { lba: le32(&d[158..162]), len: le32(&d[166..170]) };
                    primary = Some(((!label.is_empty()).then_some(label), root));
                }
                2 if joliet.is_none() && matches!(&d[88..91], b"%/@" | b"%/C" | b"%/E") => {
                    joliet = Some(DirRef { lba: le32(&d[158..162]), len: le32(&d[166..170]) });
                }
                // Set terminator: what follows is data, not descriptors. UDF
                // descriptors come right after it, so keep scanning only for those.
                255 => terminated = true,
                _ => {}
            },
            b"BEA01" | b"NSR02" | b"NSR03" => has_udf = true,
            b"TEA01" => break,
            _ => {}
        }
    }

    let (label, root) = primary.ok_or_else(|| invalid("no ISO 9660 primary volume descriptor"))?;
    let use_joliet = joliet.is_some();
    let mut entries = Vec::new();
    walk(&mut r, joliet.unwrap_or(root), use_joliet, "", 0, &mut entries)?;
    Ok(Volume { label, has_udf, joliet: use_joliet, entries })
}

fn decode_name(raw: &[u8], joliet: bool) -> String {
    let name = if joliet {
        let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    };
    let name = name.split(';').next().unwrap_or_default();
    let name = if joliet { name } else { name.trim_end_matches('.') };
    name.to_owned()
}

fn walk<R: Read + Seek>(
    r: &mut Reader<R>,
    dir: DirRef,
    joliet: bool,
    prefix: &str,
    depth: usize,
    out: &mut Vec<Entry>,
) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(invalid("directories nested too deep"));
    }
    let data = r.read_at(dir.lba, dir.len as usize)?;
    let mut pos = 0usize;
    let mut subdirs = Vec::new();
    // Multi-extent files: sizes of the parts of the current file so far.
    let mut pending: Option<(String, u64)> = None;

    while pos < data.len() {
        let rec_len = data[pos] as usize;
        if rec_len == 0 {
            // Records never cross a sector; continue at the next one.
            pos = (pos / SECTOR as usize + 1) * SECTOR as usize;
            continue;
        }
        if rec_len < 34 || pos + rec_len > data.len() {
            return Err(invalid("broken directory record"));
        }
        let rec = &data[pos..pos + rec_len];
        pos += rec_len;

        let name_len = rec[32] as usize;
        if 33 + name_len > rec.len() {
            return Err(invalid("broken directory record name"));
        }
        let raw_name = &rec[33..33 + name_len];
        if raw_name == [0] || raw_name == [1] {
            continue; // "." and ".."
        }
        let flags = rec[25];
        let extent = DirRef { lba: le32(&rec[2..6]), len: le32(&rec[10..14]) };
        let name = decode_name(raw_name, joliet);
        let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };

        if flags & 0x02 != 0 {
            out.push(Entry { path: path.clone(), size: 0, is_dir: true });
            subdirs.push((path, extent));
        } else {
            let size = u64::from(extent.len) + pending.take().map_or(0, |(_, s)| s);
            if flags & 0x80 != 0 {
                pending = Some((path, size));
            } else {
                out.push(Entry { path, size, is_dir: false });
            }
        }
        if out.len() > MAX_ENTRIES {
            return Err(invalid("too many files"));
        }
    }

    for (path, extent) in subdirs {
        walk(r, extent, joliet, &path, depth + 1, out)?;
    }
    Ok(())
}

/// Builds tiny ISO images in memory for tests.
#[cfg(test)]
pub(crate) mod testing {
    use super::SECTOR;

    fn record(name: &[u8], lba: u32, len: u32, dir: bool) -> Vec<u8> {
        let mut r = vec![0u8; 33];
        r[2..6].copy_from_slice(&lba.to_le_bytes());
        r[6..10].copy_from_slice(&lba.to_be_bytes());
        r[10..14].copy_from_slice(&len.to_le_bytes());
        r[14..18].copy_from_slice(&len.to_be_bytes());
        r[25] = if dir { 2 } else { 0 };
        r[32] = name.len() as u8;
        r.extend_from_slice(name);
        if r.len() % 2 == 1 {
            r.push(0);
        }
        r[0] = r.len() as u8;
        r
    }

    fn dir(lba: u32, parent: u32, children: &[Vec<u8>]) -> Vec<u8> {
        let mut d = record(&[0], lba, SECTOR as u32, true);
        d.extend(record(&[1], parent, SECTOR as u32, true));
        for c in children {
            d.extend_from_slice(c);
        }
        d
    }

    /// Layout: 16 PVD, 17 terminator (or UDF BEA01 when `udf`), 18 root,
    /// 19 EFI, 20 EFI/BOOT, 21 file data.
    pub fn image(label: &str, with_efi: bool, udf: bool) -> Vec<u8> {
        let mut img = vec![0u8; 22 * SECTOR as usize];
        let put = |img: &mut Vec<u8>, lba: usize, bytes: &[u8]| {
            let s = lba * SECTOR as usize;
            img[s..s + bytes.len()].copy_from_slice(bytes);
        };

        let mut pvd = vec![0u8; SECTOR as usize];
        pvd[0] = 1;
        pvd[1..6].copy_from_slice(b"CD001");
        let mut l = [b' '; 32];
        l[..label.len()].copy_from_slice(label.as_bytes());
        pvd[40..72].copy_from_slice(&l);
        let root = record(&[0], 18, SECTOR as u32, true);
        pvd[156..156 + root.len()].copy_from_slice(&root);
        put(&mut img, 16, &pvd);

        let mut term = vec![0u8; 7];
        if udf {
            term[1..6].copy_from_slice(b"BEA01");
        } else {
            term[0] = 255;
            term[1..6].copy_from_slice(b"CD001");
        }
        put(&mut img, 17, &term);

        let mut root_children = vec![record(b"README.TXT;1", 21, 5, false)];
        if with_efi {
            root_children.push(record(b"EFI", 19, SECTOR as u32, true));
        }
        put(&mut img, 18, &dir(18, 18, &root_children));
        put(&mut img, 19, &dir(19, 18, &[record(b"BOOT", 20, SECTOR as u32, true)]));
        put(&mut img, 20, &dir(20, 19, &[record(b"BOOTX64.EFI;1", 21, 5, false)]));
        put(&mut img, 21, b"hello");
        img
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn reads_label_and_tree() {
        let img = testing::image("ARCH_202612", true, false);
        let v = read(Cursor::new(&img), img.len() as u64).unwrap();
        assert_eq!(v.label.as_deref(), Some("ARCH_202612"));
        assert!(!v.has_udf);
        let paths: Vec<_> = v.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["README.TXT", "EFI", "EFI/BOOT", "EFI/BOOT/BOOTX64.EFI"]);
        assert_eq!(v.entries[3].size, 5);
    }

    #[test]
    fn ignores_descriptors_after_terminator() {
        // Regression: Arch ISOs have descriptor-like data after the set terminator.
        let mut img = testing::image("ARCH", true, false);
        let s = 21 * SECTOR as usize;
        img[s] = 2;
        img[s + 1..s + 6].copy_from_slice(b"CD001");
        img[s + 88..s + 91].copy_from_slice(b"%/E");
        img[s + 158..s + 162].copy_from_slice(&20u32.to_le_bytes());
        img[s + 166..s + 170].copy_from_slice(&(SECTOR as u32).to_le_bytes());
        let v = read(Cursor::new(&img), img.len() as u64).unwrap();
        assert!(!v.joliet);
        assert!(v.entries.iter().any(|e| e.path == "EFI/BOOT/BOOTX64.EFI"));
    }

    #[test]
    fn detects_udf() {
        let img = testing::image("CCCOMA_X64FRE", false, true);
        let v = read(Cursor::new(&img), img.len() as u64).unwrap();
        assert!(v.has_udf);
    }

    #[test]
    fn rejects_garbage_and_truncation() {
        let junk = vec![0u8; 40 * SECTOR as usize];
        assert!(read(Cursor::new(&junk), junk.len() as u64).is_err());
        let img = testing::image("X", true, false);
        let cut = &img[..20 * SECTOR as usize];
        assert!(read(Cursor::new(cut), cut.len() as u64).is_err());
    }
}
