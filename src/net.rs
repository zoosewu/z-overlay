//! HTTP GET for the few things the app downloads: `latest.json`, the update
//! itself, and the author's other projects. Requests carry no user data.

use crate::Result;
use std::io::Read;
use std::time::Duration;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

pub fn agent(timeout: Duration) -> Agent {
    Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(timeout))
        .user_agent(format!("z-overlay/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent()
}

/// What a GET found.
pub enum Fetched {
    Body(Vec<u8>),
    NotFound,
}

/// Reads `url` up to `limit` bytes.
pub fn get(url: &str, limit: u64) -> Result<Fetched> {
    match agent(Duration::from_secs(30)).get(url).call() {
        Ok(mut response) => Ok(Fetched::Body(
            response
                .body_mut()
                .with_config()
                .limit(limit)
                .read_to_vec()?,
        )),
        Err(ureq::Error::StatusCode(404)) => Ok(Fetched::NotFound),
        Err(error) => Err(error.into()),
    }
}

/// Reads `url` up to `limit` bytes, reporting progress as a fraction of the
/// expected size, and stops with `Ok(None)` once `cancelled` returns true.
pub fn download(
    url: &str,
    limit: u64,
    mut progress: impl FnMut(f32),
    cancelled: impl Fn() -> bool,
) -> Result<Option<Vec<u8>>> {
    let mut response = agent(Duration::from_secs(600)).get(url).call()?;
    let total = response
        .body()
        .content_length()
        .filter(|&length| length > 0);
    let mut reader = response.body_mut().with_config().limit(limit).reader();
    let mut data = Vec::with_capacity(total.unwrap_or(0).min(limit) as usize);
    let mut buffer = vec![0; 64 * 1024];
    let mut reported = -1.0;
    loop {
        if cancelled() {
            return Ok(None);
        }
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(Some(data));
        }
        data.extend_from_slice(&buffer[..read]);
        if let Some(total) = total {
            let fraction = (data.len() as f32 / total as f32).min(1.0);
            // Every percent is plenty for a progress bar.
            if fraction - reported >= 0.01 {
                reported = fraction;
                progress(fraction);
            }
        }
    }
}
