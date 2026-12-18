use std::fmt;
use std::fs;

use crate::lint::rules::{find_rule_meta, RuleCategory};

/// Severity level of a diagnostic issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueLevel {
    Error,
    Warning,
    Note,
    Help,
}

impl IssueLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
            Self::Help => "help",
        }
    }
}

impl fmt::Display for IssueLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Source byte range of a diagnostic issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IssueSpan {
    pub start: usize,
    pub end: usize,
}

/// A diagnostic issue discovered during linting or type checking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub level: IssueLevel,
    pub code: String,
    pub category: Option<RuleCategory>,
    pub message: String,
    pub note: Option<String>,
    pub help: Option<String>,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub span: IssueSpan,
}

impl Issue {
    pub fn new(
        level: IssueLevel,
        code: impl Into<String>,
        message: impl Into<String>,
        file: impl Into<String>,
        line: usize,
        column: usize,
        start: usize,
        end: usize,
    ) -> Self {
        let code_str = code.into();
        let category = find_rule_meta(&code_str).map(|m| m.category);
        Self {
            level,
            code: code_str,
            category,
            message: message.into(),
            note: None,
            help: None,
            file: file.into(),
            line,
            column,
            span: IssueSpan { start, end },
        }
    }

    pub fn with_category(mut self, category: RuleCategory) -> Self {
        self.category = Some(category);
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Escape string for JSON serialization.
    fn escape_json(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 8);
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{08}' => out.push_str("\\b"),
                '\u{0C}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 => {
                    out.push_str(&format!("\\u{:04x}", c as u32));
                }
                c => out.push(c),
            }
        }
        out
    }

    pub fn to_json(&self) -> String {
        let mut extra = String::new();
        if let Some(cat) = self.category {
            extra.push_str(&format!(
                "      \"category\": \"{}\",\n",
                Self::escape_json(cat.as_str())
            ));
        }
        if let Some(ref note) = self.note {
            extra.push_str(&format!(
                "      \"note\": \"{}\",\n",
                Self::escape_json(note)
            ));
        }
        if let Some(ref help) = self.help {
            extra.push_str(&format!(
                "      \"help\": \"{}\",\n",
                Self::escape_json(help)
            ));
        }

        format!(
            concat!(
                "    {{\n",
                "      \"level\": \"{}\",\n",
                "      \"code\": \"{}\",\n",
                "{}",
                "      \"message\": \"{}\",\n",
                "      \"file\": \"{}\",\n",
                "      \"line\": {},\n",
                "      \"column\": {},\n",
                "      \"span\": {{\n",
                "        \"start\": {},\n",
                "        \"end\": {}\n",
                "      }}\n",
                "    }}"
            ),
            self.level.as_str(),
            Self::escape_json(&self.code),
            extra,
            Self::escape_json(&self.message),
            Self::escape_json(&self.file),
            self.line,
            self.column,
            self.span.start,
            self.span.end
        )
    }

    /// Render this issue in Mago-style human-readable diagnostic format.
    pub fn to_human(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let _ = writeln!(out, "{}[{}]: {}", self.level.as_str(), self.code, self.message);
        let _ = writeln!(out, "  --> {}:{}:{}", self.file, self.line, self.column);

        if self.line > 0 {
            if let Ok(contents) = fs::read_to_string(&self.file) {
                if let Some(line_text) = contents.lines().nth(self.line - 1) {
                    let gutter = self.line.to_string().len().max(2);
                    let _ = writeln!(out, "{:>w$} |", "", w = gutter);
                    let _ = writeln!(out, "{:>w$} | {}", self.line, line_text, w = gutter);

                    let col_pad = " ".repeat(self.column.saturating_sub(1));
                    let span_len = if self.span.end > self.span.start {
                        (self.span.end - self.span.start).min(line_text.len().max(1))
                    } else {
                        1
                    };
                    let carets = "^".repeat(span_len.max(1));
                    if let Some(ref note) = self.note {
                        let _ = writeln!(out, "{:>w$} | {}{} {}", "", col_pad, carets, note, w = gutter);
                    } else {
                        let _ = writeln!(out, "{:>w$} | {}{}", "", col_pad, carets, w = gutter);
                    }
                    let _ = writeln!(out, "{:>w$} |", "", w = gutter);
                }
            }
        }

        if let Some(ref help) = self.help {
            let _ = writeln!(out, "  = help: {}", help);
        }
        if let Some(cat) = self.category {
            let _ = writeln!(out, "  = note: Category: {}", cat.as_str());
        }
        if !self.code.is_empty() {
            let _ = writeln!(
                out,
                "  = note: For more info on this error visit https://vuenice.github.io/rhp/lint_errors/{}.md",
                self.code
            );
        }
        out
    }
}

/// Aggregated report of a lint run across one or more files.
#[derive(Debug, Clone, Default)]
pub struct LintReport {
    pub files_scanned: usize,
    pub files_modified: usize,
    pub issues: Vec<Issue>,
    pub stream_errors: usize,
}

impl LintReport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_issue(&mut self, issue: Issue) {
        self.issues.push(issue);
    }

    pub fn total_issues(&self) -> usize {
        self.issues.len()
    }

    pub fn errors_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.level == IssueLevel::Error)
            .count()
            .max(self.stream_errors)
    }

    pub fn warnings_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.level == IssueLevel::Warning)
            .count()
    }

    pub fn notes_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.level == IssueLevel::Note || i.level == IssueLevel::Help)
            .count()
    }

    pub fn status(&self) -> &'static str {
        if self.errors_count() > 0 {
            "error"
        } else {
            "ok"
        }
    }

    /// Convert report to Mago-style human-readable output.
    pub fn to_human(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        for issue in &self.issues {
            out.push_str(&issue.to_human());
            out.push('\n');
        }
        let _ = writeln!(
            out,
            "Found {} issue(s) across {} file(s) ({} error(s), {} warning(s), {} note(s)); {} file(s) modified.",
            self.total_issues(),
            self.files_scanned,
            self.errors_count(),
            self.warnings_count(),
            self.notes_count(),
            self.files_modified
        );
        out
    }

    /// Convert report to formatted JSON output.
    pub fn to_json(&self) -> String {
        let issues_json = if self.issues.is_empty() {
            "[]".to_string()
        } else {
            let items: Vec<String> = self.issues.iter().map(|i| i.to_json()).collect();
            format!("[\n{}\n  ]", items.join(",\n"))
        };

        format!(
            concat!(
                "{{\n",
                "  \"status\": \"{}\",\n",
                "  \"files_scanned\": {},\n",
                "  \"files_modified\": {},\n",
                "  \"total_issues\": {},\n",
                "  \"errors\": {},\n",
                "  \"warnings\": {},\n",
                "  \"notes\": {},\n",
                "  \"issues\": {}\n",
                "}}"
            ),
            self.status(),
            self.files_scanned,
            self.files_modified,
            self.total_issues(),
            self.errors_count(),
            self.warnings_count(),
            self.notes_count(),
            issues_json
        )
    }
}
