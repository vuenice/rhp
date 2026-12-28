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

#[derive(Debug, Clone, Copy)]
enum PgColKind {
    Int2,
    Int4,
    Int8,
    Float4,
    Float8,
    Bool,
    Text,
    Bytes,
    Fallback,
}

impl PgColKind {
    fn from_type(ty: &Type) -> Self {
        match *ty {
            Type::INT2 => Self::Int2,
            Type::INT4 => Self::Int4,
            Type::INT8 => Self::Int8,
            Type::FLOAT4 => Self::Float4,
            Type::FLOAT8 => Self::Float8,
            Type::BOOL => Self::Bool,
            Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => Self::Text,
            Type::BYTEA => Self::Bytes,
            _ => Self::Fallback,
        }
    }
}

struct CachedPgStmt {
    stmt: Statement,
    col_names: Vec<String>,
    col_kinds: Vec<PgColKind>,
}

struct PgWorkerConn {
    dsn: String,
    client: Client,
    stmts: rustc_hash::FxHashMap<String, CachedPgStmt>,
}

struct SqliteWorkerConn {
    dsn: String,
    conn: rusqlite::Connection,
}

type DbJob = Box<dyn FnOnce() + Send>;

struct WorkerDbThread {
    tx: std::sync::mpsc::Sender<DbJob>,
}

impl WorkerDbThread {
    fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<DbJob>();
        let _ = std::thread::Builder::new()
            .name("rhp-db-worker".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            });
        Self { tx }
    }

    fn run<R: Send + 'static>(&self, f: impl FnOnce() -> R + Send + 'static) -> R {
        let (res_tx, res_rx) = std::sync::mpsc::sync_channel::<R>(1);
        let _ = self.tx.send(Box::new(move || {
            let r = f();
            let _ = res_tx.send(r);
        }));
        res_rx.recv().expect("worker DB thread exited unexpectedly")
    }
}

struct LocalAsyncPgConn {
    dsn: String,
    client: std::rc::Rc<Client>,
    stmts: rustc_hash::FxHashMap<String, CachedPgStmt>,
}

thread_local! {
    static THREAD_DSN: RefCell<Option<String>> = const { RefCell::new(None) };
    static PG_CONN: RefCell<Option<PgWorkerConn>> = const { RefCell::new(None) };
    static LOCAL_ASYNC_PG_CONN: RefCell<Option<LocalAsyncPgConn>> = const { RefCell::new(None) };
    static SQLITE_CONN: RefCell<Option<SqliteWorkerConn>> = const { RefCell::new(None) };
    static DB_LOCAL_RT: tokio::runtime::Runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed to build thread-local DB Tokio runtime");
    static WORKER_DB_THREAD: WorkerDbThread = WorkerDbThread::new();
}

/// Run a synchronous PG operation on a thread-local `current_thread` Tokio runtime
/// (offloading to a persistent worker-local DB thread when called from inside a Tokio `LocalSet`).
fn with_pg_runtime<R: Send + 'static>(
    f: impl FnOnce() -> R + Send + 'static,
) -> R {
    if tokio::runtime::Handle::try_current().is_ok() {
        WORKER_DB_THREAD.with(|w| w.run(f))
    } else {
        f()
    }
}

/// Explicitly set the thread-local default DSN (e.g., via `DB::connection($dsn)`).
pub fn set_thread_dsn(dsn: String) {
    THREAD_DSN.with(|cell| {
        *cell.borrow_mut() = Some(dsn);
    });
}

/// Swap the thread-local DSN, returning the previous value (used by fiber context switching).
pub fn swap_thread_dsn(next: Option<String>) -> Option<String> {
    THREAD_DSN.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), next))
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

pub enum PgArg {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
}

impl PgArg {
    pub fn from_php_value(val: &PhpValue) -> Self {
        match val {
            PhpValue::Null => Self::Null,
            PhpValue::Bool(b) => Self::Bool(*b),
            PhpValue::Int(n) => Self::Int(*n),
            PhpValue::Float(f) => Self::Float(*f),
            PhpValue::String(s) => Self::Str(s.to_string()),
            PhpValue::Bytes(b) => Self::Bytes(b.as_ref().to_vec()),
            other => Self::Str(other.to_php_string()),
        }
    }

    fn into_pg_param(self, expected: Option<&Type>) -> PgParam {
        match self {
            Self::Null => PgParam::Null,
            Self::Bool(b) => PgParam::Bool(b),
            Self::Int(n) => match expected {
                Some(t) if *t == Type::INT2 => {
                    if let Ok(v) = i16::try_from(n) {
                        PgParam::I16(v)
                    } else {
                        PgParam::I64(n)
                    }
                }
                Some(t) if *t == Type::INT4 => {
                    if let Ok(v) = i32::try_from(n) {
                        PgParam::I32(v)
                    } else {
                        PgParam::I64(n)
                    }
                }
                Some(t) if *t == Type::FLOAT4 => PgParam::F32(n as f32),
                Some(t) if *t == Type::FLOAT8 => PgParam::F64(n as f64),
                Some(t) if *t == Type::TEXT || *t == Type::VARCHAR => PgParam::Str(n.to_string()),
                _ => PgParam::I64(n),
            },
            Self::Float(f) => match expected {
                Some(t) if *t == Type::FLOAT4 => PgParam::F32(f as f32),
                _ => PgParam::F64(f),
            },
            Self::Str(s) => PgParam::Str(s),
            Self::Bytes(b) => PgParam::Bytes(b),
        }
    }
}

fn pg_row_to_dict_cached(row: &Row, col_names: &[String], col_kinds: &[PgColKind]) -> PhpValue {
    let mut map = IndexMap::with_capacity(col_names.len());
    for idx in 0..col_names.len() {
        let val = match col_kinds[idx] {
            PgColKind::Int2 => match row.get::<_, Option<i16>>(idx) {
                Some(v) => PhpValue::Int(v as i64),
                None => PhpValue::Null,
            },
            PgColKind::Int4 => match row.get::<_, Option<i32>>(idx) {
                Some(v) => PhpValue::Int(v as i64),
                None => PhpValue::Null,
            },
            PgColKind::Int8 => match row.get::<_, Option<i64>>(idx) {
                Some(v) => PhpValue::Int(v),
                None => PhpValue::Null,
            },
            PgColKind::Float4 => match row.get::<_, Option<f32>>(idx) {
                Some(v) => PhpValue::Float(v as f64),
                None => PhpValue::Null,
            },
            PgColKind::Float8 => match row.get::<_, Option<f64>>(idx) {
                Some(v) => PhpValue::Float(v),
                None => PhpValue::Null,
            },
            PgColKind::Bool => match row.get::<_, Option<bool>>(idx) {
                Some(v) => PhpValue::Bool(v),
                None => PhpValue::Null,
            },
            PgColKind::Text => match row.get::<_, Option<String>>(idx) {
                Some(v) => PhpValue::string(v),
                None => PhpValue::Null,
            },
            PgColKind::Bytes => match row.get::<_, Option<Vec<u8>>>(idx) {
                Some(v) => PhpValue::bytes(v),
                None => PhpValue::Null,
            },
            PgColKind::Fallback => match row.try_get::<_, Option<String>>(idx) {
                Ok(Some(v)) => PhpValue::string(v),
                Ok(None) | Err(_) => PhpValue::Null,
            },
        };
        map.insert(col_names[idx].clone(), val);
    }
    PhpValue::dict_from_map(map)
}

async fn connect_pg(dsn: &str, rt_handle: &tokio::runtime::Handle) -> Result<Client, RuntimeErrorKind> {
    let (client, connection) = tokio_postgres::connect(dsn, NoTls)
        .await
        .map_err(|e| db_err(format!("PostgreSQL connection error: {}", e)))?;

    rt_handle.spawn(async move {
        let _ = connection.await;
    });

    Ok(client)
}

async fn ensure_pg_stmt<'a>(
    conn: &'a mut PgWorkerConn,
    sql: &str,
) -> Result<&'a CachedPgStmt, RuntimeErrorKind> {
    if !conn.stmts.contains_key(sql) {
        let pg_sql = translate_qmarks_to_pg(sql);
        let stmt = conn
            .client
            .prepare(&pg_sql)
            .await
            .map_err(|e| db_err(format!("PostgreSQL prepare error: {}", e)))?;
        let cols = stmt.columns();
        let mut col_names = Vec::with_capacity(cols.len());
        let mut col_kinds = Vec::with_capacity(cols.len());
        for col in cols {
            col_names.push(col.name().to_string());
            col_kinds.push(PgColKind::from_type(col.type_()));
        }
        conn.stmts.insert(
            sql.to_string(),
            CachedPgStmt {
                stmt,
                col_names,
                col_kinds,
            },
        );
    }
    Ok(conn.stmts.get(sql).expect("statement just inserted"))
}

fn pg_select_sync(dsn: &str, sql: &str, params: &[PhpValue]) -> Result<PhpValue, RuntimeErrorKind> {
    let dsn_owned = dsn.to_string();
    let sql_owned = sql.to_string();
    let args: Vec<PgArg> = params.iter().map(PgArg::from_php_value).collect();

    let (rows, col_names, col_kinds) = with_pg_runtime(move || {
        DB_LOCAL_RT.with(|rt| {
            let rt_handle = rt.handle().clone();
            PG_CONN.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let needs_connect = match borrow.as_ref() {
                    Some(c) => c.dsn != dsn_owned || c.client.is_closed(),
                    None => true,
                };
                if needs_connect {
                    let client = rt.block_on(connect_pg(&dsn_owned, &rt_handle))?;
                    *borrow = Some(PgWorkerConn {
                        dsn: dsn_owned,
                        client,
                        stmts: rustc_hash::FxHashMap::default(),
                    });
                }

                let conn = borrow.as_mut().expect("PG_CONN initialized");
                rt.block_on(async {
                    let cached = ensure_pg_stmt(conn, &sql_owned).await?;
                    let stmt = cached.stmt.clone();
                    let col_names = cached.col_names.clone();
                    let col_kinds = cached.col_kinds.clone();
                    let rows = if args.is_empty() {
                        conn.client
                            .query(&stmt, &[])
                            .await
                            .map_err(|e| db_err(format!("PostgreSQL query error: {}", e)))?
                    } else {
                        let param_types = stmt.params();
                        let mut bound: Vec<PgParam> = Vec::with_capacity(args.len());
                        for (idx, arg) in args.into_iter().enumerate() {
                            bound.push(arg.into_pg_param(param_types.get(idx)));
                        }
                        let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|p| p.as_to_sql()).collect();
                        conn.client
                            .query(&stmt, &refs)
                            .await
                            .map_err(|e| db_err(format!("PostgreSQL query error: {}", e)))?
                    };
                    Ok((rows, col_names, col_kinds))
                })
            })
        })
    })?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(pg_row_to_dict_cached(row, &col_names, &col_kinds));
    }
    Ok(PhpValue::list(out))
}

fn pg_execute_sync(dsn: &str, sql: &str, params: &[PhpValue]) -> Result<PhpValue, RuntimeErrorKind> {
    let dsn_owned = dsn.to_string();
    let sql_owned = sql.to_string();
    let args: Vec<PgArg> = params.iter().map(PgArg::from_php_value).collect();

    let affected = with_pg_runtime(move || {
        DB_LOCAL_RT.with(|rt| {
            let rt_handle = rt.handle().clone();
            PG_CONN.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let needs_connect = match borrow.as_ref() {
                    Some(c) => c.dsn != dsn_owned || c.client.is_closed(),
                    None => true,
                };
                if needs_connect {
                    let client = rt.block_on(connect_pg(&dsn_owned, &rt_handle))?;
                    *borrow = Some(PgWorkerConn {
                        dsn: dsn_owned,
                        client,
                        stmts: rustc_hash::FxHashMap::default(),
                    });
                }

                let conn = borrow.as_mut().expect("PG_CONN initialized");
                rt.block_on(async {
                    let stmt = ensure_pg_stmt(conn, &sql_owned).await?.stmt.clone();
                    if args.is_empty() {
                        conn.client
                            .execute(&stmt, &[])
                            .await
                            .map_err(|e| db_err(format!("PostgreSQL execute error: {}", e)))
                    } else {
                        let param_types = stmt.params();
                        let mut bound: Vec<PgParam> = Vec::with_capacity(args.len());
                        for (idx, arg) in args.into_iter().enumerate() {
                            bound.push(arg.into_pg_param(param_types.get(idx)));
                        }
                        let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|p| p.as_to_sql()).collect();
                        conn.client
                            .execute(&stmt, &refs)
                            .await
                            .map_err(|e| db_err(format!("PostgreSQL execute error: {}", e)))
                    }
                })
            })
        })
    })?;

    Ok(PhpValue::Int(affected as i64))
}

/// Pipelined batch `SELECT` over a single persistent PostgreSQL connection.
fn pg_select_batch_sync(
    dsn: &str,
    queries: &[(String, Vec<PhpValue>)],
) -> Result<PhpValue, RuntimeErrorKind> {
    if queries.is_empty() {
        return Ok(PhpValue::list(Vec::new()));
    }

    let dsn_owned = dsn.to_string();
    let owned_queries: Vec<(String, Vec<PgArg>)> = queries
        .iter()
        .map(|(sql, params)| (sql.clone(), params.iter().map(PgArg::from_php_value).collect()))
        .collect();

    let batch_results = with_pg_runtime(move || {
        DB_LOCAL_RT.with(|rt| {
            let rt_handle = rt.handle().clone();
            PG_CONN.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let needs_connect = match borrow.as_ref() {
                    Some(c) => c.dsn != dsn_owned || c.client.is_closed(),
                    None => true,
                };
                if needs_connect {
                    let client = rt.block_on(connect_pg(&dsn_owned, &rt_handle))?;
                    *borrow = Some(PgWorkerConn {
                        dsn: dsn_owned,
                        client,
                        stmts: rustc_hash::FxHashMap::default(),
                    });
                }

                let conn = borrow.as_mut().expect("PG_CONN initialized");
                rt.block_on(async {
                    let mut stmts = Vec::with_capacity(owned_queries.len());
                    let mut schemas = Vec::with_capacity(owned_queries.len());
                    for (sql, _) in &owned_queries {
                        let cached = ensure_pg_stmt(conn, sql).await?;
                        stmts.push(cached.stmt.clone());
                        schemas.push((cached.col_names.clone(), cached.col_kinds.clone()));
                    }

                    let mut bound_params: Vec<Vec<PgParam>> = Vec::with_capacity(owned_queries.len());
                    for ((_, args), stmt) in owned_queries.into_iter().zip(stmts.iter()) {
                        let ptypes = stmt.params();
                        let mut row_params = Vec::with_capacity(args.len());
                        for (idx, arg) in args.into_iter().enumerate() {
                            row_params.push(arg.into_pg_param(ptypes.get(idx)));
                        }
                        bound_params.push(row_params);
                    }

                    let client = &conn.client;
                    if stmts.len() == 1 {
                        let refs: Vec<&(dyn ToSql + Sync)> = bound_params[0].iter().map(|p| p.as_to_sql()).collect();
                        let rows = client
                            .query(&stmts[0], &refs)
                            .await
                            .map_err(|e| db_err(format!("PostgreSQL batch error: {}", e)))?;
                        let (col_names, col_kinds) = schemas.into_iter().next().unwrap();
                        return Ok(vec![(rows, col_names, col_kinds)]);
                    }

                    let mut futs: Vec<Pin<Box<dyn Future<Output = Result<Vec<Row>, tokio_postgres::Error>> + '_>>> =
                        Vec::with_capacity(stmts.len());
                    for (stmt, bparams) in stmts.iter().zip(bound_params.iter()) {
                        let refs: Vec<&(dyn ToSql + Sync)> = bparams.iter().map(|p| p.as_to_sql()).collect();
                        futs.push(Box::pin(async move { client.query(stmt, &refs).await }));
                    }

                    let results = join_all_pinned(futs).await;
                    let mut all_rows = Vec::with_capacity(results.len());
                    for (res, (col_names, col_kinds)) in results.into_iter().zip(schemas.into_iter()) {
                        let rows = res.map_err(|e| db_err(format!("PostgreSQL batch error: {}", e)))?;
                        all_rows.push((rows, col_names, col_kinds));
                    }
                    Ok::<Vec<(Vec<Row>, Vec<String>, Vec<PgColKind>)>, RuntimeErrorKind>(all_rows)
                })
            })
        })
    })?;

    let mut out = Vec::with_capacity(batch_results.len());
    for (rows, col_names, col_kinds) in &batch_results {
        let mut dict_rows = Vec::with_capacity(rows.len());
        for row in rows {
            dict_rows.push(pg_row_to_dict_cached(row, col_names, col_kinds));
        }
        out.push(PhpValue::list(dict_rows));
    }
    Ok(PhpValue::list(out))
}

async fn join_all_pinned<F: Future + ?Sized>(
    mut futs: Vec<Pin<Box<F>>>,
) -> Vec<F::Output> {
    let mut results: Vec<Option<F::Output>> = (0..futs.len()).map(|_| None).collect();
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

/// Borrowed/unboxed database query parameter avoiding `PhpValue` allocation for typed scalars.
#[derive(Debug, Clone, Copy)]
pub enum DbParam<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(&'a str),
    Bytes(&'a [u8]),
    Dyn(&'a PhpValue),
}

impl<'a> DbParam<'a> {
    #[inline]
    pub fn to_php_value(self) -> PhpValue {
        match self {
            Self::Null => PhpValue::Null,
            Self::Bool(b) => PhpValue::Bool(b),
            Self::Int(n) => PhpValue::Int(n),
            Self::Float(f) => PhpValue::float(f),
            Self::Str(s) => PhpValue::string(s),
            Self::Bytes(b) => PhpValue::bytes(b),
            Self::Dyn(v) => v.clone(),
        }
    }
}

/// Execute `DB::select($sql, $params)` using typed/borrowed [`DbParam`] values.
pub fn try_select_typed(sql: &str, params: &[DbParam<'_>]) -> Option<Result<PhpValue, RuntimeErrorKind>> {
    let owned: Vec<PhpValue> = params.iter().copied().map(DbParam::to_php_value).collect();
    try_select(sql, &owned)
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

fn bind_frozen_pg_params(stmt: &Statement, params: Vec<crate::vm::FrozenValue>) -> Vec<PgParam> {
    let ptypes = stmt.params();
    params
        .into_iter()
        .enumerate()
        .map(|(idx, fv)| {
            let pv = fv.to_php_value();
            PgParam::from_php_value(&pv, ptypes.get(idx))
        })
        .collect()
}

fn stmt_col_metadata(stmt: &Statement) -> (Vec<String>, Vec<PgColKind>) {
    let cols = stmt.columns();
    let col_names = cols.iter().map(|c| c.name().to_string()).collect();
    let col_kinds = cols.iter().map(|c| PgColKind::from_type(c.type_())).collect();
    (col_names, col_kinds)
}

fn decode_pg_rows_to_list(
    rows: &[Row],
    col_names: &[String],
    col_kinds: &[PgColKind],
) -> PhpValue {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(pg_row_to_dict_cached(row, col_names, col_kinds));
    }
    PhpValue::list(out)
}

async fn get_or_connect_local_pg(dsn: &str) -> Result<std::rc::Rc<Client>, RuntimeErrorKind> {
    if let Some(client) = LOCAL_ASYNC_PG_CONN.with(|cell| {
        let borrow = cell.borrow();
        borrow
            .as_ref()
            .filter(|c| c.dsn == dsn && !c.client.is_closed())
            .map(|c| std::rc::Rc::clone(&c.client))
    }) {
        return Ok(client);
    }

    let (client, connection) = tokio_postgres::connect(dsn, NoTls)
        .await
        .map_err(|e| db_err(format!("PostgreSQL connection error: {}", e)))?;
    tokio::task::spawn_local(async move {
        let _ = connection.await;
    });

    let client = std::rc::Rc::new(client);
    LOCAL_ASYNC_PG_CONN.with(|cell| {
        *cell.borrow_mut() = Some(LocalAsyncPgConn {
            dsn: dsn.to_string(),
            client: std::rc::Rc::clone(&client),
            stmts: rustc_hash::FxHashMap::default(),
        });
    });

    Ok(client)
}

async fn get_or_prepare_local_pg(
    dsn: &str,
    client: &Client,
    sql: &str,
) -> Result<(Statement, Vec<String>, Vec<PgColKind>), RuntimeErrorKind> {
    if let Some(cached) = LOCAL_ASYNC_PG_CONN.with(|cell| {
        let borrow = cell.borrow();
        borrow
            .as_ref()
            .filter(|c| c.dsn == dsn)
            .and_then(|c| c.stmts.get(sql))
            .map(|s| (s.stmt.clone(), s.col_names.clone(), s.col_kinds.clone()))
    }) {
        return Ok(cached);
    }

    let pg_sql = translate_qmarks_to_pg(sql);
    let stmt = client
        .prepare(&pg_sql)
        .await
        .map_err(|e| db_err(format!("PostgreSQL prepare error: {}", e)))?;
    let (col_names, col_kinds) = stmt_col_metadata(&stmt);

    LOCAL_ASYNC_PG_CONN.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if let Some(conn) = borrow.as_mut().filter(|c| c.dsn == dsn) {
            conn.stmts.insert(
                sql.to_string(),
                CachedPgStmt {
                    stmt: stmt.clone(),
                    col_names: col_names.clone(),
                    col_kinds: col_kinds.clone(),
                },
            );
        }
    });

    Ok((stmt, col_names, col_kinds))
}

/// Worker-local non-blocking PostgreSQL select for `ADB::select` on a Tokio `LocalSet`.
/// Reuses the worker's persistent `tokio_postgres::Client` and prepared statement cache.
pub async fn local_async_pg_select(
    dsn: &str,
    sql: &str,
    params: Vec<crate::vm::FrozenValue>,
) -> Result<crate::vm::FrozenValue, RuntimeErrorKind> {
    let client = get_or_connect_local_pg(dsn).await?;
    let (stmt, col_names, col_kinds) = get_or_prepare_local_pg(dsn, &client, sql).await?;
    let bound = bind_frozen_pg_params(&stmt, params);
    let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|p| p.as_to_sql()).collect();
    let rows = client
        .query(&stmt, &refs)
        .await
        .map_err(|e| db_err(format!("PostgreSQL query error: {}", e)))?;
    let list = decode_pg_rows_to_list(&rows, &col_names, &col_kinds);
    Ok(crate::vm::FrozenValue::from_php_value(&list))
}

/// Non-blocking worker-local PostgreSQL select for `DB::select` inside a `corosensei` HTTP fiber.
/// Suspends only the calling fiber on Tokio `LocalSet` instead of blocking the worker thread on `WORKER_DB_THREAD`,
/// and decodes rows directly to `PhpValue` without `FrozenValue` conversion.
pub async fn local_async_pg_select_php(
    dsn: String,
    sql: String,
    args: smallvec::SmallVec<[PgArg; 4]>,
) -> Result<PhpValue, RuntimeErrorKind> {
    let client = get_or_connect_local_pg(&dsn).await?;
    let (stmt, col_names, col_kinds) = get_or_prepare_local_pg(&dsn, &client, &sql).await?;
    let rows = if args.is_empty() {
        client
            .query(&stmt, &[])
            .await
            .map_err(|e| db_err(format!("PostgreSQL query error: {}", e)))?
    } else {
        let param_types = stmt.params();
        let mut bound: smallvec::SmallVec<[PgParam; 4]> = smallvec::SmallVec::with_capacity(args.len());
        for (idx, arg) in args.into_iter().enumerate() {
            bound.push(arg.into_pg_param(param_types.get(idx)));
        }
        let refs: smallvec::SmallVec<[&(dyn ToSql + Sync); 4]> = bound.iter().map(|p| p.as_to_sql()).collect();
        client
            .query(&stmt, &refs)
            .await
            .map_err(|e| db_err(format!("PostgreSQL query error: {}", e)))?
    };
    Ok(decode_pg_rows_to_list(&rows, &col_names, &col_kinds))
}

/// Non-blocking worker-local PostgreSQL execute for `DB::insert`/`update`/`delete`/`statement`
/// inside a `corosensei` HTTP fiber, sharing `LOCAL_ASYNC_PG_CONN` with `local_async_pg_select_php`.
pub async fn local_async_pg_execute_php(
    dsn: String,
    sql: String,
    args: smallvec::SmallVec<[PgArg; 4]>,
) -> Result<PhpValue, RuntimeErrorKind> {
    let client = get_or_connect_local_pg(&dsn).await?;
    let (stmt, _, _) = get_or_prepare_local_pg(&dsn, &client, &sql).await?;
    let affected = if args.is_empty() {
        client
            .execute(&stmt, &[])
            .await
            .map_err(|e| db_err(format!("PostgreSQL execute error: {}", e)))?
    } else {
        let param_types = stmt.params();
        let mut bound: smallvec::SmallVec<[PgParam; 4]> = smallvec::SmallVec::with_capacity(args.len());
        for (idx, arg) in args.into_iter().enumerate() {
            bound.push(arg.into_pg_param(param_types.get(idx)));
        }
        let refs: smallvec::SmallVec<[&(dyn ToSql + Sync); 4]> = bound.iter().map(|p| p.as_to_sql()).collect();
        client
            .execute(&stmt, &refs)
            .await
            .map_err(|e| db_err(format!("PostgreSQL execute error: {}", e)))?
    };
    Ok(PhpValue::Int(affected as i64))
}

/// Worker-local non-blocking PostgreSQL execute for `ADB::insert`/`update`/`delete` on a Tokio `LocalSet`.
pub async fn local_async_pg_execute(
    dsn: &str,
    sql: &str,
    params: Vec<crate::vm::FrozenValue>,
) -> Result<crate::vm::FrozenValue, RuntimeErrorKind> {
    let client = get_or_connect_local_pg(dsn).await?;
    let (stmt, _, _) = get_or_prepare_local_pg(dsn, &client, sql).await?;
    let bound = bind_frozen_pg_params(&stmt, params);
    let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|p| p.as_to_sql()).collect();
    let affected = client
        .execute(&stmt, &refs)
        .await
        .map_err(|e| db_err(format!("PostgreSQL execute error: {}", e)))?;
    Ok(crate::vm::FrozenValue::Int(affected as i64))
}

/// Worker-local non-blocking pipelined PostgreSQL batch select for `ADB::selectBatch` on a Tokio `LocalSet`.
pub async fn local_async_pg_select_batch(
    dsn: &str,
    queries: Vec<(String, Vec<crate::vm::FrozenValue>)>,
) -> Result<crate::vm::FrozenValue, RuntimeErrorKind> {
    if queries.is_empty() {
        return Ok(crate::vm::FrozenValue::List(Vec::new()));
    }

    let client = get_or_connect_local_pg(dsn).await?;
    let mut prepared = Vec::with_capacity(queries.len());
    let mut bound_params = Vec::with_capacity(queries.len());

    for (sql, params) in queries {
        let (stmt, col_names, col_kinds) = get_or_prepare_local_pg(dsn, &client, &sql).await?;
        let bound = bind_frozen_pg_params(&stmt, params);
        prepared.push((stmt, col_names, col_kinds));
        bound_params.push(bound);
    }

    if prepared.len() == 1 {
        let (stmt, col_names, col_kinds) = prepared.into_iter().next().unwrap();
        let refs: Vec<&(dyn ToSql + Sync)> = bound_params[0].iter().map(|p| p.as_to_sql()).collect();
        let rows = client
            .query(&stmt, &refs)
            .await
            .map_err(|e| db_err(format!("PostgreSQL batch error: {}", e)))?;
        let list = decode_pg_rows_to_list(&rows, &col_names, &col_kinds);
        return Ok(crate::vm::FrozenValue::from_php_value(&PhpValue::list(vec![list])));
    }

    let client_ref = client.as_ref();
    let mut futs: Vec<Pin<Box<dyn Future<Output = Result<Vec<Row>, tokio_postgres::Error>> + '_>>> =
        Vec::with_capacity(prepared.len());
    for ((stmt, _, _), bparams) in prepared.iter().zip(bound_params.iter()) {
        let refs: Vec<&(dyn ToSql + Sync)> = bparams.iter().map(|p| p.as_to_sql()).collect();
        futs.push(Box::pin(async move { client_ref.query(stmt, &refs).await }));
    }

    let results = join_all_pinned(futs).await;
    let mut out = Vec::with_capacity(results.len());
    for (res, (_, col_names, col_kinds)) in results.into_iter().zip(prepared.into_iter()) {
        let rows = res.map_err(|e| db_err(format!("PostgreSQL batch error: {}", e)))?;
        out.push(decode_pg_rows_to_list(&rows, &col_names, &col_kinds));
    }
    Ok(crate::vm::FrozenValue::from_php_value(&PhpValue::list(out)))
}

/// Async PostgreSQL select for `ADB::select` (fallback when outside a `LocalSet`).
pub async fn async_pg_select(
    dsn: &str,
    sql: &str,
    params: Vec<crate::vm::FrozenValue>,
) -> Result<crate::vm::FrozenValue, RuntimeErrorKind> {
    let rt_handle = tokio::runtime::Handle::current();
    let client = connect_pg(dsn, &rt_handle).await?;
    let pg_sql = translate_qmarks_to_pg(sql);
    let stmt = client
        .prepare(&pg_sql)
        .await
        .map_err(|e| db_err(format!("PostgreSQL prepare error: {}", e)))?;
    let bound = bind_frozen_pg_params(&stmt, params);
    let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|p| p.as_to_sql()).collect();
    let rows = client
        .query(&stmt, &refs)
        .await
        .map_err(|e| db_err(format!("PostgreSQL query error: {}", e)))?;
    let (col_names, col_kinds) = stmt_col_metadata(&stmt);
    let list = decode_pg_rows_to_list(&rows, &col_names, &col_kinds);
    Ok(crate::vm::FrozenValue::from_php_value(&list))
}

/// Async PostgreSQL execute for `ADB::insert`/`update`/`delete` (fallback when outside a `LocalSet`).
pub async fn async_pg_execute(
    dsn: &str,
    sql: &str,
    params: Vec<crate::vm::FrozenValue>,
) -> Result<crate::vm::FrozenValue, RuntimeErrorKind> {
    let rt_handle = tokio::runtime::Handle::current();
    let client = connect_pg(dsn, &rt_handle).await?;
    let pg_sql = translate_qmarks_to_pg(sql);
    let stmt = client
        .prepare(&pg_sql)
        .await
        .map_err(|e| db_err(format!("PostgreSQL prepare error: {}", e)))?;
    let bound = bind_frozen_pg_params(&stmt, params);
    let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|p| p.as_to_sql()).collect();
    let affected = client
        .execute(&stmt, &refs)
        .await
        .map_err(|e| db_err(format!("PostgreSQL execute error: {}", e)))?;
    Ok(crate::vm::FrozenValue::Int(affected as i64))
}

/// Async pipelined PostgreSQL batch select for `ADB::selectBatch` (fallback when outside a `LocalSet`).
pub async fn async_pg_select_batch(
    dsn: &str,
    queries: Vec<(String, Vec<crate::vm::FrozenValue>)>,
) -> Result<crate::vm::FrozenValue, RuntimeErrorKind> {
    if queries.is_empty() {
        return Ok(crate::vm::FrozenValue::List(Vec::new()));
    }

    let rt_handle = tokio::runtime::Handle::current();
    let client = connect_pg(dsn, &rt_handle).await?;
    let mut stmt_cache: HashMap<String, (Statement, Vec<String>, Vec<PgColKind>)> = HashMap::new();
    let mut prepared = Vec::with_capacity(queries.len());
    let mut bound_params = Vec::with_capacity(queries.len());

    for (sql, params) in queries {
        let (stmt, col_names, col_kinds) = if let Some(cached) = stmt_cache.get(&sql) {
            cached.clone()
        } else {
            let pg_sql = translate_qmarks_to_pg(&sql);
            let stmt = client
                .prepare(&pg_sql)
                .await
                .map_err(|e| db_err(format!("PostgreSQL prepare error: {}", e)))?;
            let (col_names, col_kinds) = stmt_col_metadata(&stmt);
            let entry = (stmt, col_names, col_kinds);
            stmt_cache.insert(sql, entry.clone());
            entry
        };
        let bound = bind_frozen_pg_params(&stmt, params);
        prepared.push((stmt, col_names, col_kinds));
        bound_params.push(bound);
    }

    let client_ref = &client;
    let mut futs: Vec<Pin<Box<dyn Future<Output = Result<Vec<Row>, tokio_postgres::Error>> + Send + '_>>> =
        Vec::with_capacity(prepared.len());
    for ((stmt, _, _), bparams) in prepared.iter().zip(bound_params.iter()) {
        let refs: Vec<&(dyn ToSql + Sync)> = bparams.iter().map(|p| p.as_to_sql()).collect();
        futs.push(Box::pin(async move { client_ref.query(stmt, &refs).await }));
    }

    let results = join_all_pinned(futs).await;
    let mut out = Vec::with_capacity(results.len());
    for (res, (_, col_names, col_kinds)) in results.into_iter().zip(prepared.into_iter()) {
        let rows = res.map_err(|e| db_err(format!("PostgreSQL batch error: {}", e)))?;
        out.push(decode_pg_rows_to_list(&rows, &col_names, &col_kinds));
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
