//! Native Rust database drivers for RHP (`DB::*` and `ADB::*`).
//!
//! Design goals (inspired by PHP-FPM persistent PDO & Bun's native SQL/SQLite drivers):
//! - **Worker-local persistent connections:** Each worker thread owns its own persistent
//!   connection (`tokio_postgres::Client` or `rusqlite::Connection`) with zero cross-thread
//!   pool lock contention.
//! - **Prepared statement cache:** Per-connection statement cache keyed by raw SQL string,
//!   automatically translating `?` positional placeholders to `$1, $2, ...` for PostgreSQL
//!   and caching the prepared `tokio_postgres::Statement` / `rusqlite` cached statement.
//! - **Binary protocol & direct `PhpValue` materialization:** Decodes PostgreSQL binary
//!   columns directly into `PhpValue` (`Int`, `Float`, `Bool`, `String`, `Bytes`, `Null`)
//!   without intermediate JSON or string-parsing roundtrips.
//! - **Query pipelining (`select_batch`):** Drives multiple extended-protocol queries
//!   concurrently on a single `tokio_postgres::Client` so N queries complete in ~1 RTT.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};

use indexmap::IndexMap;
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::{Client, NoTls, Row, Statement};

use crate::vm::error::RuntimeErrorKind;
use crate::vm::facade::tokio_runtime;
use crate::vm::value::PhpValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbBackend {
    Postgres,
    Sqlite,
}

#[derive(Debug, Clone)]
enum PgParam {
    Null,
    Bool(bool),
    I16(i16),
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    Str(String),
    Bytes(Vec<u8>),
}

impl PgParam {
    fn from_php_value(val: &PhpValue, expected: Option<&Type>) -> Self {
        match val {
            PhpValue::Null => Self::Null,
            PhpValue::Bool(b) => Self::Bool(*b),
            PhpValue::Int(n) => match expected {
                Some(t) if *t == Type::INT2 => {
                    if let Ok(v) = i16::try_from(*n) {
                        Self::I16(v)
                    } else {
                        Self::I64(*n)
                    }
                }
                Some(t) if *t == Type::INT4 => {
                    if let Ok(v) = i32::try_from(*n) {
                        Self::I32(v)
                    } else {
                        Self::I64(*n)
                    }
                }
                Some(t) if *t == Type::FLOAT4 => Self::F32(*n as f32),
                Some(t) if *t == Type::FLOAT8 => Self::F64(*n as f64),
                Some(t) if *t == Type::TEXT || *t == Type::VARCHAR => Self::Str(n.to_string()),
                _ => Self::I64(*n),
            },
            PhpValue::Float(f) => match expected {
                Some(t) if *t == Type::FLOAT4 => Self::F32(*f as f32),
                _ => Self::F64(*f),
            },
            PhpValue::String(s) => Self::Str(s.to_string()),
            PhpValue::Bytes(b) => Self::Bytes(b.as_ref().to_vec()),
            other => Self::Str(other.to_php_string()),
        }
    }

    fn as_to_sql(&self) -> &(dyn ToSql + Sync) {
        match self {
            Self::Null => &None::<i32>,
            Self::Bool(b) => b,
            Self::I16(v) => v,
            Self::I32(v) => v,
            Self::I64(v) => v,
            Self::F32(v) => v,
            Self::F64(v) => v,
            Self::Str(s) => s,
            Self::Bytes(b) => b,
        }
    }
}

struct PgWorkerConn {
    dsn: String,
    client: Client,
    stmts: HashMap<String, Statement>,
}

struct SqliteWorkerConn {
    dsn: String,
    conn: rusqlite::Connection,
}

thread_local! {
    static THREAD_DSN: RefCell<Option<String>> = const { RefCell::new(None) };
    static PG_CONN: RefCell<Option<PgWorkerConn>> = const { RefCell::new(None) };
    static SQLITE_CONN: RefCell<Option<SqliteWorkerConn>> = const { RefCell::new(None) };
}

/// Explicitly set the thread-local default DSN (e.g., via `DB::connection($dsn)`).
pub fn set_thread_dsn(dsn: String) {
    THREAD_DSN.with(|cell| {
        *cell.borrow_mut() = Some(dsn);
    });
}

/// Resolve the active database DSN from thread-local override or environment variables.
/// Returns `None` if no database configuration is present (preserving mock behavior in unit tests).
pub fn resolve_dsn() -> Option<String> {
    if let Some(dsn) = THREAD_DSN.with(|cell| cell.borrow().clone()) {
        if !dsn.is_empty() {
            return Some(dsn);
        }
    }

    static ENV_DSN: OnceLock<Option<String>> = OnceLock::new();
    ENV_DSN
        .get_or_init(|| {
            if let Ok(url) = std::env::var("DATABASE_URL") {
                if !url.trim().is_empty() {
                    return Some(url);
                }
            }

            if std::env::var("BENCH_DB_HOST").is_ok() || std::env::var("BENCH_DB_NAME").is_ok() {
                let host = std::env::var("BENCH_DB_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
                let port = std::env::var("BENCH_DB_PORT").unwrap_or_else(|_| "5432".to_string());
                let name = std::env::var("BENCH_DB_NAME").unwrap_or_else(|_| "rhp_benchmark".to_string());
                let user = std::env::var("BENCH_DB_USER").unwrap_or_else(|_| "rhp_bench".to_string());
                let pass = std::env::var("BENCH_DB_PASS").unwrap_or_else(|_| "rhp_bench".to_string());
                return Some(format!("postgres://{}:{}@{}:{}/{}", user, pass, host, port, name));
            }

            if let Ok(conn) = std::env::var("DB_CONNECTION") {
                if conn.eq_ignore_ascii_case("sqlite") {
                    let db = std::env::var("DB_DATABASE").unwrap_or_else(|_| ":memory:".to_string());
                    return Some(format!("sqlite:{}", db));
                }
            }

            if std::env::var("DB_HOST").is_ok() || std::env::var("DB_DATABASE").is_ok() {
                let host = std::env::var("DB_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
                let port = std::env::var("DB_PORT").unwrap_or_else(|_| "5432".to_string());
                let name = std::env::var("DB_DATABASE").unwrap_or_else(|_| "rhp".to_string());
                let user = std::env::var("DB_USERNAME").unwrap_or_else(|_| "postgres".to_string());
                let pass = std::env::var("DB_PASSWORD").unwrap_or_default();
                if pass.is_empty() {
                    return Some(format!("postgres://{}@{}:{}/{}", user, host, port, name));
                }
                return Some(format!("postgres://{}:{}@{}:{}/{}", user, pass, host, port, name));
            }

            None
        })
        .clone()
}

pub fn detect_backend(dsn: &str) -> DbBackend {
    let lower = dsn.trim().to_ascii_lowercase();
    if lower.starts_with("sqlite:")
        || lower == ":memory:"
        || lower.ends_with(".sqlite")
        || lower.ends_with(".sqlite3")
        || lower.ends_with(".db")
    {
        DbBackend::Sqlite
    } else {
        DbBackend::Postgres
    }
}

fn db_err(msg: impl Into<String>) -> RuntimeErrorKind {
    RuntimeErrorKind::Custom { message: msg.into() }
}

/// Translate `?` positional placeholders outside string/identifier literals to PostgreSQL `$1, $2, ...`.
pub fn translate_qmarks_to_pg(sql: &str) -> String {
    if !sql.contains('?') {
        return sql.to_string();
    }
    let mut out = String::with_capacity(sql.len() + 8);
    let bytes = sql.as_bytes();
    let mut i = 0usize;
    let mut param_idx = 1usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            out.push(b as char);
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            out.push(b as char);
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }

        match b {
            b'\'' => {
                in_single = true;
                out.push('\'');
            }
            b'"' => {
                in_double = true;
                out.push('"');
            }
            b'?' => {
                out.push('$');
                let buf = itoa_usize(param_idx);
                out.push_str(buf.as_str());
                param_idx += 1;
            }
            _ => out.push(b as char),
        }
        i += 1;
    }

    out
}

#[inline]
fn itoa_usize(mut n: usize) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut digits = [0u8; 20];
    let mut idx = digits.len();
    while n > 0 {
        idx -= 1;
        digits[idx] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    std::str::from_utf8(&digits[idx..]).unwrap_or("0").to_string()
}

fn pg_row_to_dict(row: &Row) -> PhpValue {
    let cols = row.columns();
    let mut map = IndexMap::with_capacity(cols.len());
    for (idx, col) in cols.iter().enumerate() {
        let ty = col.type_();
        let val = match *ty {
            Type::INT2 => match row.get::<_, Option<i16>>(idx) {
                Some(v) => PhpValue::Int(v as i64),
                None => PhpValue::Null,
            },
            Type::INT4 => match row.get::<_, Option<i32>>(idx) {
                Some(v) => PhpValue::Int(v as i64),
                None => PhpValue::Null,
            },
            Type::INT8 => match row.get::<_, Option<i64>>(idx) {
                Some(v) => PhpValue::Int(v),
                None => PhpValue::Null,
            },
            Type::FLOAT4 => match row.get::<_, Option<f32>>(idx) {
                Some(v) => PhpValue::Float(v as f64),
                None => PhpValue::Null,
            },
            Type::FLOAT8 => match row.get::<_, Option<f64>>(idx) {
                Some(v) => PhpValue::Float(v),
                None => PhpValue::Null,
            },
            Type::BOOL => match row.get::<_, Option<bool>>(idx) {
                Some(v) => PhpValue::Bool(v),
                None => PhpValue::Null,
            },
            Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => {
                match row.get::<_, Option<String>>(idx) {
                    Some(v) => PhpValue::string(v),
                    None => PhpValue::Null,
                }
            }
            Type::BYTEA => match row.get::<_, Option<Vec<u8>>>(idx) {
                Some(v) => PhpValue::bytes(v),
                None => PhpValue::Null,
            },
            _ => match row.try_get::<_, Option<String>>(idx) {
                Ok(Some(v)) => PhpValue::string(v),
                Ok(None) => PhpValue::Null,
                Err(_) => PhpValue::Null,
            },
        };
        map.insert(col.name().to_string(), val);
    }
    PhpValue::dict_from_map(map)
}

async fn connect_pg(dsn: &str) -> Result<Client, RuntimeErrorKind> {
    let (client, connection) = tokio_postgres::connect(dsn, NoTls)
        .await
        .map_err(|e| db_err(format!("PostgreSQL connection error: {}", e)))?;

    tokio_runtime().spawn(async move {
        let _ = connection.await;
    });

    Ok(client)
}

async fn ensure_pg_stmt<'a>(
    conn: &'a mut PgWorkerConn,
    sql: &str,
) -> Result<&'a Statement, RuntimeErrorKind> {
    if !conn.stmts.contains_key(sql) {
        let pg_sql = translate_qmarks_to_pg(sql);
        let stmt = conn
            .client
            .prepare(&pg_sql)
            .await
            .map_err(|e| db_err(format!("PostgreSQL prepare error: {}", e)))?;
        conn.stmts.insert(sql.to_string(), stmt);
    }
    Ok(conn.stmts.get(sql).expect("statement just inserted"))
}

fn pg_select_sync(dsn: &str, sql: &str, params: &[PhpValue]) -> Result<PhpValue, RuntimeErrorKind> {
    let rt = tokio_runtime();
    PG_CONN.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let needs_connect = match borrow.as_ref() {
            Some(c) => c.dsn != dsn || c.client.is_closed(),
            None => true,
        };
        if needs_connect {
            let client = rt.block_on(connect_pg(dsn))?;
            *borrow = Some(PgWorkerConn {
                dsn: dsn.to_string(),
                client,
                stmts: HashMap::with_capacity(32),
            });
        }

        let conn = borrow.as_mut().expect("PG_CONN initialized");
        let rows = rt.block_on(async {
            let stmt = ensure_pg_stmt(conn, sql).await?.clone();
            let param_types = stmt.params();
            let mut bound: Vec<PgParam> = Vec::with_capacity(params.len());
            for (idx, val) in params.iter().enumerate() {
                bound.push(PgParam::from_php_value(val, param_types.get(idx)));
            }
            let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|p| p.as_to_sql()).collect();
            conn.client
                .query(&stmt, &refs)
                .await
                .map_err(|e| db_err(format!("PostgreSQL query error: {}", e)))
        })?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(pg_row_to_dict(row));
        }
        Ok(PhpValue::list(out))
    })
}

fn pg_execute_sync(dsn: &str, sql: &str, params: &[PhpValue]) -> Result<PhpValue, RuntimeErrorKind> {
    let rt = tokio_runtime();
    PG_CONN.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let needs_connect = match borrow.as_ref() {
            Some(c) => c.dsn != dsn || c.client.is_closed(),
            None => true,
        };
        if needs_connect {
            let client = rt.block_on(connect_pg(dsn))?;
            *borrow = Some(PgWorkerConn {
                dsn: dsn.to_string(),
                client,
                stmts: HashMap::with_capacity(32),
            });
        }

        let conn = borrow.as_mut().expect("PG_CONN initialized");
        let affected = rt.block_on(async {
            let stmt = ensure_pg_stmt(conn, sql).await?.clone();
            let param_types = stmt.params();
            let mut bound: Vec<PgParam> = Vec::with_capacity(params.len());
            for (idx, val) in params.iter().enumerate() {
                bound.push(PgParam::from_php_value(val, param_types.get(idx)));
            }
            let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|p| p.as_to_sql()).collect();
            conn.client
                .execute(&stmt, &refs)
                .await
                .map_err(|e| db_err(format!("PostgreSQL execute error: {}", e)))
        })?;

        Ok(PhpValue::Int(affected as i64))
    })
}

/// Pipelined batch `SELECT` over a single persistent PostgreSQL connection.
fn pg_select_batch_sync(
    dsn: &str,
    queries: &[(String, Vec<PhpValue>)],
) -> Result<PhpValue, RuntimeErrorKind> {
    if queries.is_empty() {
        return Ok(PhpValue::list(Vec::new()));
    }

    let rt = tokio_runtime();
    PG_CONN.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let needs_connect = match borrow.as_ref() {
            Some(c) => c.dsn != dsn || c.client.is_closed(),
            None => true,
        };
        if needs_connect {
            let client = rt.block_on(connect_pg(dsn))?;
            *borrow = Some(PgWorkerConn {
                dsn: dsn.to_string(),
                client,
                stmts: HashMap::with_capacity(32),
            });
        }

        let conn = borrow.as_mut().expect("PG_CONN initialized");
        let batch_rows = rt.block_on(async {
            // Prepare all unique statements first (cached after first request).
            let mut stmts = Vec::with_capacity(queries.len());
            for (sql, _) in queries {
                let stmt = ensure_pg_stmt(conn, sql).await?.clone();
                stmts.push(stmt);
            }

            // Build all query futures so tokio-postgres pipelines them in one TCP flush.
            let mut bound_params: Vec<Vec<PgParam>> = Vec::with_capacity(queries.len());
            for ((_, params), stmt) in queries.iter().zip(stmts.iter()) {
                let ptypes = stmt.params();
                let mut row_params = Vec::with_capacity(params.len());
                for (idx, val) in params.iter().enumerate() {
                    row_params.push(PgParam::from_php_value(val, ptypes.get(idx)));
                }
                bound_params.push(row_params);
            }

            let client = &conn.client;
            let mut futs: Vec<Pin<Box<dyn Future<Output = Result<Vec<Row>, tokio_postgres::Error>> + '_>>> =
                Vec::with_capacity(queries.len());
            for (stmt, bparams) in stmts.iter().zip(bound_params.iter()) {
                let refs: Vec<&(dyn ToSql + Sync)> = bparams.iter().map(|p| p.as_to_sql()).collect();
                futs.push(Box::pin(async move { client.query(stmt, &refs).await }));
            }

            let results = join_all_pinned(futs).await;
            let mut all_rows = Vec::with_capacity(results.len());
            for res in results {
                all_rows.push(res.map_err(|e| db_err(format!("PostgreSQL batch error: {}", e)))?);
            }
            Ok::<Vec<Vec<Row>>, RuntimeErrorKind>(all_rows)
        })?;

        let mut out = Vec::with_capacity(batch_rows.len());
        for rows in &batch_rows {
            let mut dict_rows = Vec::with_capacity(rows.len());
            for row in rows {
                dict_rows.push(pg_row_to_dict(row));
            }
            out.push(PhpValue::list(dict_rows));
        }
        Ok(PhpValue::list(out))
    })
}

async fn join_all_pinned<T>(
    mut futs: Vec<Pin<Box<dyn Future<Output = T> + '_>>>,
) -> Vec<T> {
    let mut results: Vec<Option<T>> = (0..futs.len()).map(|_| None).collect();
    std::future::poll_fn(|cx: &mut Context<'_>| {
        let mut all_done = true;
        for (idx, fut) in futs.iter_mut().enumerate() {
            if results[idx].is_none() {
                match fut.as_mut().poll(cx) {
                    Poll::Ready(val) => results[idx] = Some(val),
                    Poll::Pending => all_done = false,
                }
            }
        }
        if all_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;

    results.into_iter().map(|r| r.expect("all futures completed")).collect()
}

fn sqlite_path_from_dsn(dsn: &str) -> &str {
    let trimmed = dsn.trim();
    if let Some(rest) = trimmed.strip_prefix("sqlite://") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("sqlite:") {
        rest
    } else {
        trimmed
    }
}

fn sqlite_row_to_dict(row: &rusqlite::Row<'_>, col_names: &[String]) -> rusqlite::Result<PhpValue> {
    let mut map = IndexMap::with_capacity(col_names.len());
    for (idx, name) in col_names.iter().enumerate() {
        let val_ref = row.get_ref(idx)?;
        let php_val = match val_ref {
            rusqlite::types::ValueRef::Null => PhpValue::Null,
            rusqlite::types::ValueRef::Integer(i) => PhpValue::Int(i),
            rusqlite::types::ValueRef::Real(f) => PhpValue::Float(f),
            rusqlite::types::ValueRef::Text(bytes) => {
                PhpValue::string(String::from_utf8_lossy(bytes).into_owned())
            }
            rusqlite::types::ValueRef::Blob(bytes) => PhpValue::bytes(bytes.to_vec()),
        };
        map.insert(name.clone(), php_val);
    }
    Ok(PhpValue::dict_from_map(map))
}

fn sqlite_param(val: &PhpValue) -> rusqlite::types::Value {
    match val {
        PhpValue::Null => rusqlite::types::Value::Null,
        PhpValue::Bool(b) => rusqlite::types::Value::Integer(if *b { 1 } else { 0 }),
        PhpValue::Int(i) => rusqlite::types::Value::Integer(*i),
        PhpValue::Float(f) => rusqlite::types::Value::Real(*f),
        PhpValue::String(s) => rusqlite::types::Value::Text(s.to_string()),
        PhpValue::Bytes(b) => rusqlite::types::Value::Blob(b.as_ref().to_vec()),
        other => rusqlite::types::Value::Text(other.to_php_string()),
    }
}

fn sqlite_select_sync(dsn: &str, sql: &str, params: &[PhpValue]) -> Result<PhpValue, RuntimeErrorKind> {
    SQLITE_CONN.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let needs_connect = match borrow.as_ref() {
            Some(c) => c.dsn != dsn,
            None => true,
        };
        if needs_connect {
            let path = sqlite_path_from_dsn(dsn);
            let conn = if path == ":memory:" {
                rusqlite::Connection::open_in_memory()
            } else {
                rusqlite::Connection::open(path)
            }
            .map_err(|e| db_err(format!("SQLite open error: {}", e)))?;
            *borrow = Some(SqliteWorkerConn {
                dsn: dsn.to_string(),
                conn,
            });
        }

        let state = borrow.as_mut().expect("SQLITE_CONN initialized");
        let mut stmt = state
            .conn
            .prepare_cached(sql)
            .map_err(|e| db_err(format!("SQLite prepare error: {}", e)))?;
        let col_names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
        let bound: Vec<rusqlite::types::Value> = params.iter().map(sqlite_param).collect();
        let mut rows = stmt
            .query(rusqlite::params_from_iter(bound.iter()))
            .map_err(|e| db_err(format!("SQLite query error: {}", e)))?;

        let mut out = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|e| db_err(format!("SQLite row error: {}", e)))?
        {
            out.push(
                sqlite_row_to_dict(row, &col_names)
                    .map_err(|e| db_err(format!("SQLite decode error: {}", e)))?,
            );
        }
        Ok(PhpValue::list(out))
    })
}

fn sqlite_execute_sync(dsn: &str, sql: &str, params: &[PhpValue]) -> Result<PhpValue, RuntimeErrorKind> {
    SQLITE_CONN.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let needs_connect = match borrow.as_ref() {
            Some(c) => c.dsn != dsn,
            None => true,
        };
        if needs_connect {
            let path = sqlite_path_from_dsn(dsn);
            let conn = if path == ":memory:" {
                rusqlite::Connection::open_in_memory()
            } else {
                rusqlite::Connection::open(path)
            }
            .map_err(|e| db_err(format!("SQLite open error: {}", e)))?;
            *borrow = Some(SqliteWorkerConn {
                dsn: dsn.to_string(),
                conn,
            });
        }

        let state = borrow.as_mut().expect("SQLITE_CONN initialized");
        let mut stmt = state
            .conn
            .prepare_cached(sql)
            .map_err(|e| db_err(format!("SQLite prepare error: {}", e)))?;
        let bound: Vec<rusqlite::types::Value> = params.iter().map(sqlite_param).collect();
        let affected = stmt
            .execute(rusqlite::params_from_iter(bound.iter()))
            .map_err(|e| db_err(format!("SQLite execute error: {}", e)))?;
        Ok(PhpValue::Int(affected as i64))
    })
}

/// Execute `DB::select($sql, $params)` against the configured backend, or `None` if no DSN is configured.
pub fn try_select(sql: &str, params: &[PhpValue]) -> Option<Result<PhpValue, RuntimeErrorKind>> {
    let dsn = resolve_dsn()?;
    Some(match detect_backend(&dsn) {
        DbBackend::Postgres => pg_select_sync(&dsn, sql, params),
        DbBackend::Sqlite => sqlite_select_sync(&dsn, sql, params),
    })
}

/// Execute `DB::insert`/`update`/`delete`/`statement` against the configured backend, or `None` if no DSN is configured.
pub fn try_execute(sql: &str, params: &[PhpValue]) -> Option<Result<PhpValue, RuntimeErrorKind>> {
    let dsn = resolve_dsn()?;
    Some(match detect_backend(&dsn) {
        DbBackend::Postgres => pg_execute_sync(&dsn, sql, params),
        DbBackend::Sqlite => sqlite_execute_sync(&dsn, sql, params),
    })
}

/// Execute `DB::selectBatch($queries)` using pipelining on PostgreSQL (or sequential cached statements on SQLite).
pub fn try_select_batch(
    queries: &[(String, Vec<PhpValue>)],
) -> Option<Result<PhpValue, RuntimeErrorKind>> {
    let dsn = resolve_dsn()?;
    Some(match detect_backend(&dsn) {
        DbBackend::Postgres => pg_select_batch_sync(&dsn, queries),
        DbBackend::Sqlite => {
            let mut out = Vec::with_capacity(queries.len());
            for (sql, params) in queries {
                match sqlite_select_sync(&dsn, sql, params) {
                    Ok(rows) => out.push(rows),
                    Err(e) => return Some(Err(e)),
                }
            }
            Ok(PhpValue::list(out))
        }
    })
}

/// Async PostgreSQL select for `ADB::select`.
pub async fn async_pg_select(
    dsn: &str,
    sql: &str,
    params: Vec<crate::vm::FrozenValue>,
) -> Result<crate::vm::FrozenValue, RuntimeErrorKind> {
    let client = connect_pg(dsn).await?;
    let pg_sql = translate_qmarks_to_pg(sql);
    let stmt = client
        .prepare(&pg_sql)
        .await
        .map_err(|e| db_err(format!("PostgreSQL prepare error: {}", e)))?;
    let bound: Vec<PgParam> = {
        let ptypes = stmt.params();
        params
            .into_iter()
            .enumerate()
            .map(|(idx, fv)| {
                let pv = fv.to_php_value();
                PgParam::from_php_value(&pv, ptypes.get(idx))
            })
            .collect()
    };
    let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|p| p.as_to_sql()).collect();
    let rows = client
        .query(&stmt, &refs)
        .await
        .map_err(|e| db_err(format!("PostgreSQL query error: {}", e)))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(pg_row_to_dict(row));
    }
    Ok(crate::vm::FrozenValue::from_php_value(&PhpValue::list(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_qmarks_outside_quotes() {
        assert_eq!(
            translate_qmarks_to_pg("SELECT id, randomnumber FROM world WHERE id = ? AND tag = '?' AND a = ?"),
            "SELECT id, randomnumber FROM world WHERE id = $1 AND tag = '?' AND a = $2"
        );
    }

    #[test]
    fn sqlite_in_memory_select_and_insert_work() {
        set_thread_dsn("sqlite::memory:".to_string());
        let _ = try_execute(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
            &[],
        )
        .unwrap()
        .unwrap();
        let inserted = try_execute(
            "INSERT INTO items (id, name) VALUES (?, ?)",
            &[PhpValue::Int(42), PhpValue::string("widget")],
        )
        .unwrap()
        .unwrap();
        assert_eq!(inserted, PhpValue::Int(1));

        let rows = try_select("SELECT id, name FROM items WHERE id = ?", &[PhpValue::Int(42)])
            .unwrap()
            .unwrap();
        match rows {
            PhpValue::List(list) => {
                let list = list.borrow();
                assert_eq!(list.len(), 1);
                match &list[0] {
                    PhpValue::Dict(d) => {
                        let d = d.borrow();
                        assert_eq!(d.get("id"), Some(&PhpValue::Int(42)));
                        assert_eq!(d.get("name"), Some(&PhpValue::string("widget")));
                    }
                    other => panic!("expected Dict row, got {:?}", other),
                }
            }
            other => panic!("expected List, got {:?}", other),
        }
    }
}
