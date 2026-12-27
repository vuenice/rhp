//! # Native OpenTelemetry Distributed Tracing & Metrics Engine
//!
//! Implements Technical Point #16 of the RHP Architecture Specification:
//! - **OpenTelemetry Distributed Tracing**:
//!   - W3C Distributed Trace Context propagation (`traceparent` and `baggage`)
//!   - Spans with high-resolution nanosecond timestamps, attributes, events, and links
//!   - Automatic root and child span hierarchy with context inheritance
//! - **High-Precision Runtime Metrics**:
//!   - Request latency percentiles ($p50$, $p90$, $p95$, $p99$), fiber queue depths,
//!     active connections, JIT compile times, and memory allocations
//! - **Standard APM Exporters**:
//!   - Real-time OTLP/HTTP JSON export for OpenTelemetry Collector, Jaeger, Datadog, Honeycomb, New Relic
//!   - Native error tracking & crash reporting bridges for Sentry and Datadog
//! - **Tier 1 Native Static Facade**:
//!   - `Trace` and `Telemetry` static facades for script-land instrumentation

pub mod bridges;
pub mod facade;
pub mod metrics;
pub mod otlp;
pub mod span;
pub mod trace_context;
pub mod tracer;

pub use bridges::{
    capture_exception, clear_captured_crashes, export_datadog_traces, get_captured_crashes,
    CrashReport,
};
pub use facade::dispatch_trace;
pub use metrics::{
    active_fiber_count, clear_metrics, counter, current_process_rss_bytes, gauge, get_all_metrics,
    get_histogram_summary, histogram, record_http_metrics, render_metrics_json, ActiveFiberGuard,
    HistogramSummary, MetricsRegistry, DEFAULT_HISTOGRAM_BOUNDS,
};
pub use otlp::{export_active_otlp_traces, export_otlp_metrics, export_otlp_traces};
pub use span::{
    now_unix_nanos, AttributeValue, Span, SpanEvent, SpanKind, SpanLink, SpanStatus,
    SpanStatusCode,
};
pub use trace_context::{
    extract_trace_context, inject_trace_context, Baggage, SpanContext, SpanId, TraceFlags,
    TraceId, TraceState,
};
pub use tracer::{
    add_active_span_event, clear_active_baggage, clear_completed_spans, current_parent_span_id,
    current_span, current_span_id, current_trace_id, end_active_span, get_active_baggage,
    get_completed_spans, get_service_name, record_active_span_error, record_completed_span,
    set_active_baggage, set_active_span_attribute, set_active_span_attributes, set_baggage_item,
    set_sample_rate, set_service_name, start_span, with_active_span, TracerConfig,
};

use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};

/// Global observability mode, configured via `rhp.toml` (`[telemetry] mode = "..."`)
/// or environment variables (`RHP_TELEMETRY`, `OTEL_EXPORTER_OTLP_ENDPOINT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TelemetryMode {
    /// Normal flow: zero telemetry overhead, no `/metrics`, no OTel spans.
    Off = 0,
    /// Production APM: OTel distributed tracing spans and OTLP/Sentry/Datadog/SigNoz/NewRelic bridges.
    Otel = 1,
    /// Benchmark / deep runtime metrics: `/metrics` JSON endpoint (RSS, active fibers, arena resets, p50/p95/p99).
    Metrics = 2,
    /// Both OTel tracing and `/metrics` endpoint enabled.
    All = 3,
}

impl TelemetryMode {
    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "0" => Some(Self::Off),
            "otel" | "trace" | "tracing" | "apm" | "true" | "1" => Some(Self::Otel),
            "metrics" | "bench" | "benchmark" | "deep" => Some(Self::Metrics),
            "all" | "both" | "full" => Some(Self::All),
            _ => None,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Off,
            1 => Self::Otel,
            2 => Self::Metrics,
            3 => Self::All,
            _ => Self::Off,
        }
    }
}

static TELEMETRY_MODE: AtomicU8 = AtomicU8::new(TelemetryMode::Otel as u8);

/// Set the global telemetry mode.
#[inline]
pub fn set_telemetry_mode(mode: TelemetryMode) {
    TELEMETRY_MODE.store(mode as u8, Ordering::Relaxed);
}

/// Get the current global telemetry mode.
#[inline]
pub fn get_telemetry_mode() -> TelemetryMode {
    TelemetryMode::from_u8(TELEMETRY_MODE.load(Ordering::Relaxed))
}

/// Enable or disable per-request OTel telemetry (tracing spans & global metric mutexes).
/// Disabling in high-throughput `rhp start` / `rhp fpm` servers eliminates per-request
/// lock contention and span allocations.
#[inline]
pub fn set_telemetry_enabled(enabled: bool) {
    set_telemetry_mode(if enabled {
        TelemetryMode::Otel
    } else {
        TelemetryMode::Off
    });
}

/// Returns `true` if OTel distributed tracing / APM telemetry is enabled (`Otel` or `All`).
#[inline]
pub fn is_telemetry_enabled() -> bool {
    matches!(
        get_telemetry_mode(),
        TelemetryMode::Otel | TelemetryMode::All
    )
}

/// Returns `true` if the lightweight `/metrics` benchmark endpoint is enabled (`Metrics` or `All`).
#[inline]
pub fn is_metrics_enabled() -> bool {
    matches!(
        get_telemetry_mode(),
        TelemetryMode::Metrics | TelemetryMode::All
    )
}

/// Resolve the effective [`TelemetryMode`] from `rhp.toml` (`[telemetry].mode`) near `script_path`,
/// falling back to `RHP_TELEMETRY` / `OTEL_EXPORTER_OTLP_ENDPOINT` environment variables, and
/// defaulting to [`TelemetryMode::Off`].
pub fn resolve_telemetry_mode(script_path: Option<&Path>) -> TelemetryMode {
    if let Some(path) = script_path {
        if let Some(manifest_path) = crate::pkg::manifest::Manifest::find_nearest(path) {
            if let Ok(manifest) = crate::pkg::manifest::Manifest::load_from_file(&manifest_path) {
                if let Some(mode_str) = manifest.telemetry.as_ref().and_then(|t| t.mode.as_deref()) {
                    if let Some(mode) = TelemetryMode::from_str_loose(mode_str) {
                        return mode;
                    }
                }
            }
        }
    }

    if let Ok(val) = std::env::var("RHP_TELEMETRY") {
        if let Some(mode) = TelemetryMode::from_str_loose(&val) {
            return mode;
        }
    }

    if std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        return TelemetryMode::Otel;
    }

    TelemetryMode::Off
}
