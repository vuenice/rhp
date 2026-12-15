//! Dynamic error & diagnostic model summary for `rhp spec --agent`.
//! Generated directly from `crate::diagnostic::ALL_DIAGNOSTIC_CODES` to prevent drift.

use crate::diagnostic::ALL_DIAGNOSTIC_CODES;

/// Build the Error & Diagnostic Model section dynamically from `ALL_DIAGNOSTIC_CODES`.
pub fn generate_errors_section() -> String {
    let mut lexer = Vec::new();
    let mut parser = Vec::new();
    let mut types = Vec::new();
    let mut oop = Vec::new();
    let mut lint = Vec::new();
    let mut macro_ext = Vec::new();
    let mut internal = Vec::new();

    for info in ALL_DIAGNOSTIC_CODES {
        let entry = format!("`{}` ({})", info.code, info.title);
        if info.code.starts_with("RHP00") {
            lexer.push(entry);
        } else if info.code.starts_with("RHP01") {
            parser.push(entry);
        } else if info.code.starts_with("RHP02") {
            types.push(entry);
        } else if info.code.starts_with("RHP03") {
            oop.push(entry);
        } else if info.code.starts_with("RHP04") {
            lint.push(entry);
        } else if info.code.starts_with("RHP05") {
            macro_ext.push(entry);
        } else {
            internal.push(entry);
        }
    }

    format!(
        r#"## 4. Error & Diagnostic Model
- **Runtime Exceptions**: `Throwable` -> `Exception` / `Error`. Use `try {{ ... }} catch (Type $e) {{ ... }} finally {{ ... }}` and `throw new Exception('msg')`.
- **Runtime Error Kinds**: UndefinedVariable, UndefinedFunction, UndefinedClass, UndefinedMethod, UndefinedProperty, TypeMismatch, ArityMismatch, DivisionByZero, IndexOutOfBounds, NullPointer, InvalidArgument, VisibilityViolation, AssertionError, IoError, Timeout, UncaughtException.
- **Compiler & Type Diagnostics** (run `rhp check --json`, inspect with `rhp explain <CODE>`):
  - `RHP00xx` Lexer ({n_lex}): {lex}
  - `RHP01xx` Parser ({n_parse}): {parse}
  - `RHP02xx` Type & Boundary ({n_type}): {types}
  - `RHP03xx` OOP & Trait ({n_oop}): {oop}
  - `RHP04xx` Lint ({n_lint}): {lint}
  - `RHP05xx` Macro/Expand ({n_mac}): {mac}
  - `RHP99xx` Internal ({n_int}): {int}
"#,
        n_lex = lexer.len(),
        lex = compact_list(&lexer, 4),
        n_parse = parser.len(),
        parse = compact_list(&parser, 6),
        n_type = types.len(),
        types = compact_list(&types, 12),
        n_oop = oop.len(),
        oop = compact_list(&oop, 5),
        n_lint = lint.len(),
        lint = compact_list(&lint, 5),
        n_mac = macro_ext.len(),
        mac = compact_list(&macro_ext, 5),
        n_int = internal.len(),
        int = compact_list(&internal, 3),
    )
}

fn compact_list(items: &[String], max_items: usize) -> String {
    if items.len() <= max_items {
        items.join(", ")
    } else {
        let shown = items[..max_items].join(", ");
        format!("{}, +{} more (`rhp explain --list`)", shown, items.len() - max_items)
    }
}
