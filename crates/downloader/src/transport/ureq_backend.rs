//! HTTPS GET through `ureq` with the platform TLS library (OpenSSL on Linux).
//! Used on non-Windows systems; Windows uses WinHTTP (see `winhttp.rs`).

use std::time::Duration;

use noflash_core::{Error, Result};

use super::Response;

pub(crate) struct Transport {
    agent: ureq::Agent,
}

impl Transport {
    pub(crate) fn new(read_timeout: Duration) -> Result<Self> {
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            // ureq defaults to rustls; this build enables only native-tls (OpenSSL).
            .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build())
            .http_status_as_error(false)
            .max_redirects(8)
            .user_agent(concat!("NoFlash/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_per_read(Some(read_timeout))
            .build()
            .new_agent();
        Ok(Self { agent })
    }

    pub(crate) fn get(&self, url: &str, range_start: Option<u64>) -> Result<Response> {
        let mut req = self.agent.get(url);
        if let Some(start) = range_start {
            req = req.header("Range", format!("bytes={start}-"));
        }
        let resp = req.call().map_err(|e| match e {
            ureq::Error::Io(io) => Error::Io(io),
            other => Error::Network(format!("{url}: {other}")),
        })?;
        let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let status = resp.status().as_u16();
        let content_length = header("content-length").and_then(|v| v.parse().ok());
        let content_range = header("content-range");
        Ok(Response {
            status,
            content_length,
            content_range,
            body: Box::new(resp.into_body().into_reader()),
        })
    }
}
