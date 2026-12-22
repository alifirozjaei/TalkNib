//! HTTP client configuration for model downloads.
//!
//! Uses the platform TLS stack (Secure Transport on macOS, SChannel on Windows,
//! OpenSSL on Linux) through `ureq`'s `native-tls` backend, so the build needs no
//! C toolchain beyond what the platform already provides.

use std::time::Duration;

/// Agent with conservative timeouts. There is deliberately no automatic retry:
/// a failed transfer is resumable by calling install again.
pub(crate) fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .build();
    ureq::config::Config::builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .new_agent()
}
