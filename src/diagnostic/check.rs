//! Compiler verification pass (`rhp check`) with cascading error recovery and suppression.

use std::fs;
use std::path::Path;

use crate::ast::Program;
use crate::lexer::{span::SourceFile, Lexer, Span};
use crate::lint::run_typecheck;
use crate::parser::{CombinatorStream, ParseError, Parser};

use super::{builder::DiagnosticBuilder, Diagnostic};

/// Default maximum errors per file to report before suppressing cascading noise.
pub const DEFAULT_MAX_ERRORS_PER_FILE: usize = 5;

/// Determines whether a file path or source content represents a Rade/HTML template.
pub fn is_template_file(file_name: &str, source: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".rade.rhp")
        || lower.ends_with(".rade")
        || lower.ends_with(".blade.php")
        || lower.ends_with(".blade.rhp")
        || lower.ends_with(".phtml")
    {
        return true;
    }
    crate::lint::is_php_view_template(source, file_name)
}

/// Check an in-memory RHP source string and return all discovered diagnostics.
///
/// Implements parser recovery and cascading error suppression up to `max_errors`.
pub fn check_source(source: &str, file_name: &str, max_errors: usize) -> Vec<Diagnostic> {
    if is_template_file(file_name, source) {
        return check_template_source(source, file_name, max_errors);
    }

    let mut diagnostics = Vec::new();
    let source_file = SourceFile::new(0, file_name, source);
    let builder = DiagnosticBuilder::new(&source_file);

    // 1. Lexing phase: token check
    let tokens = match Lexer::tokenize_with_file_id(source, 0) {
        Ok(toks) => toks,
        Err(lex_err) => {
            diagnostics.push(builder.from_lex_error(&lex_err));
            return diagnostics;
        }
    };

    // 2. Parsing phase with recovery and cascading suppression
    let mut stream = CombinatorStream::new(tokens, 0);
    stream.source = Some(source);
    let mut parser = Parser::new(stream.tokens.clone(), 0);
    parser = parser.with_file_path(file_name);

    let parsed_program: Option<Program<'_>> = match parser.parse_program() {
        Ok(prog) => Some(prog),
        Err(parse_err) => {
            diagnostics.push(builder.from_parse_error(&parse_err));

            // If an unclosed delimiter or fatal error occurred, attempt statement-level recovery
            let mut recovered_stream = CombinatorStream::new(stream.tokens, 0);
            recovered_stream.source = Some(source);
            recovered_stream.cursor = parse_err.span.end.min(recovered_stream.tokens.len());

            while !recovered_stream.is_eof() && diagnostics.len() < max_errors {
                recovered_stream.skip_php_tags();
                recovered_stream.skip_doc_comments();
                if recovered_stream.is_eof() {
                    break;
                }

                // Advance to next statement boundary (semicolon or closing brace)
                while !recovered_stream.is_eof() {
                    if let Some(tok) = recovered_stream.advance() {
                        if matches!(
                            tok.token,
                            crate::lexer::Token::SemiColon
                                | crate::lexer::Token::CloseBrace
                                | crate::lexer::Token::PhpClose
                        ) {
                            break;
                        }
                    }
                }

                if recovered_stream.is_eof() {
                    break;
                }

                // Attempt to parse next statement
                if let Err(followup_err) = recovered_stream.parse_stmt() {
                    let mut followup_diag = builder.from_parse_error(&followup_err);
                    // Mark as potentially caused by initial syntax error
                    if let Some(first_diag) = diagnostics.first().cloned() {
                        followup_diag.caused_by = Some(Box::new(first_diag));
                    }
                    diagnostics.push(followup_diag);
                }
            }

            None
        }
    };

    // 3. Typecheck & boundary verification phase (if parsing succeeded)
    if parsed_program.is_some() {
        let issues = run_typecheck(source, file_name);
        for issue in issues {
            if diagnostics.len() >= max_errors {
                break;
            }
            diagnostics.push(builder.from_issue(&issue));
        }
    }

    // 4. Sort diagnostics in source order
    diagnostics.sort_by_key(|d| (d.span.start.line, d.span.start.col, d.span.start.byte));

    // Cap diagnostics to max_errors
    if diagnostics.len() > max_errors {
        diagnostics.truncate(max_errors);
    }

    diagnostics
}

/// Check a single source file on disk.
pub fn check_file(path: &Path, max_errors: usize) -> Result<Vec<Diagnostic>, std::io::Error> {
    let source = fs::read_to_string(path)?;
    let file_name = path.to_string_lossy().to_string();
    Ok(check_source(&source, &file_name, max_errors))
}

/// Check a target path (file or directory recursively).
pub fn check_path(target: &Path, max_errors: usize) -> Result<Vec<Diagnostic>, std::io::Error> {
    let mut all_diagnostics = Vec::new();

    if target.is_file() {
        let mut diags = check_file(target, max_errors)?;
        all_diagnostics.append(&mut diags);
    } else if target.is_dir() {
        let mut rhp_files = Vec::new();
        collect_rhp_files(target, &mut rhp_files);

        for file in rhp_files {
            if let Ok(mut diags) = check_file(&file, max_errors) {
                all_diagnostics.append(&mut diags);
            }
        }
    } else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Path '{}' does not exist", target.display()),
        ));
    }

    all_diagnostics.sort_by(|a, b| {
        a.span
            .file
            .cmp(&b.span.file)
            .then_with(|| a.span.start.line.cmp(&b.span.start.line))
            .then_with(|| a.span.start.col.cmp(&b.span.start.col))
    });

    Ok(all_diagnostics)
}

/// Recursively collect all `.rhp` files in a directory, ignoring `vendor/`, `target/`, and `.git/`.
fn collect_rhp_files(dir: &Path, collected: &mut Vec<std::path::PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') || name == "target" || name == "vendor" || name == "node_modules" {
                continue;
            }
            if path.is_dir() {
                collect_rhp_files(&path, collected);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rhp") {
                collected.push(path);
            }
        }
    }
}

/// Check an in-memory Rade/HTML template source string and return all discovered diagnostics.
///
/// Implements template structure validation and native RHP block (@rhp ... @endrhp) linting.
pub fn check_template_source(source: &str, file_name: &str, max_errors: usize) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let source_file = SourceFile::new(0, file_name, source);
    let builder = DiagnosticBuilder::new(&source_file);

    // 1. Scan template with Rade scanner to validate syntax and tokenize directives
    let spanned_tokens = match crate::rade::lexer::Scanner::scan_spanned(source) {
        Ok(toks) => toks,
        Err(lex_err) => {
            diagnostics.push(builder.from_rade_lexer_error(&lex_err));
            return diagnostics;
        }
    };

    // 2. Validate template control flow / directive structure with Rade compiler
    if let Err(compile_err) = crate::rade::compile(source) {
        diagnostics.push(builder.from_rade_compile_error(&compile_err));
        if diagnostics.len() >= max_errors {
            return diagnostics;
        }
    }

    // 3. Lint native RHP blocks (@rhp ... @endrhp) and echo expressions inside the template
    for spanned in &spanned_tokens {
        if diagnostics.len() >= max_errors {
            break;
        }

        let (open_tag, code) = match &spanned.token {
            crate::rade::lexer::Token::RawRhp(code) => ("<@?", code),
            crate::rade::lexer::Token::EchoEscaped(code) => ("<@", code),
            crate::rade::lexer::Token::EchoRaw(code) => ("<@!", code),
            _ => continue,
        };
        // The scanner trims the code, so skip the whitespace that separates it from the tag.
        let after_tag = builder.template_offset(spanned.line, spanned.column) + open_tag.len();
        let padded = source.get(after_tag..).unwrap_or("");
        let code_offset = after_tag + (padded.len() - padded.trim_start().len());

        if matches!(spanned.token, crate::rade::lexer::Token::RawRhp(_)) {
            check_inner_rhp_block(
                code,
                code_offset,
                file_name,
                max_errors,
                &builder,
                &mut diagnostics,
            );
        } else {
            check_inner_rhp_expr(code, code_offset, file_name, &builder, &mut diagnostics);
        }
    }

    diagnostics.sort_by_key(|d| (d.span.start.line, d.span.start.col, d.span.start.byte));
    if diagnostics.len() > max_errors {
        diagnostics.truncate(max_errors);
    }
    diagnostics
}

/// Check the code of a `<@? ... @>` block that starts at byte `code_offset` of the template.
fn check_inner_rhp_block(
    inner_code: &str,
    code_offset: usize,
    file_name: &str,
    max_errors: usize,
    builder: &DiagnosticBuilder,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let trimmed = inner_code.trim();
    if trimmed.is_empty() {
        return;
    }

    // 1. Lexing phase
    let tokens = match Lexer::tokenize_with_file_id(trimmed, 0) {
        Ok(toks) => toks,
        Err(mut lex_err) => {
            lex_err.span = shift_span(lex_err.span, code_offset);
            diagnostics.push(builder.from_lex_error(&lex_err));
            return;
        }
    };

    // 2. Parsing phase
    let mut parser = Parser::new(tokens, 0).with_file_path(file_name);
    if let Err(parse_err) = parser.parse_program() {
        diagnostics.push(builder.from_parse_error(&shift_parse_error(parse_err, code_offset)));
        return;
    }

    // 3. Typecheck & boundary verification phase
    for mut issue in run_typecheck(trimmed, file_name) {
        if diagnostics.len() >= max_errors {
            break;
        }
        issue.span.start += code_offset;
        issue.span.end += code_offset;
        diagnostics.push(builder.from_issue(&issue));
    }
}

/// Check the expression of an echo tag that starts at byte `code_offset` of the template.
fn check_inner_rhp_expr(
    expr: &str,
    code_offset: usize,
    file_name: &str,
    builder: &DiagnosticBuilder,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return;
    }

    let stmt_code = format!("{};", trimmed);
    if let Ok(tokens) = Lexer::tokenize_with_file_id(&stmt_code, 0) {
        let mut parser = Parser::new(tokens, 0).with_file_path(file_name);
        if let Err(parse_err) = parser.parse_stmt() {
            diagnostics.push(builder.from_parse_error(&shift_parse_error(parse_err, code_offset)));
        }
    }
}

/// Move the byte range of a span inside embedded code to its place in the template.
///
/// `DiagnosticBuilder` derives lines and columns from the byte range alone.
fn shift_span(span: Span, offset: usize) -> Span {
    Span {
        start: span.start + offset,
        end: span.end + offset,
        ..span
    }
}

fn shift_parse_error(mut err: ParseError, offset: usize) -> ParseError {
    err.span = shift_span(err.span, offset);
    if let Some((span, _)) = &mut err.secondary_label {
        *span = shift_span(*span, offset);
    }
    err
}

/// Apply all `MachineApplicable` suggestion edits from `diagnostics` to disk.
/// Returns the number of edits applied.
pub fn apply_machine_applicable_fixes(diagnostics: &[Diagnostic]) -> Result<usize, std::io::Error> {
    use std::collections::HashMap;
    use super::{Applicability, DiagnosticEdit};

    let mut edits_by_file: HashMap<&str, Vec<&DiagnosticEdit>> = HashMap::new();
    for d in diagnostics {
        for sugg in &d.suggestions {
            if sugg.applicability == Applicability::MachineApplicable && !sugg.edits.is_empty() {
                edits_by_file
                    .entry(d.span.file.as_str())
                    .or_default()
                    .extend(sugg.edits.iter());
            }
        }
    }

    let mut applied = 0usize;
    for (file_path, mut edits) in edits_by_file {
        let Ok(mut src) = fs::read_to_string(file_path) else {
            continue;
        };
        // Resolve byte offsets (using byte if available, else line/col)
        let mut resolved: Vec<(usize, usize, &str)> = Vec::new();
        for e in edits.drain(..) {
            let start = e.start.byte.unwrap_or_else(|| line_col_to_byte(&src, e.start.line, e.start.col));
            let end = e.end.byte.unwrap_or_else(|| line_col_to_byte(&src, e.end.line, e.end.col));
            if start <= end && end <= src.len() {
                resolved.push((start, end, e.replacement.as_str()));
            }
        }
        // Sort in reverse byte order and skip overlapping edits
        resolved.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        let mut last_start = usize::MAX;
        let mut file_changed = false;
        for (start, end, repl) in resolved {
            if end > last_start {
                continue;
            }
            src.replace_range(start..end, repl);
            last_start = start;
            applied += 1;
            file_changed = true;
        }
        if file_changed {
            fs::write(file_path, src)?;
        }
    }

    Ok(applied)
}

fn line_col_to_byte(src: &str, line: usize, col: usize) -> usize {
    if line <= 1 {
        return col.saturating_sub(1).min(src.len());
    }
    let mut cur_line = 1usize;
    let mut idx = 0usize;
    for (i, ch) in src.char_indices() {
        if cur_line == line {
            idx = i;
            break;
        }
        if ch == '\n' {
            cur_line += 1;
            if cur_line == line {
                idx = i + 1;
                break;
            }
        }
    }
    if cur_line < line {
        return src.len();
    }
    (idx + col.saturating_sub(1)).min(src.len())
}

