//! # RHP-FPM: Multi-Tenant FastCGI Daemon for Shared Hosting
//!
//! A single system-wide daemon (`rhp fpm`) that speaks the standard FastCGI 1.0
//! protocol over TCP (`127.0.0.1:9000`) or Unix domain sockets (`/run/rhp/rhp-fpm.sock`).
//!
//! Nginx (`fastcgi_pass`) or Apache (`mod_proxy_fcgi`) routes requests by passing
//! `SCRIPT_FILENAME`, and `rhp fpm` caches compiled `Arc<EngineState>` per script
//! (with `mtime` invalidation) so tenants do not need SSH access or per-app processes.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use parking_lot::RwLock;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::vm::parent_process::{EngineState, FrozenValue, ParentProcess};
use crate::vm::value::PhpValue;
use crate::vm::worker::{execute_isolated_request, WorkerRequest, WorkerResponseStatus};

const FCGI_VERSION_1: u8 = 1;
const FCGI_BEGIN_REQUEST: u8 = 1;
const FCGI_ABORT_REQUEST: u8 = 2;
const FCGI_END_REQUEST: u8 = 3;
const FCGI_PARAMS: u8 = 4;
const FCGI_STDIN: u8 = 5;
const FCGI_STDOUT: u8 = 6;
const FCGI_REQUEST_COMPLETE: u8 = 0;

/// Configuration for the `rhp fpm` FastCGI daemon.
#[derive(Debug, Clone)]
pub struct FpmConfig {
    /// Listen address: `host:port`, `unix:/path/to.sock`, or `/path/to.sock`.
    pub listen: String,
    /// Number of Tokio worker threads.
    pub workers: usize,
    /// Maximum number of compiled scripts cached in memory.
    pub max_cached_scripts: usize,
}

impl Default for FpmConfig {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:9000".to_string(),
            workers: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4),
            max_cached_scripts: 1024,
        }
    }
}

struct CachedScript {
    mtime: Option<SystemTime>,
    last_used: Instant,
    state: Arc<EngineState>,
}

/// Thread-safe per-script `EngineState` cache keyed by canonical `SCRIPT_FILENAME`.
pub struct ScriptCache {
    max_entries: usize,
    entries: RwLock<HashMap<PathBuf, CachedScript>>,
}

impl ScriptCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            entries: RwLock::new(HashMap::new()),
        }
    }

    /// Resolve, compile (if missing or modified), and return the cached `Arc<EngineState>`.
    pub fn get_or_boot(&self, script_filename: &str) -> Result<Arc<EngineState>, (u16, String)> {
        let raw_path = Path::new(script_filename);
        if script_filename.is_empty() || !raw_path.exists() {
            return Err((404, format!("Script not found: {}", script_filename)));
        }
        if !raw_path.is_file() {
            return Err((403, format!("Forbidden: '{}' is not a regular file", script_filename)));
        }
        if raw_path.extension().and_then(|e| e.to_str()) != Some("rhp") {
            return Err((403, "Forbidden: only .rhp scripts can be executed".to_string()));
        }

        let canonical = std::fs::canonicalize(raw_path).unwrap_or_else(|_| raw_path.to_path_buf());
        let current_mtime = std::fs::metadata(&canonical).and_then(|m| m.modified()).ok();

        {
            let guard = self.entries.read();
            if let Some(entry) = guard.get(&canonical) {
                if entry.mtime == current_mtime {
                    return Ok(Arc::clone(&entry.state));
                }
            }
        }

        let raw_source = std::fs::read_to_string(&canonical)
            .map_err(|e| (500, format!("Failed to read '{}': {}", canonical.display(), e)))?;
        let source = resolve_autoloaded_source(&canonical, &raw_source);
        let canonical_str = canonical.to_string_lossy().to_string();

        let mut state = ParentProcess::boot_with_path(&source, &canonical_str)
            .map_err(|e| (500, format!("Compilation error: {}", e)))?;
        if let Some(state_mut) = Arc::get_mut(&mut state) {
            state_mut.jit_enabled = true;
        }

        let mut guard = self.entries.write();
        if guard.len() >= self.max_entries && !guard.contains_key(&canonical) {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            }
        }
        guard.insert(
            canonical,
            CachedScript {
                mtime: current_mtime,
                last_used: Instant::now(),
                state: Arc::clone(&state),
            },
        );
        Ok(state)
    }
}

fn resolve_autoloaded_source(script_path: &Path, raw_source: &str) -> String {
    let parent = script_path.parent().unwrap_or(Path::new("."));
    let candidates = [
        Some(parent.join("autoload.rhp")),
        Some(parent.join("vendor").join("autoload.rhp")),
        parent.parent().map(|p| p.join("autoload.rhp")),
        parent.parent().map(|p| p.join("vendor").join("autoload.rhp")),
    ];
    for cand in candidates.into_iter().flatten() {
        if cand.is_file() {
            if let Ok(autoload_code) = std::fs::read_to_string(&cand) {
                return format!("{}\n\n{}", autoload_code, raw_source);
            }
        }
    }
    raw_source.to_string()
}

/// Start the system-wide `rhp fpm` FastCGI daemon.
pub fn run_fpm_server(config: FpmConfig) -> Result<(), String> {
    let telemetry_env = std::env::var("RHP_TELEMETRY").map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false)
        || std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").map(|v| !v.is_empty()).unwrap_or(false);
    crate::telemetry::set_telemetry_enabled(telemetry_env);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(config.workers)
        .enable_all()
        .build()
        .map_err(|e| format!("Failed to create Tokio runtime: {}", e))?;

    let cache = Arc::new(ScriptCache::new(config.max_cached_scripts));
    let next_worker_id = Arc::new(AtomicUsize::new(0));
    let workers = config.workers;
    let listen = config.listen.clone();

    rt.block_on(async move {
        println!("=======================================================================");
        println!("⚡ RHP-FPM Multi-Tenant FastCGI Daemon");
        println!("📡 Listening on: {}", listen);
        println!("⚙️  Workers: {} threads (Per-Script EngineState Cache)", workers);
        println!("🔌 Ready for Nginx (fastcgi_pass) / Apache (mod_proxy_fcgi)");
        println!("⌨️  Press Ctrl+C to terminate.");
        println!("=======================================================================");

        #[cfg(unix)]
        if listen.starts_with("unix:") || listen.starts_with('/') {
            let sock_path = listen.strip_prefix("unix:").unwrap_or(&listen);
            let _ = std::fs::remove_file(sock_path);
            if let Some(parent) = Path::new(sock_path).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let listener = tokio::net::UnixListener::bind(sock_path)
                .map_err(|e| format!("Failed to bind Unix socket '{}': {}", sock_path, e))?;

            loop {
                let (stream, _) = match listener.accept().await {
                    Ok(conn) => conn,
                    Err(_) => continue,
                };
                let c = Arc::clone(&cache);
                let wid = next_worker_id.fetch_add(1, Ordering::Relaxed) % workers;
                tokio::spawn(async move {
                    let _ = handle_fcgi_connection(stream, c, wid).await;
                });
            }
        }

        let tcp_addr = listen.strip_prefix("tcp://").unwrap_or(&listen);
        let listener = tokio::net::TcpListener::bind(tcp_addr)
            .await
            .map_err(|e| format!("Failed to bind TCP '{}': {}", tcp_addr, e))?;

        loop {
            let (stream, _) = match listener.accept().await {
                Ok(conn) => conn,
                Err(_) => continue,
            };
            let _ = stream.set_nodelay(true);
            let c = Arc::clone(&cache);
            let wid = next_worker_id.fetch_add(1, Ordering::Relaxed) % workers;
            tokio::spawn(async move {
                let _ = handle_fcgi_connection(stream, c, wid).await;
            });
        }
    })
}

struct FcgiRecord {
    record_type: u8,
    request_id: u16,
    content: Vec<u8>,
}

async fn read_fcgi_record<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<Option<FcgiRecord>> {
    let mut header = [0u8; 8];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    if header[0] != FCGI_VERSION_1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Unsupported FastCGI version",
        ));
    }
    let record_type = header[1];
    let request_id = u16::from_be_bytes([header[2], header[3]]);
    let content_len = u16::from_be_bytes([header[4], header[5]]) as usize;
    let padding_len = header[6] as usize;

    let mut content = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut content).await?;
    }
    if padding_len > 0 {
        let mut pad = vec![0u8; padding_len];
        reader.read_exact(&mut pad).await?;
    }

    Ok(Some(FcgiRecord {
        record_type,
        request_id,
        content,
    }))
}

fn read_fcgi_len(buf: &[u8], pos: &mut usize) -> Option<usize> {
    let b0 = *buf.get(*pos)?;
    if (b0 & 0x80) == 0 {
        *pos += 1;
        Some(b0 as usize)
    } else {
        let bytes = buf.get(*pos..*pos + 4)?;
        *pos += 4;
        let len = u32::from_be_bytes([bytes[0] & 0x7F, bytes[1], bytes[2], bytes[3]]);
        Some(len as usize)
    }
}

/// Decode FastCGI `FCGI_PARAMS` binary key-value pairs into `(name, value)` pairs.
pub fn decode_fcgi_params(buf: &[u8]) -> Vec<(String, String)> {
    let mut params = Vec::new();
    let mut pos = 0;
    while pos < buf.len() {
        let Some(name_len) = read_fcgi_len(buf, &mut pos) else {
            break;
        };
        let Some(val_len) = read_fcgi_len(buf, &mut pos) else {
            break;
        };
        if pos + name_len + val_len > buf.len() {
            break;
        }
        let name = String::from_utf8_lossy(&buf[pos..pos + name_len]).into_owned();
        pos += name_len;
        let val = String::from_utf8_lossy(&buf[pos..pos + val_len]).into_owned();
        pos += val_len;
        params.push((name, val));
    }
    params
}

async fn write_fcgi_record<W: AsyncWrite + Unpin>(
    writer: &mut W,
    record_type: u8,
    request_id: u16,
    content: &[u8],
) -> std::io::Result<()> {
    let len = content.len() as u16;
    let id_bytes = request_id.to_be_bytes();
    let len_bytes = len.to_be_bytes();
    let header = [
        FCGI_VERSION_1,
        record_type,
        id_bytes[0],
        id_bytes[1],
        len_bytes[0],
        len_bytes[1],
        0,
        0,
    ];
    writer.write_all(&header).await?;
    if !content.is_empty() {
        writer.write_all(content).await?;
    }
    Ok(())
}

async fn write_fcgi_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    request_id: u16,
    cgi_response: &[u8],
) -> std::io::Result<()> {
    for chunk in cgi_response.chunks(65535) {
        write_fcgi_record(writer, FCGI_STDOUT, request_id, chunk).await?;
    }
    // Empty FCGI_STDOUT signals end of stdout stream
    write_fcgi_record(writer, FCGI_STDOUT, request_id, &[]).await?;
    // FCGI_END_REQUEST: appStatus=0, protocolStatus=FCGI_REQUEST_COMPLETE
    let end_body = [0u8, 0, 0, 0, FCGI_REQUEST_COMPLETE, 0, 0, 0];
    write_fcgi_record(writer, FCGI_END_REQUEST, request_id, &end_body).await?;
    writer.flush().await
}

/// Handle a single FastCGI connection (supports multiplexed/sequential keep-alive requests).
pub async fn handle_fcgi_connection<S>(
    mut stream: S,
    cache: Arc<ScriptCache>,
    worker_id: usize,
) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut active_req_id: Option<u16> = None;
    let mut keep_conn = false;
    let mut params_buf: Vec<u8> = Vec::with_capacity(2048);
    let mut stdin_buf: Vec<u8> = Vec::new();
    let mut params_done = false;

    while let Some(rec) = read_fcgi_record(&mut stream).await? {
        match rec.record_type {
            FCGI_BEGIN_REQUEST => {
                active_req_id = Some(rec.request_id);
                keep_conn = rec.content.get(2).copied().unwrap_or(0) & 1 != 0;
                params_buf.clear();
                stdin_buf.clear();
                params_done = false;
            }
            FCGI_ABORT_REQUEST => {
                let req_id = rec.request_id;
                let end_body = [0u8, 0, 0, 0, FCGI_REQUEST_COMPLETE, 0, 0, 0];
                write_fcgi_record(&mut stream, FCGI_END_REQUEST, req_id, &end_body).await?;
                stream.flush().await?;
                active_req_id = None;
            }
            FCGI_PARAMS => {
                if rec.content.is_empty() {
                    params_done = true;
                } else {
                    params_buf.extend_from_slice(&rec.content);
                }
            }
            FCGI_STDIN => {
                if !rec.content.is_empty() {
                    stdin_buf.extend_from_slice(&rec.content);
                    continue;
                }
                let req_id = active_req_id.unwrap_or(rec.request_id);
                if !params_done {
                    params_done = true;
                }
                let params = decode_fcgi_params(&params_buf);
                let cgi_bytes = execute_fcgi_request(&cache, &params, &stdin_buf, worker_id).await;
                write_fcgi_response(&mut stream, req_id, &cgi_bytes).await?;
                active_req_id = None;
                if !keep_conn {
                    break;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

async fn execute_fcgi_request(
    cache: &Arc<ScriptCache>,
    params: &[(String, String)],
    stdin_bytes: &[u8],
    worker_id: usize,
) -> Vec<u8> {
    let mut script_filename = String::new();
    let mut query_str = String::new();

    let mut req = WorkerRequest::precompiled();

    for (k, v) in params {
        if k == "SCRIPT_FILENAME" {
            script_filename = v.clone();
        } else if k == "QUERY_STRING" {
            query_str = v.clone();
        }

        req = req.with_server(k.clone(), v.clone());

        if let Some(hdr) = k.strip_prefix("HTTP_") {
            let header_name = hdr.to_ascii_lowercase().replace('_', "-");
            req = req.with_header(header_name, v.clone());
            if hdr == "COOKIE" {
                for cookie_pair in v.split(';') {
                    let pair = cookie_pair.trim();
                    if let Some((c_name, c_val)) = pair.split_once('=') {
                        let c_name = c_name.trim();
                        if !c_name.is_empty() {
                            let decoded = urlencoding::decode(c_val.trim())
                                .map(|s| s.into_owned())
                                .unwrap_or_else(|_| c_val.trim().to_string());
                            req = req.with_cookie(c_name, decoded);
                        }
                    }
                }
            }
        } else if k == "CONTENT_TYPE" || k == "CONTENT_LENGTH" {
            req = req.with_header(k.to_ascii_lowercase().replace('_', "-"), v.clone());
        }
    }

    for (k, v) in parse_query_or_form(&query_str) {
        req = req.with_get(k, v);
    }

    if !stdin_bytes.is_empty() {
        let body_str = String::from_utf8_lossy(stdin_bytes);
        let mut post_params = parse_query_or_form(&body_str);
        if let Ok(PhpValue::Dict(d)) = crate::parse_json_value(&body_str) {
            for (k, v) in d.borrow().iter() {
                post_params.insert(k.clone(), FrozenValue::from_php_value(v));
            }
        }
        for (k, v) in post_params {
            req = req.with_post(k, v);
        }
    }

    let state = match cache.get_or_boot(&script_filename) {
        Ok(s) => s,
        Err((code, msg)) => {
            let reason = crate::http_status_reason(code);
            let mut out = String::new();
            let _ = write!(
                out,
                "Status: {} {}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
                code,
                reason,
                msg.len(),
                msg
            );
            return out.into_bytes();
        }
    };

    let resp = match tokio::task::spawn_blocking(move || {
        execute_isolated_request(&state, &req, worker_id)
    })
    .await
    {
        Ok(r) => r,
        Err(_) => {
            return b"Status: 500 Internal Server Error\r\nContent-Type: text/plain\r\n\r\nWorker task panicked".to_vec();
        }
    };

    let (status_code, body_content, headers) = if resp.status == WorkerResponseStatus::Success {
        let val = resp.to_php_value();
        let content = if let PhpValue::Object(ref o) = val {
            if o.borrow().class_name == "Response" {
                o.borrow()
                    .get_property("content")
                    .map(|v| v.to_php_string())
                    .unwrap_or_default()
            } else {
                let out = resp.output();
                if !out.is_empty() {
                    out.to_string()
                } else if val != PhpValue::Null {
                    val.to_php_string()
                } else {
                    String::new()
                }
            }
        } else {
            let out = resp.output();
            if !out.is_empty() {
                out.to_string()
            } else if val != PhpValue::Null {
                val.to_php_string()
            } else {
                String::new()
            }
        };
        (resp.status_code, content, resp.headers)
    } else {
        let err_msg = resp.error.unwrap_or_else(|| "Unknown runtime error".to_string());
        let err_body = format!("<h1>500 Server Error</h1><pre>{}</pre>", err_msg);
        (
            500,
            err_body,
            vec![("Content-Type".to_string(), "text/html; charset=utf-8".to_string())],
        )
    };

    let has_content_type = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    let default_ct = if body_content.trim_start().starts_with('{') || body_content.trim_start().starts_with('[') {
        "application/json; charset=utf-8"
    } else {
        "text/html; charset=utf-8"
    };

    let mut cgi_out = String::with_capacity(256 + body_content.len());
    let _ = write!(
        cgi_out,
        "Status: {} {}\r\n",
        status_code,
        crate::http_status_reason(status_code)
    );
    for (k, v) in &headers {
        let _ = write!(cgi_out, "{}: {}\r\n", k, v);
    }
    if !has_content_type {
        let _ = write!(cgi_out, "Content-Type: {}\r\n", default_ct);
    }
    let _ = write!(cgi_out, "Content-Length: {}\r\n\r\n{}", body_content.len(), body_content);
    cgi_out.into_bytes()
}

fn parse_query_or_form(input: &str) -> indexmap::IndexMap<String, FrozenValue> {
    let mut map = indexmap::IndexMap::new();
    for pair in input.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let key = urlencoding::decode(k)
            .map(|s| s.into_owned())
            .unwrap_or_else(|_| k.to_string());
        let val = urlencoding::decode(v)
            .map(|s| s.into_owned())
            .unwrap_or_else(|_| v.to_string());
        map.insert(key, FrozenValue::String(val));
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_fcgi_param(name: &str, val: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(name.len() as u8);
        out.push(val.len() as u8);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(val.as_bytes());
        out
    }

    #[test]
    fn test_decode_fcgi_params() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&encode_fcgi_param("SCRIPT_FILENAME", "/var/www/index.rhp"));
        raw.extend_from_slice(&encode_fcgi_param("REQUEST_METHOD", "GET"));
        let decoded = decode_fcgi_params(&raw);
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0], ("SCRIPT_FILENAME".to_string(), "/var/www/index.rhp".to_string()));
        assert_eq!(decoded[1], ("REQUEST_METHOD".to_string(), "GET".to_string()));
    }

    #[tokio::test]
    async fn test_fcgi_multi_tenant_script_execution() {
        let tmp_dir = std::env::temp_dir().join(format!("rhp_fpm_test_{}", std::process::id()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let script_path = tmp_dir.join("tenant.rhp");
        std::fs::write(
            &script_path,
            "print(\"tenant:\" + string(Request::get(\"name\") ?? \"none\"));\n",
        )
        .unwrap();

        let cache = Arc::new(ScriptCache::new(16));
        let (mut client, server) = tokio::io::duplex(8192);

        let server_task = tokio::spawn(async move {
            handle_fcgi_connection(server, cache, 0).await.unwrap();
        });

        // FCGI_BEGIN_REQUEST (role=1 responder, flags=0)
        write_fcgi_record(&mut client, FCGI_BEGIN_REQUEST, 1, &[0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();

        // FCGI_PARAMS
        let mut params = Vec::new();
        params.extend_from_slice(&encode_fcgi_param("SCRIPT_FILENAME", &script_path.to_string_lossy()));
        params.extend_from_slice(&encode_fcgi_param("REQUEST_METHOD", "GET"));
        params.extend_from_slice(&encode_fcgi_param("QUERY_STRING", "name=alice"));
        write_fcgi_record(&mut client, FCGI_PARAMS, 1, &params).await.unwrap();
        write_fcgi_record(&mut client, FCGI_PARAMS, 1, &[]).await.unwrap();
        write_fcgi_record(&mut client, FCGI_STDIN, 1, &[]).await.unwrap();
        client.flush().await.unwrap();

        let mut stdout_data = Vec::new();
        while let Some(rec) = read_fcgi_record(&mut client).await.unwrap() {
            if rec.record_type == FCGI_STDOUT {
                stdout_data.extend_from_slice(&rec.content);
            } else if rec.record_type == FCGI_END_REQUEST {
                break;
            }
        }

        let response_str = String::from_utf8_lossy(&stdout_data);
        assert!(response_str.contains("Status: 200 OK"), "got: {}", response_str);
        assert!(response_str.ends_with("\r\n\r\ntenant:alice"), "got: {}", response_str);

        server_task.await.unwrap();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
