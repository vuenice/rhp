//! Diagnostic builder converting lexer, parser, type system, and lint errors into structured diagnostics.

use crate::lexer::{error::SpannedLexError, span::SourceFile, Span};
use crate::lint::reporter::{Issue, IssueLevel};
use crate::parser::error::{ParseError, ParseErrorKind};
use crate::type_system::error::{TypeError, TypeErrorKind};

use super::{
    render::render_human, Applicability, Diagnostic, DiagnosticEdit, DiagnosticLabel,
    DiagnosticLevel, DiagnosticSpan, DiagnosticSuggestion, EditPosition, LabelSpan, Position,
    SnippetLine, SnippetMarker,
};

/// Builder for constructing structured diagnostics with source map context.
pub struct DiagnosticBuilder<'a> {
    file: &'a SourceFile,
}

impl<'a> DiagnosticBuilder<'a> {
    pub fn new(file: &'a SourceFile) -> Self {
        Self { file }
    }

    /// Convert a 0-based byte offset into a 1-based `Position` with UTF-16 column.
    pub fn position_at(&self, offset: usize) -> Position {
        let (line, col) = self.file.line_col_utf16(offset);
        Position::new(line, col, offset.min(self.file.source.len()))
    }

    /// Construct a `DiagnosticSpan` from a raw `Span`.
    pub fn diagnostic_span(&self, span: &Span) -> DiagnosticSpan {
        DiagnosticSpan {
            file: self.file.name.clone(),
            start: self.position_at(span.start),
            end: self.position_at(span.end.max(span.start + 1)),
        }
    }

    /// Byte offset of a 1-based position reported by the Rade scanner, which counts characters, not
    /// UTF-16 code units, and breaks lines on `\n` only.
    pub(crate) fn template_offset(&self, line: usize, col: usize) -> usize {
        let source = self.file.source.as_str();
        let line_start = match line.checked_sub(2) {
            Some(nth) => source
                .match_indices('\n')
                .nth(nth)
                .map_or(source.len(), |(i, _)| i + 1),
            None => 0,
        };
        source[line_start..]
            .char_indices()
            .nth(col.saturating_sub(1))
            .map_or(source.len(), |(i, _)| line_start + i)
    }

    /// One-character span at a position reported by the Rade scanner.
    fn template_span(&self, line: usize, col: usize) -> DiagnosticSpan {
        DiagnosticSpan {
            file: self.file.name.clone(),
            start: self.position_at(self.template_offset(line, col)),
            end: self.position_at(self.template_offset(line, col + 1)),
        }
    }

    /// Extract contextual snippet lines (~2 lines) surrounding the error.
    pub fn extract_snippet(&self, span: &Span) -> Vec<SnippetLine> {
        let (err_line, _) = self.file.line_col(span.start);
        let start_pos = self.position_at(span.start);

        let total_lines = self.file.line_count();
        let context_start = err_line.saturating_sub(1).max(1);
        let context_end = (err_line + 1).min(total_lines);

        let mut lines = Vec::new();
        for line_num in context_start..=context_end {
            if let Some(text) = self.file.get_line(line_num) {
                let marker = if line_num == err_line {
                    let len = span.len().max(1);
                    Some(SnippetMarker {
                        col: start_pos.col,
                        len,
                    })
                } else {
                    None
                };
                lines.push(SnippetLine {
                    line: line_num,
                    text: text.to_string(),
                    marker,
                });
            }
        }
        lines
    }

    /// Convert a `ParseError` into a structured `Diagnostic`.
    pub fn from_parse_error(&self, err: &ParseError) -> Diagnostic {
        let span = self.diagnostic_span(&err.span);
        let snippet = self.extract_snippet(&err.span);

        let (code, message, found, expected) = match &err.kind {
            ParseErrorKind::UnexpectedToken { expected, found } => (
                "RHP0102".to_string(),
                format!("unexpected token `{}`, expected {}", found, expected),
                err.found_token.clone().or_else(|| Some(found.clone())),
                err.expected_tokens.clone().or_else(|| {
                    if expected == "expression" {
                        Some(vec![
                            "identifier".to_string(),
                            "number".to_string(),
                            "string".to_string(),
                            "`(`".to_string(),
                        ])
                    } else {
                        Some(vec![expected.clone()])
                    }
                }),
            ),
            ParseErrorKind::UnexpectedEof { expected } => (
                "RHP0101".to_string(),
                format!("unexpected end of input: expected {}", expected),
                Some("<EOF>".to_string()),
                Some(vec![expected.clone()]),
            ),
            ParseErrorKind::InvalidAssignmentTarget => (
                "RHP0105".to_string(),
                "invalid assignment target: left-hand side is not assignable".to_string(),
                None,
                None,
            ),
            ParseErrorKind::StaticFacadeInstantiationForbidden { class_name } => (
                "RHP0110".to_string(),
                format!(
                    "cannot instantiate static facade class '{}'. Use static methods directly.",
                    class_name
                ),
                None,
                None,
            ),
            ParseErrorKind::StaticFacadeInheritanceForbidden { class_name } => (
                "RHP0111".to_string(),
                format!(
                    "cannot extend static facade class '{}'. Use '{}::macro()' to register custom methods dynamically.",
                    class_name, class_name
                ),
                None,
                None,
            ),
            ParseErrorKind::InvalidFacadeMacroRegistration { class_name, reason } => (
                "RHP0112".to_string(),
                format!("invalid macro registration on facade '{}': {}", class_name, reason),
                None,
                None,
            ),
            ParseErrorKind::Custom { message } => (
                "RHP0106".to_string(),
                format!("syntax error: {}", message),
                None,
                None,
            ),
            ParseErrorKind::UnsupportedOperator { op, suggested } => (
                "RHP0116".to_string(),
                format!(
                    "unsupported operator '{}'. Use '{}' instead for strict comparison.",
                    op, suggested
                ),
                Some(op.clone()),
                Some(vec![suggested.clone()]),
            ),
            ParseErrorKind::BareVariableIssetForbidden { var_name } => (
                "RHP0117".to_string(),
                format!(
                    "isset() cannot be used on bare variable '{}'. Restrict isset() to array access, property access, or use '!= null'.",
                    var_name
                ),
                Some(var_name.clone()),
                None,
            ),
            ParseErrorKind::CannotUnsetObject { var_name } => (
                "RHP0118".to_string(),
                format!(
                    "cannot unset object variable '{}': removing objects via unset() is forbidden.",
                    var_name
                ),
                Some(var_name.clone()),
                None,
            ),
            ParseErrorKind::InvalidUnsetTarget { reason } => (
                "RHP0119".to_string(),
                format!("invalid unset target: {}", reason),
                None,
                None,
            ),
            ParseErrorKind::DynamicIncludeForbidden { construct } => (
                "RHP0120".to_string(),
                format!(
                    "dynamic '{}' is not supported in RHP. Use static 'import' or 'use' with literal paths or namespaces.",
                    construct
                ),
                Some(construct.clone()),
                Some(vec!["use".to_string(), "import".to_string()]),
            ),
            ParseErrorKind::DeclareDirectiveForbidden => (
                "RHP0121".to_string(),
                "directive statement 'declare(...)' is not supported in RHP. Run 'rhp migrate' to remove declare() directives.".to_string(),
                Some("declare".to_string()),
                None,
            ),
            ParseErrorKind::DirectRustImportForbidden { path } => (
                "RHP0122".to_string(),
                format!("direct importing of Rust source files ('.rs') is prohibited. Native extensions must be imported as a package plugin exposing a helper facade or function: '{}'", path),
                Some(path.clone()),
                Some(vec!["package name or namespace".to_string()]),
            ),
            ParseErrorKind::LiteralMethodCallForbidden { receiver, hint } => (
                "RHP0123".to_string(),
                format!("cannot use '->' on {}. {}", receiver, hint),
                None,
                None,
            ),
            ParseErrorKind::Lex(lex_err) => match lex_err {
                crate::lexer::error::LexError::UnterminatedString => (
                    "RHP0002".to_string(),
                    "unclosed string literal".to_string(),
                    None,
                    Some(vec!["'\"'".to_string()]),
                ),
                crate::lexer::error::LexError::InvalidNumericLiteral(msg) => (
                    "RHP0003".to_string(),
                    format!("invalid numeric literal: {}", msg),
                    None,
                    None,
                ),
                _ => (
                    "RHP0001".to_string(),
                    format!("unexpected character or token: {}", lex_err),
                    None,
                    None,
                ),
            },
        };

        // Labels: Primary label at error location, secondary label at open delimiter if any
        let mut labels = Vec::new();
        labels.push(DiagnosticLabel {
            span: LabelSpan::with_byte(span.start.line, span.start.col, span.start.byte),
            text: if let Some(ref f) = found {
                if f == ")" || f == "]" || f == "}" {
                    "expected expression here".to_string()
                } else {
                    format!("unexpected `{}`", f)
                }
            } else {
                "error occurred here".to_string()
            },
            primary: true,
        });

        if let Some((sec_span, ref text)) = err.secondary_label {
            let sec_pos = self.position_at(sec_span.start);
            labels.push(DiagnosticLabel {
                span: LabelSpan::with_byte(sec_pos.line, sec_pos.col, sec_pos.byte),
                text: text.clone(),
                primary: false,
            });
        }

        // Suggestions: Trailing comma removal detection
        let mut suggestions = Vec::new();
        if let Some(ref f) = found {
            if f == ")" || f == "]" {
                // Check if preceded by a comma
                let bytes = self.file.source.as_bytes();
                let mut cursor = err.span.start.saturating_sub(1);
                // Skip backwards over spaces/tabs
                while cursor > 0 && (bytes[cursor] == b' ' || bytes[cursor] == b'\t') {
                    cursor -= 1;
                }
                if bytes.get(cursor) == Some(&b',') {
                    let comma_start = cursor;
                    let comma_pos = self.position_at(comma_start);
                    let replace_end_pos = self.position_at(err.span.start);
                    suggestions.push(DiagnosticSuggestion {
                        message: "remove the trailing comma".to_string(),
                        applicability: Applicability::MachineApplicable,
                        edits: vec![DiagnosticEdit {
                            start: EditPosition::with_byte(
                                comma_pos.line,
                                comma_pos.col,
                                comma_pos.byte,
                            ),
                            end: EditPosition::with_byte(
                                replace_end_pos.line,
                                replace_end_pos.col,
                                replace_end_pos.byte,
                            ),
                            replacement: String::new(),
                        }],
                    });
                }
            }
        }

        let explain = format!("rhp explain {}", code);

        let mut d = Diagnostic {
            level: DiagnosticLevel::Error,
            code,
            message,
            span,
            found,
            expected,
            labels,
            snippet,
            suggestions,
            explain,
            rendered: None,
            caused_by: None,
        };

        d.rendered = Some(render_human(&d));
        d
    }

    /// Convert a `TypeError` into a structured `Diagnostic`.
    pub fn from_type_error(&self, err: &TypeError) -> Diagnostic {
        let span = self.diagnostic_span(&err.span);
        let snippet = self.extract_snippet(&err.span);

        let (code, message) = type_error_to_code_and_message(&err.kind);

        let mut labels = vec![DiagnosticLabel {
            span: LabelSpan::with_byte(span.start.line, span.start.col, span.start.byte),
            text: err.kind.to_string(),
            primary: true,
        }];

        if let Some((sec_span, ref text)) = err.secondary_label {
            let sec_pos = self.position_at(sec_span.start);
            labels.push(DiagnosticLabel {
                span: LabelSpan::with_byte(sec_pos.line, sec_pos.col, sec_pos.byte),
                text: text.clone(),
                primary: false,
            });
        }

        let mut suggestions = Vec::new();
        match &err.kind {
            TypeErrorKind::MissingReturnType { .. } => {
                suggestions.push(DiagnosticSuggestion {
                    message: "add an explicit return type annotation (e.g. '-> mixed' or omit for void)".to_string(),
                    applicability: Applicability::HasPlaceholders,
                    edits: vec![DiagnosticEdit {
                        start: EditPosition::with_byte(span.end.line, span.end.col, span.end.byte),
                        end: EditPosition::with_byte(span.end.line, span.end.col, span.end.byte),
                        replacement: " -> mixed".to_string(),
                    }],
                });
            }
            TypeErrorKind::MissingParameterType { param_name, .. } => {
                suggestions.push(DiagnosticSuggestion {
                    message: format!("add an explicit type hint to parameter '{}'", param_name),
                    applicability: Applicability::HasPlaceholders,
                    edits: vec![],
                });
            }
            TypeErrorKind::PassByReferenceForbidden { .. } => {
                suggestions.push(DiagnosticSuggestion {
                    message: "remove '&' and return the updated value or use a mutable collection wrapper".to_string(),
                    applicability: Applicability::MaybeIncorrect,
                    edits: vec![],
                });
            }
            _ => {}
        }

        let explain = format!("rhp explain {}", code);

        let mut d = Diagnostic {
            level: DiagnosticLevel::Error,
            code,
            message,
            span,
            found: None,
            expected: None,
            labels,
            snippet,
            suggestions,
            explain,
            rendered: None,
            caused_by: None,
        };

        d.rendered = Some(render_human(&d));
        d
    }

    /// Convert a `SpannedLexError` into a structured `Diagnostic`.
    pub fn from_lex_error(&self, err: &SpannedLexError) -> Diagnostic {
        let span = self.diagnostic_span(&err.span);
        let snippet = self.extract_snippet(&err.span);

        let (code, message) = match &err.error {
            crate::lexer::error::LexError::UnterminatedString => (
                "RHP0002".to_string(),
                "unclosed string literal".to_string(),
            ),
            crate::lexer::error::LexError::InvalidNumericLiteral(msg) => (
                "RHP0003".to_string(),
                format!("invalid numeric literal: {}", msg),
            ),
            _ => (
                "RHP0001".to_string(),
                format!("unexpected character: {}", err.error),
            ),
        };

        let labels = vec![DiagnosticLabel {
            span: LabelSpan::with_byte(span.start.line, span.start.col, span.start.byte),
            text: message.clone(),
            primary: true,
        }];

        let explain = format!("rhp explain {}", code);

        let mut d = Diagnostic {
            level: DiagnosticLevel::Error,
            code,
            message,
            span,
            found: None,
            expected: None,
            labels,
            snippet,
            suggestions: Vec::new(),
            explain,
            rendered: None,
            caused_by: None,
        };

        d.rendered = Some(render_human(&d));
        d
    }

    /// Convert a lint `Issue` into a structured `Diagnostic`.
    pub fn from_issue(&self, issue: &Issue) -> Diagnostic {
        let span_obj = Span::new(
            0,
            issue.span.start,
            issue.span.end,
            issue.line,
            issue.column,
        );
        let span = self.diagnostic_span(&span_obj);
        let snippet = self.extract_snippet(&span_obj);

        let level = match issue.level {
            IssueLevel::Error => DiagnosticLevel::Error,
            IssueLevel::Warning => DiagnosticLevel::Warning,
            IssueLevel::Note => DiagnosticLevel::Note,
            IssueLevel::Help => DiagnosticLevel::Help,
        };

        let code = map_lint_code_to_rhp(&issue.code);

        let labels = vec![DiagnosticLabel {
            span: LabelSpan::with_byte(span.start.line, span.start.col, span.start.byte),
            text: issue.message.clone(),
            primary: true,
        }];

        let mut suggestions = Vec::new();
        if issue.code == "deprecated-superglobal" || code == "RHP0401" {
            suggestions.push(DiagnosticSuggestion {
                message: "use 'Request::get()' or 'Session::get()' static facade methods instead".to_string(),
                applicability: Applicability::MaybeIncorrect,
                edits: vec![],
            });
        }
        if issue.code == "deprecated-c-style-for" || code == "RHP0403" {
            suggestions.push(DiagnosticSuggestion {
                message: "use `for ($x in $items)` or `for ($i in range($start, $end))`".to_string(),
                applicability: Applicability::MaybeIncorrect,
                edits: vec![],
            });
        }

        let explain = format!("rhp explain {}", code);

        let mut d = Diagnostic {
            level,
            code,
            message: issue.message.clone(),
            span,
            found: None,
            expected: None,
            labels,
            snippet,
            suggestions,
            explain,
            rendered: None,
            caused_by: None,
        };

        d.rendered = Some(render_human(&d));
        d
    }

    /// Construct an internal compiler error diagnostic.
    pub fn internal_error(file_name: impl Into<String>, message: impl Into<String>) -> Diagnostic {
        let file = file_name.into();
        let msg = message.into();
        let span = DiagnosticSpan {
            file,
            start: Position::new(1, 1, 0),
            end: Position::new(1, 1, 0),
        };

        let mut d = Diagnostic {
            level: DiagnosticLevel::InternalError,
            code: "RHP9999".to_string(),
            message: format!("internal compiler error: {}", msg),
            span,
            found: None,
            expected: None,
            labels: Vec::new(),
            snippet: Vec::new(),
            suggestions: Vec::new(),
            explain: "rhp explain RHP9999".to_string(),
            rendered: None,
            caused_by: None,
        };

        d.rendered = Some(render_human(&d));
        d
    }

    /// Convert a Rade `LexerError` into a structured `Diagnostic`.
    pub fn from_rade_lexer_error(&self, err: &crate::rade::lexer::LexerError) -> Diagnostic {
        let (line, col, code, message) = match err {
            crate::rade::lexer::LexerError::UnclosedRawRhp { line, column } => (
                *line,
                *column,
                "RADE0001".to_string(),
                format!("Unclosed <@? block starting at line {}, column {}", line, column),
            ),
            crate::rade::lexer::LexerError::UnclosedComment { line, column } => (
                *line,
                *column,
                "RADE0002".to_string(),
                format!("Unclosed template comment starting at line {}, column {}", line, column),
            ),
            crate::rade::lexer::LexerError::UnclosedEcho { line, column } => (
                *line,
                *column,
                "RADE0003".to_string(),
                format!("Unclosed echo expression starting at line {}, column {}", line, column),
            ),
            crate::rade::lexer::LexerError::UnclosedRawEcho { line, column } => (
                *line,
                *column,
                "RADE0004".to_string(),
                format!("Unclosed raw echo expression starting at line {}, column {}", line, column),
            ),
            crate::rade::lexer::LexerError::UnclosedDirectiveArgs { directive, line, column } => (
                *line,
                *column,
                "RADE0005".to_string(),
                format!("Unclosed arguments for directive `@{}` at line {}, column {}", directive, line, column),
            ),
            crate::rade::lexer::LexerError::UnknownDirective { syntax, line, column } => (
                *line,
                *column,
                "RADE0006".to_string(),
                format!("unknown directive found `{}` at line {}, column {}", syntax, line, column),
            ),
        };

        let span = self.template_span(line, col);

        let labels = vec![DiagnosticLabel {
            span: LabelSpan::with_byte(span.start.line, span.start.col, span.start.byte),
            text: message.clone(),
            primary: true,
        }];

        let explain = format!("rhp explain {}", code);

        let mut d = Diagnostic {
            level: DiagnosticLevel::Error,
            code,
            message,
            span,
            found: None,
            expected: None,
            labels,
            snippet: Vec::new(),
            suggestions: Vec::new(),
            explain,
            rendered: None,
            caused_by: None,
        };
        d.rendered = Some(render_human(&d));
        d
    }

    /// Convert a Rade `CompileError` into a structured `Diagnostic`.
    pub fn from_rade_compile_error(&self, err: &crate::rade::compiler::CompileError) -> Diagnostic {
        let (line, col, code, message) = match err {
            crate::rade::compiler::CompileError::Lexer(lex) => {
                return self.from_rade_lexer_error(lex);
            }
            crate::rade::compiler::CompileError::UnclosedDirective { directive, line, column } => (
                *line,
                *column,
                "RADE0010".to_string(),
                format!("Unclosed directive `@{}` starting at line {}, column {}", directive, line, column),
            ),
            crate::rade::compiler::CompileError::UnexpectedClosingDirective { directive, line, column } => (
                *line,
                *column,
                "RADE0011".to_string(),
                format!("Unexpected closing directive `@{}` without matching opener at line {}, column {}", directive, line, column),
            ),
            crate::rade::compiler::CompileError::MismatchedClosingDirective { expected, found, line, column } => (
                *line,
                *column,
                "RADE0012".to_string(),
                format!("Mismatched closing directive: expected `@{}` but found `@{}` at line {}, column {}", expected, found, line, column),
            ),
            crate::rade::compiler::CompileError::MissingDirectiveArgs { directive, line, column } => (
                *line,
                *column,
                "RADE0013".to_string(),
                format!("Directive `@{}` requires arguments at line {}, column {}", directive, line, column),
            ),
            crate::rade::compiler::CompileError::UnexpectedDirectiveArgs { directive, line, column } => (
                *line,
                *column,
                "RADE0014".to_string(),
                format!("Directive `@{}` does not accept arguments at line {}, column {}", directive, line, column),
            ),
            crate::rade::compiler::CompileError::UnexpectedDirective { directive, line, column, message } => (
                *line,
                *column,
                "RADE0015".to_string(),
                format!("Unexpected directive `@{}`: {} at line {}, column {}", directive, message, line, column),
            ),
            crate::rade::compiler::CompileError::UnknownDirective { directive, line, column } => (
                *line,
                *column,
                "RADE0016".to_string(),
                format!("Unknown directive `@{}` at line {}, column {}", directive, line, column),
            ),
        };

        let span = self.template_span(line, col);

        let labels = vec![DiagnosticLabel {
            span: LabelSpan::with_byte(span.start.line, span.start.col, span.start.byte),
            text: message.clone(),
            primary: true,
        }];

        let explain = format!("rhp explain {}", code);

        let mut d = Diagnostic {
            level: DiagnosticLevel::Error,
            code,
            message,
            span,
            found: None,
            expected: None,
            labels,
            snippet: Vec::new(),
            suggestions: Vec::new(),
            explain,
            rendered: None,
            caused_by: None,
        };
        d.rendered = Some(render_human(&d));
        d
    }
}

/// Map `TypeErrorKind` to stable `RHP02xx` / `RHP03xx` code and formatted message.
pub fn type_error_to_code_and_message(kind: &TypeErrorKind) -> (String, String) {
    let code = match kind {
        TypeErrorKind::MissingParameterType { .. } => "RHP0201",
        TypeErrorKind::MissingReturnType { .. } => "RHP0202",
        TypeErrorKind::ReturnTypeMismatch { .. } => "RHP0203",
        TypeErrorKind::ArgumentTypeMismatch { .. } => "RHP0204",
        TypeErrorKind::ArityMismatch { .. } => "RHP0205",
        TypeErrorKind::UnknownNamedArgument { .. } => "RHP0206",
        TypeErrorKind::VariableTypeMismatch { .. } => "RHP0207",
        TypeErrorKind::ParameterDefaultTypeMismatch { .. } => "RHP0208",
        TypeErrorKind::PropertyDefaultTypeMismatch { .. } => "RHP0209",
        TypeErrorKind::PropertyAssignmentTypeMismatch { .. } => "RHP0210",
        TypeErrorKind::ReadonlyPropertyMutation { .. } => "RHP0211",
        TypeErrorKind::VoidReturnWithValue { .. } => "RHP0212",
        TypeErrorKind::NeverFunctionReturns { .. } => "RHP0213",
        TypeErrorKind::MissingReturnStatement { .. } => "RHP0214",
        TypeErrorKind::InvalidBinaryOperation { .. } => "RHP0215",
        TypeErrorKind::InvalidUnaryOperation { .. } => "RHP0216",
        TypeErrorKind::InvalidTypeAnnotation { .. } => "RHP0217",
        TypeErrorKind::PassByReferenceForbidden { .. } => "RHP0220",
        TypeErrorKind::MissingReferenceArgument { .. } => "RHP0221",
        TypeErrorKind::UnexpectedReferenceArgument { .. } => "RHP0222",
        TypeErrorKind::ReferenceArgumentMustBeVariable { .. } => "RHP0223",
        TypeErrorKind::ClosureReferenceCaptureForbidden { .. } => "RHP0224",
        TypeErrorKind::CyclicClosureCaptureForbidden { .. } => "RHP0225",
        TypeErrorKind::CyclicReferenceRisk { .. } => "RHP0226",
        TypeErrorKind::InterfaceContractViolation { .. } => "RHP0301",
        TypeErrorKind::MethodOverrideContractViolation { .. } => "RHP0302",
        TypeErrorKind::ConstructorReturnTypeForbidden { .. } => "RHP0303",
        TypeErrorKind::TraitMethodCollision { .. } => "RHP0304",
        TypeErrorKind::TraitAdaptationError { .. } => "RHP0305",
        TypeErrorKind::StaticFacadeInstantiationForbidden { .. } => "RHP0110",
        TypeErrorKind::StaticFacadeInheritanceForbidden { .. } => "RHP0111",
        TypeErrorKind::SharedInstantiationForbidden { .. } => "RHP0113",
        TypeErrorKind::SharedClassInheritedMutablePropertyForbidden { .. }
        | TypeErrorKind::SharedClassMutablePropertyForbidden { .. }
        | TypeErrorKind::SharedClassCapturesScopedService { .. }
        | TypeErrorKind::SharedFieldClosureCaptureForbidden { .. }
        | TypeErrorKind::SharedClassMutableStaticForbidden { .. } => "RHP0114",
        TypeErrorKind::NonSharedExtendsSharedForbidden { .. } => "RHP0115",
        TypeErrorKind::CannotInstantiateAbstractClass { .. } => "RHP0306",
        TypeErrorKind::CannotInstantiateInterface { .. } => "RHP0307",
        TypeErrorKind::CannotInstantiateTrait { .. } => "RHP0308",
        TypeErrorKind::AbstractMethodCannotBePrivate { .. } => "RHP0309",
        TypeErrorKind::UnimplementedAbstractMethod { .. } => "RHP0310",
        TypeErrorKind::TraitAbstractMethodUnimplemented { .. } => "RHP0311",
        TypeErrorKind::RedundantIssetCheck { .. } => "RHP0227",
        TypeErrorKind::CannotUnsetObject { .. } => "RHP0118",
        TypeErrorKind::BareVariableIssetForbidden { .. } => "RHP0117",
        TypeErrorKind::DictPropertyAccessForbidden { .. } => "RHP0228",
        TypeErrorKind::RequiredParameterAfterOptional { .. } => "RHP0230",
        TypeErrorKind::CannotSkipRequiredParameter { .. } => "RHP0231",
        TypeErrorKind::VoidAssignment { .. } => "RHP0232",
        TypeErrorKind::DynamicCallForbidden | TypeErrorKind::StringCallbackForbidden { .. } => "RHP0100",
        TypeErrorKind::ContractViolation { .. } => "RHP0101",
        TypeErrorKind::NullableMemberAccess { .. } => "RHP0233",
        TypeErrorKind::NullCoercionForbidden { .. } => "RHP0234",
        TypeErrorKind::UninitializedProperty { .. } => "RHP0235",
        TypeErrorKind::MixedRequiresNarrowing { .. } => "RHP0236",
        TypeErrorKind::UndefinedMethod { .. } => "RHP0237",
        TypeErrorKind::UndefinedStaticMethod { .. } => "RHP0238",
        TypeErrorKind::UnknownEffectName { .. } => "RHP0239",
        TypeErrorKind::EffectNotAllowed { .. } => "RHP0240",
        TypeErrorKind::PureFunctionCallsImpure { .. } => "RHP0241",
        TypeErrorKind::ImpureClosureInPureContext { .. } => "RHP0242",
        TypeErrorKind::Custom { .. } => "RHP0100",
    };

    (code.to_string(), kind.to_string())
}

/// Map string lint issue code to stable `RHPxxxx` code.
pub fn map_lint_code_to_rhp(code: &str) -> String {
    match code {
        "parse-error" => "RHP0102".to_string(),
        "missing-parameter-type" => "RHP0201".to_string(),
        "missing-return-type" => "RHP0202".to_string(),
        "return-type-mismatch" => "RHP0203".to_string(),
        "argument-type-mismatch" => "RHP0204".to_string(),
        "arity-mismatch" => "RHP0205".to_string(),
        "unknown-named-argument" => "RHP0206".to_string(),
        "variable-type-mismatch" => "RHP0207".to_string(),
        "parameter-default-type-mismatch" => "RHP0208".to_string(),
        "property-default-type-mismatch" => "RHP0209".to_string(),
        "property-assignment-type-mismatch" => "RHP0210".to_string(),
        "readonly-property-mutation" => "RHP0211".to_string(),
        "void-return-with-value" => "RHP0212".to_string(),
        "never-function-returns" => "RHP0213".to_string(),
        "missing-return-statement" => "RHP0214".to_string(),
        "invalid-binary-operation" => "RHP0215".to_string(),
        "invalid-unary-operation" => "RHP0216".to_string(),
        "invalid-type-annotation" => "RHP0217".to_string(),
        "pass-by-reference-forbidden" => "RHP0220".to_string(),
        "interface-contract-violation" => "RHP0301".to_string(),
        "method-override-contract-violation" => "RHP0302".to_string(),
        "constructor-return-type-forbidden" => "RHP0303".to_string(),
        "trait-method-collision" => "RHP0304".to_string(),
        "trait-adaptation-error" => "RHP0305".to_string(),
        "static-facade-instantiation-forbidden" => "RHP0110".to_string(),
        "static-facade-inheritance-forbidden" => "RHP0111".to_string(),
        "deprecated-superglobal" => "RHP0401".to_string(),
        "naming-casing" => "RHP0402".to_string(),
        "deprecated-c-style-for" => "RHP0403".to_string(),
        "redundant-isset-check" => "RHP0227".to_string(),
        "cannot-unset-object" => "RHP0118".to_string(),
        "bare-variable-isset-forbidden" => "RHP0117".to_string(),
        "dict-property-access-forbidden" => "RHP0228".to_string(),
        "cannot-decide-variable-type" => "RHP0229".to_string(),
        "required-param-after-optional" => "RHP0230".to_string(),
        "cannot-skip-required-parameter" => "RHP0231".to_string(),
        "void-assignment" => "RHP0232".to_string(),
        "redundant-void-return" => "RHP0233".to_string(),
        c if c.starts_with("RHP") => c.to_string(),
        _ => "RHP0106".to_string(),
    }
}
