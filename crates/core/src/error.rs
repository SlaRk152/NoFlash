use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// One error type for the whole application, so the UI can show any failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("network error: {0}")]
    Network(String),

    #[error("checksum mismatch for {path}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },

    #[error("signature check failed: {0}")]
    SignatureInvalid(String),

    #[error("not enough free space: need {needed} bytes, have {available} bytes")]
    InsufficientSpace { needed: u64, available: u64 },

    #[error("administrator rights are required")]
    NotElevated,

    #[error("this computer does not boot in UEFI mode")]
    NotUefi,

    #[error("BitLocker is enabled on the system drive")]
    BitLockerEnabled,

    #[error("unsupported: {0}")]
    Unsupported(String),

    #[error("disk operation failed: {0}")]
    Disk(String),

    #[error("boot configuration failed: {0}")]
    Boot(String),

    #[error("invalid ISO image: {0}")]
    InvalidIso(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}
