//! The one place that talks HTTPS. Windows uses WinHTTP; other systems use `ureq`.
//! Both refuse plain HTTP (the caller checks the URL, redirects are restricted by the backend).

use std::io::Read;

#[cfg(windows)]
mod winhttp;
#[cfg(windows)]
pub(crate) use winhttp::Transport;

#[cfg(not(windows))]
mod ureq_backend;
#[cfg(not(windows))]
pub(crate) use ureq_backend::Transport;

/// Status line and the few headers the downloader needs, plus the streaming body.
pub(crate) struct Response {
    pub status: u16,
    pub content_length: Option<u64>,
    pub content_range: Option<String>,
    pub body: Box<dyn Read>,
}
