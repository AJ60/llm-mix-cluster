//! Prometheus metrics for the Silica master.
//!
//! Metrics are registered in the global Prometheus registry and exposed via the
//! `/metrics` HTTP endpoint in Prometheus text format.

use prometheus::{register, Histogram, HistogramOpts, IntCounter, IntGauge};
use std::sync::OnceLock;

/// Global metrics registry, initialized once in `main()`.
static METRICS: OnceLock<Metrics> = OnceLock::new();

/// All Prometheus metrics for the master.
///
/// Fields are intentionally `pub(crate)` so instrumentation sites across the
/// codebase can increment/observe them. Not every field is used yet; they are
/// kept for future instrumentation and are allowed dead code.
#[allow(dead_code)]
pub(crate) struct Metrics {
    /// Total HTTP requests served.
    pub http_requests_total: IntCounter,
    /// Total HTTP request duration seconds.
    pub http_request_duration_seconds: Histogram,
    /// Total authentication failures (401/403).
    pub auth_failures_total: IntCounter,
    /// Total v11 handshake failures (probes rejected).
    pub handshake_failures_total: IntCounter,
    /// Total worker registrations accepted.
    pub worker_registrations_total: IntCounter,
    /// Currently verified workers (gauge).
    pub workers_total: IntGauge,
    /// Total engine reloads.
    pub reloads_total: IntCounter,
    /// Total engine reload duration seconds.
    pub reload_duration_seconds: Histogram,
    /// Total pairing claims issued.
    pub pairing_claims_total: IntCounter,
    /// Total pairing revocations.
    pub pairing_revocations_total: IntCounter,
}

impl Metrics {
    pub fn new() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        // Create each metric, then register a clone into the global registry.
        // The local handle is kept so the master can increment/observe it.
        let http_requests_total =
            IntCounter::new("silica_http_requests_total", "Total HTTP requests served")?;
        register(Box::new(http_requests_total.clone()))?;

        let http_request_duration_seconds = Histogram::with_opts(HistogramOpts::new(
            "silica_http_request_duration_seconds",
            "HTTP request duration seconds",
        ))?;
        register(Box::new(http_request_duration_seconds.clone()))?;

        let auth_failures_total = IntCounter::new(
            "silica_auth_failures_total",
            "Total authentication/authorization failures",
        )?;
        register(Box::new(auth_failures_total.clone()))?;

        let handshake_failures_total = IntCounter::new(
            "silica_handshake_failures_total",
            "Total rejected v11 handshake probes",
        )?;
        register(Box::new(handshake_failures_total.clone()))?;

        let worker_registrations_total = IntCounter::new(
            "silica_worker_registrations_total",
            "Total worker registrations accepted",
        )?;
        register(Box::new(worker_registrations_total.clone()))?;

        let workers_total = IntGauge::new("silica_workers_total", "Currently verified workers")?;
        register(Box::new(workers_total.clone()))?;

        let reloads_total = IntCounter::new("silica_reloads_total", "Total engine reloads")?;
        register(Box::new(reloads_total.clone()))?;

        let reload_duration_seconds = Histogram::with_opts(HistogramOpts::new(
            "silica_reload_duration_seconds",
            "Engine reload duration seconds",
        ))?;
        register(Box::new(reload_duration_seconds.clone()))?;

        let pairing_claims_total =
            IntCounter::new("silica_pairing_claims_total", "Total pairing claims issued")?;
        register(Box::new(pairing_claims_total.clone()))?;

        let pairing_revocations_total = IntCounter::new(
            "silica_pairing_revocations_total",
            "Total pairing revocations",
        )?;
        register(Box::new(pairing_revocations_total.clone()))?;

        Ok(Self {
            http_requests_total,
            http_request_duration_seconds,
            auth_failures_total,
            handshake_failures_total,
            worker_registrations_total,
            workers_total,
            reloads_total,
            reload_duration_seconds,
            pairing_claims_total,
            pairing_revocations_total,
        })
    }

    /// Returns the Prometheus text exposition format for all metrics.
    pub fn gather(&self) -> String {
        use prometheus::Encoder;
        let mut buffer = Vec::new();
        let encoder = prometheus::TextEncoder::new();
        encoder.encode(&prometheus::gather(), &mut buffer).unwrap();
        String::from_utf8(buffer).unwrap()
    }
}

/// Initialize the global metrics instance. Call once at startup.
pub(crate) fn init() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let m = Metrics::new()?;
    METRICS
        .set(m)
        .map_err(|_| "metrics already initialized".to_string())?;
    Ok(())
}

/// Returns the global metrics instance (panics if not initialized).
pub(crate) fn get() -> &'static Metrics {
    METRICS
        .get()
        .expect("metrics not initialized; call metrics::init() first")
}

/// Increment `http_requests_total`.
#[allow(dead_code)]
pub(crate) fn http_requests_total_inc() {
    get().http_requests_total.inc();
}

/// Increment `auth_failures_total`.
#[allow(dead_code)]
pub(crate) fn auth_failures_total_inc() {
    get().auth_failures_total.inc();
}

/// Increment `handshake_failures_total`.
#[allow(dead_code)]
pub(crate) fn handshake_failures_total_inc() {
    get().handshake_failures_total.inc();
}

/// Increment `worker_registrations_total`.
pub(crate) fn worker_registrations_total_inc() {
    get().worker_registrations_total.inc();
}

/// Set `workers_total` to the given value.
pub(crate) fn workers_total_set(val: i64) {
    get().workers_total.set(val);
}

/// Increment `reloads_total`.
#[allow(dead_code)]
pub(crate) fn reloads_total_inc() {
    get().reloads_total.inc();
}

/// Increment `pairing_claims_total`.
#[allow(dead_code)]
pub(crate) fn pairing_claims_total_inc() {
    get().pairing_claims_total.inc();
}

/// Increment `pairing_revocations_total`.
#[allow(dead_code)]
pub(crate) fn pairing_revocations_total_inc() {
    get().pairing_revocations_total.inc();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_gather_returns_prometheus_text() {
        let m = Metrics::new().expect("metrics new");
        m.http_requests_total.inc();
        m.worker_registrations_total.inc();
        m.workers_total.set(3);
        let text = m.gather();
        assert!(text.contains("silica_http_requests_total"));
        assert!(text.contains("silica_worker_registrations_total"));
        assert!(text.contains("silica_workers_total 3"));
        assert!(!text.is_empty());
    }
}
