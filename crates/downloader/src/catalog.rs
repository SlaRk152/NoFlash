use noflash_core::distro::{DistroCatalog, DistroRelease};
use noflash_core::Result;

/// The built-in list of popular distributions. The final list is decided with the user.
#[derive(Debug, Default)]
pub struct BuiltinCatalog;

impl DistroCatalog for BuiltinCatalog {
    fn releases(&self) -> Result<Vec<DistroRelease>> {
        // TODO(downloader): Arch, Fedora, Ubuntu, Debian, Linux Mint, ... with
        // official URLs and pinned signing-key fingerprints.
        Ok(Vec::new())
    }
}
