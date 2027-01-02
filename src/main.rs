use std::env;
use std::path::Path;
use std::process;

use rhp::diagnostic::{
    all_diagnostic_codes, check_path, format_code_explanation, get_code_info,
    DiagnosticBuilder, DiagnosticEmitter, DiagnosticFormat, DEFAULT_MAX_ERRORS_PER_FILE,
};
use rhp::lint::lint_path;
use rhp::vm::RunMode;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn print_help() {
    println!(
        concat!(
            "RHP: High-Performance PHP-Family Programming Language Engine\n\n",
            "USAGE:\n",
            "    rhp [COMMAND] [OPTIONS]\n\n",
            "COMMANDS:\n",
            "    dev [OPTIONS]                    Execute in Development Mode (e.g. 'rhp dev --file=\"server.rhp\"')\n",
            "    build [OPTIONS]                  Execute in Production Mode (e.g. 'rhp build --file=\"server.rhp\"')\n",
            "    migrate [PATH] [OPTIONS]         Migrate PHP code to RHP (supports --stream / --format=ndjson)\n",
            "    lint [PATH] [OPTIONS]            Lint, auto-format, auto-type variables, enforce casing (supports --stream / --format=ndjson)\n",
            "    check [PATH] [OPTIONS]           Check syntax and type boundary contracts (supports --format=json / --json, --fix)\n",
            "    inspect [PATH] [OPTIONS]         Dump compact JSON symbol, contract, and effect graph (--json, --pretty)\n",
            "    lsp                              Start the language server for editors (Language Server Protocol over stdio)\n",
            "    test [PATH] [OPTIONS]            Run colocated `test \"name\" {{ ... }}` blocks (supports --json)\n",
            "    explain <CODE> [OPTIONS]         Explain a compiler diagnostic code (e.g. 'rhp explain RHP0102')\n",
            "    spec [OPTIONS]                   Display language spec (--agent for compact AI spec, --write-agents for AGENTS.md)\n\n",
            "PROCESS SUPERVISION (RHPM / SWOOLE CLUSTER):\n",
            "    start <NAME> [OPTIONS]           Start application instance with RHPM multi-worker runtime\n",
            "    stop <NAME|ID|all>               Stop running application instance\n",
            "    status, ps                       Display tabular status of all managed applications\n",
            "    restart <NAME|ID|all>            Restart running application instance\n",
            "    delete <NAME|ID|all>             Stop and remove application instance from supervisor\n",
            "    logs <NAME|ID> [OPTIONS]         Display recent logs for managed application\n\n",
            "ADVANCED (SHARED HOSTING / FASTCGI):\n",
            "    fpm [OPTIONS]                    Start system-wide multi-tenant FastCGI daemon (Nginx / Apache)\n\n",
            "PACKAGE MANAGEMENT:\n",
            "    package <SUBCOMMAND>             Manage, initialize, audit, or inspect RHP packages\n",
            "    audit [PATH] [OPTIONS]           Audit package safety (safe/unsafe) and network egress\n",
            "    add <PACKAGE> [OPTIONS]          Add dependency to rhp.toml and lockfile (Git URL, GitHub 'owner/repo', or local path)\n",
            "    remove <PACKAGE>                 Remove dependency from rhp.toml and vendor/\n",
            "    install [OPTIONS]                Install all dependencies from lockfile (for CI and fresh clones)\n",
            "    update [PACKAGE]                 Update dependencies within version constraints\n",
            "    init [NAME] [OPTIONS]            Initialize a new rhp.toml manifest (--type=rhp|native-rust|wasm|hybrid)\n",
            "    list                             List installed dependencies\n\n",
            "TEMPLATE ENGINE (RADE):\n",
            "    view <cache|clear|compile>       Manage or pre-compile templates (.rade.rhp / .rade)\n",
            "    view:cache [DIR]                 Recursively pre-compile all views ahead of time\n",
            "    view:clear                       Clear all cached compiled view files\n\n",
            "ONE-TIME SCRIPT EXECUTION:\n",
            "    rhp ./script.rhp [OPTIONS]       Execute script directly in Production Mode (file must end with .rhp)\n\n",
            "COMPANION TOOLS:\n",
            "    rhpm                             RHP Process Manager CLI\n",
            "    rade                             RHP Rade template engine standalone debugging CLI\n",
            "    rhp-play                         Launch the interactive desktop RHP Playground GUI\n\n",
            "OPTIONS for 'dev' and 'build':\n",
            "    --file <PATH>, -f <PATH>         Script file to execute (defaults to 'index.rhp' in current working directory)\n",
            "    --port <PORT>, -p <PORT>         Port for web server mode (defaults to 8080)\n",
            "    --host <HOST>                    Host interface to bind (defaults to 127.0.0.1)\n",
            "    --cli                            Force one-shot CLI execution even if script is a web app\n\n",
            "OPTIONS for 'start':\n",
            "    --file <PATH>, -f <PATH>         Target script file (defaults to 'index.rhp' or 'app.rhp')\n",
            "    --port <PORT>, -p <PORT>         Port for web server (defaults to 8080 or next available)\n",
            "    --host <HOST>                    Host interface to bind (defaults to 127.0.0.1)\n",
            "    --watch                          Enable source file watching\n\n",
            "OPTIONS for 'fpm':\n",
            "    --listen, -l <ADDR|SOCK>         TCP addr or Unix socket (default: '127.0.0.1:9000')\n",
            "    --workers, -w <N>                Number of worker threads (default: CPU count)\n",
            "    --max-cache <N>                  Max cached compiled scripts (default: 1024)\n\n",
            "OPTIONS for 'add':\n",
            "    --branch <BRANCH>, -b <BRANCH>   Specify git branch to clone\n",
            "    --tag <TAG>, -t <TAG>            Specify git tag or release\n",
            "    --rev <COMMIT>                   Specify exact git commit hash\n",
            "    --git <URL>                      Specify custom git repository URL\n",
            "    --path <PATH>                    Specify local path dependency\n",
            "    --dev                            Add as development dependency in [dev-dependencies]\n\n",
            "OPTIONS for 'install':\n",
            "    --frozen                         Strict install respecting exact commits in rhp.lock\n\n",
            "GLOBAL OPTIONS:\n",
            "    --version, -v                    Display version information\n",
            "    --help, -h                       Display this help message\n"
        )
    );
}

fn print_version() {
    println!("rhp {}", env!("CARGO_PKG_VERSION"));
}

fn print_playground_hint() {
    eprintln!("RHP Playground is available as a dedicated binary: 'rhp-play'.");
    eprintln!("Run 'rhp-play' to launch the interactive GUI playground.");
    process::exit(1);
}

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() < 2 {
        print_help();
        process::exit(1);
    }

    let first_arg = &args[1];

    // Direct script execution shorthand: `rhp ./script.rhp`
    // (One-time execution and OS reliance; file must end with .rhp format)
    if first_arg.ends_with(".rhp") {
        handle_run_script(&args[1..], RunMode::Build { jit_enabled: true, opt_level: 2 });
        return;
    }

    let root_dir = env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));

    match first_arg.as_str() {
        "--version" | "-V" | "-v" => {
            print_version();
            process::exit(0);
        }
        "--help" | "-h" | "help" => {
            print_help();
            process::exit(0);
        }
        "playground" | "play" | "ui" | "gui" => {
            print_playground_hint();
        }
        "serve" => {
            handle_serve(&args[2..]);
        }
        "fpm" => {
            handle_fpm(&args[2..]);
        }
        "dev" => {
            handle_run_script(&args[2..], RunMode::Dev { hot_reload: true, dap_port: None });
        }
        "build" => {
            handle_run_script(&args[2..], RunMode::Build { jit_enabled: true, opt_level: 2 });
        }
        "check" => {
            handle_run_check(&args[2..]);
        }
        "inspect" => {
            handle_run_inspect(&args[2..]);
        }
        "lsp" => {
            handle_lsp(&args[2..]);
        }
        "test" => {
            handle_run_test(&args[2..]);
        }
        "contracts" => {
            handle_run_contracts(&args[2..]);
        }
        "explain" => {
            handle_run_explain(&args[2..]);
        }
        "spec" => {
            rhp::spec::handle_run_spec(&args[2..]);
        }
        "migrate" | "migrate-php" | "migrate_php" | "upgrade-php" | "upgrade_php" => {
            handle_run_migrate(&args[2..]);
        }
        "lint" => {
            handle_run_lint(&args[2..]);
        }
        "audit" => {
            rhp::pkg::handle_audit(&root_dir, &args[2..]);
        }
        "package" | "pkg" => {
            rhp::pkg::cli::handle_package_command(&root_dir, &args[2..]);
        }
        "add" => {
            rhp::pkg::handle_add(&root_dir, &args[2..]);
        }
        "remove" | "rm" => {
            rhp::pkg::handle_remove(&root_dir, &args[2..]);
        }
        "install" => {
            rhp::pkg::handle_install(&root_dir, &args[2..]);
        }
        "update" | "up" => {
            rhp::pkg::handle_update(&root_dir, &args[2..]);
        }
        "init" => {
            rhp::pkg::handle_init(&root_dir, &args[2..]);
        }
        "list" | "ls" => {
            rhp::pkg::handle_list(&root_dir);
        }
        "start" => {
            rhp::runtime::supervisor::handle_start(&args[2..]);
        }
        "stop" => {
            rhp::runtime::supervisor::handle_stop(&args[2..]);
        }
        "status" | "ps" => {
            rhp::runtime::supervisor::handle_status(&args[2..]);
        }
        "restart" => {
            rhp::runtime::supervisor::handle_restart(&args[2..]);
        }
        "delete" => {
            rhp::runtime::supervisor::handle_delete(&args[2..]);
        }
        "logs" => {
            rhp::runtime::supervisor::handle_logs(&args[2..]);
        }
        "pm" | "rhpm" => {
            if args.len() < 3 {
                rhp::runtime::supervisor::handle_status(&[]);
                return;
            }
            match args[2].as_str() {
                "start" => rhp::runtime::supervisor::handle_start(&args[3..]),
                "stop" => rhp::runtime::supervisor::handle_stop(&args[3..]),
                "status" | "ps" | "ls" | "list" => rhp::runtime::supervisor::handle_status(&args[3..]),
                "restart" => rhp::runtime::supervisor::handle_restart(&args[3..]),
                "delete" | "rm" | "kill" => rhp::runtime::supervisor::handle_delete(&args[3..]),
                "logs" => rhp::runtime::supervisor::handle_logs(&args[3..]),
                cmd => {
                    eprintln!("Error: Unknown supervisor command '{}'. Run 'rhp start --help' for usage.", cmd);
                    process::exit(1);
                }
            }
        }
        "view" | "views" => {
            handle_view_cli(&args[2..]);
        }
        "view:cache" => {
            let mut sub = vec!["cache".to_string()];
            sub.extend_from_slice(&args[2..]);
            handle_view_cli(&sub);
        }
        "view:clear" => {
            let mut sub = vec!["clear".to_string()];
            sub.extend_from_slice(&args[2..]);
            handle_view_cli(&sub);
        }
        "rade" => {
            handle_view_cli(&args[2..]);
        }
        "run" => {
            if args.len() < 3 {
                handle_run_script(&args[2..], RunMode::Build { jit_enabled: true, opt_level: 2 });
                return;
            }
            match args[2].as_str() {
                "playground" | "play" | "ui" | "gui" => {
                    print_playground_hint();
                }
                "view" | "views" | "rade" => {
                    handle_view_cli(&args[3..]);
                }
                "migrate" | "migrate-php" | "migrate_php" | "upgrade-php" | "upgrade_php" => {
                    handle_run_migrate(&args[3..]);
                }
                "lint" => {
                    handle_run_lint(&args[3..]);
                }
                "check" => {
                    handle_run_check(&args[3..]);
                }
                "inspect" => {
                    handle_run_inspect(&args[3..]);
                }
                "test" => {
                    handle_run_test(&args[3..]);
                }
                "explain" => {
                    handle_run_explain(&args[3..]);
                }
                "spec" => {
                    rhp::spec::handle_run_spec(&args[3..]);
                }
                "dev" => {
                    handle_run_script(&args[3..], RunMode::Dev { hot_reload: true, dap_port: None });
                }
                "build" => {
                    handle_run_script(&args[3..], RunMode::Build { jit_enabled: true, opt_level: 2 });
                }
                "serve" => {
                    handle_serve(&args[3..]);
                }
                file if file.ends_with(".rhp") || Path::new(file).exists() => {
                    handle_run_script(&args[2..], RunMode::Build { jit_enabled: true, opt_level: 2 });
                }
                cmd => {
                    eprintln!("Error: Unknown run command '{}'. Expected 'dev', 'build', 'serve', 'lint', or a file path.", cmd);
                    process::exit(1);
                }
            }
        }
        cmd => {
            eprintln!("Error: Unknown command '{}'. Run 'rhp --help' for usage.", cmd);
            process::exit(1);
        }
    }
}

/// Handle `rhp view <cache|clear|compile> [OPTIONS]`
fn handle_view_cli(sub_args: &[String]) {
    if sub_args.is_empty() || sub_args[0] == "-h" || sub_args[0] == "--help" || sub_args[0] == "help" {
        println!(
            concat!(
                "RHP View & Template Engine (Rade):\n\n",
                "USAGE:\n",
                "    rhp view <COMMAND> [OPTIONS]\n\n",
                "COMMANDS:\n",
                "    cache [VIEWS_DIR] [STORAGE_DIR]  Recursively pre-compile all .rade.rhp / .rade templates\n",
                "    clear [STORAGE_DIR]              Clear all cached compiled .rhp view files\n",
                "    compile <FILE> [-o <OUTPUT>]     Compile a single template file and output RHP code\n\n",
                "OPTIONS:\n",
                "    -h, --help                       Show this help message\n"
            )
        );
        return;
    }

    match sub_args[0].as_str() {
        "cache" => {
            let views_dir = sub_args.get(1)
                .map(std::path::PathBuf::from)
                .unwrap_or_else(rhp::rade::runtime::default_views_dir);
            let storage_dir = sub_args.get(2)
                .map(std::path::PathBuf::from)
                .unwrap_or_else(rhp::rade::runtime::default_storage_dir);

            match rhp::rade::runtime::cache_views(&views_dir, &storage_dir) {
                Ok(count) => {
                    println!("Successfully pre-compiled {} view(s) from '{}' into '{}'.", count, views_dir.display(), storage_dir.display());
                }
                Err(e) => {
                    eprintln!("Error caching views: {}", e);
                    process::exit(1);
                }
            }
        }
        "clear" => {
            let storage_dir = sub_args.get(1)
                .map(std::path::PathBuf::from)
                .unwrap_or_else(rhp::rade::runtime::default_storage_dir);

            match rhp::rade::runtime::clear_cache(&storage_dir) {
                Ok(count) => {
                    println!("Cleared {} cached view file(s) from '{}'.", count, storage_dir.display());
                }
                Err(e) => {
                    eprintln!("Error clearing view cache: {}", e);
                    process::exit(1);
                }
            }
        }
        "compile" => {
            if sub_args.len() < 2 {
                eprintln!("Error: Missing template file to compile. Usage: rhp view compile <file.rade.rhp> [-o <output.rhp>]");
                process::exit(1);
            }
            let file_path = &sub_args[1];
            let content = match std::fs::read_to_string(file_path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("Error reading file '{}': {}", file_path, e);
                    process::exit(1);
                }
            };
            let compiled = match rhp::rade::compile_to_rhp(&content) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Compilation error in '{}': {}", file_path, e);
                    process::exit(1);
                }
            };

            let mut output_file: Option<&str> = None;
            let mut i = 2;
            while i < sub_args.len() {
                if (sub_args[i] == "-o" || sub_args[i] == "--output") && i + 1 < sub_args.len() {
                    output_file = Some(&sub_args[i + 1]);
                    i += 2;
                } else {
                    i += 1;
                }
            }

            if let Some(out_path) = output_file {
                if let Some(parent) = std::path::Path::new(out_path).parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                }
                if let Err(e) = std::fs::write(out_path, &compiled) {
                    eprintln!("Error writing output file '{}': {}", out_path, e);
                    process::exit(1);
                }
                println!("Compiled '{}' -> '{}'.", file_path, out_path);
            } else {
                println!("{}", compiled);
            }
        }
        other => {
            eprintln!("Error: Unknown view command '{}'. Run 'rhp view --help' for usage.", other);
            process::exit(1);
        }
    }
}

/// Handle `rhp check [PATH] [--format=human|json|json-short] [--max-errors=N] [--fix]`
fn handle_run_check(sub_args: &[String]) {
    let mut format = DiagnosticFormat::Human;
    let mut max_errors = DEFAULT_MAX_ERRORS_PER_FILE;
    let mut target_path = ".".to_string();
    let mut apply_fix = false;

    let mut iter = sub_args.iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            println!(
                concat!(
                    "rhp check [PATH] [OPTIONS]\n\n",
                    "Checks RHP source files for syntax and type errors without executing them.\n\n",
                    "OPTIONS:\n",
                    "    PATH                         Target file or directory (default: current directory '.')\n",
                    "    --format, --error-format     Output format: 'human' (default), 'json' (NDJSON), or 'json-short'\n",
                    "    --json                       Shorthand for --format=json\n",
                    "    --fix                        Apply machine-applicable diagnostic edits to disk\n",
                    "    --max-errors <N>             Maximum errors per file before cascading suppression (default: 5)\n",
                    "    --help, -h                   Show this help message\n"
                )
            );
            process::exit(0);
        } else if arg == "--json" {
            format = DiagnosticFormat::Json;
        } else if arg == "--fix" {
            apply_fix = true;
        } else if let Some(val) = arg.strip_prefix("--format=") {
            if let Some(fmt) = DiagnosticFormat::parse(val) {
                format = fmt;
            }
        } else if arg == "--format" {
            if let Some(next_val) = iter.next() {
                if let Some(fmt) = DiagnosticFormat::parse(next_val) {
                    format = fmt;
                }
            }
        } else if let Some(val) = arg.strip_prefix("--error-format=") {
            if let Some(fmt) = DiagnosticFormat::parse(val) {
                format = fmt;
            }
        } else if arg == "--error-format" {
            if let Some(next_val) = iter.next() {
                if let Some(fmt) = DiagnosticFormat::parse(next_val) {
                    format = fmt;
                }
            }
        } else if let Some(val) = arg.strip_prefix("--max-errors=") {
            max_errors = val.parse().unwrap_or(DEFAULT_MAX_ERRORS_PER_FILE);
        } else if arg == "--max-errors" {
            if let Some(next_val) = iter.next() {
                max_errors = next_val.parse().unwrap_or(DEFAULT_MAX_ERRORS_PER_FILE);
            }
        } else if !arg.starts_with('-') {
            target_path = arg.clone();
        }
    }

    let mut emitter = DiagnosticEmitter::new(format);
    let path = Path::new(&target_path);

    if let Some(stale) = rhp::spec::check_agents_md_staleness(path) {
        let pos = rhp::diagnostic::Position::new(1, 1, 0);
        let diag = rhp::diagnostic::Diagnostic {
            level: rhp::diagnostic::DiagnosticLevel::Warning,
            code: "RHP0404".to_string(),
            message: format!(
                "AGENTS.md is stamped for RHP v{}, which is older than installed compiler v{}.",
                stale.stamped_version, stale.current_version
            ),
            span: rhp::diagnostic::DiagnosticSpan {
                file: stale.path.display().to_string(),
                start: pos,
                end: pos,
            },
            found: None,
            expected: None,
            labels: Vec::new(),
            snippet: Vec::new(),
            suggestions: vec![rhp::diagnostic::DiagnosticSuggestion {
                message: "Run 'rhp spec --write-agents' to update AGENTS.md.".to_string(),
                applicability: rhp::diagnostic::Applicability::MachineApplicable,
                edits: Vec::new(),
            }],
            explain: "rhp explain RHP0404".to_string(),
            rendered: None,
            caused_by: None,
        };
        emitter.emit(diag);
    }

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_path(path, max_errors)
    }));

    match res {
        Ok(Ok(mut diagnostics)) => {
            if apply_fix {
                match rhp::diagnostic::apply_machine_applicable_fixes(&diagnostics) {
                    Ok(fixed) if fixed > 0 => {
                        if matches!(format, DiagnosticFormat::Human) {
                            eprintln!("Applied {} machine-applicable fix(es).", fixed);
                        }
                        if let Ok(rechecked) = check_path(path, max_errors) {
                            diagnostics = rechecked;
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("Failed to apply fixes: {}", e);
                    }
                }
            }
            for d in diagnostics {
                emitter.emit(d);
            }
            let exit_code = emitter.finish();
            process::exit(exit_code);
        }
        Ok(Err(e)) => {
            let d = DiagnosticBuilder::internal_error(
                target_path,
                format!("Failed to read target path: {}", e),
            );
            emitter.emit(d);
            let exit_code = emitter.finish();
            process::exit(exit_code);
        }
        Err(panic_payload) => {
            let msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "unexpected panic in compiler check pass".to_string()
            };
            let d = DiagnosticBuilder::internal_error(target_path, msg);
            emitter.emit(d);
            process::exit(2);
        }
    }
}

/// Handle `rhp inspect [PATH] [--json] [--pretty]`
fn handle_run_inspect(sub_args: &[String]) {
    let mut target_path = ".".to_string();
    let mut pretty = false;

    for arg in sub_args {
        if arg == "--help" || arg == "-h" {
            println!(
                concat!(
                    "rhp inspect [PATH] [OPTIONS]\n\n",
                    "Outputs a compact JSON graph of functions, types, contracts (#pure, #effects, #throws), and colocated tests.\n\n",
                    "OPTIONS:\n",
                    "    PATH         Target file or directory (default: '.')\n",
                    "    --json       Emit compact JSON (default)\n",
                    "    --pretty     Emit pretty-printed JSON\n",
                    "    --help, -h   Show this help message\n"
                )
            );
            process::exit(0);
        } else if arg == "--pretty" {
            pretty = true;
        } else if arg == "--json" {
            // default
        } else if !arg.starts_with('-') {
            target_path = arg.clone();
        }
    }

    match rhp::diagnostic::inspect_path(Path::new(&target_path)) {
        Ok(report) => {
            let out = if pretty {
                serde_json::to_string_pretty(&report)
            } else {
                serde_json::to_string(&report)
            };
            match out {
                Ok(s) => println!("{}", s),
                Err(e) => {
                    eprintln!("Error serializing inspect output: {}", e);
                    process::exit(1);
                }
            }
        }
        Err(e) => {
            eprintln!("Error inspecting '{}': {}", target_path, e);
            process::exit(1);
        }
    }
}

/// Handle `rhp lsp`. Editors may append arguments such as `--stdio`, which is the only transport.
fn handle_lsp(sub_args: &[String]) {
    if sub_args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            concat!(
                "rhp lsp\n\n",
                "Starts a Language Server Protocol server on stdin and stdout, for editors.\n",
                "Supports diagnostics, formatting, and document symbols.\n"
            )
        );
        process::exit(0);
    }
    process::exit(rhp::lsp::run_stdio());
}

/// Handle `rhp test [PATH] [--json]`
fn handle_run_test(sub_args: &[String]) {
    let mut target_path = ".".to_string();
    let mut json_mode = false;

    for arg in sub_args {
        if arg == "--help" || arg == "-h" {
            println!(
                concat!(
                    "rhp test [PATH] [OPTIONS]\n\n",
                    "Runs colocated `test \"name\" {{ ... }}` blocks in RHP source files.\n\n",
                    "OPTIONS:\n",
                    "    PATH         Target file or directory (default: '.')\n",
                    "    --json       Emit structured JSON test report\n",
                    "    --help, -h   Show this help message\n"
                )
            );
            process::exit(0);
        } else if arg == "--json" || arg == "--format=json" {
            json_mode = true;
        } else if !arg.starts_with('-') {
            target_path = arg.clone();
        }
    }

    match rhp::diagnostic::run_tests_path(Path::new(&target_path)) {
        Ok(report) => {
            if json_mode {
                println!("{}", serde_json::to_string(&report).unwrap_or_default());
            } else {
                for t in &report.tests {
                    if t.status == "pass" {
                        println!("PASS  {} ({}:{}, {}ms)", t.name, t.file, t.line, t.duration_ms);
                    } else {
                        println!("FAIL  {} ({}:{}, {}ms)", t.name, t.file, t.line, t.duration_ms);
                        if let Some(ref err) = t.error {
                            println!("      {}", err);
                        }
                    }
                }
                println!(
                    "\nTests: {} passed, {} failed, {} total ({}ms)",
                    report.passed, report.failed, report.total, report.duration_ms
                );
            }
            if report.failed > 0 {
                process::exit(1);
            }
        }
        Err(e) => {
            if json_mode {
                println!(
                    "{}",
                    serde_json::json!({ "error": e.to_string(), "passed": 0, "failed": 1, "total": 1 })
                );
            } else {
                eprintln!("Error running tests on '{}': {}", target_path, e);
            }
            process::exit(1);
        }
    }
}

fn handle_run_contracts(args: &[String]) {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("USAGE:\n    rhp contracts <FILE>\n\nDumps all parsed `#` contracts from <FILE> as JSON for LSP, linter, and AI tooling.");
        return;
    }
    let file_path = &args[0];
    let source = match std::fs::read_to_string(file_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error reading '{}': {}", file_path, e);
            process::exit(1);
        }
    };
    match rhp::parser::Parser::from_source_with_path(&source, file_path, 0)
        .and_then(|mut p| p.parse_program())
    {
        Ok(prog) => println!("{}", prog.contracts_to_json()),
        Err(e) => {
            eprintln!("Parse error: {}", e);
            process::exit(1);
        }
    }
}

/// Handle `rhp explain <CODE> [--format=human|json]`
fn handle_run_explain(sub_args: &[String]) {
    let mut code_arg: Option<String> = None;
    let mut format = DiagnosticFormat::Human;
    let mut list_all = false;

    let mut iter = sub_args.iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            println!(
                concat!(
                    "rhp explain <CODE> [OPTIONS]\n\n",
                    "Print a detailed explanation and resolution instructions for a diagnostic code.\n\n",
                    "USAGE:\n",
                    "    rhp explain RHP0102\n",
                    "    rhp explain --list\n\n",
                    "OPTIONS:\n",
                    "    --list                       List all recognized diagnostic codes\n",
                    "    --format <human|json>        Output format (default: human)\n",
                    "    --help, -h                   Show this help message\n"
                )
            );
            process::exit(0);
        } else if arg == "--list" || arg == "list" {
            list_all = true;
        } else if let Some(val) = arg.strip_prefix("--format=") {
            if let Some(fmt) = DiagnosticFormat::parse(val) {
                format = fmt;
            }
        } else if arg == "--format" {
            if let Some(next_val) = iter.next() {
                if let Some(fmt) = DiagnosticFormat::parse(next_val) {
                    format = fmt;
                }
            }
        } else if !arg.starts_with('-') && code_arg.is_none() {
            code_arg = Some(arg.clone());
        }
    }

    if list_all || code_arg.is_none() {
        let codes = all_diagnostic_codes();
        if matches!(format, DiagnosticFormat::Json | DiagnosticFormat::JsonShort) {
            println!("{}", serde_json::to_string(codes).unwrap_or_default());
        } else {
            println!("RHP Diagnostic Codes Catalogue:\n");
            for c in codes {
                println!("  {:<8}  {:<42}  {}", c.code, c.title, c.summary);
            }
            println!("\nRun 'rhp explain <CODE>' for full explanation and code fix examples.");
        }
        process::exit(0);
    }

    let code = code_arg.unwrap();
    match get_code_info(&code) {
        Some(info) => {
            if matches!(format, DiagnosticFormat::Json | DiagnosticFormat::JsonShort) {
                println!("{}", serde_json::to_string(info).unwrap_or_default());
            } else {
                println!("{}", format_code_explanation(info));
            }
            process::exit(0);
        }
        None => {
            eprintln!(
                "Error: Unknown diagnostic code '{}'. Run 'rhp explain --list' to see all valid codes.",
                code
            );
            process::exit(1);
        }
    }
}

/// Handle `rhp run lint [PATH] [--check] [--no-fix] [--no-case-change] [--stream] [--format=<human|json|ndjson>] [--list-rules]`
fn handle_run_lint(sub_args: &[String]) {
    let mut check_only = false;
    let mut no_fix = false;
    let mut no_case_change = false;
    let mut stream_format = false;
    let mut human_format = false;
    let mut _json_format = false;
    let mut target_path = ".".to_string();

    let mut iter = sub_args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            println!(
                concat!(
                    "rhp run lint [PATH] [OPTIONS]\n\n",
                    "Auto-formats code (4 spaces, operator spacing, brace normalization),\n",
                    "enforces naming conventions (snake_case variables, PascalCase classes, camelCase functions/test_ in snake_case),\n",
                    "infers and inserts types for variables, array literals (list, dict, hashMap), and parameters,\n",
                    "preserves existing user types, and outputs typecheck & lint issues.\n\n",
                    "OPTIONS:\n",
                    "    PATH                         Target file or directory (default: current directory '.')\n",
                    "    --fix                        Auto-fix formatting, types, and solvable lint rules (default)\n",
                    "    --check, --no-fix            Check only without writing changes to disk\n",
                    "    --no-case-change             Do not change identifier casing or report casing issues\n",
                    "    --stream                     Stream linting events in real-time as NDJSON to stdout\n",
                    "    --format <human|json|ndjson> Output format: 'json' (default), 'human' (Mago-style), or 'ndjson' / 'stream'\n",
                    "    --list-rules                 List all available lint rules with categories and descriptions\n",
                    "    --help                       Show this help message\n"
                )
            );
            process::exit(0);
        } else if arg == "--list-rules" {
            println!("Available RHP Lint Rules:\n");
            for rule in rhp::lint::ALL_RULES {
                println!(
                    "  {:<32} [{}] {}",
                    rule.code,
                    rule.category.as_str(),
                    rule.description
                );
            }
            process::exit(0);
        } else if arg == "--fix" {
            check_only = false;
            no_fix = false;
        } else if arg == "--check" {
            check_only = true;
        } else if arg == "--no-fix" {
            no_fix = true;
        } else if arg == "--no-case-change" {
            no_case_change = true;
        } else if arg == "--stream" {
            stream_format = true;
        } else if arg == "--format=ndjson" || arg == "--format=stream" {
            stream_format = true;
        } else if arg == "--format=human" {
            human_format = true;
        } else if arg == "--format=json" {
            _json_format = true;
        } else if arg == "--format" {
            if let Some(next_val) = iter.next() {
                if next_val == "json" {
                    _json_format = true;
                } else if next_val == "human" {
                    human_format = true;
                } else if next_val == "ndjson" || next_val == "stream" {
                    stream_format = true;
                }
            }
        } else if let Some(val) = arg.strip_prefix("--format=") {
            if val == "json" {
                _json_format = true;
            } else if val == "human" {
                human_format = true;
            } else if val == "ndjson" || val == "stream" {
                stream_format = true;
            }
        } else if let Some(val) = arg.strip_prefix("--file=") {
            target_path = val.trim_matches('"').trim_matches('\'').to_string();
        } else if arg == "--file" || arg == "-f" {
            if let Some(next_val) = iter.next() {
                target_path = next_val.clone();
            }
        } else if !arg.starts_with("--") {
            target_path = arg.clone();
        }
    }

    let path = Path::new(&target_path);
    if !path.exists() {
        eprintln!("Error: Target path '{}' does not exist.", target_path);
        process::exit(1);
    }

    let options = rhp::lint::LintOptions {
        fix: !check_only && !no_fix,
        case_change: !no_case_change,
        stream: stream_format,
    };

    match lint_path(path, options) {
        Ok(report) => {
            if stream_format {
                // Real-time NDJSON events were already emitted to stdout
                if report.errors_count() > 0 || (!options.fix && report.total_issues() > 0) {
                    process::exit(1);
                } else {
                    process::exit(0);
                }
            } else if human_format {
                print!("{}", report.to_human());
                if report.errors_count() > 0 || (!options.fix && report.total_issues() > 0) {
                    process::exit(1);
                } else {
                    process::exit(0);
                }
            } else {
                // Output issues and stats in JSON format
                println!("{}", report.to_json());
                if report.errors_count() > 0 || (!options.fix && report.total_issues() > 0) {
                    process::exit(1);
                } else {
                    process::exit(0);
                }
            }
        }
        Err(e) => {
            eprintln!("Error during lint execution: {}", e);
            process::exit(1);
        }
    }
}

/// Handle `rhp migrate [PATH] [--check] [--dry-run] [--format=human|json]`
fn handle_run_migrate(sub_args: &[String]) {
    let mut check_only = false;
    let mut target_path = ".".to_string();
    let mut is_file_flag = false;
    let mut json_format = false;
    let mut stream_format = false;
    let mut php_version = 7;
    let mut comment_error_reporting = true;
    let mut init_manifest = true;
    let mut syntax_change = false;

    let mut iter = sub_args.iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            println!(
                concat!(
                    "rhp migrate [PATH] [OPTIONS]\n\n",
                    "Migrates legacy PHP scripts to modern RHP conventions:\n",
                    "  - Automatically initializes rhp.toml manifest with PSR-4 autoloading for new projects\n",
                    "  - Multi-stage project migration: normalizes all signatures upfront, rewrites call sites, converts typecasts, comments directives\n",
                    "  - Non-blocking execution: logs warnings for unsupported PHP syntax without halting migration\n",
                    "  - Removes opening '<?php' and closing '?>' tags from start and end of files\n",
                    "  - Strips redundant declare() directive statements:\n",
                    "      declare(strict_types=1);\n",
                    "      declare(ticks=1);\n",
                    "      declare(encoding=...);\n",
                    "  - Converts parenthesized type casts ((int)$x, (string)$x, (float)$x, (bool)$x) to functional conversions (int($x), string($x), float($x), bool($x))\n",
                    "  - Converts classic list(...) destructuring (list($a, $b) = $x) to modern array destructuring ([$a, $b] = $x)\n",
                    "  - Removes legacy error suppression '@' operators (@unlink() -> unlink(), @$arr['key'] -> $arr['key'])\n",
                    "  - Replaces var_dump(...) and var_export(...) debugging calls with dd(...)\n",
                    "  - Comments out legacy error_reporting(...) calls (// error_reporting(...);)\n",
                    "  - Comments out legacy ini_set(...) configuration calls (// ini_set(...);)\n",
                    "  - Replaces $_GET[...] query lookups with Request::query(...)\n",
                    "  - Replaces $_POST[...] body lookups with Request::body(...)\n",
                    "  - Replaces strict comparison operators ('===' -> '==', '!==' -> '!=')\n",
                    "  - With --syntax-change (one-time): replaces '.'/'.=' concat with '+'/'+=' and '->'/'?->' member access with '.'/'?.'\n",
                    "  - Adds extra initialization lines when superglobals are used:\n",
                    "      $_GET = Request::query();\n",
                    "      $_POST = Request::body();\n",
                    "      $_SERVER['REQUEST_METHOD'] = Request::method();\n",
                    "      $_SERVER['REMOTE_ADDR'] = Request::ip();\n",
                    "      $_SERVER['HTTP_HOST'] = Request::host();\n",
                    "      $_FILES = Request::files();\n",
                    "      $_COOKIE = Cookie::get();\n",
                    "      $_SESSION = Request::session();\n",
                    "  - Upgrades cookie setting (setcookie / $_COOKIE[...] = ...) to Cookie::set(...)\n",
                    "  - Replaces $_GLOBAL and $GLOBALS access with original global values\n",
                    "  - Upgrades legacy cURL calls to Http facade (comments original code, handles Option A/B, Future::async)\n",
                    "  - Flags curl_multi_* loops for manual review with guide link and Http::pool recommendations\n",
                    "  - Normalizes function parameter declarations so required parameters precede optional ones\n",
                    "  - Automatically infers and adds 'byte' parameter type hints to functions and closures receiving binary data or non-UTF-8 strings\n",
                    "  - Rewrites PHP named arguments `name: value` to `'name' => value` and keeps their written order\n\n",
                    "OPTIONS:\n",
                    "    PATH                         Target file or directory (default: current directory '.')\n",
                    "    --syntax-change              Run one-time operator migration ('.'/'.=' -> '+'/'+=', '->'/'?->' -> '.'/'?.'); errors if already applied\n",
                    "    --file <PATH>, -f <PATH>     Target a single file to migrate (e.g. --file=\"path/to/file.php\")\n",
                    "    --php-version <8|7>          Source PHP version: '8' (rewrite named args only) or '7' (reorder params, swap calls, warn tricky calls)\n",
                    "    --write                      Write migrated changes directly to disk (default)\n",
                    "    --check, --dry-run           Check only without writing changes to disk\n",
                    "    --stream                     Stream migration events in real-time as NDJSON to stdout\n",
                    "    --format <human|json|ndjson> Output format: 'human' (default), 'json', or 'ndjson'\n",
                    "    --help, -h                   Show this help message\n"
                )
            );
            process::exit(0);
        } else if arg.starts_with("--php-version=") {
            let val = arg.trim_start_matches("--php-version=");
            if val.starts_with('8') {
                php_version = 8;
            } else {
                php_version = 7;
            }
        } else if arg == "--php-version" || arg == "--php" {
            if let Some(next_val) = iter.next() {
                if next_val.starts_with('8') {
                    php_version = 8;
                } else {
                    php_version = 7;
                }
            }
        } else if arg.starts_with("--php=") {
            let val = arg.trim_start_matches("--php=");
            if val.starts_with('8') {
                php_version = 8;
            } else {
                php_version = 7;
            }
        } else if arg == "--check" || arg == "--dry-run" {
            check_only = true;
        } else if arg == "--write" {
            check_only = false;
        } else if let Some(val) = arg.strip_prefix("--file=") {
            let clean_val = val.trim_matches(|c| c == '"' || c == '\'');
            if clean_val.is_empty() {
                eprintln!("Error: File path specified for '--file' is empty.");
                process::exit(1);
            }
            target_path = clean_val.to_string();
            is_file_flag = true;
        } else if let Some(val) = arg.strip_prefix("-f=") {
            let clean_val = val.trim_matches(|c| c == '"' || c == '\'');
            if clean_val.is_empty() {
                eprintln!("Error: File path specified for '-f' is empty.");
                process::exit(1);
            }
            target_path = clean_val.to_string();
            is_file_flag = true;
        } else if arg == "--file" || arg == "-f" {
            if let Some(next_val) = iter.next() {
                let clean_val = next_val.trim_matches(|c| c == '"' || c == '\'');
                if clean_val.is_empty() || clean_val.starts_with('-') {
                    eprintln!("Error: Option '{}' requires a valid non-empty file path.", arg);
                    process::exit(1);
                }
                target_path = clean_val.to_string();
                is_file_flag = true;
            } else {
                eprintln!("Error: Option '{}' requires a file path argument.", arg);
                process::exit(1);
            }
        } else if arg == "--stream" {
            stream_format = true;
        } else if arg == "--format=ndjson" || arg == "--format=stream" {
            stream_format = true;
        } else if arg == "--format=json" {
            json_format = true;
        } else if arg == "--format" {
            if let Some(next_val) = iter.next() {
                if next_val == "json" {
                    json_format = true;
                } else if next_val == "ndjson" || next_val == "stream" {
                    stream_format = true;
                }
            }
        } else if let Some(val) = arg.strip_prefix("--format=") {
            if val == "json" {
                json_format = true;
            } else if val == "ndjson" || val == "stream" {
                stream_format = true;
            }
        } else if arg == "--comment-error-reporting" {
            comment_error_reporting = true;
        } else if arg == "--strip-error-reporting" {
            comment_error_reporting = false;
        } else if arg == "--no-init" || arg == "--no-init-manifest" {
            init_manifest = false;
        } else if arg == "--syntax-change" {
            syntax_change = true;
        } else if !arg.starts_with('-') {
            if !is_file_flag {
                target_path = arg.clone();
            }
        }
    }

    let path = Path::new(&target_path);
    if !path.exists() {
        eprintln!("Error: Target path '{}' does not exist.", target_path);
        process::exit(1);
    }

    if is_file_flag && !path.is_file() {
        eprintln!("Error: Target path '{}' specified via '--file' is not a file.", target_path);
        process::exit(1);
    }

    // Auto-detect php version from composer.json if target path or current directory has it
    let composer_file = if path.is_dir() {
        path.join("composer.json")
    } else {
        path.parent().unwrap_or(Path::new(".")).join("composer.json")
    };
    if composer_file.exists() {
        if let Ok(composer_text) = std::fs::read_to_string(&composer_file) {
            if composer_text.contains("\"php\": \"^8")
                || composer_text.contains("\"php\": \">=8")
                || composer_text.contains("\"php\": \"8.")
            {
                php_version = 8;
            }
        }
    }

    let options = rhp::migrate::MigrateOptions {
        fix: !check_only,
        php_version,
        comment_error_reporting,
        init_manifest,
        stream: stream_format,
        syntax_change,
    };

    match rhp::migrate::migrate_path(path, options) {
        Ok(report) => {
            if stream_format {
                // Real-time NDJSON events were already emitted to stdout
                if report.errors_count > 0 {
                    process::exit(1);
                } else {
                    process::exit(0);
                }
            } else if json_format {
                println!("{}", report.to_json());
            } else {
                print!("{}", report.to_human(check_only));
            }
            process::exit(0);
        }
        Err(e) => {
            eprintln!("Error during migrate execution: {}", e);
            process::exit(1);
        }
    }
}


#[derive(Debug, Clone)]
struct ScriptRunOptions {
    script_path: String,
    port: Option<u16>,
    host: Option<String>,
    force_cli: bool,
    force_server: bool,
    env_mode: Option<String>,
}

/// Parse options for `rhp run dev`, `rhp run build`, `rhp dev`, and `rhp build`.
fn parse_script_run_options(sub_args: &[String]) -> Result<ScriptRunOptions, String> {
    let mut file_arg: Option<String> = None;
    let mut positional_arg: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut host: Option<String> = None;
    let mut force_cli = false;
    let mut force_server = false;
    let mut env_mode: Option<String> = None;

    let mut iter = sub_args.iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            return Err("help".to_string());
        } else if arg == "--cli" {
            force_cli = true;
        } else if arg == "--server" || arg == "--serve" {
            force_server = true;
        } else if let Some(val) = arg.strip_prefix("--port=") {
            port = Some(val.parse().unwrap_or(8080));
        } else if arg == "--port" || arg == "-p" {
            if let Some(next_val) = iter.next() {
                port = Some(next_val.parse().unwrap_or(8080));
            }
        } else if let Some(val) = arg.strip_prefix("--host=") {
            host = Some(val.to_string());
        } else if arg == "--host" {
            if let Some(next_val) = iter.next() {
                host = Some(next_val.clone());
            }
        } else if let Some(val) = arg.strip_prefix("--mode=") {
            env_mode = Some(val.to_string());
        } else if arg == "--mode" || arg == "-m" {
            if let Some(next_val) = iter.next() {
                env_mode = Some(next_val.clone());
            }
        } else if let Some(val) = arg.strip_prefix("--file=") {
            let clean = val.trim().trim_matches(|c| c == '\'' || c == '"');
            if clean.is_empty() {
                return Err("Error: File path specified for '--file' is empty.".to_string());
            }
            file_arg = Some(clean.to_string());
        } else if arg == "--file" || arg == "-f" {
            if let Some(next_val) = iter.next() {
                let clean = next_val.trim().trim_matches(|c| c == '\'' || c == '"');
                if clean.is_empty() {
                    return Err(format!("Error: File path specified for '{}' is empty.", arg));
                }
                file_arg = Some(clean.to_string());
            } else {
                return Err(format!("Error: Missing file path for '{}'.", arg));
            }
        } else if let Some(val) = arg.strip_prefix("-f=") {
            let clean = val.trim().trim_matches(|c| c == '\'' || c == '"');
            if clean.is_empty() {
                return Err("Error: File path specified for '-f' is empty.".to_string());
            }
            file_arg = Some(clean.to_string());
        } else if let Some(val) = arg.strip_prefix("file=") {
            let clean = val.trim().trim_matches(|c| c == '\'' || c == '"');
            if clean.is_empty() {
                return Err("Error: File path specified for 'file=' is empty.".to_string());
            }
            file_arg = Some(clean.to_string());
        } else if !arg.starts_with('-') {
            if positional_arg.is_none() {
                positional_arg = Some(arg.clone());
            }
        }
    }

    let script_path = file_arg
        .or(positional_arg)
        .unwrap_or_else(|| "index.rhp".to_string());

    Ok(ScriptRunOptions {
        script_path,
        port,
        host,
        force_cli,
        force_server,
        env_mode,
    })
}

#[allow(dead_code)]
/// Parse the target script path from CLI sub-arguments.
/// Defaults to "index.rhp" in the current working directory if not specified.
fn parse_script_target(sub_args: &[String]) -> Result<String, String> {
    parse_script_run_options(sub_args).map(|o| o.script_path)
}

fn print_run_script_help(mode: &RunMode) {
    let mode_name = match mode {
        RunMode::Dev { .. } => "dev",
        RunMode::Build { .. } => "build",
    };
    let mode_desc = match mode {
        RunMode::Dev { .. } => "Execute in Development Mode (direct AST tree-walking).",
        RunMode::Build { .. } => "Execute in Production Mode (register VM bytecode + JIT).",
    };
    println!(
        concat!(
            "rhp run {mode} [PATH] [OPTIONS]\n\n",
            "{desc}\n\n",
            "Defaults to 'index.rhp' in current working directory if the third parameter (or --file) is not provided.\n",
            "Web applications (using Request::*, Response::*, or rendering HTML) automatically\n",
            "launch the interactive HTTP server on port 8080.\n\n",
            "OPTIONS:\n",
            "    --file <PATH>, -f <PATH>  Script file to execute (e.g. --file=\"server.rhp\" or file path)\n",
            "    --port <PORT>, -p <PORT>  Port for web server mode (default: 8080)\n",
            "    --host <HOST>             Host interface to bind (default: 127.0.0.1)\n",
            "    --cli                     Force one-shot CLI execution even if web application\n",
            "    PATH                      Positional script file to execute (alternative to --file)\n",
            "    --help, -h                Display this help message\n"
        ),
        mode = mode_name,
        desc = mode_desc,
    );
}

/// Handle `rhp run dev [PATH]` or `rhp run build [PATH]`
fn emit_c_style_for_warnings(source: &str, path: &str) {
    for issue in rhp::run_typecheck(source, path) {
        if issue.code != "deprecated-c-style-for" {
            continue;
        }
        eprintln!(
            "warning[RHP0403]: {}\n  --> {}:{}:{}",
            issue.message, path, issue.line, issue.column
        );
    }
}

fn handle_run_script(sub_args: &[String], mode: RunMode) {
    let opts = match parse_script_run_options(sub_args) {
        Ok(opts) => opts,
        Err(err) if err == "help" => {
            print_run_script_help(&mode);
            process::exit(0);
        }
        Err(err) => {
            eprintln!("{}", err);
            process::exit(1);
        }
    };

    let target_path = Path::new(&opts.script_path);
    let resolved_path = if target_path.is_dir() {
        if target_path.join("index.rhp").exists() {
            target_path.join("index.rhp")
        } else if target_path.join("app.rhp").exists() {
            target_path.join("app.rhp")
        } else {
            eprintln!("Error: Directory '{}' does not contain 'index.rhp' or 'app.rhp'.", opts.script_path);
            process::exit(1);
        }
    } else if !target_path.exists() && opts.script_path == "index.rhp" && Path::new("app.rhp").exists() {
        std::path::PathBuf::from("app.rhp")
    } else if !target_path.exists() && opts.script_path == "index.rhp" && Path::new("examples/todo/index.rhp").exists() {
        std::path::PathBuf::from("examples/todo/index.rhp")
    } else if !target_path.exists() {
        eprintln!("Error: Script file '{}' does not exist.", opts.script_path);
        process::exit(1);
    } else {
        target_path.to_path_buf()
    };

    let root_cwd = env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let env_mode = opts.env_mode.as_deref().unwrap_or(match mode {
        RunMode::Dev { .. } => "development",
        RunMode::Build { .. } => "production",
    });
    rhp::runtime::env_store::init_env(Some(&resolved_path), &root_cwd, env_mode);

    if matches!(mode, RunMode::Dev { .. }) {
        rhp::runtime::env_store::start_env_watcher();
    }

    let raw_source = match std::fs::read_to_string(&resolved_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error reading script '{}': {}", resolved_path.display(), e);
            process::exit(1);
        }
    };
    let source = resolve_autoloaded_source(&resolved_path, &raw_source);
    emit_c_style_for_warnings(&source, &resolved_path.to_string_lossy());

    // Auto-detect if this is a web application or explicitly requested as server
    let is_web_app = opts.force_server
        || opts.port.is_some()
        || (!opts.force_cli
            && (source.contains("Request::")
                || source.contains("Response::")
                || source.contains("Cookie::")
                || source.contains("HTTP_HX_REQUEST")
                || source.contains("<!DOCTYPE html>")
                || source.contains("<html")));

    if is_web_app && !opts.force_cli {
        let port = opts.port.unwrap_or(8080);
        let host = opts.host.unwrap_or_else(|| "127.0.0.1".to_string());
        start_server(
            &resolved_path.to_string_lossy(),
            &host,
            port,
            Some(mode),
        );
        return;
    }

    let jit_enabled = match mode {
        RunMode::Dev { .. } => false,
        RunMode::Build { jit_enabled, .. } => jit_enabled,
    };

    let canonical_path = std::fs::canonicalize(&resolved_path)
        .unwrap_or_else(|_| resolved_path.clone())
        .to_string_lossy()
        .to_string();

    let is_dev_mode = matches!(mode, RunMode::Dev { .. });

    match rhp::vm::run_source_with_path_vm_jit_and_dev_mode(&source, &canonical_path, jit_enabled, is_dev_mode) {
        Ok((vm, val)) => {
            let out = vm.output();
            if !out.is_empty() {
                print!("{}", out);
            } else if val != rhp::PhpValue::Null {
                println!("{}", val.to_php_string());
            }
            process::exit(0);
        }
        Err(e) => {
            if let rhp::ExecutionError::Runtime(ref rt_err) = e {
                if let rhp::RuntimeErrorKind::Exit(code) | rhp::RuntimeErrorKind::Die(code) = rt_err.kind {
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                    let _ = std::io::stderr().flush();
                    process::exit(code);
                }
                if matches!(rt_err.kind, rhp::RuntimeErrorKind::Halt) {
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                    let _ = std::io::stderr().flush();
                    process::exit(1);
                }
                if let rhp::RuntimeErrorKind::UncaughtExceptionHandled { .. } = rt_err.kind {
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                    let _ = std::io::stderr().flush();
                    process::exit(255);
                }
            }
            eprintln!("Runtime error: {}", e);
            process::exit(1);
        }
    }
}

fn boot_server_state(script_path: &str) -> Result<std::sync::Arc<rhp::EngineState>, String> {
    let raw_source = std::fs::read_to_string(script_path)
        .map_err(|e| format!("Failed to read script '{}': {}", script_path, e))?;
    let source = resolve_autoloaded_source(Path::new(script_path), &raw_source);
    let canonical_path = std::fs::canonicalize(script_path)
        .unwrap_or_else(|_| std::path::PathBuf::from(script_path))
        .to_string_lossy()
        .to_string();
    rhp::ParentProcess::boot_with_path(&source, &canonical_path)
        .map_err(|e| format!("Compilation error in '{}': {}", script_path, e))
}

#[derive(Clone)]
enum ServerStateProvider {
    Static(std::sync::Arc<rhp::EngineState>),
    Dev {
        script_path: std::sync::Arc<str>,
        inner: std::sync::Arc<parking_lot::RwLock<(Option<std::time::SystemTime>, std::sync::Arc<rhp::EngineState>)>>,
    },
}

impl ServerStateProvider {
    fn get_state(&self) -> std::sync::Arc<rhp::EngineState> {
        match self {
            Self::Static(state) => std::sync::Arc::clone(state),
            Self::Dev { script_path, inner } => {
                if let Ok(Some(mtime)) = std::fs::metadata(script_path.as_ref()).map(|m| m.modified().ok()) {
                    let needs_reload = {
                        let guard = inner.read();
                        guard.0 != Some(mtime)
                    };
                    if needs_reload {
                        if let Ok(new_state) = boot_server_state(script_path.as_ref()) {
                            let mut guard = inner.write();
                            guard.0 = Some(mtime);
                            guard.1 = std::sync::Arc::clone(&new_state);
                            return new_state;
                        }
                    }
                }
                std::sync::Arc::clone(&inner.read().1)
            }
        }
    }
}

/// Launch HTTP server serving an RHP application (multi-threaded Tokio + HTTP/1.1 Keep-Alive).
fn start_server(script_path: &str, host: &str, port: u16, mode: Option<RunMode>) {
    let telemetry_mode = rhp::telemetry::resolve_telemetry_mode(Some(Path::new(script_path)));
    rhp::telemetry::set_telemetry_mode(telemetry_mode);

    let addr = format!("{}:{}", host, port);
    let is_dev_mode = matches!(mode, Some(RunMode::Dev { .. }));
    let jit_enabled = match mode {
        Some(RunMode::Dev { .. }) => false,
        Some(RunMode::Build { jit_enabled, .. }) => jit_enabled,
        None => true,
    };
    let mut initial_state = match boot_server_state(script_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error booting server application: {}", e);
            process::exit(1);
        }
    };
    if let Some(state_mut) = std::sync::Arc::get_mut(&mut initial_state) {
        state_mut.jit_enabled = jit_enabled;
    }

    let state_provider = if is_dev_mode {
        let mtime = std::fs::metadata(script_path).and_then(|m| m.modified()).ok();
        ServerStateProvider::Dev {
            script_path: std::sync::Arc::from(script_path),
            inner: std::sync::Arc::new(parking_lot::RwLock::new((mtime, initial_state))),
        }
    } else {
        ServerStateProvider::Static(initial_state)
    };

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    let title = match mode {
        Some(RunMode::Dev { .. }) => "🚀 RHP Development Server (Dev Mode)",
        Some(RunMode::Build { .. }) => "🚀 RHP Production Server (Build Mode + JIT)",
        None => "🚀 RHP High-Performance Web Server",
    };

    let script_arc: std::sync::Arc<str> = std::sync::Arc::from(script_path);
    let host_arc: std::sync::Arc<str> = std::sync::Arc::from(host);
    let parent_dir = Path::new(script_path).parent().unwrap_or(Path::new("."));
    let static_files = std::sync::Arc::new(build_static_file_index(parent_dir));

    println!("=======================================================================");
    println!("{}", title);
    println!("📡 Listening on: http://{}", addr);
    println!("📂 Serving application: {}", script_arc);
    println!("⚙️  Workers: {} threads (Thread-Per-Core SO_REUSEPORT + LocalSet + Precompiled State)", workers);
    println!("⚡ Reactive UI: HTMX + Alpine.js");
    println!("⌨️  Press Ctrl+C to terminate the server.");
    println!("=======================================================================");

    // Try thread-per-core SO_REUSEPORT listeners first (eliminates cross-thread accept/spawn_blocking hops).
    if let Ok(first_listener) = bind_reuseport_std_listener(&addr) {
        let mut handles = Vec::with_capacity(workers.saturating_sub(1));
        for worker_id in 1..workers {
            let listener_res = bind_reuseport_std_listener(&addr);
            let script = std::sync::Arc::clone(&script_arc);
            let host_ref = std::sync::Arc::clone(&host_arc);
            let provider = state_provider.clone();
            let static_idx = std::sync::Arc::clone(&static_files);
            let addr_clone = addr.clone();
            let handle = std::thread::Builder::new()
                .name(format!("rhp-worker-{}", worker_id))
                .spawn(move || {
                    let std_listener = match listener_res {
                        Ok(l) => l,
                        Err(e) => {
                            eprintln!("Worker {} failed to bind {}: {}", worker_id, addr_clone, e);
                            return;
                        }
                    };
                    run_worker_localset(
                        std_listener,
                        script,
                        host_ref,
                        port,
                        provider,
                        static_idx,
                        worker_id,
                    );
                });
            if let Ok(h) = handle {
                handles.push(h);
            }
        }

        run_worker_localset(
            first_listener,
            script_arc,
            host_arc,
            port,
            state_provider,
            static_files,
            0,
        );
        for h in handles {
            let _ = h.join();
        }
        return;
    }

    // Fallback for platforms without SO_REUSEPORT: accept on a single runtime and
    // dispatch accepted streams round-robin to per-worker LocalSet threads.
    let mut worker_txs = Vec::with_capacity(workers);
    let mut handles = Vec::with_capacity(workers);
    for worker_id in 0..workers {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<tokio::net::TcpStream>();
        worker_txs.push(tx);
        let script = std::sync::Arc::clone(&script_arc);
        let host_ref = std::sync::Arc::clone(&host_arc);
        let provider = state_provider.clone();
        let static_idx = std::sync::Arc::clone(&static_files);
        let handle = std::thread::Builder::new()
            .name(format!("rhp-worker-{}", worker_id))
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("Failed to build worker Tokio current_thread runtime");
                let local = tokio::task::LocalSet::new();
                local.block_on(&rt, async move {
                    while let Some(stream) = rx.recv().await {
                        let s = std::sync::Arc::clone(&script);
                        let h = std::sync::Arc::clone(&host_ref);
                        let p = provider.clone();
                        let st = std::sync::Arc::clone(&static_idx);
                        tokio::task::spawn_local(async move {
                            serve_http_connection_async(stream, s, h, port, p, st, worker_id).await;
                        });
                    }
                });
            });
        if let Ok(h) = handle {
            handles.push(h);
        }
    }

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Error initializing accept runtime: {}", e);
            process::exit(1);
        }
    };
    let mut next_worker_id = 0usize;

    rt.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(&addr).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("Error binding server to {}: {}", addr, e);
                process::exit(1);
            }
        };

        loop {
            let (stream, _) = match listener.accept().await {
                Ok(conn) => conn,
                Err(_) => continue,
            };
            let _ = stream.set_nodelay(true);
            let idx = next_worker_id % worker_txs.len();
            next_worker_id = next_worker_id.wrapping_add(1);
            let _ = worker_txs[idx].send(stream);
        }
    });
}

fn run_worker_localset(
    std_listener: std::net::TcpListener,
    script_arc: std::sync::Arc<str>,
    host_arc: std::sync::Arc<str>,
    port: u16,
    state_provider: ServerStateProvider,
    static_files: std::sync::Arc<rhp::collections::FxHashSet<String>>,
    worker_id: usize,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed to build worker Tokio current_thread runtime");
    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async move {
        let listener = match tokio::net::TcpListener::from_std(std_listener) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("Worker {} failed to adopt listener: {}", worker_id, e);
                return;
            }
        };

        loop {
            let (stream, _) = match listener.accept().await {
                Ok(conn) => conn,
                Err(_) => continue,
            };
            let _ = stream.set_nodelay(true);

            let script = std::sync::Arc::clone(&script_arc);
            let host_ref = std::sync::Arc::clone(&host_arc);
            let provider = state_provider.clone();
            let static_idx = std::sync::Arc::clone(&static_files);

            tokio::task::spawn_local(async move {
                serve_http_connection_async(stream, script, host_ref, port, provider, static_idx, worker_id).await;
            });
        }
    });
}

fn build_static_file_index(root: &Path) -> rhp::collections::FxHashSet<String> {
    fn walk(base: &Path, dir: &Path, depth: usize, out: &mut rhp::collections::FxHashSet<String>) {
        if depth > 4 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || name_str == "target" || name_str == "node_modules" {
                continue;
            }
            if path.is_dir() {
                walk(base, &path, depth + 1, out);
            } else if path.is_file() && !name_str.ends_with(".rhp") {
                if let Ok(rel) = path.strip_prefix(base) {
                    out.insert(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let mut set = rhp::collections::FxHashSet::default();
    walk(root, root, 0, &mut set);
    set
}

#[cfg(unix)]
fn bind_reuseport_std_listener(addr: &str) -> std::io::Result<std::net::TcpListener> {
    use std::net::ToSocketAddrs;
    use std::os::unix::io::FromRawFd;

    let sock_addr = addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid bind address"))?;

    let domain = match sock_addr {
        std::net::SocketAddr::V4(_) => libc::AF_INET,
        std::net::SocketAddr::V6(_) => libc::AF_INET6,
    };

    unsafe {
        let fd = libc::socket(domain, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }

        let opt: libc::c_int = 1;
        if libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            &opt as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        ) != 0
        {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }

        if libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEPORT,
            &opt as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        ) != 0
        {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }

        let bind_res = match sock_addr {
            std::net::SocketAddr::V4(v4) => {
                let raw = libc::sockaddr_in {
                    sin_family: libc::AF_INET as libc::sa_family_t,
                    sin_port: v4.port().to_be(),
                    sin_addr: libc::in_addr {
                        s_addr: u32::from_ne_bytes(v4.ip().octets()),
                    },
                    sin_zero: [0; 8],
                    #[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
                    sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
                };
                libc::bind(
                    fd,
                    &raw as *const libc::sockaddr_in as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            }
            std::net::SocketAddr::V6(v6) => {
                let raw = libc::sockaddr_in6 {
                    sin6_family: libc::AF_INET6 as libc::sa_family_t,
                    sin6_port: v6.port().to_be(),
                    sin6_flowinfo: v6.flowinfo(),
                    sin6_addr: libc::in6_addr {
                        s6_addr: v6.ip().octets(),
                    },
                    sin6_scope_id: v6.scope_id(),
                    #[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
                    sin6_len: std::mem::size_of::<libc::sockaddr_in6>() as u8,
                };
                libc::bind(
                    fd,
                    &raw as *const libc::sockaddr_in6 as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                )
            }
        };

        if bind_res != 0 {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }

        if libc::listen(fd, 1024) != 0 {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }

        let listener = std::net::TcpListener::from_raw_fd(fd);
        listener.set_nonblocking(true)?;
        Ok(listener)
    }
}

#[cfg(not(unix))]
fn bind_reuseport_std_listener(_addr: &str) -> std::io::Result<std::net::TcpListener> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "SO_REUSEPORT is only supported on Unix",
    ))
}

/// Handle `rhp serve [PATH] [--port PORT] [--host HOST]`
fn handle_serve(sub_args: &[String]) {
    let mut port: u16 = 8080;
    let mut host = "127.0.0.1".to_string();
    let mut custom_path: Option<String> = None;
    let mut env_mode = "development".to_string();

    let mut iter = sub_args.iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            println!(
                concat!(
                    "rhp serve [PATH] [OPTIONS]\n\n",
                    "Starts an HTTP server to run RHP web applications.\n\n",
                    "OPTIONS:\n",
                    "    PATH               Script file to serve (default: 'examples/todo/app.rhp' or 'index.rhp')\n",
                    "    --port, -p <PORT>  Port to listen on (default: 8080)\n",
                    "    --host <HOST>      Host interface to bind (default: 127.0.0.1)\n",
                    "    --mode, -m <MODE>  Environment mode (default: 'development')\n",
                    "    --help, -h         Show this help message\n"
                )
            );
            process::exit(0);
        } else if let Some(val) = arg.strip_prefix("--port=") {
            port = val.parse().unwrap_or(8080);
        } else if arg == "--port" || arg == "-p" {
            if let Some(next_val) = iter.next() {
                port = next_val.parse().unwrap_or(8080);
            }
        } else if let Some(val) = arg.strip_prefix("--host=") {
            host = val.to_string();
        } else if arg == "--host" {
            if let Some(next_val) = iter.next() {
                host = next_val.clone();
            }
        } else if let Some(val) = arg.strip_prefix("--mode=") {
            env_mode = val.to_string();
        } else if arg == "--mode" || arg == "-m" {
            if let Some(next_val) = iter.next() {
                env_mode = next_val.clone();
            }
        } else if !arg.starts_with('-') && custom_path.is_none() {
            custom_path = Some(arg.clone());
        }
    }

    let script_path = custom_path.unwrap_or_else(|| {
        if Path::new("examples/todo/app.rhp").exists() {
            "examples/todo/app.rhp".to_string()
        } else if Path::new("index.rhp").exists() {
            "index.rhp".to_string()
        } else {
            "examples/todo/app.rhp".to_string()
        }
    });

    let target_file = Path::new(&script_path);
    let resolved_file = if target_file.is_dir() {
        if target_file.join("app.rhp").exists() {
            target_file.join("app.rhp")
        } else if target_file.join("index.rhp").exists() {
            target_file.join("index.rhp")
        } else {
            eprintln!("Error: Directory '{}' does not contain 'app.rhp' or 'index.rhp'.", script_path);
            process::exit(1);
        }
    } else if !target_file.exists() && Path::new("app.rhp").exists() {
        std::path::PathBuf::from("app.rhp")
    } else if !target_file.exists() {
        eprintln!("Error: Target script '{}' does not exist.", script_path);
        process::exit(1);
    } else {
        target_file.to_path_buf()
    };
    let script_path = resolved_file.to_string_lossy().to_string();

    let root_cwd = env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    rhp::runtime::env_store::init_env(Some(&resolved_file), &root_cwd, &env_mode);
    rhp::runtime::env_store::start_env_watcher();

    start_server(&script_path, &host, port, None);
}

/// Handle `rhp fpm [--listen ADDR_OR_SOCK] [--workers N] [--max-cache N]`
fn handle_fpm(sub_args: &[String]) {
    let mut config = rhp::runtime::FpmConfig::default();

    let mut iter = sub_args.iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            println!(
                concat!(
                    "rhp fpm [OPTIONS]\n\n",
                    "Starts the system-wide multi-tenant RHP FastCGI daemon (for Nginx / Apache shared hosting).\n\n",
                    "OPTIONS:\n",
                    "    --listen, -l <ADDR|SOCK>   TCP addr or Unix socket (default: '127.0.0.1:9000', e.g. 'unix:/run/rhp/rhp-fpm.sock')\n",
                    "    --workers, -w <N>          Number of worker threads (default: CPU count)\n",
                    "    --max-cache <N>            Max cached compiled scripts (default: 1024)\n",
                    "    --help, -h                 Show this help message\n"
                )
            );
            process::exit(0);
        } else if let Some(val) = arg.strip_prefix("--listen=") {
            config.listen = val.to_string();
        } else if arg == "--listen" || arg == "-l" {
            if let Some(next_val) = iter.next() {
                config.listen = next_val.clone();
            }
        } else if let Some(val) = arg.strip_prefix("--workers=") {
            if let Ok(n) = val.parse::<usize>() {
                config.workers = n.max(1);
            }
        } else if arg == "--workers" || arg == "-w" {
            if let Some(next_val) = iter.next() {
                if let Ok(n) = next_val.parse::<usize>() {
                    config.workers = n.max(1);
                }
            }
        } else if let Some(val) = arg.strip_prefix("--max-cache=") {
            if let Ok(n) = val.parse::<usize>() {
                config.max_cached_scripts = n.max(1);
            }
        } else if arg == "--max-cache" {
            if let Some(next_val) = iter.next() {
                if let Ok(n) = next_val.parse::<usize>() {
                    config.max_cached_scripts = n.max(1);
                }
            }
        }
    }

    if let Err(e) = rhp::runtime::run_fpm_server(config) {
        eprintln!("Error starting RHP-FPM: {}", e);
        process::exit(1);
    }
}

/// If vendor/autoload.rhp exists, automatically prepend it so package classes/functions are loaded.
fn resolve_autoloaded_source(script_path: &Path, raw_source: &str) -> String {
    if raw_source.contains("vendor/autoload") {
        return raw_source.to_string();
    }
    let candidates = [
        script_path.parent().map(|p| p.join("vendor/autoload.rhp")),
        Some(Path::new("vendor/autoload.rhp").to_path_buf()),
    ];
    for cand in candidates.into_iter().flatten() {
        if cand.exists() {
            if let Ok(autoload_code) = std::fs::read_to_string(&cand) {
                return format!("{}\n\n{}", autoload_code, raw_source);
            }
        }
    }
    raw_source.to_string()
}

#[inline]
fn find_http_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some((i, 2));
        }
        if i + 3 < buf.len()
            && buf[i] == b'\r'
            && buf[i + 1] == b'\n'
            && buf[i + 2] == b'\r'
            && buf[i + 3] == b'\n'
        {
            return Some((i, 4));
        }
        i += 1;
    }
    None
}

async fn serve_http_connection_async(
    mut stream: tokio::net::TcpStream,
    script_path: std::sync::Arc<str>,
    host: std::sync::Arc<str>,
    port: u16,
    state_provider: ServerStateProvider,
    static_files: std::sync::Arc<rhp::collections::FxHashSet<String>>,
    worker_id: usize,
) {
    use std::io::Write as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut read_buf: Vec<u8> = Vec::with_capacity(8192);
    let mut read_pos: usize = 0;
    let mut tmp = [0u8; 4096];
    let mut resp_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut header_ranges: Vec<((usize, usize), (usize, usize))> = Vec::with_capacity(16);
    let mut port_itoa = [0u8; 8];
    let port_str = {
        let mut n = port;
        let mut idx = port_itoa.len();
        if n == 0 {
            idx -= 1;
            port_itoa[idx] = b'0';
        } else {
            while n > 0 {
                idx -= 1;
                port_itoa[idx] = b'0' + (n % 10) as u8;
                n /= 10;
            }
        }
        std::str::from_utf8(&port_itoa[idx..]).unwrap_or("8080")
    };
    let is_dev_mode = matches!(state_provider, ServerStateProvider::Dev { .. });
    let parent_dir = Path::new(script_path.as_ref()).parent().unwrap_or(Path::new("."));

    loop {
        if read_pos > 0 && (read_pos >= 32 * 1024 || read_buf.len() >= 64 * 1024) {
            let rem = read_buf.len() - read_pos;
            read_buf.copy_within(read_pos.., 0);
            read_buf.truncate(rem);
            read_pos = 0;
        }

        // Read until we have the full HTTP header block
        let (header_end, sep_len) = loop {
            if let Some((rel_end, sep_len)) = find_http_header_end(&read_buf[read_pos..]) {
                break (read_pos + rel_end, sep_len);
            }
            match stream.read(&mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    read_buf.extend_from_slice(&tmp[..n]);
                    if read_buf.len() - read_pos > 64 * 1024 {
                        return;
                    }
                }
            }
        };

        let body_start = header_end + sep_len;
        let header_str = match std::str::from_utf8(&read_buf[read_pos..header_end]) {
            Ok(s) => s,
            Err(_) => return,
        };

        // Parse request line + headers zero-copy from header_str (single pass)
        let base_ptr = header_str.as_ptr() as usize;
        let mut lines = header_str.split('\n');
        let req_line = match lines.next() {
            Some(l) => l.trim_end_matches('\r'),
            None => return,
        };
        let mut parts = req_line.split_ascii_whitespace();
        let method_str = match parts.next() {
            Some(m) => m,
            None => return,
        };
        let full_uri_str = match parts.next() {
            Some(u) => u,
            None => return,
        };
        let method_range = {
            let s = method_str.as_ptr() as usize - base_ptr;
            (s, s + method_str.len())
        };
        let uri_range = {
            let s = full_uri_str.as_ptr() as usize - base_ptr;
            (s, s + full_uri_str.len())
        };
        let http_version = parts.next().unwrap_or("HTTP/1.1");
        let is_http_1_0 = http_version.eq_ignore_ascii_case("HTTP/1.0");

        let mut content_length: usize = 0;
        let mut conn_close = false;
        let mut conn_keep_alive = false;
        let mut is_ws_upgrade = false;
        let mut ws_key: Option<&str> = None;

        header_ranges.clear();
        for raw_line in lines {
            let trimmed = raw_line.trim_end_matches('\r').trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                let key = k.trim();
                let val = v.trim();
                if key.eq_ignore_ascii_case("content-length") {
                    content_length = val.parse().unwrap_or(0);
                } else if key.eq_ignore_ascii_case("connection") {
                    if val.eq_ignore_ascii_case("close") {
                        conn_close = true;
                    } else if val.eq_ignore_ascii_case("keep-alive") {
                        conn_keep_alive = true;
                    }
                } else if key.eq_ignore_ascii_case("upgrade") && val.eq_ignore_ascii_case("websocket") {
                    is_ws_upgrade = true;
                } else if key.eq_ignore_ascii_case("sec-websocket-key") {
                    ws_key = Some(val);
                }
                let ks = key.as_ptr() as usize - base_ptr;
                let ke = ks + key.len();
                let vs = val.as_ptr() as usize - base_ptr;
                let ve = vs + val.len();
                header_ranges.push(((ks, ke), (vs, ve)));
            }
        }

        let keep_alive = if is_http_1_0 {
            conn_keep_alive && !conn_close
        } else {
            !conn_close
        };
        let conn_header_val = if keep_alive { "keep-alive" } else { "close" };

        // RFC 6455 WebSocket Upgrade Pipeline
        if is_ws_upgrade {
            if let Some(sec_ws_key) = ws_key {
                let accept_key = rhp::compute_sec_websocket_accept(sec_ws_key);
                let upgrade_resp = rhp::build_upgrade_response(&accept_key);
                let _ = stream.write_all(upgrade_resp.as_bytes()).await;
                let _ = stream.flush().await;

                if let Ok(mut std_stream) = stream.into_std() {
                    let _ = std_stream.set_nonblocking(false);
                    let conn_id = rhp::next_connection_id();
                    let hub = rhp::get_websocket_hub();
                    if let Ok(cloned) = std_stream.try_clone() {
                        let sender = std::sync::Arc::new(rhp::QueuedWebSocketSender::new(conn_id, cloned));
                        hub.register(conn_id, sender);
                    }
                    let script_owned = script_path.to_string();
                    let _ = tokio::task::spawn_blocking(move || {
                        handle_main_websocket_session(&mut std_stream, conn_id, &script_owned);
                        hub.unregister(conn_id);
                    })
                    .await;
                }
                return;
            }
        }

        let total_len = body_start + content_length;
        while read_buf.len() < total_len {
            let need = total_len - read_buf.len();
            let read_n = need.min(tmp.len());
            match stream.read(&mut tmp[..read_n]).await {
                Ok(0) | Err(_) => return,
                Ok(n) => read_buf.extend_from_slice(&tmp[..n]),
            }
        }

        // Re-borrow slices from read_buf[read_pos..header_end] using pre-parsed byte ranges
        let header_str = match std::str::from_utf8(&read_buf[read_pos..header_end]) {
            Ok(s) => s,
            Err(_) => return,
        };
        let method = &header_str[method_range.0..method_range.1];
        let full_uri = &header_str[uri_range.0..uri_range.1];
        let (path, query_str) = match full_uri.split_once('?') {
            Some((p, q)) => (p, q),
            None => (full_uri, ""),
        };

        if rhp::telemetry::is_metrics_enabled() && method == "GET" && path == "/metrics" {
            let body = rhp::telemetry::render_metrics_json();
            resp_buf.clear();
            let _ = write!(
                resp_buf,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: {}\r\n\r\n{}",
                body.len(),
                conn_header_val,
                body
            );
            if stream.write_all(&resp_buf).await.is_err() {
                return;
            }
            if !keep_alive {
                return;
            }
            if total_len >= read_buf.len() {
                read_buf.clear();
                read_pos = 0;
            } else {
                read_pos = total_len;
            }
            continue;
        }

        // Static file serving: O(1) in-memory lookup (zero stat() syscalls in production/build mode)
        let clean_path = path.trim_start_matches('/');
        let is_static = if path == "/" || path.is_empty() || clean_path.ends_with(".rhp") {
            false
        } else if static_files.contains(clean_path) {
            true
        } else if is_dev_mode {
            parent_dir.join(clean_path).is_file()
        } else {
            false
        };

        if is_static {
            let static_file = parent_dir.join(clean_path);
            if let Ok(contents) = tokio::fs::read(&static_file).await {
                let mime = match static_file.extension().and_then(|e| e.to_str()) {
                    Some("json") => "application/json; charset=utf-8",
                    Some("html") => "text/html; charset=utf-8",
                    Some("css") => "text/css; charset=utf-8",
                    Some("js") => "application/javascript; charset=utf-8",
                    _ => "application/octet-stream",
                };

                resp_buf.clear();
                let _ = write!(
                    resp_buf,
                    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: {}\r\n\r\n",
                    mime,
                    contents.len(),
                    conn_header_val
                );
                resp_buf.extend_from_slice(&contents);
                if stream.write_all(&resp_buf).await.is_err() {
                    return;
                }
                if !keep_alive {
                    return;
                }
                if total_len >= read_buf.len() {
                    read_buf.clear();
                    read_pos = 0;
                } else {
                    read_pos = total_len;
                }
                continue;
            }
        }

        let resp = {
            let mut header_slices: smallvec::SmallVec<[(&str, &str); 16]> =
                smallvec::SmallVec::with_capacity(header_ranges.len());
            for &((ks, ke), (vs, ve)) in &header_ranges {
                header_slices.push((&header_str[ks..ke], &header_str[vs..ve]));
            }
            let body_bytes = &read_buf[body_start..total_len];
            let fast_req = rhp::FastHttpRequest {
                method,
                full_uri,
                path,
                query_str,
                host: host.as_ref(),
                port_str,
                headers: &header_slices,
                body: body_bytes,
            };

            let state = state_provider.get_state();
            rhp::execute_http_request_async(state, &fast_req, worker_id).await
        };

        resp_buf.clear();
        if resp.is_success {
            let conn_bytes: &[u8] = if keep_alive {
                b"keep-alive\r\n\r\n"
            } else {
                b"close\r\n\r\n"
            };
            if resp.status_code == 200
                && resp.headers.len() == 1
                && resp.headers[0].0.eq_ignore_ascii_case("content-type")
                && resp.headers[0].1 == "application/json; charset=utf-8"
            {
                resp_buf.extend_from_slice(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: ",
                );
                push_usize_bytes(&mut resp_buf, resp.body.len());
                resp_buf.extend_from_slice(b"\r\nConnection: ");
                resp_buf.extend_from_slice(conn_bytes);
                resp_buf.extend_from_slice(resp.body.as_bytes());
            } else {
                if resp.status_code == 200 {
                    resp_buf.extend_from_slice(b"HTTP/1.1 200 OK\r\n");
                } else {
                    let status_reason = rhp::http_status_reason(resp.status_code);
                    resp_buf.extend_from_slice(b"HTTP/1.1 ");
                    push_usize_bytes(&mut resp_buf, resp.status_code as usize);
                    resp_buf.push(b' ');
                    resp_buf.extend_from_slice(status_reason.as_bytes());
                    resp_buf.extend_from_slice(b"\r\n");
                }
                let mut has_content_type = false;
                for (k, v) in &resp.headers {
                    if k.eq_ignore_ascii_case("content-type") {
                        has_content_type = true;
                    }
                    resp_buf.extend_from_slice(k.as_bytes());
                    resp_buf.extend_from_slice(b": ");
                    resp_buf.extend_from_slice(v.as_bytes());
                    resp_buf.extend_from_slice(b"\r\n");
                }
                if !has_content_type {
                    let trimmed = resp.body.trim_start();
                    let ct: &[u8] = if trimmed.starts_with('{') || trimmed.starts_with('[') {
                        b"Content-Type: application/json; charset=utf-8\r\n"
                    } else {
                        b"Content-Type: text/html; charset=utf-8\r\n"
                    };
                    resp_buf.extend_from_slice(ct);
                }
                resp_buf.extend_from_slice(b"Content-Length: ");
                push_usize_bytes(&mut resp_buf, resp.body.len());
                resp_buf.extend_from_slice(b"\r\nConnection: ");
                resp_buf.extend_from_slice(conn_bytes);
                resp_buf.extend_from_slice(resp.body.as_bytes());
            }
        } else {
            let err_msg = resp.error.as_deref().unwrap_or("Unknown runtime error");
            let err_body = format!("<h1>500 Server Error</h1><pre>{}</pre>", err_msg);
            resp_buf.extend_from_slice(
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: ",
            );
            push_usize_bytes(&mut resp_buf, err_body.len());
            resp_buf.extend_from_slice(b"\r\nConnection: ");
            resp_buf.extend_from_slice(conn_header_val.as_bytes());
            resp_buf.extend_from_slice(b"\r\n\r\n");
            resp_buf.extend_from_slice(err_body.as_bytes());
        }

        if stream.write_all(&resp_buf).await.is_err() {
            return;
        }
        if !keep_alive {
            return;
        }
        if total_len >= read_buf.len() {
            read_buf.clear();
            read_pos = 0;
        } else {
            read_pos = total_len;
        }
    }
}

const HTTP_DEC_DIGITS_LUT: &[u8; 200] = b"\
    0001020304050607080910111213141516171819\
    2021222324252627282930313233343536373839\
    4041424344454647484950515253545556575859\
    6061626364656667686970717273747576777879\
    8081828384858687888990919293949596979899";

#[inline]
fn push_usize_bytes(out: &mut Vec<u8>, mut v: usize) {
    if v == 0 {
        out.push(b'0');
        return;
    }
    let mut buf = [0u8; 24];
    let mut idx = buf.len();
    while v >= 100 {
        let rem = (v % 100) * 2;
        v /= 100;
        idx -= 2;
        buf[idx] = HTTP_DEC_DIGITS_LUT[rem];
        buf[idx + 1] = HTTP_DEC_DIGITS_LUT[rem + 1];
    }
    if v >= 10 {
        let rem = v * 2;
        idx -= 2;
        buf[idx] = HTTP_DEC_DIGITS_LUT[rem];
        buf[idx + 1] = HTTP_DEC_DIGITS_LUT[rem + 1];
    } else {
        idx -= 1;
        buf[idx] = b'0' + v as u8;
    }
    out.extend_from_slice(&buf[idx..]);
}

/// Handle an active WebSocket session in the standalone/dev server.
fn handle_main_websocket_session(
    stream: &mut std::net::TcpStream,
    conn_id: u64,
    script_path: &str,
) {
    let mut assembler = rhp::MessageAssembler::new();

    loop {
        match rhp::read_client_frame(stream) {
            Ok(frame) => match assembler.process_frame(frame) {
                Ok(Some(msg)) => match msg.opcode {
                    rhp::WebSocketOpcode::Ping => {
                        let _ = rhp::write_pong(stream, &msg.payload);
                    }
                    rhp::WebSocketOpcode::Pong => {}
                    rhp::WebSocketOpcode::Close => {
                        let frame = rhp::WebSocketFrame {
                            opcode: rhp::WebSocketOpcode::Close,
                            fin: true,
                            payload: msg.payload,
                        };
                        let (code_opt, reason) = frame.close_code_and_reason();
                        let code = code_opt.unwrap_or(1000);
                        let _ = rhp::write_close(stream, code, &reason);
                        break;
                    }
                    rhp::WebSocketOpcode::Text | rhp::WebSocketOpcode::Binary => {
                        let msg_text = String::from_utf8_lossy(&msg.payload).into_owned();

                        // If an RHP script is provided and can be read, invoke it with the WebSocket message
                        if let Ok(raw_source) = std::fs::read_to_string(script_path) {
                            let source = resolve_autoloaded_source(Path::new(script_path), &raw_source);
                            let mut req = rhp::WorkerRequest::new(&source);
                            req = req
                                .with_server("REQUEST_METHOD", "WEBSOCKET")
                                .with_server("HTTP_UPGRADE", "websocket")
                                .with_server("WEBSOCKET_MESSAGE", &msg_text)
                                .with_server("WEBSOCKET_CONN_ID", &conn_id.to_string())
                                .with_post("message", rhp::FrozenValue::from_php_value(&rhp::PhpValue::string(&msg_text)))
                                .with_post("conn_id", rhp::FrozenValue::from_php_value(&rhp::PhpValue::Int(conn_id as i64)));

                            let canonical_path = std::fs::canonicalize(script_path)
                                .unwrap_or_else(|_| std::path::PathBuf::from(script_path))
                                .to_string_lossy()
                                .to_string();

                            if let Ok(state) = rhp::ParentProcess::boot_with_path(&source, &canonical_path) {
                                let resp = rhp::execute_isolated_request(&state, &req, 0);
                                let out = resp.output();
                                if !out.is_empty() {
                                    let _ = rhp::write_text(stream, out);
                                }
                            }
                        } else {
                            // Fallback: Echo message
                            let reply = format!("{{\"event\":\"echo\",\"message\":{}}}", serde_json::to_string(&msg_text).unwrap_or_default());
                            let _ = rhp::write_text(stream, &reply);
                        }
                    }
                    _ => {}
                },
                Ok(None) => {
                    // Frame buffered in assembler, waiting for more fragments
                }
                Err(e) => {
                    let code = e.close_code();
                    let reason = e.to_string();
                    let _ = rhp::write_close(stream, code, &reason);
                    break;
                }
            },
            Err(e) => {
                let code = e.close_code();
                if e.is_protocol_error() {
                    let _ = rhp::write_close(stream, code, "Protocol violation");
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_script_target_defaults_to_index_rhp() {
        let args: Vec<String> = vec![];
        assert_eq!(parse_script_target(&args).unwrap(), "index.rhp");
    }

    #[test]
    fn test_parse_script_target_file_flag_equals() {
        let args = vec!["--file=/your-path/index.rhp".to_string()];
        assert_eq!(parse_script_target(&args).unwrap(), "/your-path/index.rhp");

        let args_quoted = vec!["--file=\"/your-path/index.rhp\"".to_string()];
        assert_eq!(parse_script_target(&args_quoted).unwrap(), "/your-path/index.rhp");

        let args_single_quoted = vec!["--file='index.rhp'".to_string()];
        assert_eq!(parse_script_target(&args_single_quoted).unwrap(), "index.rhp");
    }

    #[test]
    fn test_parse_script_target_file_flag_space() {
        let args = vec!["--file".to_string(), "/your-path/index.rhp".to_string()];
        assert_eq!(parse_script_target(&args).unwrap(), "/your-path/index.rhp");
    }

    #[test]
    fn test_parse_script_target_f_flag() {
        let args = vec!["-f".to_string(), "app.rhp".to_string()];
        assert_eq!(parse_script_target(&args).unwrap(), "app.rhp");

        let args2 = vec!["-f=app.rhp".to_string()];
        assert_eq!(parse_script_target(&args2).unwrap(), "app.rhp");
    }

    #[test]
    fn test_parse_script_target_positional() {
        let args = vec!["custom.rhp".to_string()];
        assert_eq!(parse_script_target(&args).unwrap(), "custom.rhp");
    }

    #[test]
    fn test_parse_script_target_file_flag_precedence_over_positional() {
        let args = vec!["positional.rhp".to_string(), "--file=flag.rhp".to_string()];
        assert_eq!(parse_script_target(&args).unwrap(), "flag.rhp");
    }

    #[test]
    fn test_parse_script_target_empty_file_flag_errors() {
        let args = vec!["--file=".to_string()];
        assert!(parse_script_target(&args).is_err());

        let args2 = vec!["--file".to_string()];
        assert!(parse_script_target(&args2).is_err());
    }
}

