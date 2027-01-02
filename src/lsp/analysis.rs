//! Diagnostics and formatting of in-memory documents.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde_json::{Value, json};

use crate::diagnostic::check::is_template_file;
use crate::diagnostic::{Diagnostic, DiagnosticBuilder, DiagnosticLevel, Position, check_source};
use crate::lexer::SourceFile;
use crate::lexer::facade::{FacadeRegistry, MacroRegistry};
use crate::lint::format_source;
use crate::parser::parse;

/// Diagnostics published per document. An editor shows them in place, so far more are useful than
/// the handful `rhp check` prints.
const MAX_DIAGNOSTICS: usize = 100;

/// Run a compiler pass, turning a panic into its message so that one document cannot end the server.
/// The default panic hook still reports it on stderr.
pub fn catch_panic<T>(pass: impl FnOnce() -> T) -> Result<T, String> {
    // Parsing registers `static class` facades and macros process-wide. What another document, or an
    // earlier state of this one, declared must not leak into the result.
    FacadeRegistry::global().clear_dynamic();
    MacroRegistry::global().clear();

    catch_unwind(AssertUnwindSafe(pass)).map_err(|payload| panic_message(payload.as_ref()))
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        message.to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unexpected panic in compiler pass".to_string()
    }
}

/// Check a document and return its LSP `Diagnostic` array.
///
/// Follow-up errors, which the checker marks with `caused_by`, are left out: after one syntax error
/// the recovery resumes at an arbitrary place, and would underline valid code down the whole file.
pub fn diagnostics(source: &str, file_name: &str) -> Value {
    let found = catch_panic(|| check_source(source, file_name, MAX_DIAGNOSTICS))
        .unwrap_or_else(|panic| vec![DiagnosticBuilder::internal_error(file_name, panic)]);
    found
        .iter()
        .filter(|diagnostic| diagnostic.caused_by.is_none())
        .map(to_lsp_diagnostic)
        .collect()
}

fn to_lsp_diagnostic(diagnostic: &Diagnostic) -> Value {
    let severity = match diagnostic.level {
        DiagnosticLevel::Error | DiagnosticLevel::InternalError => 1,
        DiagnosticLevel::Warning => 2,
        DiagnosticLevel::Note => 3,
        DiagnosticLevel::Help => 4,
    };
    let start = diagnostic.span.start;
    let mut end = diagnostic.span.end;
    if (end.line, end.col) < (start.line, start.col) {
        end = start;
    }
    json!({
        "range": { "start": to_lsp_position(start), "end": to_lsp_position(end) },
        "severity": severity,
        "code": diagnostic.code,
        "source": "rhp",
        "message": diagnostic.message,
    })
}

/// Both sides count columns in UTF-16 code units. Only the base differs.
fn to_lsp_position(position: Position) -> Value {
    json!({
        "line": position.line.saturating_sub(1),
        "character": position.col.saturating_sub(1),
    })
}

/// LSP position of a byte offset.
pub fn position_at(file: &SourceFile, offset: usize) -> Value {
    let (line, col) = file.line_col_utf16(offset);
    to_lsp_position(Position::new(line, col, offset))
}

/// Format a document and return its LSP `TextEdit` array: one whole-document edit, or none when
/// there is nothing to change.
pub fn formatting_edits(source: &str, file_name: &str) -> Result<Value, String> {
    let Some(formatted) = catch_panic(|| format_document(source, file_name))? else {
        return Ok(json!([]));
    };
    let file = SourceFile::new(0, file_name, source);
    Ok(json!([{
        "range": {
            "start": { "line": 0, "character": 0 },
            "end": position_at(&file, source.len()),
        },
        "newText": formatted,
    }]))
}

/// Returns `None` when the document must stay as it is.
fn format_document(source: &str, file_name: &str) -> Option<String> {
    // The formatter works line by line on RHP code. It would rewrite the markup of a template, and it
    // guesses at the structure of code that does not parse.
    if is_template_file(file_name, source) || parse(source).is_err() {
        return None;
    }

    let mut formatted = format_source(source);
    // The formatter always emits LF.
    if source.contains("\r\n") && !source.replace("\r\n", "").contains('\n') {
        formatted = formatted.replace('\n', "\r\n");
    }

    if formatted == source {
        return None;
    }
    if parse(&formatted).is_err() {
        eprintln!(
            "rhp lsp: formatting {} skipped: the result does not parse",
            file_name
        );
        return None;
    }
    Some(formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_becomes_its_message() {
        assert_eq!(
            catch_panic(|| -> u8 { panic!("boom {}", 1) }),
            Err("boom 1".to_string())
        );
        assert_eq!(
            catch_panic(|| -> u8 { panic!("boom") }),
            Err("boom".to_string())
        );
        assert_eq!(catch_panic(|| 1), Ok(1));
    }

    #[test]
    fn severities_and_reversed_spans_are_mapped() {
        let mut diagnostic = DiagnosticBuilder::internal_error("a.rhp", "boom");
        diagnostic.span.start = Position::new(3, 5, 0);
        diagnostic.span.end = Position::new(1, 1, 0);
        let expected = [
            (DiagnosticLevel::InternalError, 1),
            (DiagnosticLevel::Error, 1),
            (DiagnosticLevel::Warning, 2),
            (DiagnosticLevel::Note, 3),
            (DiagnosticLevel::Help, 4),
        ];
        for (level, severity) in expected {
            diagnostic.level = level;
            let lsp = to_lsp_diagnostic(&diagnostic);
            assert_eq!(lsp["severity"], severity);
            assert_eq!(lsp["range"]["start"], json!({ "line": 2, "character": 4 }));
            assert_eq!(lsp["range"]["end"], lsp["range"]["start"]);
            assert_eq!(lsp["message"], "internal compiler error: boom");
        }
    }
}
