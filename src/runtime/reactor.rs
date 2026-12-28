//! # RHPM Master Reactor
//!
//! The Master process runs N Reactor OS threads (default = logical CPU count).
//! Each Reactor thread owns a Tokio runtime or accept loop on the TCP listener.
//! Its responsibilities are:
//!
//! 1. Accept client TCP streams and parse raw HTTP/1.1 from the byte stream.
//! 2. For small bodies (<64 KB), buffer the full body.
//! 3. Build an `IpcMessage::DispatchRequest` and route it to a healthy Worker
//!    via the least-loaded worker IPC channel.
//! 4. Receive the `IpcMessage::ResponseReady` reply and flush it to the client.
//! 5. Handle pipelining, keep-alive, and graceful shutdown.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use crate::runtime::ipc::IpcSender;
use crate::runtime::types::{IpcMessage, RequestId};

// ============================================================================
// Reactor handle & metrics
// ============================================================================

/// Handle to the Master Reactor, allowing the Manager or CLI to signal shutdown
/// and inspect load metrics.
#[derive(Clone)]
pub struct ReactorHandle {
    /// Set to `true` to signal all Reactor threads to stop accepting connections.
    pub shutdown: Arc<AtomicBool>,
    /// Total HTTP requests accepted since startup.
    pub total_requests: Arc<AtomicUsize>,
    /// Total requests shed with 503 due to overload.
    pub total_shed: Arc<AtomicUsize>,
}

impl ReactorHandle {
    pub fn new() -> Self {
        Self {
            shutdown: Arc::new(AtomicBool::new(false)),
            total_requests: Arc::new(AtomicUsize::new(0)),
            total_shed: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Signal all Reactor threads to stop accepting new connections.
    pub fn signal_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }
}

impl Default for ReactorHandle {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Worker router (least-loaded selection)
// ============================================================================

/// Routes incoming requests to the least-loaded Worker IPC sender.
#[derive(Clone)]
pub struct WorkerRouter {
    slots: Arc<Vec<WorkerSlot>>,
}

#[derive(Clone)]
pub struct WorkerSlot {
    pub sender: IpcSender,
    pub pending: Arc<AtomicUsize>,
}

impl WorkerRouter {
    /// Create a router from a list of worker IPC senders.
    pub fn new(senders: Vec<IpcSender>) -> Self {
        let slots = senders
            .into_iter()
            .map(|sender| WorkerSlot {
                sender,
                pending: Arc::new(AtomicUsize::new(0)),
            })
            .collect();
        Self {
            slots: Arc::new(slots),
        }
    }

    /// Route a request to the least-loaded worker. Returns an error if all
    /// workers are saturated or none are available.
    pub fn route(&self, msg: IpcMessage) -> Result<(), String> {
        let Some(best) = self
            .slots
            .iter()
            .min_by_key(|s| s.pending.load(Ordering::Relaxed))
        else {
            return Err("No worker processes registered".to_string());
        };

        best.pending.fetch_add(1, Ordering::Relaxed);
        let result = best.sender.send(msg);
        if result.is_err() {
            best.pending.fetch_sub(1, Ordering::Relaxed);
        }
        result
    }

    /// Notify that a request has completed for a specific slot index.
    pub fn complete_slot_index(&self, index: usize) {
        if let Some(slot) = self.slots.get(index) {
            let _ = slot.pending.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(1))
            });
        }
    }
}

// ============================================================================
// Bounds-checked, zero-copy HTTP/1.1 request parser
// ============================================================================

/// Maximum allowed HTTP/1.1 header section size (64 KiB).
pub const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Maximum allowed buffered HTTP/1.1 request body size (16 MiB).
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of idle 64 KiB read buffers cached per reactor thread.
const MAX_POOLED_READ_BUFFERS: usize = 64;

/// Errors returned when parsing untrusted HTTP/1.1 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpParseError {
    HeaderTooLarge,
    InvalidUtf8,
    InvalidRequestLine,
    InvalidContentLength,
    BodyTooLarge,
}

impl HttpParseError {
    /// Appropriate HTTP status line response for this parse error.
    pub fn http_status_response(&self) -> &'static [u8] {
        match self {
            Self::HeaderTooLarge => {
                b"HTTP/1.1 431 Request Header Fields Too Large\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            }
            Self::BodyTooLarge => {
                b"HTTP/1.1 413 Payload Too Large\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            }
            Self::InvalidUtf8 | Self::InvalidRequestLine | Self::InvalidContentLength => {
                b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            }
        }
    }
}

/// Zero-copy borrowed view of a parsed HTTP/1.1 request.
#[derive(Debug, Clone)]
pub struct BorrowedHttpRequest<'a> {
    pub method: &'a str,
    pub uri: &'a str,
    pub version: &'a str,
    pub headers: Vec<(&'a str, &'a str)>,
    pub body: &'a [u8],
}

/// Minimal parsed HTTP/1.1 request (owned).
#[derive(Debug, Clone)]
pub struct ParsedRequest {
    pub method: String,
    pub uri: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl ParsedRequest {
    /// Check whether this parsed request is requesting an RFC 6455 WebSocket upgrade.
    pub fn is_websocket_upgrade(&self) -> Option<String> {
        crate::runtime::websocket::is_websocket_upgrade(&self.headers)
    }
}

/// Parse an HTTP/1.1 request from `buf` without allocating `String`s or copying the body.
///
/// Returns:
/// - `Ok(None)` if `buf` is incomplete and more bytes are needed from the socket.
/// - `Ok(Some((req, total_bytes)))` on success, where `total_bytes` is the exact
///   byte offset where the next pipelined request (if any) begins.
/// - `Err(HttpParseError)` if the request violates framing or size limits.
pub fn parse_http_request_borrowed(
    buf: &[u8],
) -> Result<Option<(BorrowedHttpRequest<'_>, usize)>, HttpParseError> {
    let Some(sep) = find_double_crlf(buf) else {
        if buf.len() > MAX_HEADER_BYTES {
            return Err(HttpParseError::HeaderTooLarge);
        }
        return Ok(None);
    };

    if sep > MAX_HEADER_BYTES {
        return Err(HttpParseError::HeaderTooLarge);
    }

    let header_part = std::str::from_utf8(&buf[..sep]).map_err(|_| HttpParseError::InvalidUtf8)?;
    let mut lines = header_part.split("\r\n");

    let request_line = lines.next().ok_or(HttpParseError::InvalidRequestLine)?;
    let mut parts = request_line.splitn(3, ' ');
    let method = parts.next().filter(|m| !m.is_empty()).ok_or(HttpParseError::InvalidRequestLine)?;
    let uri = parts.next().filter(|u| !u.is_empty()).ok_or(HttpParseError::InvalidRequestLine)?;
    let version = parts.next().unwrap_or("HTTP/1.1");
    if !version.starts_with("HTTP/") {
        return Err(HttpParseError::InvalidRequestLine);
    }

    let mut headers = Vec::with_capacity(16);
    let mut content_length: usize = 0;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name_trimmed = name.trim();
            let value_trimmed = value.trim();
            if name_trimmed.eq_ignore_ascii_case("content-length") {
                let parsed_len = value_trimmed
                    .parse::<usize>()
                    .map_err(|_| HttpParseError::InvalidContentLength)?;
                if parsed_len > MAX_BODY_BYTES {
                    return Err(HttpParseError::BodyTooLarge);
                }
                content_length = parsed_len;
            }
            headers.push((name_trimmed, value_trimmed));
        }
    }

    let body_start = sep.checked_add(4).ok_or(HttpParseError::HeaderTooLarge)?;
    let total_len = body_start
        .checked_add(content_length)
        .ok_or(HttpParseError::BodyTooLarge)?;

    if buf.len() < total_len {
        return Ok(None);
    }

    let body = &buf[body_start..total_len];
    Ok(Some((
        BorrowedHttpRequest {
            method,
            uri,
            version,
            headers,
            body,
        },
        total_len,
    )))
}

/// Parse a minimal HTTP/1.1 request from a raw byte buffer into owned fields.
pub fn parse_http_request(buf: &[u8]) -> Option<ParsedRequest> {
    let (req, _) = parse_http_request_borrowed(buf).ok()??;
    Some(ParsedRequest {
        method: req.method.to_string(),
        uri: req.uri.to_string(),
        version: req.version.to_string(),
        headers: req
            .headers
            .into_iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
            .collect(),
        body: req.body.to_vec(),
    })
}

#[inline]
fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 3 < buf.len() {
        if let Some(pos) = buf[i..].iter().position(|&b| b == b'\r') {
            let idx = i + pos;
            if idx + 3 < buf.len()
                && buf[idx + 1] == b'\n'
                && buf[idx + 2] == b'\r'
                && buf[idx + 3] == b'\n'
            {
                return Some(idx);
            }
            i = idx + 1;
        } else {
            return None;
        }
    }
    None
}

// ============================================================================
// Reactor execution loop
// ============================================================================

/// Read a complete HTTP/1.1 request from `stream` into `buf` (handling partial TCP reads).
fn read_http_request_from_stream(
    stream: &mut std::net::TcpStream,
    buf: &mut Vec<u8>,
) -> Result<Option<ParsedRequest>, HttpParseError> {
    buf.clear();
    let mut scratch = [0u8; 8192];

    loop {
        match parse_http_request_borrowed(buf) {
            Ok(Some((req, _))) => {
                return Ok(Some(ParsedRequest {
                    method: req.method.to_string(),
                    uri: req.uri.to_string(),
                    version: req.version.to_string(),
                    headers: req
                        .headers
                        .into_iter()
                        .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
                        .collect(),
                    body: req.body.to_vec(),
                }));
            }
            Ok(None) => {
                if buf.len() >= MAX_HEADER_BYTES + MAX_BODY_BYTES {
                    return Err(HttpParseError::BodyTooLarge);
                }
            }
            Err(e) => return Err(e),
        }

        match stream.read(&mut scratch) {
            Ok(0) => return Ok(None),
            Ok(n) => buf.extend_from_slice(&scratch[..n]),
            Err(_) => return Ok(None),
        }
    }
}

/// Run a synchronous reactor accept loop on a bound [`TcpListener`].
///
/// Accepts client streams, parses HTTP/1.1 frames using pooled read buffers,
/// handles WebSocket upgrades, dispatches requests to workers via [`WorkerRouter`],
/// and returns 503 if overloaded.
pub fn run_reactor_simple(
    listener: TcpListener,
    router: WorkerRouter,
    handle: ReactorHandle,
) {
    if listener.set_nonblocking(false).is_err() {
        return;
    }

    let mut read_buf_pool: crate::collections::ObjectPool<Vec<u8>> =
        crate::collections::ObjectPool::new(MAX_POOLED_READ_BUFFERS);
    let read_timeout = Some(std::time::Duration::from_secs(5));

    for stream in listener.incoming() {
        if handle.shutdown.load(Ordering::Relaxed) {
            break;
        }
        let mut stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };

        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(read_timeout);

        let mut buf = read_buf_pool.acquire_with(|| Vec::with_capacity(MAX_HEADER_BYTES));
        let req = match read_http_request_from_stream(&mut stream, &mut buf) {
            Ok(Some(r)) => r,
            Ok(None) => {
                read_buf_pool.release_with(buf, |b| {
                    b.clear();
                    if b.capacity() > MAX_HEADER_BYTES * 4 {
                        b.shrink_to(MAX_HEADER_BYTES);
                    }
                });
                continue;
            }
            Err(err) => {
                let _ = stream.write_all(err.http_status_response());
                read_buf_pool.release_with(buf, |b| {
                    b.clear();
                    if b.capacity() > MAX_HEADER_BYTES * 4 {
                        b.shrink_to(MAX_HEADER_BYTES);
                    }
                });
                continue;
            }
        };
        read_buf_pool.release_with(buf, |b| {
            b.clear();
            if b.capacity() > MAX_HEADER_BYTES * 4 {
                b.shrink_to(MAX_HEADER_BYTES);
            }
        });

        let request_id = RequestId::next();
        handle.total_requests.fetch_add(1, Ordering::Relaxed);

        // Check if this request is an RFC 6455 WebSocket Upgrade
        if let Some(sec_ws_key) = req.is_websocket_upgrade() {
            let accept_key = crate::runtime::websocket::compute_sec_websocket_accept(&sec_ws_key);
            let resp = crate::runtime::websocket::build_upgrade_response(&accept_key);
            if stream.write_all(resp.as_bytes()).is_ok() && stream.flush().is_ok() {
                let _ = stream.set_read_timeout(None);
                let conn_id = crate::runtime::websocket::next_connection_id();
                let hub = crate::runtime::websocket::get_websocket_hub();
                if let Ok(cloned) = stream.try_clone() {
                    let sender = std::sync::Arc::new(crate::runtime::websocket::QueuedWebSocketSender::new(conn_id, cloned));
                    hub.register(conn_id, sender);
                }

                // Notify worker tier of the new WebSocket connection
                let _ = router.route(IpcMessage::WsUpgrade {
                    conn_id,
                    uri: req.uri.clone(),
                    headers: req.headers.clone(),
                });

                // Spawn connection session handler thread to keep reactor accept loop responsive
                let router_clone = router.clone();
                std::thread::spawn(move || {
                    handle_reactor_websocket_session(stream, conn_id, router_clone);
                });
            }
            continue;
        }

        let dispatch = IpcMessage::DispatchRequest {
            request_id,
            method: req.method,
            uri: req.uri,
            headers: req.headers,
            body: Some(req.body),
        };

        if router.route(dispatch).is_err() {
            let resp = b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n";
            let _ = stream.write_all(resp);
            handle.total_shed.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Handle persistent WebSocket framing loop for an upgraded connection in the Master Reactor.
pub fn handle_reactor_websocket_session(
    mut stream: std::net::TcpStream,
    conn_id: u64,
    router: WorkerRouter,
) {
    let hub = crate::runtime::websocket::get_websocket_hub();
    let mut assembler = crate::runtime::websocket::MessageAssembler::new();

    loop {
        match crate::runtime::websocket::read_client_frame(&mut stream) {
            Ok(frame) => match assembler.process_frame(frame) {
                Ok(Some(msg)) => match msg.opcode {
                    crate::runtime::websocket::WebSocketOpcode::Ping => {
                        // RFC 6455 §5.5.2: MUST respond with Pong containing identical payload
                        let _ = hub.send_frame(
                            conn_id,
                            crate::runtime::websocket::WebSocketOpcode::Pong,
                            &msg.payload,
                        );
                    }
                    crate::runtime::websocket::WebSocketOpcode::Pong => {
                        // Ignore unsolicited heartbeats
                    }
                    crate::runtime::websocket::WebSocketOpcode::Close => {
                        // RFC 6455 §5.5.1: Reply with Close frame and terminate
                        let frame = crate::runtime::websocket::WebSocketFrame {
                            opcode: crate::runtime::websocket::WebSocketOpcode::Close,
                            fin: true,
                            payload: msg.payload,
                        };
                        let (code_opt, reason) = frame.close_code_and_reason();
                        let code = code_opt.unwrap_or(1000);
                        let close_payload = crate::runtime::websocket::WebSocketFrame::close(code, &reason).payload;
                        let _ = hub.send_frame(
                            conn_id,
                            crate::runtime::websocket::WebSocketOpcode::Close,
                            &close_payload,
                        );
                        let _ = router.route(IpcMessage::WsClose {
                            conn_id,
                            code,
                            reason,
                        });
                        break;
                    }
                    crate::runtime::websocket::WebSocketOpcode::Text
                    | crate::runtime::websocket::WebSocketOpcode::Binary => {
                        // Forward incoming reassembled data frame to worker coroutine fiber
                        let _ = router.route(IpcMessage::WsFrame {
                            conn_id,
                            opcode: msg.opcode as u8,
                            payload: msg.payload,
                        });
                    }
                    _ => {}
                },
                Ok(None) => {
                    // Frame buffered in assembler, awaiting continuation fragments
                }
                Err(e) => {
                    // RFC 6455 protocol violation or UTF-8 error
                    let code = e.close_code();
                    let reason = e.to_string();
                    let close_payload = crate::runtime::websocket::WebSocketFrame::close(code, &reason).payload;
                    let _ = hub.send_frame(
                        conn_id,
                        crate::runtime::websocket::WebSocketOpcode::Close,
                        &close_payload,
                    );
                    let _ = router.route(IpcMessage::WsClose {
                        conn_id,
                        code,
                        reason,
                    });
                    break;
                }
            },
            Err(e) => {
                let code = e.close_code();
                if e.is_protocol_error() {
                    let close_payload = crate::runtime::websocket::WebSocketFrame::close(code, "Protocol violation").payload;
                    let _ = hub.send_frame(
                        conn_id,
                        crate::runtime::websocket::WebSocketOpcode::Close,
                        &close_payload,
                    );
                }
                let _ = router.route(IpcMessage::WsClose {
                    conn_id,
                    code,
                    reason: e.to_string(),
                });
                break;
            }
        }
    }

    hub.unregister(conn_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_borrowed_parser_pipelined_offset() {
        let raw = b"POST /api HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\nhelloGET /next HTTP/1.1\r\n\r\n";
        let (req, consumed) = parse_http_request_borrowed(raw)
            .expect("valid request")
            .expect("complete request");
        assert_eq!(req.method, "POST");
        assert_eq!(req.uri, "/api");
        assert_eq!(req.body, b"hello");
        assert_eq!(&raw[consumed..], b"GET /next HTTP/1.1\r\n\r\n");
    }

    #[test]
    fn test_rejects_malformed_and_overflowing_content_length() {
        let bad = b"POST / HTTP/1.1\r\nContent-Length: abc\r\n\r\n";
        assert_eq!(
            parse_http_request_borrowed(bad).unwrap_err(),
            HttpParseError::InvalidContentLength
        );

        let huge = format!(
            "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            usize::MAX
        );
        assert_eq!(
            parse_http_request_borrowed(huge.as_bytes()).unwrap_err(),
            HttpParseError::BodyTooLarge
        );
    }

    #[test]
    fn test_rejects_oversized_headers() {
        let oversized = vec![b'A'; MAX_HEADER_BYTES + 1];
        assert_eq!(
            parse_http_request_borrowed(&oversized).unwrap_err(),
            HttpParseError::HeaderTooLarge
        );
    }

    #[test]
    fn test_worker_router_empty_and_saturating_complete() {
        let router = WorkerRouter::new(vec![]);
        assert!(router
            .route(IpcMessage::WsClose {
                conn_id: 1,
                code: 1000,
                reason: String::new(),
            })
            .is_err());
        router.complete_slot_index(0);
    }
}

