//! HTTPS client plumbing and the resumable ISO downloader.
//!
//! TLS comes from the operating system (WinHTTP / SChannel on Windows), so no C
//! compiler or bundled crypto library is needed to build it.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use noflash_core::distro::{DistroRelease, Downloader};
use noflash_core::progress::{CancelToken, ProgressEvent, ProgressSink, Stage};
use noflash_core::{Error, Result};
use crate::transport::Transport;

const CHUNK: usize = 256 * 1024;
const MAX_ATTEMPTS: u32 = 4;
/// Upper bound for small text resources (checksum lists, signatures).
pub(crate) const MAX_SMALL_BODY: u64 = 4 * 1024 * 1024;

/// Creates the HTTPS client (SChannel via WinHTTP on Windows).
pub(crate) fn https_agent(read_timeout: Duration) -> Result<Transport> {
    Transport::new(read_timeout)
}

pub(crate) fn require_https(url: &str) -> Result<()> {
    if url.len() > 8 && url[..8].eq_ignore_ascii_case("https://") {
        Ok(())
    } else {
        Err(Error::Network(format!("refusing non-HTTPS URL: {url}")))
    }
}

/// Downloads a small resource (checksum list, signature) fully into memory.
pub(crate) fn fetch_small(agent: &Transport, url: &str) -> Result<Vec<u8>> {
    require_https(url)?;
    let resp = agent.get(url, None)?;
    if resp.status != 200 {
        return Err(Error::Network(format!("{url}: HTTP {}", resp.status)));
    }
    let mut body = Vec::new();
    resp.body
        .take(MAX_SMALL_BODY + 1)
        .read_to_end(&mut body)?;
    if body.len() as u64 > MAX_SMALL_BODY {
        return Err(Error::Network(format!("{url}: response is unexpectedly large")));
    }
    Ok(body)
}

/// HTTPS downloader with resume support.
///
/// Data goes to `<name>.part` first and is renamed to `<name>` only after the
/// whole body arrived. An existing `<name>.part` is resumed with a `Range`
/// request when the server allows it. An existing finished `<name>` is
/// replaced, never trusted: the caller must run the verifier on the result.
#[derive(Debug, Default)]
pub struct HttpDownloader;

impl Downloader for HttpDownloader {
    fn download(
        &self,
        release: &DistroRelease,
        dest_dir: &Path,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PathBuf> {
        require_https(&release.iso_url)?;
        let name = safe_file_name(&release.iso_file_name)?;
        fs::create_dir_all(dest_dir)?;
        let final_path = dest_dir.join(name);
        let part_path = dest_dir.join(format!("{name}.part"));
        let agent = https_agent(Duration::from_secs(30))?;

        let mut attempt = 0;
        loop {
            cancel.check()?;
            attempt += 1;
            match self.attempt(&agent, release, &part_path, progress, cancel)? {
                Outcome::Done => break,
                // Dropped connections keep the .part file; try again and resume.
                Outcome::Retry(_) if attempt < MAX_ATTEMPTS => {
                    std::thread::sleep(Duration::from_millis(500 * u64::from(attempt)));
                }
                Outcome::Retry(msg) => return Err(Error::Network(msg)),
            }
        }

        fs::rename(&part_path, &final_path)?;
        let size = fs::metadata(&final_path)?.len();
        progress.report(
            ProgressEvent::new(Stage::Downloading)
                .with_progress(size, Some(size))
                .with_message("Download finished"),
        );
        Ok(final_path)
    }
}

enum Outcome {
    Done,
    /// Transient failure; the `.part` file is kept (or was discarded) and a new attempt may follow.
    Retry(String),
}

impl HttpDownloader {
    fn attempt(
        &self,
        agent: &Transport,
        release: &DistroRelease,
        part_path: &Path,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<Outcome> {
        let url = release.iso_url.as_str();
        let mut have = fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);

        let resp = agent.get(url, (have > 0).then_some(have))?;
        let status = resp.status;
        let content_length = resp.content_length;

        let (append, total) = match status {
            200 => {
                // Server ignored the Range header (or there was nothing to resume): start over.
                have = 0;
                (false, content_length.or(release.size_bytes))
            }
            206 => {
                let range = resp.content_range.as_deref().and_then(parse_content_range);
                match range {
                    Some((start, total)) if start == have => (true, total.or(release.size_bytes)),
                    _ => {
                        let _ = fs::remove_file(part_path);
                        return Ok(Outcome::Retry(format!("{url}: unusable Content-Range")));
                    }
                }
            }
            416 => {
                // Range not satisfiable: the part file is either complete or garbage.
                let total = resp.content_range.as_deref().and_then(parse_content_range_total);
                if total == Some(have) {
                    return Ok(Outcome::Done);
                }
                let _ = fs::remove_file(part_path);
                return Ok(Outcome::Retry(format!("{url}: stale partial file discarded")));
            }
            other => return Err(Error::Network(format!("{url}: HTTP {other}"))),
        };

        let mut file = if append {
            OpenOptions::new().append(true).open(part_path)?
        } else {
            File::create(part_path)?
        };
        let mut reader = resp.body;
        let mut buf = vec![0u8; CHUNK];
        let mut done = have;
        let mut last_report = Instant::now() - Duration::from_secs(1);
        progress.report(ProgressEvent::new(Stage::Downloading).with_progress(done, total));

        loop {
            if cancel.is_cancelled() {
                file.flush()?;
                return Err(Error::Cancelled);
            }
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    let _ = file.flush();
                    return Ok(Outcome::Retry(format!("{url}: connection lost: {e}")));
                }
            };
            file.write_all(&buf[..n])?;
            done += n as u64;
            if last_report.elapsed() >= Duration::from_millis(100) {
                last_report = Instant::now();
                progress.report(ProgressEvent::new(Stage::Downloading).with_progress(done, total));
            }
        }
        file.flush()?;
        file.sync_all()?;
        drop(file);

        if let Some(total) = total {
            if done < total {
                return Ok(Outcome::Retry(format!(
                    "{url}: download incomplete ({done} of {total} bytes)"
                )));
            }
            if done > total {
                let _ = fs::remove_file(part_path);
                return Err(Error::Network(format!("{url}: server sent more data than announced")));
            }
        }
        Ok(Outcome::Done)
    }
}

/// Rejects names that could escape the destination directory.
fn safe_file_name(name: &str) -> Result<&str> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', ':', '\0']);
    if bad {
        Err(Error::Unsupported(format!("unsafe ISO file name: {name:?}")))
    } else {
        Ok(name)
    }
}

/// Parses `bytes START-END/TOTAL` into `(START, Some(TOTAL))`; `TOTAL` may be `*`.
fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let (start, _end) = range.split_once('-')?;
    let start = start.trim().parse().ok()?;
    let total = total.trim().parse().ok();
    Some((start, total))
}

/// Parses the `bytes */TOTAL` form sent with 416 responses.
fn parse_content_range_total(v: &str) -> Option<u64> {
    v.trim().strip_prefix("bytes")?.trim_start().strip_prefix("*/")?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_release(url: &str, file: &str) -> DistroRelease {
        DistroRelease {
            id: "x".into(),
            name: "X".into(),
            version: "1".into(),
            arch: noflash_core::distro::Arch::X86_64,
            iso_url: url.into(),
            iso_file_name: file.into(),
            checksum: None,
            unsigned_checksums_url: None,
            secure_boot: noflash_core::distro::SecureBootSupport::Unknown,
            signature: None,
            size_bytes: None,
            homepage: "https://example.org".into(),
            summary: String::new(),
        }
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(parse_content_range("bytes 100-199/1000"), Some((100, Some(1000))));
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((5, None)));
        assert_eq!(parse_content_range("items 1-2/3"), None);
        assert_eq!(parse_content_range_total("bytes */1234"), Some(1234));
        assert_eq!(parse_content_range_total("bytes 1-2/3"), None);
    }

    #[test]
    fn rejects_http_and_odd_urls() {
        assert!(require_https("https://example.org/a.iso").is_ok());
        assert!(require_https("http://example.org/a.iso").is_err());
        assert!(require_https("ftp://example.org/a.iso").is_err());
        assert!(require_https("https://").is_err());
    }

    #[test]
    fn file_names_cannot_escape() {
        assert!(safe_file_name("archlinux-x86_64.iso").is_ok());
        for bad in ["", "..", "a/b.iso", "a\\b.iso", "C:evil.iso"] {
            assert!(safe_file_name(bad).is_err(), "{bad}");
        }
    }

    /// Downloads a small official text file, fresh and resumed from a partial file.
    #[test]
    #[ignore = "network"]
    fn live_download_and_resume() {
        let mut release = test_release("https://pub.linuxmint.io/stable/22.3/sha256sum.txt", "sha256sum.txt");
        release.size_bytes = None;
        let dir = std::env::temp_dir().join("noflash-dl-live");
        let _ = fs::remove_dir_all(&dir);
        let p = HttpDownloader.download(&release, &dir, &noflash_core::progress::NoProgress, &CancelToken::new()).unwrap();
        let full = fs::read(&p).unwrap();
        assert!(full.len() > 100);
        assert!(!dir.join("sha256sum.txt.part").exists());
        fs::remove_file(&p).unwrap();
        fs::write(dir.join("sha256sum.txt.part"), &full[..50]).unwrap();
        let p = HttpDownloader.download(&release, &dir, &noflash_core::progress::NoProgress, &CancelToken::new()).unwrap();
        assert_eq!(fs::read(&p).unwrap(), full);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_download_is_refused_before_any_io() {
        let release = test_release("http://example.org/x.iso", "x.iso");
        let dir = std::env::temp_dir().join("noflash-dl-test-refuse");
        let r = HttpDownloader.download(
            &release,
            &dir,
            &noflash_core::progress::NoProgress,
            &CancelToken::new(),
        );
        assert!(matches!(r, Err(Error::Network(_))));
        assert!(!dir.exists());
    }
}
