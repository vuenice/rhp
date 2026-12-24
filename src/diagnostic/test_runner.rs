//! Colocated `test "name" { ... }` runner (`rhp test [--json]`).
//!
//! Discovers `StmtKind::Test` blocks in `.rhp` files, executes each test in isolation
//! alongside the file's declarations, and emits human or structured JSON results.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;

use crate::ast::stmt::{Stmt, StmtKind};
use crate::ast::Program;
use crate::ir::lower::IrLowerer;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::type_system::TypeChecker;
use crate::vm::VM;

#[derive(Debug, Clone, Serialize)]
pub struct TestCaseResult {
    pub file: String,
    pub name: String,
    pub line: usize,
    pub status: String,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TestSuiteReport {
    pub passed: usize,
    pub failed: usize,
    pub total: usize,
    pub duration_ms: u64,
    pub tests: Vec<TestCaseResult>,
}

fn collect_rhp_files_tests(dir: &Path, collected: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') || name == "target" || name == "vendor" || name == "node_modules" {
                continue;
            }
            if path.is_dir() {
                collect_rhp_files_tests(&path, collected);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rhp") {
                collected.push(path);
            }
        }
    }
}

fn is_declaration_stmt(stmt: &Stmt<'_>) -> bool {
    matches!(
        stmt.kind,
        StmtKind::FunctionDecl(_)
            | StmtKind::ClassDecl(_)
            | StmtKind::InterfaceDecl(_)
            | StmtKind::TraitDecl(_)
            | StmtKind::EnumDecl(_)
            | StmtKind::StructDecl(_)
            | StmtKind::Namespace { .. }
            | StmtKind::Use(_)
            | StmtKind::PackageImport { .. }
            | StmtKind::Const(_)
    )
}

fn execute_single_test(
    decls: &[Stmt<'_>],
    test_body: &[Stmt<'_>],
    program_span: crate::lexer::span::Span,
) -> Result<(), String> {
    let mut statements = Vec::with_capacity(decls.len() + test_body.len());
    statements.extend(decls.iter().cloned());
    statements.extend(test_body.iter().cloned());

    let test_program = Program::new(statements, program_span);
    let type_info = TypeChecker::new()
        .check_program(&test_program)
        .map_err(|e| e.to_string())?;
    let module = IrLowerer::new(Some(&type_info))
        .lower_program(&test_program)
        .map_err(|e| e.to_string())?;
    let mut vm = VM::new(module, false).with_type_hierarchy(type_info.hierarchy);
    vm.run().map_err(|e| e.to_string())?;
    Ok(())
}

/// Run all colocated `test "name" { ... }` blocks in `target` (file or directory).
pub fn run_tests_path(target: &Path) -> Result<TestSuiteReport, std::io::Error> {
    let suite_start = Instant::now();
    let mut paths = Vec::new();
    if target.is_file() {
        paths.push(target.to_path_buf());
    } else if target.is_dir() {
        collect_rhp_files_tests(target, &mut paths);
        paths.sort();
    } else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Path '{}' does not exist", target.display()),
        ));
    }

    let mut tests = Vec::new();
    let mut passed = 0usize;
    let mut failed = 0usize;

    for path in paths {
        let file_str = path.to_string_lossy().to_string();
        let source = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                failed += 1;
                tests.push(TestCaseResult {
                    file: file_str,
                    name: "<read>".to_string(),
                    line: 1,
                    status: "fail".to_string(),
                    duration_ms: 0,
                    error: Some(e.to_string()),
                });
                continue;
            }
        };

        let tokens = match Lexer::tokenize_with_file_id(&source, 0) {
            Ok(t) => t,
            Err(e) => {
                failed += 1;
                tests.push(TestCaseResult {
                    file: file_str,
                    name: "<lex>".to_string(),
                    line: 1,
                    status: "fail".to_string(),
                    duration_ms: 0,
                    error: Some(e.to_string()),
                });
                continue;
            }
        };

        let mut parser = Parser::new(tokens, 0).with_file_path(&file_str);
        let program = match parser.parse_program() {
            Ok(p) => p,
            Err(e) => {
                failed += 1;
                tests.push(TestCaseResult {
                    file: file_str,
                    name: "<parse>".to_string(),
                    line: e.span.line,
                    status: "fail".to_string(),
                    duration_ms: 0,
                    error: Some(e.to_string()),
                });
                continue;
            }
        };

        let mut decls = Vec::new();
        let mut test_blocks = Vec::new();
        for stmt in &program.statements {
            match &stmt.kind {
                StmtKind::Test { name, body } => {
                    test_blocks.push((name.clone(), stmt.span.line, body.as_slice()));
                }
                _ if is_declaration_stmt(stmt) => {
                    decls.push(stmt.clone());
                }
                _ => {}
            }
        }

        if test_blocks.is_empty() {
            continue;
        }

        for (name, line, body) in test_blocks {
            let t0 = Instant::now();
            match execute_single_test(&decls, body, program.span) {
                Ok(()) => {
                    passed += 1;
                    tests.push(TestCaseResult {
                        file: file_str.clone(),
                        name,
                        line,
                        status: "pass".to_string(),
                        duration_ms: t0.elapsed().as_millis() as u64,
                        error: None,
                    });
                }
                Err(err) => {
                    failed += 1;
                    tests.push(TestCaseResult {
                        file: file_str.clone(),
                        name,
                        line,
                        status: "fail".to_string(),
                        duration_ms: t0.elapsed().as_millis() as u64,
                        error: Some(err),
                    });
                }
            }
        }
    }

    Ok(TestSuiteReport {
        passed,
        failed,
        total: passed + failed,
        duration_ms: suite_start.elapsed().as_millis() as u64,
        tests,
    })
}
