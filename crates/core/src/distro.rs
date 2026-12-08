//! Linux distributions that NoFlash can download from official sources.

use std::path::{Path, PathBuf};

use crate::progress::{CancelToken, ProgressSink};
use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checksum {
    /// Lowercase hex.
    Sha256(String),
    /// Lowercase hex.
    Sha512(String),
}

/// Where the checksum list and its detached signature live, and which key signs them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureInfo {
    pub checksums_url: String,
    pub signature_url: String,
    /// Full fingerprint of the distribution's signing key, pinned in the catalog.
    pub key_fingerprint: String,
}

/// One downloadable image of one distribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistroRelease {
    /// Stable id such as "fedora-workstation".
    pub id: String,
    /// Display name such as "Fedora Workstation".
    pub name: String,
    pub version: String,
    pub arch: Arch,
    /// Official HTTPS download URL.
    pub iso_url: String,
    pub iso_file_name: String,
    /// Known in advance when the catalog pins it; otherwise fetched with the signature.
    pub checksum: Option<Checksum>,
    /// Official checksum list for distributions that publish no signature (HTTPS is then
    /// the only trust anchor). Ignored when `signature` is set.
    pub unsigned_checksums_url: Option<String>,
    pub signature: Option<SignatureInfo>,
    pub size_bytes: Option<u64>,
    pub homepage: String,
    /// One-line description for the UI, in English.
    pub summary: String,
}

/// The list of distributions shown in the UI.
pub trait DistroCatalog: Send + Sync {
    fn releases(&self) -> Result<Vec<DistroRelease>>;
}

/// Downloads an ISO image. Must resume partial downloads when the server allows it.
pub trait Downloader: Send + Sync {
    /// Downloads into `dest_dir` and returns the path of the finished file.
    fn download(
        &self,
        release: &DistroRelease,
        dest_dir: &Path,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PathBuf>;
}

/// Checks a downloaded image against its checksum and, when available, its signature.
pub trait Verifier: Send + Sync {
    fn verify(
        &self,
        release: &DistroRelease,
        iso_path: &Path,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<()>;
}
