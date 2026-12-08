//! Parsing of checksum lists and hashing of files.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, Instant};

use noflash_core::distro::Checksum;
use noflash_core::progress::{CancelToken, ProgressEvent, ProgressSink, Stage};
use noflash_core::{Error, Result};
use sha2::{Digest, Sha256, Sha512};

/// Parses a checksum list. Understands the GNU form (`<hex>  <file>`, `<hex> *<file>`)
/// and the BSD form (`SHA256 (<file>) = <hex>`). Lines that are not checksums
/// (comments, PGP armor) are skipped. Only 64-digit (SHA-256) and 128-digit
/// (SHA-512) digests are accepted.
pub(crate) fn parse_checksum_list(text: &str) -> Vec<(String, Checksum)> {
    text.lines().filter_map(parse_line).collect()
}

/// Looks up the digest of `file_name` in a checksum list.
pub(crate) fn find_checksum(text: &str, file_name: &str) -> Option<Checksum> {
    parse_checksum_list(text).into_iter().find(|(f, _)| f == file_name).map(|(_, c)| c)
}

/// Like `find_checksum`, but also accepts a file that holds just one hex digest
/// (optionally followed by a file name that is not checked).
pub(crate) fn find_checksum_or_bare(text: &str, file_name: &str) -> Option<Checksum> {
    if let Some(c) = find_checksum(text, file_name) {
        return Some(c);
    }
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    make_checksum(first)
}

fn parse_line(line: &str) -> Option<(String, Checksum)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') || line.starts_with("-----") {
        return None;
    }
    // BSD form: "SHA256 (name) = hex"
    if let Some((head, hex)) = line.rsplit_once(" = ") {
        let (algo, rest) = head.split_once(' ')?;
        let name = rest.trim().strip_prefix('(')?.strip_suffix(')')?;
        let digest = make_checksum(hex.trim())?;
        let algo_ok = match &digest {
            Checksum::Sha256(_) => algo.eq_ignore_ascii_case("SHA256"),
            Checksum::Sha512(_) => algo.eq_ignore_ascii_case("SHA512"),
        };
        return algo_ok.then(|| (clean_name(name), digest));
    }
    // GNU form: "hex  name" or "hex *name"
    let (hex, rest) = line.split_once(char::is_whitespace)?;
    let digest = make_checksum(hex)?;
    let name = rest.trim_start().strip_prefix('*').unwrap_or_else(|| rest.trim_start());
    if name.is_empty() {
        return None;
    }
    Some((clean_name(name), digest))
}

fn clean_name(name: &str) -> String {
    name.strip_prefix("./").unwrap_or(name).to_string()
}

fn make_checksum(hex: &str) -> Option<Checksum> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        64 => Some(Checksum::Sha256(hex.to_ascii_lowercase())),
        128 => Some(Checksum::Sha512(hex.to_ascii_lowercase())),
        _ => None,
    }
}

pub(crate) fn digest_hex(c: &Checksum) -> &str {
    match c {
        Checksum::Sha256(h) | Checksum::Sha512(h) => h,
    }
}

/// Progress and cancellation bookkeeping for one or more passes over a file.
pub(crate) struct Meter<'a> {
    progress: &'a dyn ProgressSink,
    cancel: &'a CancelToken,
    done: Cell<u64>,
    total: Option<u64>,
    last: Cell<Instant>,
    message: Cell<&'static str>,
}

impl<'a> Meter<'a> {
    pub(crate) fn new(progress: &'a dyn ProgressSink, cancel: &'a CancelToken, total: Option<u64>) -> Self {
        Self {
            progress,
            cancel,
            done: Cell::new(0),
            total,
            last: Cell::new(Instant::now() - Duration::from_secs(1)),
            message: Cell::new("Verifying"),
        }
    }

    pub(crate) fn set_message(&self, m: &'static str) {
        self.message.set(m);
        self.emit();
    }

    fn emit(&self) {
        self.last.set(Instant::now());
        self.progress.report(
            ProgressEvent::new(Stage::Verifying)
                .with_progress(self.done.get(), self.total)
                .with_message(self.message.get()),
        );
    }

    pub(crate) fn finish(&self) {
        if let Some(t) = self.total {
            self.done.set(t);
        }
        self.emit();
    }

    fn add(&self, n: usize) {
        self.done.set(self.done.get() + n as u64);
        if self.last.get().elapsed() >= Duration::from_millis(100) {
            self.emit();
        }
    }
}

/// A reader that reports progress and aborts when cancelled.
pub(crate) struct MeteredReader<'a, R> {
    inner: R,
    meter: &'a Meter<'a>,
}

impl<'a, R> MeteredReader<'a, R> {
    pub(crate) fn new(inner: R, meter: &'a Meter<'a>) -> Self {
        Self { inner, meter }
    }
}

impl<R: Read> Read for MeteredReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.meter.cancel.is_cancelled() {
            // Not `Interrupted`: `read_to_end` and friends retry that kind forever.
            return Err(io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        self.meter.add(n);
        Ok(n)
    }
}

/// Hashes a file with the algorithm of `expected` and returns the lowercase hex digest.
pub(crate) fn hash_file(path: &Path, expected: &Checksum, meter: &Meter<'_>) -> Result<String> {
    let mut reader = MeteredReader::new(File::open(path)?, meter);
    let result = match expected {
        Checksum::Sha256(_) => hash_reader::<Sha256>(&mut reader),
        Checksum::Sha512(_) => hash_reader::<Sha512>(&mut reader),
    };
    match result {
        Ok(h) => Ok(h),
        Err(_) if meter.cancel.is_cancelled() => Err(Error::Cancelled),
        Err(e) => Err(Error::Io(e)),
    }
}

fn hash_reader<D: Digest>(reader: &mut impl Read) -> io::Result<String> {
    let mut hasher = D::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const H256: &str = "f8afaefe7db7f33017f6b510526f565867b4482977c68e8b2d3b6471f274f468";

    #[test]
    fn parses_gnu_text_and_binary_markers() {
        let text = format!("{H256}  a.iso\n{H256} *b.iso\n{} ./c.iso\n", H256.to_uppercase());
        let list = parse_checksum_list(&text);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].0, "a.iso");
        assert_eq!(list[1].0, "b.iso");
        assert_eq!(list[2], ("c.iso".to_string(), Checksum::Sha256(H256.to_string())));
    }

    #[test]
    fn parses_bsd_form_and_skips_armor() {
        let text = format!(
            "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n# F.iso: 12 bytes\nSHA256 (F.iso) = {H256}\n-----BEGIN PGP SIGNATURE-----\niQIz\n"
        );
        let list = parse_checksum_list(&text);
        assert_eq!(list, vec![("F.iso".to_string(), Checksum::Sha256(H256.to_string()))]);
    }

    #[test]
    fn rejects_bad_digests_and_mismatched_algorithm_names() {
        assert!(parse_checksum_list("abc  x.iso\n").is_empty());
        assert!(parse_checksum_list(&format!("{}zz  x.iso\n", &H256[..62])).is_empty());
        assert!(parse_checksum_list(&format!("SHA512 (x.iso) = {H256}\n")).is_empty());
        assert!(parse_checksum_list(&format!("{H256}\n")).is_empty());
    }

    #[test]
    fn sha512_is_recognised() {
        let h = "a".repeat(128);
        assert_eq!(find_checksum(&format!("{h}  x.iso"), "x.iso"), Some(Checksum::Sha512(h)));
        assert_eq!(find_checksum(&format!("{H256}  x.iso"), "y.iso"), None);
    }

    #[test]
    fn hashes_known_vectors() {
        let dir = std::env::temp_dir().join("noflash-hash-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("abc.bin");
        std::fs::write(&p, b"abc").unwrap();
        let cancel = CancelToken::new();
        let meter = Meter::new(&noflash_core::progress::NoProgress, &cancel, Some(3));
        let s256 = hash_file(&p, &Checksum::Sha256(String::new()), &meter).unwrap();
        assert_eq!(s256, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let s512 = hash_file(&p, &Checksum::Sha512(String::new()), &meter).unwrap();
        assert!(s512.starts_with("ddaf35a193617aba"));
        cancel.cancel();
        assert!(matches!(hash_file(&p, &Checksum::Sha256(String::new()), &meter), Err(Error::Cancelled)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
