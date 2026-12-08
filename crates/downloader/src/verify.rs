use std::path::Path;

use noflash_core::distro::{DistroRelease, Verifier};
use noflash_core::progress::{CancelToken, ProgressSink};
use noflash_core::{Error, Result};

/// Verifies SHA-256/512 checksums and, when the catalog has one, the signature of the checksum list.
#[derive(Debug, Default)]
pub struct ChecksumVerifier;

impl Verifier for ChecksumVerifier {
    fn verify(
        &self,
        _release: &DistroRelease,
        _iso_path: &Path,
        _progress: &dyn ProgressSink,
        _cancel: &CancelToken,
    ) -> Result<()> {
        Err(Error::NotImplemented("ChecksumVerifier::verify"))
    }
}
