//! Downloads Linux ISO images from official mirrors and verifies them.
//! Owner: downloader agent. Touch only files under `crates/downloader/`.

pub mod catalog;
mod checksums;
pub mod http;
mod transport;
mod openpgp;
pub mod verify;

pub use catalog::BuiltinCatalog;
pub use http::HttpDownloader;
pub use verify::ChecksumVerifier;
