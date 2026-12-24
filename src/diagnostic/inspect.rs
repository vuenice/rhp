//! Machine-readable codebase inspection (`rhp inspect --json`) for AI agents.
//!
//! Outputs a compact JSON summary of functions, classes, structs, interfaces,
//! enums, contracts (`#pure`, `#effects`, `#throws`), and colocated `test` blocks
//! so an agent can understand a project in a single call without reading every file.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::ast::stmt::StmtKind;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::type_system::contracts::{ContractEffectsInfo, ContractThrowsInfo};
use crate::type_system::{FunctionSignature, TypeChecker};

#[derive(Debug, Clone, Serialize)]
pub struct InspectParam {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_default: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectFunction {
    pub name: String,
    pub file: String,
    pub line: usize,
    pub params: Vec<InspectParam>,
    pub return_type: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_async: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pure: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub throws: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectProperty {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    pub visibility: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub readonly: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectType {
    pub name: String,
    pub kind: String,
    pub file: String,
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub implements: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<InspectProperty>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<InspectFunction>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectTest {
    pub name: String,
    pub file: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectError {
    pub file: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectReport {
    pub files: Vec<String>,
    pub functions: Vec<InspectFunction>,
    pub types: Vec<InspectType>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<InspectTest>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<InspectError>,
}

fn signature_to_inspect(sig: &FunctionSignature, file: &str) -> InspectFunction {
    let params = sig
        .params
        .iter()
        .map(|p| InspectParam {
            name: p.name.clone(),
            ty: p.rhp_type.to_string(),
            has_default: p.has_default,
        })
        .collect();

    let (pure, effects) = match sig.contract.as_ref().and_then(|c| c.effects.as_ref()) {
        Some(ContractEffectsInfo::Pure(_)) => (Some(true), Vec::new()),
        Some(ContractEffectsInfo::Effects(effs)) => (
            Some(false),
            effs.iter().map(|(e, _)| e.clone()).collect(),
        ),
        None => (None, Vec::new()),
    };

    let throws = match sig.contract.as_ref().and_then(|c| c.throws.as_ref()) {
        Some(ContractThrowsInfo::None(_)) => vec!["none".to_string()],
        Some(ContractThrowsInfo::Classes(cls)) => cls.iter().map(|(c, _)| c.clone()).collect(),
        None => Vec::new(),
    };

    InspectFunction {
        name: sig.name.clone(),
        file: file.to_string(),
        line: sig.span.line,
        params,
        return_type: sig.return_type.to_string(),
        is_async: sig.is_async,
        pure,
        effects,
        throws,
    }
}

fn collect_rhp_files_inspect(dir: &Path, collected: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') || name == "target" || name == "vendor" || name == "node_modules" {
                continue;
            }
            if path.is_dir() {
                collect_rhp_files_inspect(&path, collected);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rhp") {
                collected.push(path);
            }
        }
    }
}

/// Inspect a file or directory and return a structured [`InspectReport`].
pub fn inspect_path(target: &Path) -> Result<InspectReport, std::io::Error> {
    let mut paths = Vec::new();
    if target.is_file() {
        paths.push(target.to_path_buf());
    } else if target.is_dir() {
        collect_rhp_files_inspect(target, &mut paths);
        paths.sort();
    } else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Path '{}' does not exist", target.display()),
        ));
    }

    let mut report = InspectReport {
        files: Vec::new(),
        functions: Vec::new(),
        types: Vec::new(),
        tests: Vec::new(),
        errors: Vec::new(),
    };

    for path in paths {
        let file_str = path.to_string_lossy().to_string();
        report.files.push(file_str.clone());
        let Ok(source) = fs::read_to_string(&path) else {
            report.errors.push(InspectError {
                file: file_str,
                message: "Failed to read file".to_string(),
            });
            continue;
        };

        let tokens = match Lexer::tokenize_with_file_id(&source, 0) {
            Ok(t) => t,
            Err(e) => {
                report.errors.push(InspectError {
                    file: file_str,
                    message: e.to_string(),
                });
                continue;
            }
        };

        let mut parser = Parser::new(tokens, 0).with_file_path(&file_str);
        let program = match parser.parse_program() {
            Ok(p) => p,
            Err(e) => {
                report.errors.push(InspectError {
                    file: file_str,
                    message: e.to_string(),
                });
                continue;
            }
        };

        for stmt in &program.statements {
            if let StmtKind::Test { name, .. } = &stmt.kind {
                report.tests.push(InspectTest {
                    name: name.clone(),
                    file: file_str.clone(),
                    line: stmt.span.line,
                });
            }
        }

        let check_res = match TypeChecker::new().check_program(&program) {
            Ok(r) => r,
            Err(e) => {
                report.errors.push(InspectError {
                    file: file_str.clone(),
                    message: e.to_string(),
                });
                crate::type_system::TypeCheckResult::default()
            }
        };

        let mut fns: Vec<_> = check_res.functions.values().collect();
        fns.sort_by_key(|s| (s.span.line, &s.name));
        for sig in fns {
            report.functions.push(signature_to_inspect(sig, &file_str));
        }

        let mut structs: Vec<_> = check_res.hierarchy.structs.values().collect();
        structs.sort_by_key(|s| (s.span.line, &s.name));
        for s in structs {
            let props = s
                .fields
                .iter()
                .map(|f| InspectProperty {
                    name: f.name.clone(),
                    ty: f.ty.to_string(),
                    visibility: "public".to_string(),
                    readonly: true,
                })
                .collect();
            report.types.push(InspectType {
                name: s.name.clone(),
                kind: "struct".to_string(),
                file: file_str.clone(),
                line: s.span.line,
                extends: None,
                implements: Vec::new(),
                properties: props,
                methods: Vec::new(),
            });
        }

        let mut classes: Vec<_> = check_res.hierarchy.classes.values().collect();
        classes.sort_by_key(|c| (c.span.line, &c.name));
        for c in classes {
            let mut props: Vec<_> = c
                .properties
                .values()
                .map(|p| InspectProperty {
                    name: p.name.clone(),
                    ty: p.rhp_type.to_string(),
                    visibility: format!("{:?}", p.visibility).to_ascii_lowercase(),
                    readonly: p.is_readonly,
                })
                .collect();
            props.sort_by(|a, b| a.name.cmp(&b.name));

            let mut methods: Vec<_> = c
                .methods
                .values()
                .map(|m| signature_to_inspect(m, &file_str))
                .collect();
            methods.sort_by_key(|m| (m.line, m.name.clone()));

            report.types.push(InspectType {
                name: c.name.clone(),
                kind: "class".to_string(),
                file: file_str.clone(),
                line: c.span.line,
                extends: c.extends.clone(),
                implements: c.implements.clone(),
                properties: props,
                methods,
            });
        }

        let mut ifaces: Vec<_> = check_res.hierarchy.interfaces.values().collect();
        ifaces.sort_by_key(|i| (i.span.line, &i.name));
        for i in ifaces {
            let mut methods: Vec<_> = i
                .methods
                .values()
                .map(|m| signature_to_inspect(m, &file_str))
                .collect();
            methods.sort_by_key(|m| (m.line, m.name.clone()));
            report.types.push(InspectType {
                name: i.name.clone(),
                kind: "interface".to_string(),
                file: file_str.clone(),
                line: i.span.line,
                extends: None,
                implements: i.extends.clone(),
                properties: Vec::new(),
                methods,
            });
        }

        let mut enums: Vec<_> = check_res.hierarchy.enums.values().collect();
        enums.sort_by_key(|e| (e.span.line, &e.name));
        for e in enums {
            let mut methods: Vec<_> = e
                .methods
                .values()
                .map(|m| signature_to_inspect(m, &file_str))
                .collect();
            methods.sort_by_key(|m| (m.line, m.name.clone()));
            report.types.push(InspectType {
                name: e.name.clone(),
                kind: "enum".to_string(),
                file: file_str.clone(),
                line: e.span.line,
                extends: None,
                implements: e.implements.clone(),
                properties: Vec::new(),
                methods,
            });
        }
    }

    Ok(report)
}
