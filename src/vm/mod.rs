//! # RHP Virtual Machine Execution Engine
//!
//! Implements Technical Point #5 of the RHP Architecture Specification:
//! - **Native Rust Register-Based Bytecode VM Loop:** Executes flat linear [`OpCode`](crate::ir::OpCode)
//!   streams inside a pre-allocated contiguous register file (`Vec<PhpValue>`) for fast cold start
//!   and cache-friendly instruction dispatching.
//! - **Dual-Engine Execution Modes (`RunMode`):** Supports both Development Mode (`RunMode::Dev`,
//!   direct recursive AST evaluation) and Production / Build Mode (`RunMode::Build`, linear bytecode
//!   register VM with optional JIT flag).
//! - **Unified Dynamic Value (`PhpValue`):** Supports primitives, native Rust numeric subtypes
//!   (`Int::i64()`, `Float::f64()`, etc.), copy-on-write strings, explicit collection subtypes
//!   (`Arr::list`, `Arr::dict`, `Arr::set`, `Arr::hashMap`), closures, objects, and futures.

pub mod arena;
pub mod time;
pub mod duration;
pub mod crypto;
pub mod csv;
pub mod decimal;
pub mod numeric;
pub mod encoding;
pub mod engine;
pub mod error;
pub mod exception;
pub mod facade;
pub mod fiber;
pub mod format;
pub mod html;
pub mod log;
pub mod memory;
pub mod mime;
pub mod parent_process;
pub mod rust_loader;
pub mod uniq;
pub mod semaphore;
pub mod url_helper;
pub mod value;
pub mod worker;

use std::collections::HashMap;

use crate::ast::{
    expr::{BinaryOp, Expr, ExprKind, Literal, StringPart, UnaryOp},
    types::CastType,
    ASTNode,
};
use crate::ir::{compile_to_bytecode, lower_typed_program, CompilationError, IrModule};
use crate::type_system::{parse_and_check, parse_and_check_with_file_id};

pub use arena::{
    get_global_arena_stats, reset_global_arena_stats, ArenaMarker, RequestArena, RequestArenaStats,
    RequestDropStats,
};
pub use engine::{CallFrame, DEFAULT_MAX_CALL_DEPTH, VM};
pub use error::{RuntimeError, RuntimeErrorKind, StackTraceEntry};
pub use exception::{
    chain, is_builtin_error, is_builtin_exception, is_builtin_throwable, is_throwable_subtype,
    root_cause, Frame, RawFrame, Throwable, BUILTIN_THROWABLE_PARENTS,
};
pub use facade::{
    append_log, clear_exit_hook, clear_log_history, clear_request_context, clear_response_context, create_response_object, get_active_response, clear_runtime_closure_macros, clear_tier2_plugins,
    dispatch_facade_call, extract_array_elements, extract_dict_elements, extract_dict_map,
    extract_map_elements, flatten_elements, get_recorded_logs, get_runtime_closure_macro,
    has_runtime_closure_macro, has_tier2_plugin, init_cookie_data, init_request_params, init_session_data,
    parse_json_value, php_value_is_empty, register_runtime_closure_macro, register_tier2_plugin, register_tier2_plugin_handler,
    set_exit_hook, clear_stat_cache, stat_cache_cleared_count, get_disk_space, DiskSpaceMetric, FacadeResult, LogRecord, PluginFacade, Tier2PluginHandler,
    get_active_request_id, set_active_request_id,
};
pub use log::{LogHandler, LogLevel, LogRegistry, StdoutLogHandler, TestLogHandler};
pub use uniq::dispatch_uniq;
pub use fiber::{
    current_fiber_id, current_fiber_name, current_fiber_state, current_fiber_stats, dispatch_blocking_native, enter_fiber,
    get_fiber_local, is_current_fiber, record_fiber_io_finish, record_fiber_io_start,
    record_fiber_yield, set_fiber_local, suspend_for_io, with_current_fiber, Fiber, FiberContext, FiberId,
    FiberScheduler, FiberScopeGuard, FiberState, FiberStats, FiberStepResult, IoKind, IoWaitInfo,
    SchedulerStats,
};
pub use format::{format_rust_template, format_sys_args};
pub use indexmap::IndexMap;
pub use memory::{
    cow_detachments, current_usage, estimate_value_size, gc_pause_ms, gc_runs, get_memory_stats,
    is_gc_free, live_objects, peak_usage, record_alloc, record_cow_detachment, record_dealloc,
    record_live_object, release_live_object, reset_memory_tracker, reset_peak, MemoryScope,
    MemoryStats, OwnershipEnforcer,
};
pub use mime::{
    detect_mime_type_for_path, detect_mime_type_from_bytes, extension_to_mime, guess_extension,
    mime_to_extension,
};
pub use parent_process::{EngineState, FrozenValue, ParentProcess};
pub use rust_loader::{
    clear_blocking_native_functions, clear_rust_modules, extract_blocking_functions,
    extract_pub_functions, extract_rust_functions, get_in_process_native_function, infer_facade_name,
    is_native_function_blocking, load_and_register_package_plugin, load_and_register_rust_file, register_blocking_native_function,
    register_in_process_native_function, resolve_rust_file_path, sanitize_rust_source_for_rustc,
    to_pascal_case, LoadedRustModule, RustCacheStore, RustLogEntry, RustLogStore,
};
pub use value::{FutureState, PhpValue, SharedValue, StrictEq, VmClosure, VmFuture, VmObject, VmSharedObject};
pub use worker::{
    deserialize_response, execute_isolated_request, serialize_response, WorkerError, WorkerHandle,
    WorkerModel, WorkerPayload, WorkerPool, WorkerPoolBuilder, WorkerPoolConfig, WorkerPoolStats,
    WorkerRequest, WorkerResponse, WorkerResponseStatus,
};

/// Type alias matching the architecture specification sketch (`Result<Value, RuntimeError>`).
pub type Value = PhpValue;

/// Dual-engine execution mode selector (`rhp run dev` vs `rhp run build`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// Development Mode: Direct recursive AST evaluation with instant cold start.
    Dev {
        hot_reload: bool,
        dap_port: Option<u16>,
    },
    /// Production / Build Mode: Register-based Bytecode VM with optional JIT compilation.
    Build { jit_enabled: bool, opt_level: u8 },
}

impl Default for RunMode {
    fn default() -> Self {
        Self::Build {
            jit_enabled: false,
            opt_level: 2,
        }
    }
}

/// Local variable scope environment used by the Development Mode direct AST evaluator (`eval_expr`).
#[derive(Debug, Clone, Default)]
pub struct Environment {
    vars: HashMap<String, PhpValue>,
}

impl Environment {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, name: impl Into<String>, value: PhpValue) {
        let raw = name.into();
        let norm = if raw.starts_with('$') {
            raw
        } else {
            format!("${}", raw)
        };
        self.vars.insert(norm, value);
    }

    pub fn get(&self, name: &str) -> Option<&PhpValue> {
        if name.starts_with('$') {
            self.vars.get(name)
        } else {
            let norm = format!("${}", name);
            self.vars.get(&norm)
        }
    }

    pub fn remove(&mut self, name: &str) -> Option<PhpValue> {
        if name.starts_with('$') {
            self.vars.remove(name)
        } else {
            let norm = format!("${}", name);
            self.vars.remove(&norm)
        }
    }
}

/// Execute an [`ASTNode`] (`Expr`) under the specified [`RunMode`], matching the architecture
/// specification sketch:
///
/// ```ignore
/// pub fn execute(mode: RunMode, ast: &ASTNode, env: &mut Environment) -> Result<Value, RuntimeError> {
///     match mode {
///         RunMode::Dev { .. } => eval_expr(ast, env),
///         RunMode::Build { jit_enabled, .. } => {
///             let bytecode = compile_to_bytecode(ast)?;
///             VM::new(bytecode, jit_enabled).run()
///         }
///     }
/// }
/// ```
pub fn execute(
    mode: RunMode,
    ast: &ASTNode<'_>,
    env: &mut Environment,
) -> Result<Value, RuntimeError> {
    match mode {
        RunMode::Dev { .. } => eval_expr(ast, env),
        RunMode::Build {
            jit_enabled,
            opt_level,
        } => {
            let bytecode = compile_to_bytecode(ast).map_err(|ir_err| {
                RuntimeError::new(
                    RuntimeErrorKind::Custom {
                        message: ir_err.to_string(),
                    },
                    ir_err.span,
                )
            })?;
            let mut vm = VM::new(bytecode, jit_enabled);
            if jit_enabled {
                vm = vm.with_jit_config(crate::jit::JitConfig::new().with_opt_level(opt_level));
            }
            vm.run()
        }
    }
}

/// Direct recursive AST expression evaluator for Development Mode (`rhp run dev`).
pub fn eval_expr(node: &ASTNode<'_>, env: &mut Environment) -> Result<Value, RuntimeError> {
    match &node.kind {
        ExprKind::Grouping(inner) => eval_expr(inner, env),
        ExprKind::Literal(lit) => match lit {
            Literal::Null => Ok(PhpValue::Null),
            Literal::Bool(b) => Ok(PhpValue::Bool(*b)),
            Literal::Int { value, .. } => Ok(PhpValue::Int(*value)),
            Literal::Float { value, .. } => {
                Ok(PhpValue::float(*value))
            }
            Literal::String { value, .. } => Ok(PhpValue::string(value.clone())),
            Literal::InterpolatedString { parts, .. } => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        StringPart::Literal(s) => out.push_str(s),
                        StringPart::Expr(sub) => {
                            let val = eval_expr(sub, env)?;
                            out.push_str(&val.to_php_string());
                        }
                    }
                }
                Ok(PhpValue::string(out))
            }
            Literal::Bytes { value, .. } => Ok(PhpValue::bytes(value.clone())),
        },
        ExprKind::Variable(var) => Ok(env.get(var.name).cloned().unwrap_or(PhpValue::Null)),
        ExprKind::Unary { op, expr: inner, .. } => {
            let v = eval_expr(inner, env)?;
            match op {
                UnaryOp::Plus => Ok(PhpValue::Int(v.to_i64().unwrap_or(0))),
                UnaryOp::Neg => Ok(PhpValue::Int(-v.to_i64().unwrap_or(0))),
                UnaryOp::Not => Ok(PhpValue::Bool(!v.is_truthy())),
                UnaryOp::BitNot => Ok(PhpValue::Int(!v.to_i64().unwrap_or(0))),
                _ => Ok(v),
            }
        }
        ExprKind::Binary { op, left, right } => {
            let lhs = eval_expr(left, env)?;
            let rhs = eval_expr(right, env)?;
            match op {
                BinaryOp::Add => {
                    if lhs.is_bytes() && rhs.is_bytes() {
                        return Err(RuntimeError::new(
                            RuntimeErrorKind::Custom {
                                message: "Cannot concatenate bytes using the '+' operator. Use BytesBuffer or decode to string first.".to_string(),
                            },
                            node.span,
                        ));
                    }
                    if lhs.is_bytes() || rhs.is_bytes() {
                        return Err(RuntimeError::new(
                            RuntimeErrorKind::Custom {
                                message: "Cannot concatenate string and bytes. Decode the bytes or convert the string explicitly.".to_string(),
                            },
                            node.span,
                        ));
                    }
                    if lhs.is_string() && rhs.is_string() {
                        let mut s = lhs.to_php_string();
                        s.push_str(&rhs.to_php_string());
                        return Ok(PhpValue::string(s));
                    }
                    if lhs.is_string() || rhs.is_string() {
                        return Err(RuntimeError::new(
                            RuntimeErrorKind::InvalidBinaryOperands {
                                op: "+".to_string(),
                                lhs_type: lhs.type_name().to_string(),
                                rhs_type: rhs.type_name().to_string(),
                            },
                            node.span,
                        ));
                    }
                    Ok(PhpValue::Int(
                        (lhs.to_i32().unwrap_or(0).wrapping_add(rhs.to_i32().unwrap_or(0))) as i64,
                    ))
                }
                BinaryOp::Sub => Ok(PhpValue::Int(
                    (lhs.to_i32().unwrap_or(0).wrapping_sub(rhs.to_i32().unwrap_or(0))) as i64,
                )),
                BinaryOp::Mul => Ok(PhpValue::Int(
                    (lhs.to_i32().unwrap_or(0).wrapping_mul(rhs.to_i32().unwrap_or(0))) as i64,
                )),
                BinaryOp::Div => {
                    let b = rhs.to_i32().unwrap_or(0);
                    if b == 0 {
                        return Err(RuntimeError::new(RuntimeErrorKind::DivisionByZero, node.span));
                    }
                    if lhs.to_i64().unwrap_or(0) % (b as i64) == 0 {
                        Ok(PhpValue::Int(lhs.to_i64().unwrap_or(0) / (b as i64)))
                    } else {
                        Ok(PhpValue::float((lhs.to_i64().unwrap_or(0) as f64) / (b as f64)))
                    }
                }
                BinaryOp::Concat => {
                    if lhs.is_bytes() && rhs.is_bytes() {
                        return Err(RuntimeError::new(
                            RuntimeErrorKind::Custom {
                                message: "Cannot concatenate bytes using the '+' operator. Use BytesBuffer or decode to string first.".to_string(),
                            },
                            node.span,
                        ));
                    }
                    if lhs.is_bytes() || rhs.is_bytes() {
                        return Err(RuntimeError::new(
                            RuntimeErrorKind::Custom {
                                message: "Cannot concatenate string and bytes. Decode the bytes or convert the string explicitly.".to_string(),
                            },
                            node.span,
                        ));
                    }
                    Ok(PhpValue::string(format!(
                        "{}{}",
                        lhs.to_php_string(),
                        rhs.to_php_string()
                    )))
                }
                BinaryOp::Eq => Ok(PhpValue::Bool(lhs.strict_eq(&rhs))),
                BinaryOp::NotEq => Ok(PhpValue::Bool(!lhs.strict_eq(&rhs))),
                BinaryOp::Identical => Ok(PhpValue::Bool(lhs.strict_eq(&rhs))),
                BinaryOp::NotIdentical => Ok(PhpValue::Bool(!lhs.strict_eq(&rhs))),
                BinaryOp::Lt => Ok(PhpValue::Bool(lhs < rhs)),
                BinaryOp::LtEq => Ok(PhpValue::Bool(lhs <= rhs)),
                BinaryOp::Gt => Ok(PhpValue::Bool(lhs > rhs)),
                BinaryOp::GtEq => Ok(PhpValue::Bool(lhs >= rhs)),
                _ => {
                    let chunk = compile_to_bytecode(node).map_err(|e| {
                        RuntimeError::new(
                            RuntimeErrorKind::Custom {
                                message: e.to_string(),
                            },
                            node.span,
                        )
                    })?;
                    VM::new(chunk, false).run()
                }
            }
        }
        ExprKind::Cast { kind, expr: inner } => {
            let v = eval_expr(inner, env)?;
            match kind {
                CastType::Int => Ok(PhpValue::Int(v.to_i64().unwrap_or(0))),
                CastType::Float => Ok(PhpValue::float(v.to_f64().unwrap_or(0.0))),
                CastType::String => Ok(PhpValue::string(v.to_php_string())),
                CastType::Bytes => match v {
                    PhpValue::Bytes(b) => Ok(PhpValue::Bytes(b)),
                    PhpValue::String(s) => Ok(PhpValue::bytes(s.as_bytes())),
                    other => Ok(PhpValue::bytes(other.to_php_string().into_bytes())),
                },
                CastType::Rune => match v {
                    PhpValue::Rune(c) => Ok(PhpValue::Rune(c)),
                    PhpValue::Int(n) => {
                        let ch = u32::try_from(n).ok().and_then(char::from_u32).unwrap_or('\0');
                        Ok(PhpValue::Rune(ch))
                    }
                    PhpValue::String(s) => {
                        let ch = s.chars().next().unwrap_or('\0');
                        Ok(PhpValue::Rune(ch))
                    }
                    other => {
                        let s = other.to_php_string();
                        let ch = s.chars().next().unwrap_or('\0');
                        Ok(PhpValue::Rune(ch))
                    }
                },
                CastType::Bool => Ok(PhpValue::Bool(v.is_truthy())),
                _ => Ok(v),
            }
        }
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(ident) = &callee.kind {
                match ident.name {
                    "int" | "Int" => {
                        if let Some(first) = args.first() {
                            let v = eval_expr(&first.value, env)?;
                            return Ok(PhpValue::Int(v.to_i64().unwrap_or(0)));
                        }
                        return Ok(PhpValue::Int(0));
                    }
                    "float" | "Float" => {
                        if let Some(first) = args.first() {
                            let v = eval_expr(&first.value, env)?;
                            return Ok(PhpValue::float(v.to_f64().unwrap_or(0.0)));
                        }
                        return Ok(PhpValue::float(0.0));
                    }
                    "bool" | "Bool" => {
                        if let Some(first) = args.first() {
                            let v = eval_expr(&first.value, env)?;
                            return Ok(PhpValue::Bool(v.is_truthy()));
                        }
                        return Ok(PhpValue::Bool(false));
                    }
                    "string" | "String" => {
                        if let Some(first) = args.first() {
                            let v = eval_expr(&first.value, env)?;
                            return Ok(PhpValue::string(v.to_php_string()));
                        }
                        return Ok(PhpValue::string(""));
                    }
                    "byte" | "Byte" | "bytes" | "Bytes" => {
                        if let Some(first) = args.first() {
                            let v = eval_expr(&first.value, env)?;
                            return match v {
                                PhpValue::Bytes(b) => Ok(PhpValue::Bytes(b)),
                                PhpValue::String(s) => Ok(PhpValue::bytes(s.as_bytes())),
                                other => Ok(PhpValue::bytes(other.to_php_string().into_bytes())),
                            };
                        }
                        return Ok(PhpValue::bytes(Vec::new()));
                    }
                    "rune" | "Rune" => {
                        if let Some(first) = args.first() {
                            let v = eval_expr(&first.value, env)?;
                            return match v {
                                PhpValue::Rune(c) => Ok(PhpValue::Rune(c)),
                                PhpValue::Int(n) => {
                                    let ch = u32::try_from(n).ok().and_then(char::from_u32).unwrap_or('\0');
                                    Ok(PhpValue::Rune(ch))
                                }
                                PhpValue::String(s) => {
                                    let ch = s.chars().next().unwrap_or('\0');
                                    Ok(PhpValue::Rune(ch))
                                }
                                other => {
                                    let s = other.to_php_string();
                                    let ch = s.chars().next().unwrap_or('\0');
                                    Ok(PhpValue::Rune(ch))
                                }
                            };
                        }
                        return Ok(PhpValue::Rune('\0'));
                    }
                    _ => {}
                }
            }
            let chunk = compile_to_bytecode(node).map_err(|e| {
                RuntimeError::new(
                    RuntimeErrorKind::Custom {
                        message: e.to_string(),
                    },
                    node.span,
                )
            })?;
            VM::new(chunk, false).run()
        }
        ExprKind::Isset { lowered, .. } => eval_expr(lowered, env),
        _ => {
            let chunk = compile_to_bytecode(node).map_err(|e| {
                RuntimeError::new(
                    RuntimeErrorKind::Custom {
                        message: e.to_string(),
                    },
                    node.span,
                )
            })?;
            VM::new(chunk, false).run()
        }
    }
}

/// Error returned by the end-to-end compile-and-run pipeline (`run_source`).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ExecutionError {
    #[error(transparent)]
    Compilation(#[from] CompilationError),
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
}

/// Compile and execute an RHP source program inside the Register Bytecode VM, returning the
/// final return value of `<main>`.
pub fn run_source(source: &str) -> Result<PhpValue, ExecutionError> {
    let (_, val) = run_source_with_vm(source)?;
    Ok(val)
}

/// Compile and execute an RHP source program inside the Register Bytecode VM, returning both
/// the [`VM`] instance (to inspect variables, globals, or output) and the `<main>` return value.
pub fn run_source_with_vm(source: &str) -> Result<(VM, PhpValue), ExecutionError> {
    run_source_with_vm_and_jit(source, false)
}

/// Compile and execute an RHP source program inside the Register Bytecode VM with optional JIT,
/// returning both the [`VM`] instance and the `<main>` return value.
pub fn run_source_with_vm_and_jit(
    source: &str,
    jit_enabled: bool,
) -> Result<(VM, PhpValue), ExecutionError> {
    let typed = parse_and_check(source).map_err(CompilationError::from)?;
    let hierarchy = typed.type_info.hierarchy.clone();
    let module = lower_typed_program(&typed).map_err(CompilationError::from)?;
    let mut vm = VM::new(module, jit_enabled).with_type_hierarchy(hierarchy);
    let result = vm.run()?;
    Ok((vm, result))
}

/// Compile and execute an RHP source program with an explicit `file_id` for [`SourceMap`](crate::lexer::span::SourceMap) diagnostics.
pub fn run_source_with_file_id(
    source: &str,
    file_id: usize,
) -> Result<(VM, PhpValue), ExecutionError> {
    let typed = parse_and_check_with_file_id(source, file_id).map_err(CompilationError::from)?;
    let hierarchy = typed.type_info.hierarchy.clone();
    let module = lower_typed_program(&typed).map_err(CompilationError::from)?;
    let mut vm = VM::new(module, false).with_type_hierarchy(hierarchy);
    let result = vm.run()?;
    Ok((vm, result))
}

/// Compile and execute an RHP source program with an explicit file path for `__FILE__` and `__DIR__` resolution.
pub fn run_source_with_path(source: &str, path: impl Into<String>) -> Result<PhpValue, ExecutionError> {
    let (_, val) = run_source_with_path_and_vm(source, path)?;
    Ok(val)
}

/// Compile and execute an RHP source program with an explicit file path, returning both VM and return value.
pub fn run_source_with_path_and_vm(
    source: &str,
    path: impl Into<String>,
) -> Result<(VM, PhpValue), ExecutionError> {
    run_source_with_path_vm_and_jit(source, path, false)
}

/// Compile and execute an RHP source program with an explicit file path and JIT option.
pub fn run_source_with_path_vm_and_jit(
    source: &str,
    path: impl Into<String>,
    jit_enabled: bool,
) -> Result<(VM, PhpValue), ExecutionError> {
    run_source_with_path_vm_jit_and_dev_mode(source, path, jit_enabled, false)
}

/// Compile and execute an RHP source program with explicit file path, JIT option, and Dev Mode flag.
pub fn run_source_with_path_vm_jit_and_dev_mode(
    source: &str,
    path: impl Into<String>,
    jit_enabled: bool,
    dev_mode: bool,
) -> Result<(VM, PhpValue), ExecutionError> {
    let typed = crate::type_system::parse_and_check_with_path(source, path).map_err(CompilationError::from)?;
    let hierarchy = typed.type_info.hierarchy.clone();
    let module = lower_typed_program(&typed).map_err(CompilationError::from)?;
    let mut vm = VM::new(module, jit_enabled)
        .with_type_hierarchy(hierarchy)
        .with_dev_mode(dev_mode);
    let result = vm.run()?;
    Ok((vm, result))
}

/// Compile and execute an RHP source program in Dev Mode (enabling loop warnings and hard limits).
pub fn run_source_with_dev_mode(
    source: &str,
    dev_mode: bool,
) -> Result<(VM, PhpValue), ExecutionError> {
    let typed = parse_and_check(source).map_err(CompilationError::from)?;
    let hierarchy = typed.type_info.hierarchy.clone();
    let module = lower_typed_program(&typed).map_err(CompilationError::from)?;
    let mut vm = VM::new(module, false)
        .with_type_hierarchy(hierarchy)
        .with_dev_mode(dev_mode);
    let result = vm.run()?;
    Ok((vm, result))
}

/// Execute an already-compiled [`IrModule`] in a fresh [`VM`] instance.
pub fn run_module(module: IrModule, jit_enabled: bool) -> Result<PhpValue, RuntimeError> {
    let mut vm = VM::new(module, jit_enabled);
    vm.run()
}

/// Compile and execute a standalone [`Expr`] inside the Register Bytecode VM.
pub fn run_expr(expr: &Expr<'_>) -> Result<PhpValue, ExecutionError> {
    let chunk = compile_to_bytecode(expr).map_err(CompilationError::from)?;
    let val = VM::new(chunk, false).run()?;
    Ok(val)
}

/// Compile and execute an RHP source program inside a local execution fiber, returning
/// both the final return value and the collected fiber execution telemetry and statistics.
pub fn run_source_in_fiber(
    source: &str,
    fiber_name: &str,
) -> Result<(PhpValue, FiberStats), ExecutionError> {
    let typed = parse_and_check(source).map_err(CompilationError::from)?;
    let hierarchy = typed.type_info.hierarchy.clone();
    let module = lower_typed_program(&typed).map_err(CompilationError::from)?;
    let mut vm = VM::new(module, false).with_type_hierarchy(hierarchy);
    let (result, stats) = vm.run_in_fiber(fiber_name)?;
    Ok((result, stats))
}

/// Compile and execute an RHP source program inside a local execution fiber with pre-populated
/// fiber-local context storage.
pub fn run_source_in_fiber_with_context(
    source: &str,
    fiber_name: &str,
    context: IndexMap<String, PhpValue>,
) -> Result<(PhpValue, FiberStats), ExecutionError> {
    let typed = parse_and_check(source).map_err(CompilationError::from)?;
    let hierarchy = typed.type_info.hierarchy.clone();
    let module = lower_typed_program(&typed).map_err(CompilationError::from)?;
    let mut vm = VM::new(module, false).with_type_hierarchy(hierarchy);
    let (result, stats) = vm.run_in_fiber_with_context(fiber_name, context)?;
    Ok((result, stats))
}

#[cfg(test)]
mod struct_vm_tests {
    use super::*;

    #[test]
    fn struct_literal_cow_equality_and_typed_array() {
        let src = r#"
        struct Point { x: int, y: int, label: ?string }
        $p1 = Point { x: 10, y: 20 };
        $p2: Point = ['x' => 10, 'y' => 20, 'label' => null];
        $p3 = $p1->with('x' => 99);
        return [
            'eq12' => ($p1 == $p2),
            'eq13' => ($p1 == $p3),
            'p1x' => $p1->x,
            'p3x' => $p3->x,
            'p3y' => $p3->y,
            'p1label' => $p1->label,
        ];
        "#;
        let (_, res) = run_source_with_vm(src).expect("should execute");
        let PhpValue::Dict(d) = res else {
            panic!("expected Dict, got {:?}", res);
        };
        let b = d.borrow();
        assert_eq!(b.get("eq12"), Some(&PhpValue::Bool(true)));
        assert_eq!(b.get("eq13"), Some(&PhpValue::Bool(false)));
        assert_eq!(b.get("p1x"), Some(&PhpValue::Int(10)));
        assert_eq!(b.get("p3x"), Some(&PhpValue::Int(99)));
        assert_eq!(b.get("p3y"), Some(&PhpValue::Int(20)));
        assert_eq!(b.get("p1label"), Some(&PhpValue::Null));
    }

    #[test]
    fn struct_nested_json_and_dict_roundtrip() {
        let src = r#"
        struct Address { city: string, zip: string }
        struct User { id: int, name: string, addr: Address }
        $u = User {
            id: 1,
            name: "Alice",
            addr: Address { city: "Tokyo", zip: "100-0001" },
        };
        $json = $u->toJson();
        $u2 = User::fromJson($json);
        $d = $u2->toDict();
        $u3 = User::fromDict($d);
        return [
            'same_json' => ($u == $u2),
            'same_dict' => ($u == $u3),
            'city' => $u3->addr->city,
        ];
        "#;
        let (_, res) = run_source_with_vm(src).expect("should execute");
        let PhpValue::Dict(d) = res else {
            panic!("expected Dict, got {:?}", res);
        };
        let b = d.borrow();
        assert_eq!(b.get("same_json"), Some(&PhpValue::Bool(true)));
        assert_eq!(b.get("same_dict"), Some(&PhpValue::Bool(true)));
        assert_eq!(b.get("city"), Some(&PhpValue::string("Tokyo")));
    }

    #[test]
    fn struct_from_json_error_paths_and_strict_mode() {
        let src = r#"
        #prop tags: list<string>
        struct Row { id: int, tags: list, opt: ?string }
        $path1 = "";
        try {
            $r = Row::fromJson('{"id": 1, "tags": ["a", "b", 123]}');
        } catch (StructError $e) {
            $path1 = $e->path;
        }
        $strict_err = "";
        try {
            $r2 = Row::fromDict(['id' => 1, 'tags' => ['a'], 'extra' => true], true);
        } catch (StructError $e) {
            $strict_err = $e->path;
        }
        $null_err = "";
        try {
            $r3 = Row::fromDict(['id' => null, 'tags' => []]);
        } catch (StructError $e) {
            $null_err = $e->path;
        }
        return [
            'path1' => $path1,
            'strict_err' => $strict_err,
            'null_err' => $null_err,
        ];
        "#;
        let (_, res) = run_source_with_vm(src).expect("should execute");
        let PhpValue::Dict(d) = res else {
            panic!("expected Dict, got {:?}", res);
        };
        let b = d.borrow();
        assert_eq!(b.get("path1"), Some(&PhpValue::string("tags[2]")));
        assert_eq!(b.get("strict_err"), Some(&PhpValue::string("extra")));
        assert_eq!(b.get("null_err"), Some(&PhpValue::string("id")));
    }

    #[test]
    fn struct_boundary_contract_enforcement() {
        let src = r#"
        struct Item { id: int }
        #param $items: list<Item>
        #returns int
        function sumIds($items: list): int {
            $total = 0;
            foreach ($items as $it) {
                $total += $it->id;
            }
            return $total;
        }
        return sumIds([Item { id: 3 }, Item { id: 4 }]);
        "#;
        let (_, res) = run_source_with_vm(src).expect("should execute");
        assert_eq!(res, PhpValue::Int(7));
    }
}

