use std::path::{Path, PathBuf};

use noflash_core::distro::{DistroRelease, Downloader};
use noflash_core::progress::{CancelToken, ProgressSink};
use noflash_core::{Error, Result};

/// HTTPS downloader with resume support.
#[derive(Debug, Default)]
pub struct HttpDownloader;

impl Downloader for HttpDownloader {
    fn download(
        &self,
        _release: &DistroRelease,
        _dest_dir: &Path,
        _progress: &dyn ProgressSink,
        _cancel: &CancelToken,
    ) -> Result<PathBuf> {
        Err(Error::NotImplemented("HttpDownloader::download"))
    }
}
