use std::path::Path;

use noflash_core::iso::{IsoExtractor, IsoImage};
use noflash_core::progress::{CancelToken, ProgressSink};
use noflash_core::{Error, Result};

/// Reads ISO 9660 / UDF images and copies their files to the new partition.
#[derive(Debug, Default)]
pub struct IsoUnpacker;

impl IsoExtractor for IsoUnpacker {
    fn inspect(&self, _path: &Path) -> Result<IsoImage> {
        Err(Error::NotImplemented("IsoUnpacker::inspect"))
    }

    fn extract(
        &self,
        _iso: &IsoImage,
        _target_root: &Path,
        _progress: &dyn ProgressSink,
        _cancel: &CancelToken,
    ) -> Result<()> {
        Err(Error::NotImplemented("IsoUnpacker::extract"))
    }
}
