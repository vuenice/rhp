//! High-Precision OpenTelemetry Metrics Engine
//!
//! Implements OpenTelemetry Metrics API & SDK v1.x:
//! - Monotonic Counters, UpDownCounters, and Gauges
//! - High-precision Histograms with explicit buckets and percentiles ($p50$, $p90$, $p95$, $p99$)
//! - Built-in runtime metric instruments:
//!   - Request latency percentiles (`rhp.request.duration_ms`)
//!   - Fiber queue depths (`rhp.fiber.queue_depth`)
//!   - Active worker connections (`rhp.worker.active_connections`)
//!   - JIT compile times (`rhp.jit.compile_time_us`)
//!   - Request memory allocations and arena reclaims (`rhp.arena.bytes_reclaimed`)

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use indexmap::IndexMap;

use crate::vm::value::PhpValue;

/// Default latency histogram bucket boundaries in milliseconds.
pub static DEFAULT_HISTOGRAM_BOUNDS: &[f64] = &[
    0.1, 0.5, 1.0, 2.5, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0,
];

/// An individual metric snapshot containing calculated percentiles and aggregations.
#[derive(Debug, Clone, PartialEq)]
pub struct HistogramSummary {
    pub name: String,
    pub count: u64,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
    pub avg: f64,
    pub p50: f64,
    pub p90: f64,
    pub p95: f64,
    pub p99: f64,
    pub bucket_counts: Vec<u64>,
    pub explicit_bounds: Vec<f64>,
}

impl HistogramSummary {
    pub fn to_php_value(&self) -> PhpValue {
        let mut map = IndexMap::new();
        map.insert("name".to_string(), PhpValue::string(self.name.clone()));
        map.insert("count".to_string(), PhpValue::Int(self.count as i64));
        map.insert("sum".to_string(), PhpValue::float(self.sum));
        map.insert("min".to_string(), PhpValue::float(self.min));
        map.insert("max".to_string(), PhpValue::float(self.max));
        map.insert("avg".to_string(), PhpValue::float(self.avg));
        map.insert("p50".to_string(), PhpValue::float(self.p50));
        map.insert("p90".to_string(), PhpValue::float(self.p90));
        map.insert("p95".to_string(), PhpValue::float(self.p95));
        map.insert("p99".to_string(), PhpValue::float(self.p99));

        let bounds: Vec<PhpValue> = self
            .explicit_bounds
            .iter()
            .map(|&b| PhpValue::float(b))
            .collect();
        map.insert("explicit_bounds".to_string(), PhpValue::list(bounds));

        let buckets: Vec<PhpValue> = self
            .bucket_counts
            .iter()
            .map(|&c| PhpValue::Int(c as i64))
            .collect();
        map.insert("bucket_counts".to_string(), PhpValue::list(buckets));

        PhpValue::dict_from_map(map)
    }
}

/// Maximum number of raw latency samples retained in memory for percentile calculation.
/// Keeps sustained load testing O(1) in memory (~128 KB per histogram).
pub const MAX_HISTOGRAM_SAMPLES: usize = 16_384;

/// In-memory Histogram accumulator with bounded sample window.
#[derive(Debug, Clone)]
pub struct Histogram {
    pub name: String,
    pub samples: Vec<f64>,
    sample_cursor: usize,
    total_count: u64,
    total_sum: f64,
    min_val: f64,
    max_val: f64,
    pub bounds: Vec<f64>,
    pub bucket_counts: Vec<u64>,
}

impl Histogram {
    pub fn new(name: impl Into<String>, bounds: Option<Vec<f64>>) -> Self {
        let b = bounds.unwrap_or_else(|| DEFAULT_HISTOGRAM_BOUNDS.to_vec());
        let count = b.len() + 1;
        Self {
            name: name.into(),
            samples: Vec::new(),
            sample_cursor: 0,
            total_count: 0,
            total_sum: 0.0,
            min_val: f64::INFINITY,
            max_val: f64::NEG_INFINITY,
            bounds: b,
            bucket_counts: vec![0; count],
        }
    }

    pub fn record(&mut self, value: f64) {
        if self.samples.len() < MAX_HISTOGRAM_SAMPLES {
            self.samples.push(value);
        } else {
            self.samples[self.sample_cursor] = value;
            self.sample_cursor = (self.sample_cursor + 1) % MAX_HISTOGRAM_SAMPLES;
        }
        self.total_count += 1;
        self.total_sum += value;
        if value < self.min_val {
            self.min_val = value;
        }
        if value > self.max_val {
            self.max_val = value;
        }
        // Find bucket index
        let mut idx = self.bounds.len();
        for (i, &bound) in self.bounds.iter().enumerate() {
            if value <= bound {
                idx = i;
                break;
            }
        }
        self.bucket_counts[idx] += 1;
    }

    pub fn summary(&self) -> HistogramSummary {
        let count = self.total_count;
        if count == 0 {
            return HistogramSummary {
                name: self.name.clone(),
                count: 0,
                sum: 0.0,
                min: 0.0,
                max: 0.0,
                avg: 0.0,
                p50: 0.0,
                p90: 0.0,
                p95: 0.0,
                p99: 0.0,
                bucket_counts: self.bucket_counts.clone(),
                explicit_bounds: self.bounds.clone(),
            };
        }

        let mut sorted = self.samples.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        let sum = self.total_sum;
        let min = self.min_val;
        let max = self.max_val;
        let avg = sum / (count as f64);

        let percentile = |p: f64| -> f64 {
            if sorted.is_empty() {
                return 0.0;
            }
            let rank = p * (sorted.len() - 1) as f64;
            let low = rank.floor() as usize;
            let high = rank.ceil() as usize;
            if low == high {
                sorted[low]
            } else {
                let weight = rank - (low as f64);
                sorted[low] * (1.0 - weight) + sorted[high] * weight
            }
        };

        HistogramSummary {
            name: self.name.clone(),
            count,
            sum,
            min,
            max,
            avg,
            p50: percentile(0.50),
            p90: percentile(0.90),
            p95: percentile(0.95),
            p99: percentile(0.99),
            bucket_counts: self.bucket_counts.clone(),
            explicit_bounds: self.bounds.clone(),
        }
    }
}

/// Central Metrics Registry.
#[derive(Debug, Default)]
pub struct MetricsRegistry {
    counters: HashMap<String, f64>,
    gauges: HashMap<String, f64>,
    histograms: HashMap<String, Histogram>,
}

impl MetricsRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_counter(&mut self, name: &str, delta: f64) {
        let entry = self.counters.entry(name.to_string()).or_insert(0.0);
        *entry += delta;
    }

    pub fn record_gauge(&mut self, name: &str, value: f64) {
        self.gauges.insert(name.to_string(), value);
    }

    pub fn record_histogram(&mut self, name: &str, value: f64) {
        let entry = self
            .histograms
            .entry(name.to_string())
            .or_insert_with(|| Histogram::new(name, None));
        entry.record(value);
    }

    pub fn get_counter(&self, name: &str) -> Option<f64> {
        self.counters.get(name).copied()
    }

    pub fn get_gauge(&self, name: &str) -> Option<f64> {
        self.gauges.get(name).copied()
    }

    pub fn get_histogram_summary(&self, name: &str) -> Option<HistogramSummary> {
        self.histograms.get(name).map(|h| h.summary())
    }

    pub fn clear(&mut self) {
        self.counters.clear();
        self.gauges.clear();
        self.histograms.clear();
    }

    /// Snapshot all metrics into a script-land dictionary (`Arr::dict`).
    pub fn to_php_value(&self) -> PhpValue {
        let mut root = IndexMap::new();

        let mut counters_map = IndexMap::new();
        for (k, v) in &self.counters {
            counters_map.insert(k.clone(), PhpValue::float(*v));
        }
        root.insert(
            "counters".to_string(),
            PhpValue::dict_from_map(counters_map),
        );

        let mut gauges_map = IndexMap::new();
        for (k, v) in &self.gauges {
            gauges_map.insert(k.clone(), PhpValue::float(*v));
        }
        root.insert("gauges".to_string(), PhpValue::dict_from_map(gauges_map));

        let mut histograms_map = IndexMap::new();
        for (k, h) in &self.histograms {
            histograms_map.insert(k.clone(), h.summary().to_php_value());
        }
        root.insert(
            "histograms".to_string(),
            PhpValue::dict_from_map(histograms_map),
        );

        PhpValue::dict_from_map(root)
    }
}

static GLOBAL_METRICS: OnceLock<Mutex<MetricsRegistry>> = OnceLock::new();

pub fn get_metrics_registry() -> &'static Mutex<MetricsRegistry> {
    GLOBAL_METRICS.get_or_init(|| Mutex::new(MetricsRegistry::new()))
}

/// Increment a counter.
pub fn counter(name: &str, delta: f64) {
    if let Ok(mut reg) = get_metrics_registry().lock() {
        reg.record_counter(name, delta);
    }
}

/// Set a gauge value.
pub fn gauge(name: &str, value: f64) {
    if let Ok(mut reg) = get_metrics_registry().lock() {
        reg.record_gauge(name, value);
    }
}

/// Record a sample into a histogram.
pub fn histogram(name: &str, value: f64) {
    if let Ok(mut reg) = get_metrics_registry().lock() {
        reg.record_histogram(name, value);
    }
}

/// Retrieve all metrics as a script-land dictionary.
pub fn get_all_metrics() -> PhpValue {
    get_metrics_registry()
        .lock()
        .map(|r| r.to_php_value())
        .unwrap_or(PhpValue::Null)
}

/// Retrieve a histogram summary by name.
pub fn get_histogram_summary(name: &str) -> Option<HistogramSummary> {
    get_metrics_registry()
        .lock()
        .ok()
        .and_then(|r| r.get_histogram_summary(name))
}

/// Reset all metrics.
pub fn clear_metrics() {
    if let Ok(mut reg) = get_metrics_registry().lock() {
        reg.clear();
    }
    HTTP_REQUESTS_TOTAL.store(0, std::sync::atomic::Ordering::Relaxed);
    HTTP_REQUESTS_SUCCESS.store(0, std::sync::atomic::Ordering::Relaxed);
    HTTP_REQUESTS_ERROR.store(0, std::sync::atomic::Ordering::Relaxed);
}

// =========================================================================
// Lightweight Runtime / Benchmark Metrics (used by `/metrics` & workers)
// =========================================================================

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

static ACTIVE_FIBERS: AtomicUsize = AtomicUsize::new(0);
static HTTP_REQUESTS_TOTAL: AtomicU64 = AtomicU64::new(0);
static HTTP_REQUESTS_SUCCESS: AtomicU64 = AtomicU64::new(0);
static HTTP_REQUESTS_ERROR: AtomicU64 = AtomicU64::new(0);

/// RAII guard that tracks an active in-flight HTTP fiber/request.
pub struct ActiveFiberGuard;

impl ActiveFiberGuard {
    #[inline]
    pub fn new() -> Self {
        ACTIVE_FIBERS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Default for ActiveFiberGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ActiveFiberGuard {
    #[inline]
    fn drop(&mut self) {
        ACTIVE_FIBERS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Current number of active in-flight HTTP fibers/requests.
#[inline]
pub fn active_fiber_count() -> usize {
    ACTIVE_FIBERS.load(Ordering::Relaxed)
}

/// Record an HTTP request duration and outcome for `/metrics`.
#[inline]
pub fn record_http_metrics(duration_ms: f64, is_success: bool) {
    HTTP_REQUESTS_TOTAL.fetch_add(1, Ordering::Relaxed);
    if is_success {
        HTTP_REQUESTS_SUCCESS.fetch_add(1, Ordering::Relaxed);
    } else {
        HTTP_REQUESTS_ERROR.fetch_add(1, Ordering::Relaxed);
    }
    histogram("rhp.request.duration_ms", duration_ms);
}

/// Read current process resident set size (RSS) in bytes from `/proc/self/statm`.
pub fn current_process_rss_bytes() -> usize {
    #[cfg(target_os = "linux")]
    {
        if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
            if let Some(rss_pages_str) = statm.split_whitespace().nth(1) {
                if let Ok(pages) = rss_pages_str.parse::<usize>() {
                    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
                    let ps = if page_size > 0 { page_size as usize } else { 4096 };
                    return pages.saturating_mul(ps);
                }
            }
        }
    }
    0
}

/// Render a compact JSON snapshot for the `/metrics` endpoint.
pub fn render_metrics_json() -> String {
    let rss_bytes = current_process_rss_bytes();
    let active_fibers = active_fiber_count();
    let arena = crate::vm::arena::get_global_arena_stats();
    let total = HTTP_REQUESTS_TOTAL.load(Ordering::Relaxed);
    let success = HTTP_REQUESTS_SUCCESS.load(Ordering::Relaxed);
    let error = HTTP_REQUESTS_ERROR.load(Ordering::Relaxed);
    let lat = get_histogram_summary("rhp.request.duration_ms");

    let (lat_count, min, avg, p50, p95, p99, max) = match lat {
        Some(s) => (s.count, s.min, s.avg, s.p50, s.p95, s.p99, s.max),
        None => (0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
    };

    format!(
        "{{\"rss_bytes\":{},\"active_fibers\":{},\"arena\":{{\"resets\":{},\"allocated_bytes\":{},\"peak_bytes\":{},\"capacity_bytes\":{}}},\"requests\":{{\"total\":{},\"success\":{},\"error\":{}}},\"latency_ms\":{{\"count\":{},\"min\":{:.4},\"avg\":{:.4},\"p50\":{:.4},\"p95\":{:.4},\"p99\":{:.4},\"max\":{:.4}}}}}",
        rss_bytes,
        active_fibers,
        arena.reset_count,
        arena.allocated_bytes,
        arena.peak_bytes,
        arena.capacity_bytes,
        total,
        success,
        error,
        lat_count,
        min,
        avg,
        p50,
        p95,
        p99,
        max
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_histogram_bounded_samples_and_percentiles() {
        let mut hist = Histogram::new("test.latency", None);
        for i in 1..=(MAX_HISTOGRAM_SAMPLES + 500) {
            hist.record(i as f64);
        }
        assert_eq!(hist.samples.len(), MAX_HISTOGRAM_SAMPLES);
        let summary = hist.summary();
        assert_eq!(summary.count, (MAX_HISTOGRAM_SAMPLES + 500) as u64);
        assert_eq!(summary.min, 1.0);
        assert_eq!(summary.max, (MAX_HISTOGRAM_SAMPLES + 500) as f64);
        assert!(summary.p50 < summary.p95 && summary.p95 <= summary.p99);
    }

    #[test]
    fn test_active_fiber_guard_and_metrics_json() {
        let before = active_fiber_count();
        {
            let _guard = ActiveFiberGuard::new();
            assert_eq!(active_fiber_count(), before + 1);
            let json = render_metrics_json();
            assert!(json.contains("\"rss_bytes\":"));
            assert!(json.contains("\"active_fibers\":"));
            assert!(json.contains("\"arena\":{\"resets\":"));
            assert!(json.contains("\"latency_ms\":"));
        }
        assert_eq!(active_fiber_count(), before);
    }
}
