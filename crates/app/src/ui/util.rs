//! Small helpers: error text, byte formatting, running blocking work off the UI thread.

use iced::futures::channel::oneshot;
use noflash_core::Error;

/// An error prepared for display. `Clone`, unlike the core error.
#[derive(Debug, Clone)]
pub struct AppError {
    pub message: String,
    /// The feature is not implemented in this build yet (shown calmly).
    pub not_available: bool,
    pub cancelled: bool,
}

impl AppError {
    pub fn internal(message: impl Into<String>) -> Self {
        Self { message: message.into(), not_available: false, cancelled: false }
    }
}

impl From<Error> for AppError {
    fn from(err: Error) -> Self {
        Self {
            message: describe_error(&err),
            not_available: matches!(err, Error::NotImplemented(_)),
            cancelled: matches!(err, Error::Cancelled),
        }
    }
}

/// Plain-English text for every core error.
pub fn describe_error(err: &Error) -> String {
    match err {
        // ERROR_VIRUS_INFECTED: antivirus blocked a file from the image while copying.
        // Seen with Kali Linux, whose security tools Windows Defender flags.
        Error::Io(e) if e.raw_os_error() == Some(225) => "Windows Security blocked a file from the image while copying it. Images with security tools (such as Kali Linux) trip it, even though NoFlash verified the image's checksum and signature. To go ahead, turn off Real-time protection for a few minutes in Windows Security > Virus & threat protection > Manage settings, run the install again, then turn it back on.".into(),
        Error::Io(e) => format!("A file operation failed: {e}."),
        Error::Network(e) => format!("The network request failed: {e}. Check your internet connection and try again."),
        Error::ChecksumMismatch { path, .. } => format!(
            "The downloaded file {} does not match its official checksum, so it was not used. Download it again.",
            path.display()
        ),
        Error::SignatureInvalid(e) => format!("The signature check failed: {e}. The file was not trusted."),
        Error::InsufficientSpace { needed, available } => format!(
            "Not enough free space on the {}: {} needed, {} available.",
            if super::platform::LINUX { "root filesystem" } else { "system drive" },
            format_bytes(*needed),
            format_bytes(*available)
        ),
        Error::NotElevated => if super::platform::LINUX {
            "NoFlash needs root rights for this step. Restart it with root rights, for example with \"sudo noflash\".".into()
        } else {
            "NoFlash needs administrator rights for this step. Restart it with \"Run as administrator\".".into()
        },
        Error::NotUefi => "This computer is not started in UEFI mode, so a one-time boot entry cannot be created.".into(),
        Error::BitLockerEnabled => "BitLocker is turned on for the system drive and could not be suspended. Suspend it in Windows first.".into(),
        Error::Unsupported(e) => format!("This is not supported: {e}."),
        Error::Disk(e) => format!("A disk operation failed: {e}."),
        Error::Boot(e) => format!("Setting up the boot entry failed: {e}."),
        Error::InvalidIso(e) => format!("This file is not a usable ISO image: {e}."),
        Error::Cancelled => "The operation was cancelled.".into(),
        Error::NotImplemented(what) => format!("Not available yet: {what}."),
    }
}

/// The last part of a path, for display.
pub fn file_name(path: &std::path::Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

/// Runs `f` on a fresh thread so the UI never blocks.
pub async fn blocking<T, F>(f: F) -> Result<T, AppError>
where
    T: Send + 'static,
    F: FnOnce() -> noflash_core::Result<T> + Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.await {
        Ok(result) => result.map_err(AppError::from),
        Err(_) => Err(AppError::internal("The background task stopped unexpectedly.")),
    }
}
