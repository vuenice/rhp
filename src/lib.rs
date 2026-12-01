//! # RHP: High-Performance PHP-Family Programming Language Engine
//!
//! RHP implements a high-throughput runtime engine with dual execution modes:
//! - **Development Mode**: Direct AST tree-walking interpreter with sub-millisecond hot-reloading and exact source mapping.
//! - **Production Mode**: Linear IR opcode register VM with Cranelift JIT compilation.

pub mod ast;
pub mod diagnostic;
pub mod expand;
pub mod ir;
pub mod jit;
pub mod lexer;
pub mod lint;
pub mod parser;
pub mod metadata;
pub mod pkg;
pub use pkg as rpm;
pub mod telemetry;
pub mod type_system;
pub mod vm;
pub mod runtime;
pub mod rade;
pub use lint::migrate;
pub use lint::migrate as upgrade_php;

pub use expand::{
    compile_template, discover_expanders, expand_program, expand_template, parse_and_expand,
    parse_and_expand_with_file_id, AstBuilder, DatetimeExpander, ExpandCtx, Expander,
    ExpanderRegistry, Expansion, ExpansionEngine, ExpansionSite, FillableExpander, ForExpander,
    ForeachExpander, GuardedExpander, IfExpander, SpanChain, TableExpander, TemplateDirective,
    TemplateElseBranch, TemplateLexer, TemplateNode, TemplateParser, TemplateToken,
};

pub use metadata::{
    build_request_object, compile_metadata, detect_circular_dependencies, extract_metadata,
    extract_url_param_names, generate_factories, AttributeArg, AttributeArgValue, AttributeRegistry,
    ClassMetadata, CompiledAttribute, Container, DependencySpec, DiError, DiscoveredCommand,
    DiscoveredListener, DiscoveredPolicy, DiscoveredRoute, DispatchError, FunctionMetadata,
    GeneratedClassFactory, HandlerShim, MetadataExtractor, MethodMetadata, ParamMetadata,
    ParamSource, ProgramMetadata, PropertyMetadata, ServiceBinding,
};

pub use diagnostic::{
    all_diagnostic_codes, check_file, check_path, check_source, format_code_explanation,
    get_code_info, render_human, Applicability, Diagnostic, DiagnosticBuilder, DiagnosticCodeInfo,
    DiagnosticEdit, DiagnosticEmitter, DiagnosticFormat, DiagnosticLabel, DiagnosticLevel,
    DiagnosticSpan, DiagnosticSuggestion, DiagnosticSummary, EditPosition, LabelSpan, Position,
    SnippetLine, SnippetMarker, DEFAULT_MAX_ERRORS_PER_FILE,
};

pub use ast::{
    walk_expr, walk_program, walk_stmt, Argument, ArrayElement, AssignOp, AstVisitor, BinaryOp,
    ClassDecl, ClassMember, ClassMemberKind, ClassModifiers, ClosureUse, ConstDecl, ElseIfBranch, EnumDecl,
    Expr, ExprKind, FunctionDecl, Ident, InterfaceDecl, Literal, MatchArm, MethodDecl, Param,
    Program, PropertyDecl, Stmt, StmtKind, StringPart, SwitchCase, TraitDecl, TypeHint,
    TypeHintKind, UnaryOp, Variable, Visibility, ASTKind, ASTNode,
};
pub use ir::{
    compile_source, compile_source_with_file_id, compile_to_bytecode, lower_program,
    lower_typed_program, lower_typed_program_with_base, BytecodeChunk, CatchTarget, ClassId,
    ClosureCategory, CompilationError, CompiledClass, CompiledClassConst, CompiledEnum,
    CompiledEnumCase, CompiledFunction, CompiledInterface, CompiledParam, CompiledProperty,
    Constant, ConstantId, ExceptionHandler, FunctionId, IrCollectionKind, IrError, IrErrorKind,
    IrLowerer, IrModule, IrUnaryOp, OpCode, Reg, RegisterInfo,
};
pub use lexer::{
    error::{LexError, SpannedLexError},
    facade::{
        get_custom_helper, get_facades_by_tier, get_legacy_php_function, get_macro,
        get_static_facade, has_custom_helper, has_macro, is_legacy_php_function,
        is_native_or_plugin_facade, is_reserved_intrinsic, is_static_facade, is_static_only,
        php_function_signature_map, register_custom_helper, register_macro, register_tier2_facade,
        register_tier3_facade, validate_inheritance, validate_instantiation, FacadeInfo,
        FacadeRegistry, FacadeTier, LegacyPhpFunctionMapping, MacroEntry, MacroRegistry,
        LEGACY_PHP_FUNCTIONS, NATIVE_FACADES, RESERVED_INTRINSICS,
    },
    span::{SourceFile, SourceMap, Span},
    token::Token,
    Lexer, SpannedToken,
};
pub use parser::{
    error::{ParseError, ParseErrorKind},
    parse, parse_expr, parse_stmt, parse_with_file_id, parse_with_path, CombinatorStream, Parser,
};
pub use type_system::{
    check_program, check_program_with_hierarchy, parse_and_check, parse_and_check_with_file_id,
    parse_and_check_with_hierarchy, parse_and_check_with_path, ClassTypeInfo, CollectionSubtype, EnumTypeInfo, FrontendError,
    FunctionSignature, InterfaceTypeInfo, ParamSignature, PropertyTypeInfo, RhpType,
    TypeCheckResult, TypeChecker, TypeEnvironment, TypeError, TypeErrorKind,
    TypeHierarchy, TypedProgram, TypeWarning, VariableBinding,
};
pub use jit::{
    CompiledFunctionFn, CompiledLoopFn, JitCompiler, JitConfig, JitEngine, JitError, NativeFrame,
    NativeSlot, TAG_BOOL, TAG_FLOAT, TAG_INT, TAG_NULL, TAG_OTHER,
};
pub use vm::{
    append_log, clear_exit_hook, clear_log_history, clear_request_context, clear_response_context, create_response_object, get_active_response, clear_rust_modules, clear_runtime_closure_macros, clear_tier2_plugins,
    get_active_request_id, set_active_request_id,
    set_exit_hook,
    current_fiber_id, current_fiber_name, current_fiber_state, current_fiber_stats,
    deserialize_response, dispatch_blocking_native, dispatch_facade_call, enter_fiber, eval_expr, execute,
    execute_isolated_request, extract_array_elements, extract_blocking_functions, extract_dict_elements, extract_dict_map,
    extract_map_elements, extract_pub_functions, extract_rust_functions, flatten_elements, get_fiber_local, get_recorded_logs,
    get_runtime_closure_macro, has_runtime_closure_macro, has_tier2_plugin, infer_facade_name, init_cookie_data,
    init_request_params, init_session_data, is_current_fiber, is_native_function_blocking,
    load_and_register_package_plugin, load_and_register_rust_file, LoadedRustModule, RustCacheStore, RustLogEntry, RustLogStore, resolve_rust_file_path,
    record_fiber_io_finish, record_fiber_io_start, record_fiber_yield, register_blocking_native_function, clear_blocking_native_functions, register_in_process_native_function, register_runtime_closure_macro,
    register_tier2_plugin, register_tier2_plugin_handler, run_expr, run_module, run_source,
    run_source_in_fiber, run_source_in_fiber_with_context, run_source_with_file_id,
    run_source_with_path, run_source_with_path_and_vm, run_source_with_path_vm_and_jit,
    run_source_with_vm, run_source_with_vm_and_jit, serialize_response, set_fiber_local, suspend_for_io, with_current_fiber, CallFrame,
    EngineState, Environment, ExecutionError, FacadeResult, Fiber, FiberContext, FiberId,
    FiberScheduler, FiberScopeGuard, FiberState, FiberStats, FiberStepResult, FrozenValue, IndexMap,
    IoKind, IoWaitInfo, LogRecord, LogHandler, LogLevel, LogRegistry, StdoutLogHandler, TestLogHandler, ParentProcess, PhpValue, StrictEq, PluginFacade, parse_json_value, RunMode, RuntimeError,
    RuntimeErrorKind, SchedulerStats, StackTraceEntry, Tier2PluginHandler, Value, VmClosure,
    VmFuture, FutureState, VmObject, VmSharedObject, SharedValue, WorkerError, WorkerHandle, WorkerModel, WorkerPayload, WorkerPool,
    WorkerPoolBuilder, WorkerPoolConfig, WorkerPoolStats, WorkerRequest, WorkerResponse,
    WorkerResponseStatus, cow_detachments, current_usage, estimate_value_size, gc_pause_ms,
    gc_runs, get_memory_stats, is_gc_free, live_objects, peak_usage, record_alloc,
    record_cow_detachment, record_dealloc, record_live_object, release_live_object,
    reset_memory_tracker, reset_peak, MemoryScope, MemoryStats, OwnershipEnforcer,
    DEFAULT_MAX_CALL_DEPTH, VM, Throwable, Frame, RawFrame, is_builtin_error, is_builtin_exception,
    is_builtin_throwable, is_throwable_subtype, chain, root_cause,
};
pub use lint::{
    add_variable_types, apply_casing, check_casing, format_source, lint_file, lint_path,
    lint_source, lint_source_with_options, run_typecheck, to_camel_case, to_pascal_case,
    to_snake_case, type_error_to_code, Issue, IssueLevel, IssueSpan, LintOptions, LintReport,
    LintResult,
};
pub use telemetry::{
    capture_exception, clear_captured_crashes, clear_completed_spans, clear_metrics, counter,
    current_parent_span_id, current_span, current_span_id, current_trace_id, dispatch_trace,
    end_active_span, export_active_otlp_traces, export_datadog_traces, export_otlp_metrics,
    export_otlp_traces, extract_trace_context, gauge, get_active_baggage, get_all_metrics,
    get_captured_crashes, get_completed_spans, get_histogram_summary, get_service_name, histogram,
    inject_trace_context, now_unix_nanos, record_active_span_error, record_completed_span,
    set_active_baggage, set_active_span_attribute, set_active_span_attributes, set_baggage_item,
    set_sample_rate, set_service_name, start_span, with_active_span, AttributeValue, Baggage,
    CrashReport, HistogramSummary, MetricsRegistry, Span as OtelSpan, SpanContext, SpanEvent, SpanId, SpanKind,
    SpanLink, SpanStatus, SpanStatusCode, TraceFlags, TraceId, TraceState, TracerConfig,
};

pub use runtime::*;
pub use pkg::{
    clear_request_handles, get_handle_registry, get_process_handle, get_request_handle,
    register_process, register_process_with_owner, register_request, with_request_handle_registry,
    Handle, HandleEntry, HandleError, OpaqueHandleRegistry, ProcessScoped, RequestScoped,
};

/// Standard HTTP/1.1 status reason phrases.
pub fn http_status_reason(code: u16) -> &'static str {
    match code {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    }
}

