//! Last observed TLS posture per location.
//!
//! The proxy records one sample per new TLS handshake (the group and version
//! the listener negotiated); the agent's heartbeat reads the snapshot and
//! reports it to the control plane, which renders it on the site's TLS
//! posture card. The key is the location name (`<site_id>_loc`), the only
//! site identity the request path carries.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// One observed downstream TLS posture.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsPostureSample {
    /// Negotiated TLS version (e.g. `TLSv1.3`).
    pub tls_version: Option<String>,
    /// Negotiated key-exchange group (e.g. `X25519MLKEM768`).
    pub kx_group: Option<String>,
    /// Whether the group is a hybrid post-quantum one.
    pub pq: Option<bool>,
}

fn store() -> &'static Mutex<HashMap<String, TlsPostureSample>> {
    static STORE: OnceLock<Mutex<HashMap<String, TlsPostureSample>>> =
        OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Records the latest sample for a location. A sample with neither a group
/// nor a version (the backend could not report one) is ignored, so it never
/// erases a previous observation.
pub fn record_tls_posture(key: &str, sample: TlsPostureSample) {
    if sample.kx_group.is_none() && sample.tls_version.is_none() {
        return;
    }
    if let Ok(mut map) = store().lock() {
        map.insert(key.to_string(), sample);
    }
}

/// A copy of every recorded sample, keyed by location name.
pub fn tls_posture_snapshot() -> Vec<(String, TlsPostureSample)> {
    store()
        .lock()
        .map(|map| {
            map.iter()
                .map(|(key, sample)| (key.clone(), sample.clone()))
                .collect()
        })
        .unwrap_or_default()
}
