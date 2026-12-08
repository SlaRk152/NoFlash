//! HTTPS GET through WinHTTP (SChannel TLS, system certificate store and proxy settings).
//!
//! Safety notes: certificate validation is never relaxed, redirects from HTTPS to HTTP
//! are refused by WinHTTP, and only TLS 1.2 / 1.3 are enabled.

use std::ffi::c_void;
use std::io::{self, Read};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::Duration;

use noflash_core::{Error, Result};
use windows_sys::Win32::Networking::WinHttp::*;

use super::Response;

/// Owned WinHTTP handle, closed on drop.
struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle was returned by WinHTTP and is closed exactly once.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

// SAFETY: WinHTTP handles may be used from any thread; we never use one concurrently.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

pub(crate) struct Transport {
    session: Arc<Handle>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error(context: &str) -> Error {
    let e = io::Error::last_os_error();
    Error::Network(format!("{context}: {e}"))
}

impl Transport {
    pub(crate) fn new(read_timeout: Duration) -> Result<Self> {
        let agent = wide(concat!("NoFlash/", env!("CARGO_PKG_VERSION")));
        // SAFETY: all pointers are valid NUL-terminated wide strings or null.
        let mut raw = unsafe {
            WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0)
        };
        if raw.is_null() {
            // Windows before 8.1 has no automatic proxy mode.
            raw = unsafe {
                WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, null(), null(), 0)
            };
        }
        if raw.is_null() {
            return Err(last_error("WinHttpOpen"));
        }
        let session = Handle(raw);
        let protocols: u32 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        let ms = i32::try_from(read_timeout.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: valid session handle and pointers to live locals.
        unsafe {
            // Best effort: older systems reject the TLS 1.3 flag and keep their defaults.
            WinHttpSetOption(
                session.0,
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                (&protocols as *const u32).cast(),
                4,
            );
            WinHttpSetTimeouts(session.0, 20_000, 20_000, ms, ms);
        }
        Ok(Self { session: Arc::new(session) })
    }

    /// `GET url`, optionally with `Range: bytes=<start>-`. `url` must already be checked to be HTTPS.
    pub(crate) fn get(&self, url: &str, range_start: Option<u64>) -> Result<Response> {
        let (host, port, path) = split_https_url(url)?;
        let host_w = wide(&host);
        // SAFETY: valid session and wide string.
        let connect = Handle(unsafe { WinHttpConnect(self.session.0, host_w.as_ptr(), port, 0) });
        if connect.0.is_null() {
            return Err(last_error(&format!("connect to {host}")));
        }
        let verb = wide("GET");
        let path_w = wide(&path);
        let request = Handle(unsafe {
            WinHttpOpenRequest(
                connect.0,
                verb.as_ptr(),
                path_w.as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE,
            )
        });
        if request.0.is_null() {
            return Err(last_error("WinHttpOpenRequest"));
        }
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        unsafe {
            WinHttpSetOption(request.0, WINHTTP_OPTION_REDIRECT_POLICY, (&policy as *const u32).cast(), 4);
        }
        if let Some(start) = range_start {
            let header = wide(&format!("Range: bytes={start}-"));
            let ok = unsafe {
                WinHttpAddRequestHeaders(request.0, header.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD)
            };
            if ok == 0 {
                return Err(last_error("add Range header"));
            }
        }
        // SAFETY: valid request handle; no body is sent.
        if unsafe { WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) } == 0 {
            return Err(last_error(url));
        }
        if unsafe { WinHttpReceiveResponse(request.0, null_mut()) } == 0 {
            return Err(last_error(url));
        }

        let status = query_number(&request, WINHTTP_QUERY_STATUS_CODE)
            .ok_or_else(|| Error::Network(format!("{url}: no HTTP status")))? as u16;
        let content_length = query_number(&request, WINHTTP_QUERY_CONTENT_LENGTH).map(u64::from);
        let content_range = query_string(&request, WINHTTP_QUERY_CONTENT_RANGE);
        Ok(Response {
            status,
            content_length,
            content_range,
            body: Box::new(Body { request, _connect: connect, _session: self.session.clone() }),
        })
    }
}

struct Body {
    request: Handle,
    _connect: Handle,
    _session: Arc<Handle>,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let want = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let mut got: u32 = 0;
        // SAFETY: `buf` is valid for `want` bytes for the duration of the call.
        let ok = unsafe { WinHttpReadData(self.request.0, buf.as_mut_ptr().cast(), want, &mut got) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(got as usize)
    }
}

fn query_number(request: &Handle, level: u32) -> Option<u32> {
    let mut value: u32 = 0;
    let mut len: u32 = 4;
    // SAFETY: `value` is 4 bytes, as announced by `len`.
    let ok = unsafe {
        WinHttpQueryHeaders(
            request.0,
            level | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut value as *mut u32).cast(),
            &mut len,
            null_mut(),
        )
    };
    (ok != 0).then_some(value)
}

fn query_string(request: &Handle, level: u32) -> Option<String> {
    let mut len: u32 = 0;
    // First call fails with ERROR_INSUFFICIENT_BUFFER and reports the size in bytes.
    unsafe { WinHttpQueryHeaders(request.0, level, null(), null_mut(), &mut len, null_mut()) };
    if len == 0 || len > 64 * 1024 {
        return None;
    }
    let mut buf = vec![0u16; len as usize / 2 + 1];
    let ok = unsafe {
        WinHttpQueryHeaders(request.0, level, null(), buf.as_mut_ptr().cast(), &mut len, null_mut())
    };
    if ok == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize / 2]))
}

/// Splits `https://host[:port]/path?query` into (host, port, path-and-query).
pub(crate) fn split_https_url(url: &str) -> Result<(String, u16, String)> {
    let bad = || Error::Network(format!("not a valid HTTPS URL: {url}"));
    let rest = url.get(..8).filter(|p| p.eq_ignore_ascii_case("https://")).map(|_| &url[8..]).ok_or_else(bad)?;
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) if rest.as_bytes()[i] == b'/' => (&rest[..i], rest[i..].to_string()),
        Some(i) => (&rest[..i], format!("/{}", &rest[i..])),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(bad());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => {
            (h.to_string(), p.parse::<u16>().map_err(|_| bad())?)
        }
        _ => (authority.to_string(), 443),
    };
    if host.is_empty() {
        return Err(bad());
    }
    let path = path.split('#').next().unwrap_or("/").to_string();
    Ok((host, port, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_splitting() {
        assert_eq!(
            split_https_url("https://archlinux.org/iso/latest/x.iso").unwrap(),
            ("archlinux.org".into(), 443, "/iso/latest/x.iso".into())
        );
        assert_eq!(
            split_https_url("https://example.org:8443/a?b=1#frag").unwrap(),
            ("example.org".into(), 8443, "/a?b=1".into())
        );
        assert_eq!(split_https_url("https://example.org").unwrap().2, "/");
        assert_eq!(split_https_url("https://example.org?x=1").unwrap().2, "/?x=1");
        assert!(split_https_url("http://example.org/").is_err());
        assert!(split_https_url("https://user@example.org/").is_err());
        assert!(split_https_url("https:///path").is_err());
    }
}
