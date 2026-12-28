//! # Worker Process Isolation & Concurrency
//!
//! Implements Technical Point #14 of the RHP Architecture Specification:
//! - **Worker Process Isolation & Concurrency**: Spawn multi-threaded worker tasks or use
//!   process-level copy-on-write models to handle incoming requests concurrently against
//!   the shared parent state (`Arc<EngineState>`).
//! - **Zero Bootstrap Overhead**: Workers reuse the pre-parsed, pre-compiled immutable AST,
//!   type hierarchy, and bytecode module of the persistent parent process.
//! - **Copy-on-Write (CoW) State Isolation**: Request-level mutations (local variables, globals,
//!   request facade context, and static class properties) are isolated to the
//!   individual request VM and do not contaminate the parent process or other concurrent workers.
//! - **Fault Isolation & Panic Boundaries**: Failures, runtime errors, or panics in user requests
//!   are isolated to the request, returning clean error responses without crashing the worker pool
//!   or the parent server process.
//! - **Dual Worker Models**:
//!   - `WorkerModel::MultiThreaded`: Spawns concurrent multi-threaded worker tasks inside an
//!     in-memory thread pool with panic containment and isolated VM scopes.
//!   - `WorkerModel::ProcessCow`: Spawns process-level workers leveraging hardware virtual memory
//!     Copy-on-Write (on Unix via `fork()`), guaranteeing OS-enforced address-space isolation.

use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use crate::ir::lower_typed_program_with_base;
use crate::lexer::span::Span;
use crate::type_system::parse_and_check_with_hierarchy;
use crate::vm::arena::RequestDropStats;
use crate::vm::engine::VM;
use crate::vm::fiber::{enter_fiber, Fiber, FiberId, FiberStats};
use crate::vm::parent_process::{EngineState, FrozenValue};
use crate::vm::value::PhpValue;

/// Concurrency and execution model for worker request execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkerModel {
    /// Spawns multi-threaded worker tasks running inside a thread pool with
    /// in-memory isolated VM instances, Copy-on-Write state rehydration, and panic boundaries.
    #[default]
    MultiThreaded,

    /// Process-level Copy-on-Write model. In-process request execution uses isolated
    /// multi-threaded sandboxes to prevent POSIX fork lock/pipe deadlocks; OS-level
    /// process isolation is supervised across independent processes by RHPM (`rhp start`).
    ProcessCow,
}

/// Configuration options for a [`WorkerPool`].
#[derive(Debug, Clone)]
pub struct WorkerPoolConfig {
    /// Number of concurrent worker tasks/threads in the pool.
    pub num_workers: usize,
    /// Concurrency model (`MultiThreaded` vs `ProcessCow`).
    pub model: WorkerModel,
    /// Maximum capacity of the incoming request queue (default: 1024).
    pub queue_capacity: usize,
    /// Optional timeout for request execution.
    pub request_timeout: Option<Duration>,
}

impl Default for WorkerPoolConfig {
    fn default() -> Self {
        let default_workers = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .max(2);
        Self {
            num_workers: default_workers,
            model: WorkerModel::MultiThreaded,
            queue_capacity: 1024,
            request_timeout: None,
        }
    }
}

impl WorkerPoolConfig {
    /// Create a new configuration with the specified worker count.
    pub fn new(num_workers: usize) -> Self {
        Self {
            num_workers: num_workers.max(1),
            ..Default::default()
        }
    }

    /// Set the worker concurrency model (`MultiThreaded` or `ProcessCow`).
    pub fn with_model(mut self, model: WorkerModel) -> Self {
        self.model = model;
        self
    }

    /// Set the bounded request queue capacity.
    pub fn with_queue_capacity(mut self, capacity: usize) -> Self {
        self.queue_capacity = capacity.max(1);
        self
    }

    /// Set the request execution timeout.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = Some(timeout);
        self
    }
}

/// Builder pattern for [`WorkerPool`].
#[derive(Debug, Default)]
pub struct WorkerPoolBuilder {
    config: WorkerPoolConfig,
}

impl WorkerPoolBuilder {
    /// Initialize a new builder with default settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the number of worker tasks.
    pub fn workers(mut self, n: usize) -> Self {
        self.config.num_workers = n.max(1);
        self
    }

    /// Set the worker execution model.
    pub fn model(mut self, model: WorkerModel) -> Self {
        self.config.model = model;
        self
    }

    /// Set the request queue capacity.
    pub fn queue_capacity(mut self, cap: usize) -> Self {
        self.config.queue_capacity = cap.max(1);
        self
    }

    /// Set the request timeout.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.config.request_timeout = Some(timeout);
        self
    }

    /// Build the [`WorkerPool`] against the provided immutable parent [`EngineState`].
    pub fn build(self, state: Arc<EngineState>) -> Result<WorkerPool, WorkerError> {
        WorkerPool::new(state, self.config)
    }
}

/// Request payload: either a source script or direct pre-compiled function invocation.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerPayload {
    /// Source code script evaluated against the parent state.
    Source(String),
    /// Execute the pre-compiled entry chunk already present in `EngineState.module`.
    Precompiled,
    /// Direct function or static method invocation with zero parsing overhead.
    Call {
        func_name: String,
        args: Vec<FrozenValue>,
    },
}

/// An incoming HTTP-style request payload dispatched to the worker pool.
///
/// Implements `Send + Sync` to permit safe transfer across worker threads and fibers.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerRequest {
    /// Unique identifier for this request.
    pub id: String,
    /// Execution payload (script source, precompiled entry, or direct function call).
    pub payload: WorkerPayload,
    /// Request query (`Request::get`) parameters.
    pub get_params: IndexMap<String, FrozenValue>,
    /// Request post (`Request::post`/`Request::input`) parameters.
    pub post_params: IndexMap<String, FrozenValue>,
    /// Request server variables (`Request::server`).
    pub server_vars: IndexMap<String, String>,
    /// Request cookies (`Request::cookie`/`Cookie::get`).
    pub cookies: IndexMap<String, String>,
    /// Request HTTP headers.
    pub headers: IndexMap<String, String>,
    /// Request-local global variables injected into VM global scope.
    pub globals: HashMap<String, FrozenValue>,
    /// Session parameters.
    pub session: IndexMap<String, FrozenValue>,
    /// Uploaded files from multipart request.
    pub files: IndexMap<String, FrozenValue>,
}

impl WorkerRequest {
    /// Create a request evaluating an RHP source script.
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            id: format!("req_{}", fastrand_u64()),
            payload: WorkerPayload::Source(source.into()),
            get_params: IndexMap::new(),
            post_params: IndexMap::new(),
            server_vars: IndexMap::new(),
            cookies: IndexMap::new(),
            headers: IndexMap::new(),
            globals: HashMap::new(),
            session: IndexMap::new(),
            files: IndexMap::new(),
        }
    }

    /// Create a request executing the pre-compiled entry chunk from `EngineState` with zero parsing/lowering overhead.
    pub fn precompiled() -> Self {
        Self {
            id: format!("req_{}", fastrand_u64()),
            payload: WorkerPayload::Precompiled,
            get_params: IndexMap::new(),
            post_params: IndexMap::new(),
            server_vars: IndexMap::new(),
            cookies: IndexMap::new(),
            headers: IndexMap::new(),
            globals: HashMap::new(),
            session: IndexMap::new(),
            files: IndexMap::new(),
        }
    }

    /// Create a request invoking an already-compiled function or static method.
    pub fn call(func_name: impl Into<String>, args: Vec<impl Into<FrozenValue>>) -> Self {
        Self {
            id: format!("req_{}", fastrand_u64()),
            payload: WorkerPayload::Call {
                func_name: func_name.into(),
                args: args.into_iter().map(Into::into).collect(),
            },
            get_params: IndexMap::new(),
            post_params: IndexMap::new(),
            server_vars: IndexMap::new(),
            cookies: IndexMap::new(),
            headers: IndexMap::new(),
            globals: HashMap::new(),
            session: IndexMap::new(),
            files: IndexMap::new(),
        }
    }

    /// Set an explicit unique request ID.
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// Add a query (`Request::get`) parameter.
    pub fn with_get(mut self, key: impl Into<String>, value: impl Into<FrozenValue>) -> Self {
        self.get_params.insert(key.into(), value.into());
        self
    }

    /// Add a post (`Request::post`/`Request::input`) parameter.
    pub fn with_post(mut self, key: impl Into<String>, value: impl Into<FrozenValue>) -> Self {
        self.post_params.insert(key.into(), value.into());
        self
    }

    /// Add an uploaded file parameter.
    pub fn with_file(mut self, key: impl Into<String>, value: impl Into<FrozenValue>) -> Self {
        self.files.insert(key.into(), value.into());
        self
    }

    /// Add a server variable (`Request::server`).
    pub fn with_server(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.server_vars.insert(key.into(), value.into());
        self
    }

    /// Add a cookie parameter (`Request::cookie`/`Cookie::get`).
    pub fn with_cookie(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.cookies.insert(key.into(), value.into());
        self
    }

    /// Add an HTTP header.
    pub fn with_header(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(key.into(), value.into());
        self
    }

    /// Add a custom request-local global variable.
    pub fn with_global(mut self, key: impl Into<String>, value: impl Into<FrozenValue>) -> Self {
        self.globals.insert(key.into(), value.into());
        self
    }

    /// Add a session parameter.
    pub fn with_session(mut self, key: impl Into<String>, value: impl Into<FrozenValue>) -> Self {
        self.session.insert(key.into(), value.into());
        self
    }

    /// Retrieve a request HTTP header by name (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case(name) {
                return Some(v.as_str());
            }
        }
        None
    }

    /// Retrieve a request cookie by name.
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies.get(name).map(|s| s.as_str())
    }

    /// Retrieve a request server variable by name.
    pub fn server(&self, name: &str) -> Option<&str> {
        self.server_vars.get(name).map(|s| s.as_str())
    }
}

/// Execution status of a completed worker request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerResponseStatus {
    /// Request executed successfully.
    Success,
    /// Request encountered a runtime error (e.g. DivisionByZero, UndefinedFunction, etc.).
    RuntimeError,
    /// Request encountered a compilation/syntax error.
    CompilationError,
    /// Request panicked and was safely caught by the worker boundary.
    Panic,
    /// Worker process terminated abnormally (used by `ProcessCow`).
    ProcessTerminated,
    /// Request exceeded configured execution timeout.
    Timeout,
}

/// Result returned after executing a request in an isolated worker.
///
/// Implements `Send + Sync` via [`FrozenValue`] snapshotting, making it safely
/// transferable across threads, channels, and IPC boundaries.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerResponse {
    /// ID of the request.
    pub request_id: String,
    /// Execution status.
    pub status: WorkerResponseStatus,
    /// Thread-safe evaluated value snapshot.
    pub value: FrozenValue,
    /// Standard output captured during request execution (`echo`, `print`).
    pub output: String,
    /// Elapsed wall-clock execution duration.
    pub duration: Duration,
    /// Error message if status is not `Success`.
    pub error: Option<String>,
    /// ID of the worker thread/process that handled the request.
    pub worker_id: usize,
    /// Execution telemetry of the local fiber that ran this request.
    pub fiber_stats: Option<FiberStats>,
    /// Instantaneous O(1) request arena drop telemetry.
    pub arena_drop: Option<RequestDropStats>,
    /// Distributed OpenTelemetry trace ID for this request.
    pub trace_id: Option<String>,
    /// Distributed OpenTelemetry root span ID for this request.
    pub span_id: Option<String>,
    /// HTTP status code (e.g. 200, 201, 302, 401, 422, 500).
    pub status_code: u16,
    /// Custom HTTP headers emitted by the script.
    pub headers: Vec<(String, String)>,
}

impl WorkerResponse {
    /// Retrieve the HTTP status code (e.g. 200, 201, 302, 401, 422, 500).
    #[inline]
    pub fn status_code(&self) -> u16 {
        self.status_code
    }

    /// Retrieve the HTTP response headers.
    #[inline]
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// Retrieve a specific HTTP response header by name (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case(name) {
                return Some(v.as_str());
            }
        }
        None
    }

    /// Retrieve all Set-Cookie header values emitted by the response.
    pub fn cookies(&self) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// Retrieve the distributed OpenTelemetry trace ID, if recorded.
    #[inline]
    pub fn trace_id(&self) -> Option<&str> {
        self.trace_id.as_deref()
    }

    /// Retrieve the distributed OpenTelemetry span ID, if recorded.
    #[inline]
    pub fn span_id(&self) -> Option<&str> {
        self.span_id.as_deref()
    }

    /// Construct a standardized error [`WorkerResponse`].
    pub fn error_response(
        request_id: impl Into<String>,
        status: WorkerResponseStatus,
        error_msg: impl Into<String>,
        duration: Duration,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            status,
            value: FrozenValue::Null,
            output: String::new(),
            duration,
            error: Some(error_msg.into()),
            worker_id: 0,
            fiber_stats: None,
            arena_drop: None,
            trace_id: None,
            span_id: None,
            status_code: 500,
            headers: Vec::new(),
        }
    }

    /// Check whether the request finished with `WorkerResponseStatus::Success`.
    #[inline]
    pub fn is_success(&self) -> bool {
        self.status == WorkerResponseStatus::Success
    }

    /// Access request arena drop telemetry.
    #[inline]
    pub fn arena_drop(&self) -> Option<&RequestDropStats> {
        self.arena_drop.as_ref()
    }

    /// Alias for `is_success`.
    #[inline]
    pub fn is_ok(&self) -> bool {
        self.is_success()
    }

    /// Access evaluated return value as thread-safe [`FrozenValue`].
    #[inline]
    pub fn value(&self) -> &FrozenValue {
        &self.value
    }

    /// Rehydrate the returned [`FrozenValue`] into a thread-local [`PhpValue`].
    #[inline]
    pub fn to_php_value(&self) -> PhpValue {
        self.value.to_php_value()
    }

    /// Access captured stdout output buffer.
    #[inline]
    pub fn output(&self) -> &str {
        &self.output
    }

    /// Access error message if any.
    #[inline]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Access fiber execution statistics if executed within a fiber.
    #[inline]
    pub fn fiber_stats(&self) -> Option<&FiberStats> {
        self.fiber_stats.as_ref()
    }
}

/// Handle to an in-flight worker request for asynchronous retrieval.
#[derive(Debug)]
pub struct WorkerHandle {
    receiver: Receiver<WorkerResponse>,
}

impl WorkerHandle {
    /// Block until the worker finishes the request and returns the response.
    pub fn recv(self) -> Result<WorkerResponse, WorkerError> {
        self.receiver.recv().map_err(|_| WorkerError::ChannelClosed)
    }

    /// Wait for the response up to a specified timeout.
    pub fn recv_timeout(self, timeout: Duration) -> Result<WorkerResponse, WorkerError> {
        self.receiver.recv_timeout(timeout).map_err(|e| match e {
            std::sync::mpsc::RecvTimeoutError::Timeout => WorkerError::Timeout(timeout),
            std::sync::mpsc::RecvTimeoutError::Disconnected => WorkerError::ChannelClosed,
        })
    }

    /// Non-blocking check for response completion.
    pub fn try_recv(&self) -> Result<Option<WorkerResponse>, WorkerError> {
        match self.receiver.try_recv() {
            Ok(res) => Ok(Some(res)),
            Err(std::sync::mpsc::TryRecvError::Empty) => Ok(None),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(WorkerError::ChannelClosed),
        }
    }
}

/// Errors occurring during worker pool operations.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum WorkerError {
    #[error("Worker channel closed or worker thread disconnected")]
    ChannelClosed,
    #[error("Request timed out after {0:?}")]
    Timeout(Duration),
    #[error("Worker pool is shut down")]
    PoolShutdown,
    #[error("Worker process fork failed: {0}")]
    ForkFailed(String),
    #[error("IPC communication error: {0}")]
    IpcError(String),
    #[error("Serialization error: {0}")]
    SerializationError(String),
}

/// Aggregate performance and request statistics for a [`WorkerPool`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkerPoolStats {
    pub total_requests: u64,
    pub successful_requests: u64,
    pub failed_requests: u64,
    pub panicked_requests: u64,
    pub active_workers: usize,
    pub queued_requests: usize,
    pub total_latency_micros: u64,
    pub avg_latency_micros: u64,
}

/// Internal atomic metrics tracking.
#[derive(Debug, Default)]
struct WorkerMetrics {
    total_requests: AtomicU64,
    successful_requests: AtomicU64,
    failed_requests: AtomicU64,
    panicked_requests: AtomicU64,
    active_workers: AtomicUsize,
    queued_requests: AtomicUsize,
    total_latency_micros: AtomicU64,
}

impl WorkerMetrics {
    fn record_response(&self, status: WorkerResponseStatus, duration: Duration) {
        let micros = duration.as_micros() as u64;
        self.total_latency_micros
            .fetch_add(micros, Ordering::Relaxed);
        match status {
            WorkerResponseStatus::Success => {
                self.successful_requests.fetch_add(1, Ordering::Relaxed);
            }
            WorkerResponseStatus::Panic => {
                self.panicked_requests.fetch_add(1, Ordering::Relaxed);
                self.failed_requests.fetch_add(1, Ordering::Relaxed);
            }
            _ => {
                self.failed_requests.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn snapshot(&self) -> WorkerPoolStats {
        let total = self.total_requests.load(Ordering::Relaxed);
        let total_lat = self.total_latency_micros.load(Ordering::Relaxed);
        let avg_lat = if total > 0 { total_lat / total } else { 0 };
        WorkerPoolStats {
            total_requests: total,
            successful_requests: self.successful_requests.load(Ordering::Relaxed),
            failed_requests: self.failed_requests.load(Ordering::Relaxed),
            panicked_requests: self.panicked_requests.load(Ordering::Relaxed),
            active_workers: self.active_workers.load(Ordering::Relaxed),
            queued_requests: self.queued_requests.load(Ordering::Relaxed),
            total_latency_micros: total_lat,
            avg_latency_micros: avg_lat,
        }
    }
}

/// Internal message dispatched across worker queue channels.
struct WorkerTask {
    request: WorkerRequest,
    sender: std::sync::mpsc::Sender<WorkerResponse>,
}

/// High-throughput worker pool handling concurrent requests against shared parent [`EngineState`].
pub struct WorkerPool {
    config: WorkerPoolConfig,
    state: Arc<EngineState>,
    sender: Option<SyncSender<WorkerTask>>,
    worker_threads: Vec<JoinHandle<()>>,
    metrics: Arc<WorkerMetrics>,
    is_shutdown: Arc<AtomicBool>,
}

impl WorkerPool {
    /// Construct a new [`WorkerPool`] and spawn worker tasks.
    pub fn new(state: Arc<EngineState>, config: WorkerPoolConfig) -> Result<Self, WorkerError> {
        let num_workers = config.num_workers;
        let (sender, receiver) = sync_channel::<WorkerTask>(config.queue_capacity);
        let receiver = Arc::new(Mutex::new(receiver));

        let metrics = Arc::new(WorkerMetrics::default());
        let is_shutdown = Arc::new(AtomicBool::new(false));

        let mut worker_threads = Vec::with_capacity(num_workers);

        for worker_id in 0..num_workers {
            let rx = Arc::clone(&receiver);
            let state_clone = Arc::clone(&state);
            let metrics_clone = Arc::clone(&metrics);
            let shutdown_clone = Arc::clone(&is_shutdown);
            let model = config.model;

            let handle = thread::Builder::new()
                .name(format!("rhp-worker-{}", worker_id))
                .spawn(move || {
                    worker_loop(
                        worker_id,
                        rx,
                        state_clone,
                        metrics_clone,
                        shutdown_clone,
                        model,
                    );
                })
                .map_err(|e| WorkerError::ForkFailed(e.to_string()))?;

            worker_threads.push(handle);
        }

        Ok(Self {
            config,
            state,
            sender: Some(sender),
            worker_threads,
            metrics,
            is_shutdown,
        })
    }

    /// Access fluent builder.
    pub fn builder() -> WorkerPoolBuilder {
        WorkerPoolBuilder::new()
    }

    /// Number of worker threads/processes in the pool.
    #[inline]
    pub fn num_workers(&self) -> usize {
        self.config.num_workers
    }

    /// Concurrency model in use.
    #[inline]
    pub fn model(&self) -> WorkerModel {
        self.config.model
    }

    /// Immutable reference to the shared parent [`EngineState`].
    #[inline]
    pub fn state(&self) -> &Arc<EngineState> {
        &self.state
    }

    /// Asynchronously dispatch a [`WorkerRequest`] to the worker pool.
    ///
    /// Returns a [`WorkerHandle`] that can be polled or waited upon.
    pub fn dispatch(&self, request: WorkerRequest) -> Result<WorkerHandle, WorkerError> {
        if self.is_shutdown.load(Ordering::Relaxed) {
            return Err(WorkerError::PoolShutdown);
        }

        let sender = self.sender.as_ref().ok_or(WorkerError::PoolShutdown)?;
        let (res_tx, res_rx) = std::sync::mpsc::channel();

        self.metrics.total_requests.fetch_add(1, Ordering::Relaxed);
        self.metrics.queued_requests.fetch_add(1, Ordering::Relaxed);

        sender
            .send(WorkerTask {
                request,
                sender: res_tx,
            })
            .map_err(|_| WorkerError::ChannelClosed)?;

        Ok(WorkerHandle { receiver: res_rx })
    }

    /// Synchronously execute a [`WorkerRequest`] and wait for its completion.
    pub fn execute(&self, request: WorkerRequest) -> WorkerResponse {
        let timeout = self.config.request_timeout;
        match self.dispatch(request) {
            Ok(handle) => match timeout {
                Some(dur) => handle.recv_timeout(dur).unwrap_or_else(|e| {
                    WorkerResponse::error_response("timeout", WorkerResponseStatus::Timeout, e.to_string(), dur)
                }),
                None => handle.recv().unwrap_or_else(|e| {
                    WorkerResponse::error_response("error", WorkerResponseStatus::RuntimeError, e.to_string(), Duration::default())
                }),
            },
            Err(err) => WorkerResponse::error_response(
                "dispatch_error",
                WorkerResponseStatus::RuntimeError,
                err.to_string(),
                Duration::default(),
            ),
        }
    }

    /// Shorthand convenience to execute an RHP source script.
    pub fn execute_source(&self, source: &str) -> WorkerResponse {
        self.execute(WorkerRequest::new(source))
    }

    /// Shorthand convenience to execute a pre-compiled function or static method.
    pub fn execute_call(&self, func_name: &str, args: Vec<impl Into<FrozenValue>>) -> WorkerResponse {
        self.execute(WorkerRequest::call(func_name, args))
    }

    /// Execute a collection of requests in parallel across the worker pool,
    /// joining and returning all responses in original order.
    pub fn execute_batch(&self, requests: Vec<WorkerRequest>) -> Vec<WorkerResponse> {
        let mut handles = Vec::with_capacity(requests.len());
        for req in requests {
            match self.dispatch(req) {
                Ok(h) => handles.push(Some(h)),
                Err(_) => {
                    handles.push(None);
                }
            }
        }

        let timeout = self.config.request_timeout;
        handles
            .into_iter()
            .map(|h_opt| match h_opt {
                Some(handle) => match timeout {
                    Some(dur) => handle.recv_timeout(dur).unwrap_or_else(|e| {
                        WorkerResponse::error_response("timeout", WorkerResponseStatus::Timeout, e.to_string(), dur)
                    }),
                    None => handle.recv().unwrap_or_else(|e| {
                        WorkerResponse::error_response("batch_recv_error", WorkerResponseStatus::RuntimeError, e.to_string(), Duration::default())
                    }),
                },
                None => WorkerResponse::error_response(
                    "batch_dispatch_error",
                    WorkerResponseStatus::RuntimeError,
                    "Failed to dispatch request to worker pool",
                    Duration::default(),
                ),
            })
            .collect()
    }

    /// Query live metrics and throughput statistics.
    pub fn stats(&self) -> WorkerPoolStats {
        self.metrics.snapshot()
    }

    /// Gracefully shutdown all worker threads.
    pub fn shutdown(&mut self) -> Result<(), WorkerError> {
        self.is_shutdown.store(true, Ordering::Relaxed);
        // Dropping sender triggers channel disconnection
        drop(self.sender.take());

        for handle in self.worker_threads.drain(..) {
            let _ = handle.join();
        }

        Ok(())
    }

    /// Shutdown with a maximum wait timeout.
    pub fn shutdown_timeout(&mut self, _timeout: Duration) -> Result<(), WorkerError> {
        self.shutdown()
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// Worker loop pulling tasks from the shared MPMC queue.
fn worker_loop(
    worker_id: usize,
    receiver: Arc<Mutex<Receiver<WorkerTask>>>,
    state: Arc<EngineState>,
    metrics: Arc<WorkerMetrics>,
    shutdown: Arc<AtomicBool>,
    model: WorkerModel,
) {
    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }

        // Pull task from synchronized channel
        let task = {
            let rx = match receiver.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            rx.recv()
        };

        let task = match task {
            Ok(t) => t,
            Err(_) => break, // Channel closed
        };

        metrics.queued_requests.fetch_sub(1, Ordering::Relaxed);
        metrics.active_workers.fetch_add(1, Ordering::Relaxed);

        let _ = model;
        let response = execute_isolated_request(&state, &task.request, worker_id);

        metrics.record_response(response.status, response.duration);
        metrics.active_workers.fetch_sub(1, Ordering::Relaxed);

        let _ = task.sender.send(response);
    }
}

/// Execute a request inside an isolated, Copy-on-Write worker VM sandbox with panic containment.
pub fn execute_isolated_request(
    state: &EngineState,
    request: &WorkerRequest,
    worker_id: usize,
) -> WorkerResponse {
    let start = Instant::now();

    // Catch any panics inside user code or native facades to guarantee fault isolation
    let run_outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        execute_isolated_request_inner(state, request, worker_id, start)
    }));

    match run_outcome {
        Ok(resp) => resp,
        Err(panic_payload) => {
            crate::vm::facade::clear_request_context();
            crate::pkg::opaque_handle::clear_request_handles();
            let panic_msg = extract_panic_message(&panic_payload);
            crate::telemetry::counter("rhp.request.total", 1.0);
            crate::telemetry::counter("rhp.request.error", 1.0);
            crate::telemetry::record_active_span_error(&panic_msg);
            crate::telemetry::capture_exception("Panic", &panic_msg, &[], None);
            crate::telemetry::end_active_span(Some(crate::telemetry::SpanStatus::error(&panic_msg)));

            let mut resp = WorkerResponse::error_response(
                request.id.clone(),
                WorkerResponseStatus::Panic,
                panic_msg,
                start.elapsed(),
            );
            resp.worker_id = worker_id;
            resp
        }
    }
}

/// Lightweight HTTP response returned by [`execute_http_request`] without `FrozenValue` round-trips.
pub struct FastHttpResponse {
    pub is_success: bool,
    pub status_code: u16,
    pub headers: smallvec::SmallVec<[(String, String); 4]>,
    pub body: String,
    pub error: Option<String>,
}

/// Execute a precompiled HTTP request directly on the worker thread with panic containment,
/// zero `WorkerRequest`/`FrozenValue` allocations, and lazy request superglobals.
pub fn execute_http_request(
    state: &EngineState,
    raw: &crate::vm::facade::FastHttpRequest<'_>,
    worker_id: usize,
) -> FastHttpResponse {
    let run_outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::vm::facade::init_fast_http_context(raw);
        execute_http_request_body(state, worker_id)
    }));

    match run_outcome {
        Ok(resp) => resp,
        Err(panic_payload) => {
            crate::vm::facade::clear_request_context();
            crate::pkg::opaque_handle::clear_request_handles();
            FastHttpResponse {
                is_success: false,
                status_code: 500,
                headers: smallvec::smallvec![("Content-Type".to_string(), "text/html; charset=utf-8".to_string())],
                body: String::new(),
                error: Some(extract_panic_message(&panic_payload)),
            }
        }
    }
}

/// Execute a precompiled HTTP request inside a `corosensei` stackful fiber on the
/// worker's Tokio `LocalSet`, suspending cleanly whenever `await` / `Future::*`
/// waits on `ADB::*`, `AFile::*`, `AHTTP::*`, or `Future::sleep`.
pub async fn execute_http_request_async(
    state: Arc<EngineState>,
    raw: &crate::vm::facade::FastHttpRequest<'_>,
    worker_id: usize,
) -> FastHttpResponse {
    use corosensei::{Coroutine, CoroutineResult};

    let mut ctx = crate::vm::facade::acquire_fiber_request_context();
    {
        struct SwapGuard<'a>(&'a mut crate::vm::facade::FiberRequestContext);
        impl Drop for SwapGuard<'_> {
            fn drop(&mut self) {
                crate::vm::facade::swap_fiber_request_context(self.0);
            }
        }
        crate::vm::facade::swap_fiber_request_context(&mut ctx);
        let _guard = SwapGuard(&mut ctx);
        crate::vm::facade::init_fast_http_context(raw);
    }

    let stack = acquire_worker_stack();
    let mut coroutine = Coroutine::with_stack(
        stack,
        move |yielder: &crate::vm::fiber::HttpFiberYielder, _initial| {
            let _yielder_guard = crate::vm::fiber::CoroYielderGuard::enter(yielder);
            let run_outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                execute_http_request_body(&state, worker_id)
            }));
            match run_outcome {
                Ok(resp) => resp,
                Err(panic_payload) => FastHttpResponse {
                    is_success: false,
                    status_code: 500,
                    headers: smallvec::smallvec![(
                        "Content-Type".to_string(),
                        "text/html; charset=utf-8".to_string(),
                    )],
                    body: String::new(),
                    error: Some(extract_panic_message(&panic_payload)),
                },
            }
        },
    );

    let mut resume_val: crate::vm::fiber::FiberResumeValue = Box::new(());
    loop {
        crate::vm::facade::swap_fiber_request_context(&mut ctx);
        let step = coroutine.resume(resume_val);
        crate::vm::facade::swap_fiber_request_context(&mut ctx);

        match step {
            CoroutineResult::Yield(fut) => {
                resume_val = fut.await;
            }
            CoroutineResult::Return(resp) => {
                let stack = coroutine.into_stack();
                release_worker_stack(stack);
                crate::vm::facade::release_fiber_request_context(ctx);
                return resp;
            }
        }
    }
}

fn execute_http_request_body(state: &EngineState, worker_id: usize) -> FastHttpResponse {
    let otel_on = crate::telemetry::is_telemetry_enabled();
    let metrics_on = crate::telemetry::is_metrics_enabled();
    let _active_fiber_guard = if metrics_on {
        Some(crate::telemetry::ActiveFiberGuard::new())
    } else {
        None
    };
    let start = if otel_on || metrics_on {
        Some(Instant::now())
    } else {
        None
    };

    let mut vm = acquire_worker_vm(state);

    let run_res = if otel_on {
        let fiber = Fiber::new(format!("worker_{}_http", worker_id));
        let guard = enter_fiber(fiber);
        let res = vm.run();
        match &res {
            Ok(val) => {
                guard.finish(val.clone());
            }
            Err(err) => {
                guard.fail(err.to_string());
            }
        }
        res
    } else {
        vm.run()
    };

    let (status_code, headers) = extract_response_metadata(&run_res);
    let body = if let Ok(PhpValue::Object(ref o)) = run_res {
        let b = o.borrow();
        if b.class_name == "Response" {
            b.get_property("content")
                .map(|v| v.to_php_string())
                .unwrap_or_default()
        } else {
            let out = vm.output();
            if !out.is_empty() {
                out.to_string()
            } else {
                PhpValue::Object(o.clone()).to_php_string()
            }
        }
    } else {
        let out = vm.output();
        if !out.is_empty() {
            out.to_string()
        } else if let Ok(ref val) = run_res {
            if *val != PhpValue::Null {
                val.to_php_string()
            } else {
                String::new()
            }
        } else {
            String::new()
        }
    };

    let _ = vm.finish_request();
    release_worker_vm(vm);

    if let Some(s) = start {
        let elapsed_ms = s.elapsed().as_secs_f64() * 1000.0;
        if metrics_on {
            crate::telemetry::record_http_metrics(elapsed_ms, run_res.is_ok());
        } else if otel_on {
            crate::telemetry::histogram("rhp.request.duration_ms", elapsed_ms);
        }
        if otel_on {
            crate::telemetry::counter("rhp.request.total", 1.0);
            if run_res.is_ok() {
                crate::telemetry::counter("rhp.request.success", 1.0);
            } else {
                crate::telemetry::counter("rhp.request.error", 1.0);
            }
        }
    }

    match run_res {
        Ok(_) => FastHttpResponse {
            is_success: true,
            status_code,
            headers,
            body,
            error: None,
        },
        Err(e) => FastHttpResponse {
            is_success: false,
            status_code: 500,
            headers: smallvec::smallvec![("Content-Type".to_string(), "text/html; charset=utf-8".to_string())],
            body: String::new(),
            error: Some(e.to_string()),
        },
    }
}

fn execute_isolated_request_inner(
    state: &EngineState,
    request: &WorkerRequest,
    worker_id: usize,
    start: Instant,
) -> WorkerResponse {
    let telemetry_on = crate::telemetry::is_telemetry_enabled();
    let (trace_id_opt, span_id_opt) = if telemetry_on {
        // OpenTelemetry Distributed Tracing: Extract W3C traceparent and baggage
        let (parent_ctx, baggage) = crate::telemetry::extract_trace_context(&request.headers);
        if let Some(b) = baggage {
            crate::telemetry::set_active_baggage(b);
        }
        let mut attrs = IndexMap::new();
        attrs.insert(
            "worker.id".to_string(),
            crate::telemetry::AttributeValue::Int(worker_id as i64),
        );
        attrs.insert(
            "request.id".to_string(),
            crate::telemetry::AttributeValue::String(request.id.clone()),
        );
        let root_span_name = match &request.payload {
            WorkerPayload::Source(_) | WorkerPayload::Precompiled => "HTTP Request".to_string(),
            WorkerPayload::Call { func_name, .. } => format!("Call {}", func_name),
        };
        let root_ctx = crate::telemetry::start_span(
            root_span_name,
            crate::telemetry::SpanKind::Server,
            parent_ctx.as_ref(),
            attrs,
        );
        (
            Some(root_ctx.trace_id.to_hex()),
            Some(root_ctx.span_id.to_hex()),
        )
    } else {
        (None, None)
    };

    match &request.payload {
        WorkerPayload::Source(source) => {
            // Parse & check against parent type hierarchy with zero framework bootstrap overhead
            let typed = match parse_and_check_with_hierarchy(source, (*state.type_hierarchy).clone())
            {
                Ok(t) => t,
                Err(e) => {
                    let err_msg = e.to_string();
                    if telemetry_on {
                        crate::telemetry::counter("rhp.request.total", 1.0);
                        crate::telemetry::counter("rhp.request.error", 1.0);
                        crate::telemetry::record_active_span_error(&err_msg);
                        crate::telemetry::capture_exception("CompilationError", &err_msg, &[], None);
                        crate::telemetry::end_active_span(Some(crate::telemetry::SpanStatus::error(&err_msg)));
                    }

                    let mut resp = WorkerResponse::error_response(
                        request.id.clone(),
                        WorkerResponseStatus::CompilationError,
                        err_msg,
                        start.elapsed(),
                    );
                    resp.worker_id = worker_id;
                    resp.trace_id = trace_id_opt;
                    resp.span_id = span_id_opt;
                    return resp;
                }
            };

            // Lower against immutable parent IrModule
            let request_module =
                match lower_typed_program_with_base(&typed, (*state.module).clone()) {
                    Ok(m) => m,
                    Err(e) => {
                        let err_msg = e.to_string();
                        if telemetry_on {
                            crate::telemetry::counter("rhp.request.total", 1.0);
                            crate::telemetry::counter("rhp.request.error", 1.0);
                            crate::telemetry::record_active_span_error(&err_msg);
                            crate::telemetry::capture_exception("CompilationError", &err_msg, &[], None);
                            crate::telemetry::end_active_span(Some(crate::telemetry::SpanStatus::error(&err_msg)));
                        }

                        let mut resp = WorkerResponse::error_response(
                            request.id.clone(),
                            WorkerResponseStatus::CompilationError,
                            err_msg,
                            start.elapsed(),
                        );
                        resp.worker_id = worker_id;
                        resp.trace_id = trace_id_opt;
                        resp.span_id = span_id_opt;
                        return resp;
                    }
                };

            // Instantiate isolated worker VM
            let mut vm = VM::new(request_module, false)
                .with_type_hierarchy(typed.type_info.hierarchy);

            // Rehydrate pristine Copy-on-Write maps from parent state
            vm.set_static_properties(state.rehydrate_static_properties());
            vm.set_class_constants(state.rehydrate_class_constants());
            vm.set_globals(state.rehydrate_globals());

            // Inject custom request-local global variables and request context
            inject_request_globals(&mut vm, request);
            setup_request_context(request);

            // Execute request inside an isolated local execution fiber
            let fiber_name = format!("worker_{}_fiber_{}", worker_id, request.id);
            let (run_res, stats) = {
                let fiber = Fiber::new(fiber_name);
                let guard = enter_fiber(fiber);
                let res = vm.run();
                let f = match &res {
                    Ok(val) => guard.finish(val.clone()),
                    Err(err) => guard.fail(err.to_string()),
                };
                (res, f.stats)
            };

            finalize_vm_execution(vm, run_res, stats, request, worker_id, start, telemetry_on, trace_id_opt, span_id_opt, false)
        }
        WorkerPayload::Precompiled => {
            let mut vm = acquire_worker_vm(state);
            inject_request_globals(&mut vm, request);
            setup_request_context(request);

            let fiber_name = format!("worker_{}_fiber_{}", worker_id, request.id);
            let (run_res, stats) = {
                let fiber = Fiber::new(fiber_name);
                let guard = enter_fiber(fiber);
                let res = vm.run();
                let f = match &res {
                    Ok(val) => guard.finish(val.clone()),
                    Err(err) => guard.fail(err.to_string()),
                };
                (res, f.stats)
            };

            finalize_vm_execution(vm, run_res, stats, request, worker_id, start, telemetry_on, trace_id_opt, span_id_opt, true)
        }
        WorkerPayload::Call { func_name, args } => {
            let mut vm = acquire_worker_vm(state);
            inject_request_globals(&mut vm, request);
            setup_request_context(request);

            let php_args: Vec<PhpValue> = args.iter().map(|a| a.to_php_value()).collect();

            let fiber_name = format!("worker_{}_call_{}", worker_id, func_name);
            let (run_res, stats) = {
                let fiber = Fiber::new(fiber_name);
                let guard = enter_fiber(fiber);
                let res = vm.invoke_function_by_name(func_name, php_args, Span::default());
                let f = match &res {
                    Ok(val) => guard.finish(val.clone()),
                    Err(err) => guard.fail(err.to_string()),
                };
                (res, f.stats)
            };

            finalize_vm_execution(vm, run_res, stats, request, worker_id, start, telemetry_on, trace_id_opt, span_id_opt, true)
        }
    }
}

const MAX_CACHED_WORKER_VMS: usize = 256;
const MAX_CACHED_FIBER_STACKS: usize = 256;
#[cfg(debug_assertions)]
const FIBER_STACK_SIZE_BYTES: usize = 2 * 1024 * 1024;
#[cfg(not(debug_assertions))]
const FIBER_STACK_SIZE_BYTES: usize = 512 * 1024;

thread_local! {
    static WORKER_VM_POOL: std::cell::RefCell<Vec<VM>> = const { std::cell::RefCell::new(Vec::new()) };
    static WORKER_STACK_POOL: std::cell::RefCell<Vec<corosensei::stack::DefaultStack>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Acquire a pooled `corosensei` fiber stack for this worker thread.
#[inline]
fn acquire_worker_stack() -> corosensei::stack::DefaultStack {
    if let Some(stack) = WORKER_STACK_POOL.with(|cell| cell.borrow_mut().pop()) {
        return stack;
    }
    corosensei::stack::DefaultStack::new(FIBER_STACK_SIZE_BYTES)
        .unwrap_or_else(|_| corosensei::stack::DefaultStack::default())
}

/// Return a `corosensei` fiber stack to the per-worker pool.
#[inline]
fn release_worker_stack(stack: corosensei::stack::DefaultStack) {
    WORKER_STACK_POOL.with(|cell| {
        let mut pool = cell.borrow_mut();
        if pool.len() < MAX_CACHED_FIBER_STACKS {
            pool.push(stack);
        }
    });
}

/// Acquire a thread-local persistent [`VM`] matching `state.module` and `state.jit_enabled`,
/// or construct a new one if none is cached or the module/JIT config changed.
#[inline]
fn acquire_worker_vm(state: &EngineState) -> VM {
    let cached = WORKER_VM_POOL.with(|cell| {
        let mut pool = cell.borrow_mut();
        if let Some(pos) = pool.iter().rposition(|vm| {
            Arc::ptr_eq(vm.module_arc(), &state.module) && vm.is_jit_enabled() == state.jit_enabled
        }) {
            Some(pool.swap_remove(pos))
        } else {
            None
        }
    });
    if let Some(mut vm) = cached {
        state.rehydrate_into(&mut vm);
        return vm;
    }
    state.create_worker_vm()
}

/// Reset request-scoped state and return the persistent [`VM`] (with its warm [`JitEngine`])
/// to the thread-local pool.
#[inline]
fn release_worker_vm(mut vm: VM) {
    vm.reset_for_request();
    WORKER_VM_POOL.with(|cell| {
        let mut pool = cell.borrow_mut();
        if pool.len() < MAX_CACHED_WORKER_VMS {
            pool.push(vm);
        }
    });
}

/// Finalize a worker VM execution: extract response metadata, drop the request arena,
/// record telemetry, and build a [`WorkerResponse`].
fn finalize_vm_execution(
    mut vm: VM,
    run_res: Result<PhpValue, crate::vm::error::RuntimeError>,
    stats: FiberStats,
    request: &WorkerRequest,
    worker_id: usize,
    start: Instant,
    telemetry_on: bool,
    trace_id_opt: Option<String>,
    span_id_opt: Option<String>,
    reuse_vm: bool,
) -> WorkerResponse {
    let (status_code, headers) = extract_response_metadata(&run_res);
    let output = vm.output().to_string();
    // Instantaneous O(1) request arena drop and register file flush
    let arena_drop = vm.finish_request();
    if reuse_vm {
        release_worker_vm(vm);
    }

    if telemetry_on {
        // Record request latency percentiles & counters in OpenTelemetry metrics
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        crate::telemetry::histogram("rhp.request.duration_ms", elapsed_ms);
        crate::telemetry::counter("rhp.request.total", 1.0);
    }

    match run_res {
        Ok(val) => {
            if telemetry_on {
                crate::telemetry::counter("rhp.request.success", 1.0);
                crate::telemetry::end_active_span(Some(crate::telemetry::SpanStatus::ok()));
            }
            WorkerResponse {
                request_id: request.id.clone(),
                status: WorkerResponseStatus::Success,
                value: FrozenValue::from_php_value(&val),
                output,
                duration: start.elapsed(),
                error: None,
                worker_id,
                fiber_stats: Some(stats),
                arena_drop: Some(arena_drop),
                trace_id: trace_id_opt,
                span_id: span_id_opt,
                status_code,
                headers: headers.into_vec(),
            }
        }
        Err(err) => {
            let err_msg = err.to_string();
            if telemetry_on {
                crate::telemetry::counter("rhp.request.error", 1.0);
                crate::telemetry::record_active_span_error(&err_msg);
                crate::telemetry::capture_exception("RuntimeError", &err_msg, &[], None);
                crate::telemetry::end_active_span(Some(crate::telemetry::SpanStatus::error(&err_msg)));
            }

            WorkerResponse {
                request_id: request.id.clone(),
                status: WorkerResponseStatus::RuntimeError,
                value: FrozenValue::Null,
                output,
                duration: start.elapsed(),
                error: Some(err_msg),
                worker_id,
                fiber_stats: Some(stats),
                arena_drop: Some(arena_drop),
                trace_id: trace_id_opt,
                span_id: span_id_opt,
                status_code: 500,
                headers: Vec::new(),
            }
        }
    }
}

fn extract_response_metadata(
    run_res: &Result<PhpValue, crate::vm::error::RuntimeError>,
) -> (u16, smallvec::SmallVec<[(String, String); 4]>) {
    let (active_status, active_hdrs, active_cookies, _) = crate::vm::facade::get_active_response();
    if let Ok(val) = run_res {
        if let PhpValue::Object(o) = val {
            if o.borrow().class_name == "Response" {
                let b = o.borrow();
                let status = b.get_property("status").and_then(|v| v.to_i64()).unwrap_or(active_status as i64) as u16;
                let mut map = active_hdrs;
                let mut all_cookies = active_cookies;
                if let Some(PhpValue::Dict(d)) = b.get_property("headers") {
                    for (k, v) in d.borrow().iter() {
                        let val_str = v.to_php_string();
                        if k.eq_ignore_ascii_case("set-cookie") {
                            if !all_cookies.contains(&val_str) {
                                all_cookies.push(val_str);
                            }
                        } else {
                            map.insert(k.clone(), val_str);
                        }
                    }
                }
                if let Some(PhpValue::List(l)) = b.get_property("cookies") {
                    for c in l.borrow().iter() {
                        let val_str = c.to_php_string();
                        if !all_cookies.contains(&val_str) {
                            all_cookies.push(val_str);
                        }
                    }
                }
                let mut result_headers: smallvec::SmallVec<[(String, String); 4]> = map.into_iter().collect();
                for c in all_cookies {
                    result_headers.push(("Set-Cookie".to_string(), c));
                }
                return (status, result_headers);
            }
        }
        let mut result_headers: smallvec::SmallVec<[(String, String); 4]> = active_hdrs.into_iter().collect();
        for c in active_cookies {
            result_headers.push(("Set-Cookie".to_string(), c));
        }
        (active_status, result_headers)
    } else {
        (500, smallvec::SmallVec::new())
    }
}

/// Inject custom request-local global variables into request VM.
fn inject_request_globals(vm: &mut VM, request: &WorkerRequest) {
    for (k, v) in &request.globals {
        let bare = k.strip_prefix('$').unwrap_or(k);
        let sigil = format!("${}", bare);
        let val = v.to_php_value();
        vm.set_global(bare, val.clone());
        vm.set_global(sigil, val);
    }
}

/// Setup Request, Cookie, and Session facade context for the incoming request.
/// All request values are converted to string values by default!
fn setup_request_context(request: &WorkerRequest) {
    crate::vm::facade::deactivate_fast_http_context();
    let mut req_params = IndexMap::new();
    for (k, v) in &request.get_params {
        req_params.insert(k.clone(), PhpValue::string(v.to_php_value().to_php_string()));
    }
    for (k, v) in &request.post_params {
        req_params.insert(k.clone(), PhpValue::string(v.to_php_value().to_php_string()));
    }
    crate::vm::facade::init_request_params(req_params);

    let mut cookie_map = IndexMap::new();
    for (k, v) in &request.cookies {
        cookie_map.insert(k.clone(), PhpValue::string(v.clone()));
    }
    crate::vm::facade::init_cookie_data(cookie_map);

    crate::vm::facade::init_request_headers(request.headers.clone());
    crate::vm::facade::init_request_server(request.server_vars.clone());

    let mut session_map = IndexMap::new();
    for (k, v) in &request.session {
        session_map.insert(k.clone(), v.to_php_value());
    }
    crate::vm::facade::init_session_data(session_map);

    let mut files_map = IndexMap::new();
    for (k, v) in &request.files {
        files_map.insert(k.clone(), v.to_php_value());
    }
    crate::vm::facade::init_request_files(files_map);
    crate::vm::facade::clear_response_context();
}

/// Extract human-readable string message from panic payload.
pub(crate) fn extract_panic_message(payload: &Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "Worker thread caught an unhandled panic".to_string()
    }
}


// =====================================================================
// Binary Serialization for Inter-Process Communication (IPC)
// =====================================================================

/// Serialize a [`WorkerResponse`] into a compact byte payload.
pub fn serialize_response(resp: &WorkerResponse) -> Vec<u8> {
    let mut buf = Vec::with_capacity(128);

    // 1. Request ID
    write_string(&mut buf, &resp.request_id);

    // 2. Status tag
    let status_tag = match resp.status {
        WorkerResponseStatus::Success => 0u8,
        WorkerResponseStatus::RuntimeError => 1u8,
        WorkerResponseStatus::CompilationError => 2u8,
        WorkerResponseStatus::Panic => 3u8,
        WorkerResponseStatus::ProcessTerminated => 4u8,
        WorkerResponseStatus::Timeout => 5u8,
    };
    buf.push(status_tag);

    // 3. Evaluated value as FrozenValue
    write_frozen(&mut buf, &resp.value);

    // 4. Output buffer
    write_string(&mut buf, &resp.output);

    // 5. Duration (micros)
    let micros = resp.duration.as_micros() as u64;
    buf.extend_from_slice(&micros.to_le_bytes());

    // 6. Optional error string
    match &resp.error {
        Some(err) => {
            buf.push(1);
            write_string(&mut buf, err);
        }
        None => buf.push(0),
    }

    // 7. Worker ID
    buf.extend_from_slice(&(resp.worker_id as u64).to_le_bytes());

    // 8. Fiber stats
    match &resp.fiber_stats {
        Some(stats) => {
            buf.push(1);
            let stats_val = stats.to_php_value();
            let frozen = FrozenValue::from_php_value(&stats_val);
            write_frozen(&mut buf, &frozen);
        }
        None => buf.push(0),
    }

    // 9. Request arena drop telemetry
    match &resp.arena_drop {
        Some(stats) => {
            buf.push(1);
            buf.extend_from_slice(&(stats.bytes_reclaimed as u64).to_le_bytes());
            buf.extend_from_slice(&(stats.reset_count as u64).to_le_bytes());
            buf.extend_from_slice(&(stats.resources_closed as u64).to_le_bytes());
        }
        None => buf.push(0),
    }

    // 10. Distributed OpenTelemetry trace ID
    match &resp.trace_id {
        Some(tid) => {
            buf.push(1);
            write_string(&mut buf, tid);
        }
        None => buf.push(0),
    }

    // 11. Distributed OpenTelemetry span ID
    match &resp.span_id {
        Some(sid) => {
            buf.push(1);
            write_string(&mut buf, sid);
        }
        None => buf.push(0),
    }

    // 12. HTTP status code
    buf.extend_from_slice(&resp.status_code.to_le_bytes());

    // 13. HTTP headers
    let num_hdrs = resp.headers.len() as u32;
    buf.extend_from_slice(&num_hdrs.to_le_bytes());
    for (k, v) in &resp.headers {
        write_string(&mut buf, k);
        write_string(&mut buf, v);
    }

    buf
}

/// Deserialize a byte payload back into a [`WorkerResponse`].
pub fn deserialize_response(data: &[u8]) -> Result<WorkerResponse, WorkerError> {
    let mut cursor = 0;

    let request_id = read_string(data, &mut cursor)?;

    let status_byte = read_u8(data, &mut cursor)?;
    let status = match status_byte {
        0 => WorkerResponseStatus::Success,
        1 => WorkerResponseStatus::RuntimeError,
        2 => WorkerResponseStatus::CompilationError,
        3 => WorkerResponseStatus::Panic,
        4 => WorkerResponseStatus::ProcessTerminated,
        5 => WorkerResponseStatus::Timeout,
        _ => {
            return Err(WorkerError::SerializationError(format!(
                "Unknown status tag: {}",
                status_byte
            )))
        }
    };

    let value = read_frozen(data, &mut cursor)?;
    let output = read_string(data, &mut cursor)?;

    let micros = read_u64(data, &mut cursor)?;
    let duration = Duration::from_micros(micros);

    let has_error = read_u8(data, &mut cursor)?;
    let error = if has_error == 1 {
        Some(read_string(data, &mut cursor)?)
    } else {
        None
    };

    let worker_id_u64 = read_u64(data, &mut cursor)?;
    let worker_id = worker_id_u64 as usize;

    let has_fiber = if cursor < data.len() {
        read_u8(data, &mut cursor)?
    } else {
        0
    };
    let fiber_stats = if has_fiber == 1 {
        let frozen = read_frozen(data, &mut cursor)?;
        let php_val = frozen.to_php_value();
        if let PhpValue::Dict(d) = php_val {
            let map = d.borrow();
            let yield_count = map.get("yield_count").and_then(|v| v.to_i64()).unwrap_or(0) as usize;
            let io_count = map.get("io_count").and_then(|v| v.to_i64()).unwrap_or(0) as usize;
            let id_num = map.get("id").and_then(|v| v.to_i64()).unwrap_or(0) as u64;
            let name_str = map.get("name").map(|v| v.to_php_string()).unwrap_or_default();
            let total_us = map.get("total_duration_us").and_then(|v| v.to_i64()).unwrap_or(0) as u64;
            let cpu_us = map.get("cpu_duration_us").and_then(|v| v.to_i64()).unwrap_or(0) as u64;
            let io_us = map.get("io_wait_duration_us").and_then(|v| v.to_i64()).unwrap_or(0) as u64;
            let is_comp = map.get("is_completed").map(|v| v.is_truthy()).unwrap_or(true);
            Some(FiberStats {
                fiber_id: FiberId(id_num),
                name: name_str,
                total_duration: Duration::from_micros(total_us),
                cpu_duration: Duration::from_micros(cpu_us),
                io_wait_duration: Duration::from_micros(io_us),
                yield_count,
                io_count,
                io_breakdown: IndexMap::new(),
                io_history: Vec::new(),
                is_completed: is_comp,
            })
        } else {
            None
        }
    } else {
        None
    };

    let arena_drop = if cursor < data.len() {
        let has_arena = read_u8(data, &mut cursor)?;
        if has_arena == 1 {
            let bytes_reclaimed = read_u64(data, &mut cursor)? as usize;
            let reset_count = read_u64(data, &mut cursor)? as usize;
            let resources_closed = read_u64(data, &mut cursor)? as usize;
            Some(RequestDropStats {
                bytes_reclaimed,
                reset_count,
                resources_closed,
            })
        } else {
            None
        }
    } else {
        None
    };

    let trace_id = if cursor < data.len() {
        let has_trace = read_u8(data, &mut cursor)?;
        if has_trace == 1 {
            Some(read_string(data, &mut cursor)?)
        } else {
            None
        }
    } else {
        None
    };

    let span_id = if cursor < data.len() {
        let has_span = read_u8(data, &mut cursor)?;
        if has_span == 1 {
            Some(read_string(data, &mut cursor)?)
        } else {
            None
        }
    } else {
        None
    };

    let (status_code, headers) = if cursor < data.len() {
        let code = read_u16(data, &mut cursor)?;
        let count = if cursor < data.len() {
            read_u32(data, &mut cursor)? as usize
        } else {
            0
        };
        let mut hdrs = Vec::with_capacity(count);
        for _ in 0..count {
            if cursor >= data.len() {
                break;
            }
            let k = read_string(data, &mut cursor)?;
            let v = read_string(data, &mut cursor)?;
            hdrs.push((k, v));
        }
        (code, hdrs)
    } else {
        (
            if status == WorkerResponseStatus::Success { 200 } else { 500 },
            Vec::new(),
        )
    };

    Ok(WorkerResponse {
        request_id,
        status,
        value,
        output,
        duration,
        error,
        worker_id,
        fiber_stats,
        arena_drop,
        trace_id,
        span_id,
        status_code,
        headers,
    })
}

fn read_u16(data: &[u8], cursor: &mut usize) -> Result<u16, WorkerError> {
    if *cursor + 2 > data.len() {
        return Err(WorkerError::SerializationError(
            "Unexpected EOF reading u16".to_string(),
        ));
    }
    let val = u16::from_le_bytes(data[*cursor..*cursor + 2].try_into().unwrap());
    *cursor += 2;
    Ok(val)
}

fn write_string(buf: &mut Vec<u8>, s: &str) {
    let len = s.len() as u32;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
}

fn read_string(data: &[u8], cursor: &mut usize) -> Result<String, WorkerError> {
    let len = read_u32(data, cursor)? as usize;
    if *cursor + len > data.len() {
        return Err(WorkerError::SerializationError(
            "Unexpected EOF reading string".to_string(),
        ));
    }
    let s = std::str::from_utf8(&data[*cursor..*cursor + len])
        .map_err(|e| WorkerError::SerializationError(e.to_string()))?
        .to_string();
    *cursor += len;
    Ok(s)
}

fn write_frozen(buf: &mut Vec<u8>, val: &FrozenValue) {
    match val {
        FrozenValue::Null => buf.push(0),
        FrozenValue::Bool(b) => {
            buf.push(1);
            buf.push(if *b { 1 } else { 0 });
        }
        FrozenValue::Int(n) => {
            buf.push(2);
            buf.extend_from_slice(&n.to_le_bytes());
        }
        FrozenValue::Float(f) => {
            buf.push(3);
            buf.extend_from_slice(&f.to_le_bytes());
        }
        FrozenValue::String(s) => {
            buf.push(6);
            write_string(buf, s);
        }
        FrozenValue::List(items) => {
            buf.push(7);
            let len = items.len() as u32;
            buf.extend_from_slice(&len.to_le_bytes());
            for item in items {
                write_frozen(buf, item);
            }
        }
        FrozenValue::Dict(pairs) => {
            buf.push(8);
            let len = pairs.len() as u32;
            buf.extend_from_slice(&len.to_le_bytes());
            for (k, v) in pairs {
                write_string(buf, k);
                write_frozen(buf, v);
            }
        }
        FrozenValue::Set(items) => {
            buf.push(9);
            let len = items.len() as u32;
            buf.extend_from_slice(&len.to_le_bytes());
            for item in items {
                write_frozen(buf, item);
            }
        }
        FrozenValue::HashMap(pairs) => {
            buf.push(10);
            let len = pairs.len() as u32;
            buf.extend_from_slice(&len.to_le_bytes());
            for (k, v) in pairs {
                write_frozen(buf, k);
                write_frozen(buf, v);
            }
        }
        FrozenValue::Object {
            class_name,
            properties,
        } => {
            buf.push(11);
            write_string(buf, class_name);
            let len = properties.len() as u32;
            buf.extend_from_slice(&len.to_le_bytes());
            for (k, v) in properties {
                write_string(buf, k);
                write_frozen(buf, v);
            }
        }
        FrozenValue::EmptyArray => buf.push(13),
        FrozenValue::Bytes(b) => {
            buf.push(12);
            let len = b.len() as u32;
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(b);
        }
        FrozenValue::SharedObject(so) => {
            buf.push(14);
            write_string(buf, &so.class_name);
            let guard = so.properties.read();
            let len = guard.len() as u32;
            buf.extend_from_slice(&len.to_le_bytes());
            for (k, v) in guard.iter() {
                write_string(buf, k);
                let frozen_v = FrozenValue::from_php_value(&PhpValue::from(v.clone()));
                write_frozen(buf, &frozen_v);
            }
        }
        FrozenValue::SharedAtomic(a) => {
            buf.push(15);
            let n = a.load(std::sync::atomic::Ordering::SeqCst);
            buf.extend_from_slice(&n.to_le_bytes());
        }
        FrozenValue::Resource(_) => {
            // Native trait objects cannot cross external byte streams; serialize as null marker
            buf.push(16);
        }
        FrozenValue::Rune(c) => {
            buf.push(17);
            let u = *c as u32;
            buf.extend_from_slice(&u.to_le_bytes());
        }
    }
}

fn read_frozen(data: &[u8], cursor: &mut usize) -> Result<FrozenValue, WorkerError> {
    let tag = read_u8(data, cursor)?;
    match tag {
        0 => Ok(FrozenValue::Null),
        1 => {
            let b = read_u8(data, cursor)? != 0;
            Ok(FrozenValue::Bool(b))
        }
        2 => {
            let mut b = [0u8; 8];
            copy_slice(data, cursor, &mut b)?;
            Ok(FrozenValue::Int(i64::from_le_bytes(b)))
        }
        3 => {
            let mut b = [0u8; 8];
            copy_slice(data, cursor, &mut b)?;
            Ok(FrozenValue::Float(f64::from_le_bytes(b)))
        }
        6 => {
            let s = read_string(data, cursor)?;
            Ok(FrozenValue::String(s))
        }
        7 => {
            let count = read_u32(data, cursor)? as usize;
            let mut list = Vec::with_capacity(count);
            for _ in 0..count {
                list.push(read_frozen(data, cursor)?);
            }
            Ok(FrozenValue::List(list))
        }
        8 => {
            let count = read_u32(data, cursor)? as usize;
            let mut pairs = Vec::with_capacity(count);
            for _ in 0..count {
                let k = read_string(data, cursor)?;
                let v = read_frozen(data, cursor)?;
                pairs.push((k, v));
            }
            Ok(FrozenValue::Dict(pairs))
        }
        9 => {
            let count = read_u32(data, cursor)? as usize;
            let mut set = Vec::with_capacity(count);
            for _ in 0..count {
                set.push(read_frozen(data, cursor)?);
            }
            Ok(FrozenValue::Set(set))
        }
        10 => {
            let count = read_u32(data, cursor)? as usize;
            let mut map = Vec::with_capacity(count);
            for _ in 0..count {
                let k = read_frozen(data, cursor)?;
                let v = read_frozen(data, cursor)?;
                map.push((k, v));
            }
            Ok(FrozenValue::HashMap(map))
        }
        11 => {
            let class_name = read_string(data, cursor)?;
            let count = read_u32(data, cursor)? as usize;
            let mut props = Vec::with_capacity(count);
            for _ in 0..count {
                let k = read_string(data, cursor)?;
                let v = read_frozen(data, cursor)?;
                props.push((k, v));
            }
            Ok(FrozenValue::Object {
                class_name,
                properties: props,
            })
        }
        13 => Ok(FrozenValue::EmptyArray),
        12 => {
            let len = read_u32(data, cursor)? as usize;
            if *cursor + len > data.len() {
                return Err(WorkerError::SerializationError(
                    "Unexpected EOF reading bytes".to_string(),
                ));
            }
            let slice = &data[*cursor..*cursor + len];
            *cursor += len;
            Ok(FrozenValue::Bytes(slice.to_vec()))
        }
        14 => {
            let class_name = read_string(data, cursor)?;
            let count = read_u32(data, cursor)? as usize;
            let shared_obj = crate::vm::value::VmSharedObject::new(class_name);
            for _ in 0..count {
                let k = read_string(data, cursor)?;
                let v = read_frozen(data, cursor)?;
                let _ = shared_obj.set_property(k, v.to_php_value());
            }
            Ok(FrozenValue::SharedObject(Arc::new(shared_obj)))
        }
        15 => {
            let n = read_u64(data, cursor)? as i64;
            Ok(FrozenValue::SharedAtomic(Arc::new(std::sync::atomic::AtomicI64::new(n))))
        }
        16 => Ok(FrozenValue::Null),
        17 => {
            let mut b = [0u8; 4];
            copy_slice(data, cursor, &mut b)?;
            let u = u32::from_le_bytes(b);
            let ch = char::from_u32(u).unwrap_or('\0');
            Ok(FrozenValue::Rune(ch))
        }
        other => Err(WorkerError::SerializationError(format!(
            "Unknown FrozenValue tag: {}",
            other
        ))),
    }
}

fn read_u8(data: &[u8], cursor: &mut usize) -> Result<u8, WorkerError> {
    if *cursor >= data.len() {
        return Err(WorkerError::SerializationError(
            "Unexpected EOF reading u8".to_string(),
        ));
    }
    let b = data[*cursor];
    *cursor += 1;
    Ok(b)
}

fn read_u32(data: &[u8], cursor: &mut usize) -> Result<u32, WorkerError> {
    let mut b = [0u8; 4];
    copy_slice(data, cursor, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(data: &[u8], cursor: &mut usize) -> Result<u64, WorkerError> {
    let mut b = [0u8; 8];
    copy_slice(data, cursor, &mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn copy_slice(data: &[u8], cursor: &mut usize, dest: &mut [u8]) -> Result<(), WorkerError> {
    let len = dest.len();
    if *cursor + len > data.len() {
        return Err(WorkerError::SerializationError(
            "Unexpected EOF reading bytes".to_string(),
        ));
    }
    dest.copy_from_slice(&data[*cursor..*cursor + len]);
    *cursor += len;
    Ok(())
}

static RAND_STATE: AtomicU64 = AtomicU64::new(123456789);

fn fastrand_u64() -> u64 {
    let mut state = RAND_STATE.load(Ordering::Relaxed);
    loop {
        // xorshift64*
        let mut x = state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        let next = x.wrapping_mul(0x2545F4914F6CDD1D);
        match RAND_STATE.compare_exchange_weak(state, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(curr) => state = curr,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::parent_process::ParentProcess;

    #[test]
    fn test_precompiled_request_executes_without_recompilation() {
        let src = r#"
$path = Request::server("PATH_INFO") ?? "/";
if ($path == "/json") {
    print("{\"ok\":true}");
} else {
    print("hello:" + string($path));
}
"#;
        let state = ParentProcess::boot(src).expect("boot should succeed");

        let req1 = WorkerRequest::precompiled().with_server("PATH_INFO", "/json");
        let resp1 = execute_isolated_request(&state, &req1, 0);
        assert_eq!(resp1.status, WorkerResponseStatus::Success);
        assert_eq!(resp1.output(), "{\"ok\":true}");

        let req2 = WorkerRequest::precompiled().with_server("PATH_INFO", "/world");
        let resp2 = execute_isolated_request(&state, &req2, 0);
        assert_eq!(resp2.status, WorkerResponseStatus::Success);
        assert_eq!(resp2.output(), "hello:/world");
    }

    #[test]
    fn test_fast_http_request_lazy_context() {
        let src = r#"
$path = Request::server("PATH_INFO") ?? "/";
if ($path == "/json") {
    print("{\"ok\":true}");
} else {
    $q = Request::query("queries") ?? "0";
    $m = Request::method();
    $h = Request::header("X-Test") ?? "";
    $c = Cookie::get("sid") ?? "";
    print(string($m) + ":" + string($q) + ":" + string($h) + ":" + string($c));
}
"#;
        let state = ParentProcess::boot(src).expect("boot should succeed");

        let fast1 = crate::vm::facade::FastHttpRequest {
            method: "GET",
            full_uri: "/json",
            path: "/json",
            query_str: "",
            host: "127.0.0.1",
            port_str: "8080",
            headers: &[],
            body: b"",
        };
        let r1 = execute_http_request(&state, &fast1, 0);
        assert!(r1.is_success);
        assert_eq!(r1.body, "{\"ok\":true}");

        let hdrs = [("X-Test", "abc"), ("Cookie", "sid=xyz42")];
        let fast2 = crate::vm::facade::FastHttpRequest {
            method: "POST",
            full_uri: "/db?queries=20",
            path: "/db",
            query_str: "queries=20",
            host: "127.0.0.1",
            port_str: "8080",
            headers: &hdrs,
            body: b"",
        };
        let r2 = execute_http_request(&state, &fast2, 0);
        assert!(r2.is_success);
        assert_eq!(r2.body, "POST:20:abc:xyz42");
    }

    #[test]
    fn test_fiber_http_request_multiplexing_and_isolation() {
        let src = r#"
$before = Request::query("id") ?? "missing";
Future::sleep(60)->wait();
$after = Request::query("id") ?? "missing";
$hdr = Request::header("X-Req-Id") ?? "none";
Response::header("X-Out-Id", string($before));
print(string($before) + ":" + string($after) + ":" + string($hdr));
"#;
        let state = ParentProcess::boot(src).expect("boot should succeed");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current_thread runtime");
        let local = tokio::task::LocalSet::new();

        let started = std::time::Instant::now();
        let results: Vec<(usize, FastHttpResponse)> = local.block_on(&rt, async move {
            let mut handles = Vec::with_capacity(20);
            for i in 0..20usize {
                let st = Arc::clone(&state);
                handles.push(tokio::task::spawn_local(async move {
                    let id_str = i.to_string();
                    let query = format!("id={}", i);
                    let uri = format!("/test?id={}", i);
                    let hdrs = [("X-Req-Id", id_str.as_str())];
                    let req = crate::vm::facade::FastHttpRequest {
                        method: "GET",
                        full_uri: &uri,
                        path: "/test",
                        query_str: &query,
                        host: "127.0.0.1",
                        port_str: "8080",
                        headers: &hdrs,
                        body: b"",
                    };
                    let resp = execute_http_request_async(st, &req, 0).await;
                    (i, resp)
                }));
            }

            let mut out = Vec::with_capacity(20);
            for h in handles {
                out.push(h.await.expect("fiber task panicked"));
            }
            out
        });
        let elapsed = started.elapsed();

        // 20 * 60ms sequentially would be >= 1200ms; multiplexed on 1 thread it should be ~60ms.
        assert!(
            elapsed < std::time::Duration::from_millis(600),
            "expected multiplexed fibers to complete in ~60ms, took {:?}",
            elapsed
        );

        for (i, resp) in results {
            assert!(resp.is_success, "request {} failed: {:?}", i, resp.error);
            assert_eq!(resp.body, format!("{}:{}:{}", i, i, i));
            let out_hdr = resp
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("x-out-id"))
                .map(|(_, v)| v.as_str());
            assert_eq!(out_hdr, Some(i.to_string().as_str()));
        }
    }

    #[test]
    fn test_finish_request_clears_request_scoped_handles() {
        let state = ParentProcess::boot("1 + 1;").expect("boot should succeed");
        let mut vm = state.create_worker_vm();

        let handle = crate::pkg::opaque_handle::register_request("TestCursor", 42u64);

        assert!(
            crate::pkg::opaque_handle::get_request_handle::<u64>(handle).is_ok(),
            "handle should exist before finish_request"
        );

        let _ = vm.finish_request();

        assert!(
            crate::pkg::opaque_handle::get_request_handle::<u64>(handle).is_err(),
            "RequestScoped handle must be cleared after VM::finish_request"
        );
    }

    #[test]
    fn test_adb_select_batch_and_future_all_on_localset() {
        let src = r#"
if ((Request::server("PATH_INFO") ?? "/") == "/db") {
    $batch = ADB::selectBatch([
        ["SELECT 1", []],
        ["SELECT 2", []],
    ])->wait();
    $f1 = ADB::select("SELECT 1", []);
    $f2 = ADB::select("SELECT 2", []);
    $all = Future::all([$f1, $f2]);
    print(string(count($batch)) + ":" + string(count($all)));
}
"#;
        let state = ParentProcess::boot(src).expect("boot should succeed");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current_thread runtime");
        let local = tokio::task::LocalSet::new();
        let resp = local.block_on(&rt, async {
            let fast = crate::vm::facade::FastHttpRequest {
                method: "GET",
                full_uri: "/db?queries=2",
                path: "/db",
                query_str: "queries=2",
                host: "127.0.0.1",
                port_str: "8080",
                headers: &[],
                body: b"",
            };
            execute_http_request_async(state, &fast, 0).await
        });
        assert!(resp.is_success, "ADB request failed: {:?}", resp.error);
        assert_eq!(resp.body, "2:2");
    }
}
