use crate::ast::{
    expr::{AssignOp, BinaryOp, Expr, ExprKind, Literal},
    stmt::{ClassMemberKind, Stmt, StmtKind},
    visitor::{walk_expr, walk_stmt, AstVisitor},
};
use crate::lint::reporter::{Issue, IssueLevel};
use crate::parser::parse;

/// Mago-aligned lint rule category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleCategory {
    Clarity,
    BestPractices,
    Consistency,
    Deprecation,
    Maintainability,
    Redundancy,
    Security,
    Safety,
    Correctness,
}

impl RuleCategory {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Clarity => "Clarity",
            Self::BestPractices => "Best Practices",
            Self::Consistency => "Consistency",
            Self::Deprecation => "Deprecation",
            Self::Maintainability => "Maintainability",
            Self::Redundancy => "Redundancy",
            Self::Security => "Security",
            Self::Safety => "Safety",
            Self::Correctness => "Correctness",
        }
    }
}

/// Metadata describing a lint rule, modeled after Mago's `RuleMeta`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleMeta {
    pub name: &'static str,
    pub code: &'static str,
    pub category: RuleCategory,
    pub description: &'static str,
    pub good_example: &'static str,
    pub bad_example: &'static str,
}

pub const ALL_RULES: &[RuleMeta] = &[
    RuleMeta {
        name: "String Style",
        code: "string-style",
        category: RuleCategory::Consistency,
        description: "Enforces a consistent string style (`style: interpolation`): prefer quote interpolation over concatenation for simple interpolable expressions.",
        good_example: "$msg = \"Hello, {$name}!\";",
        bad_example: "$msg = \"Hello, \" + $name + \"!\";",
    },
    RuleMeta {
        name: "Single Quote Interpolation",
        code: "single-quote-interpolation",
        category: RuleCategory::Correctness,
        description: "Flags unescaped `{$...}` inside single-quoted strings, which do not interpolate.",
        good_example: "$msg = \"Hello, {$name}!\";\n$lit = 'Hello, \\{$name}!';",
        bad_example: "$msg = 'Hello, {$name}!';",
    },
    RuleMeta {
        name: "No Redundant String Concat",
        code: "no-redundant-string-concat",
        category: RuleCategory::Redundancy,
        description: "Flags concatenation of adjacent string literals that can be combined into a single string literal.",
        good_example: "$s = 'hello world';",
        bad_example: "$s = 'hello ' + 'world';",
    },
    RuleMeta {
        name: "Use Compound Assignment",
        code: "use-compound-assignment",
        category: RuleCategory::Consistency,
        description: "Recommends compound assignment operators (`+=`, `-=`, `*=`, `/=`, etc.) when assigning a binary operation on the same variable.",
        good_example: "$count += 1;",
        bad_example: "$count = $count + 1;",
    },
    RuleMeta {
        name: "No Self Assignment",
        code: "no-self-assignment",
        category: RuleCategory::Correctness,
        description: "Flags assigning a variable or property to itself, which has no effect.",
        good_example: "$this->name = $name;",
        bad_example: "$name = $name;",
    },
    RuleMeta {
        name: "No Empty Catch Clause",
        code: "no-empty-catch-clause",
        category: RuleCategory::Safety,
        description: "Flags empty `catch` blocks that silently swallow exceptions.",
        good_example: "try { run(); } catch (Exception $e) { Log::error($e->getMessage()); }",
        bad_example: "try { run(); } catch (Exception $e) {}",
    },
    RuleMeta {
        name: "No Empty Loop",
        code: "no-empty-loop",
        category: RuleCategory::Correctness,
        description: "Flags loops with an empty body.",
        good_example: "while ($cond) { step(); }",
        bad_example: "while ($cond) {}",
    },
    RuleMeta {
        name: "No Redundant Else",
        code: "no-redundant-else",
        category: RuleCategory::Redundancy,
        description: "Flags `else` branches following an `if` branch that unconditionally exits via `return`, `throw`, `break`, or `continue`.",
        good_example: "if ($bad) { return null; }\nreturn $ok;",
        bad_example: "if ($bad) { return null; } else { return $ok; }",
    },
    RuleMeta {
        name: "No Nested Ternary",
        code: "no-nested-ternary",
        category: RuleCategory::Clarity,
        description: "Flags nested ternary expressions that reduce readability.",
        good_example: "if ($a) { $x = $b ? 1 : 2; } else { $x = 3; }",
        bad_example: "$x = $a ? ($b ? 1 : 2) : 3;",
    },
    RuleMeta {
        name: "No Assign In Condition",
        code: "no-assign-in-condition",
        category: RuleCategory::Correctness,
        description: "Flags assignments used directly as `if`/`while` conditions, which are often accidental `=` instead of `==`.",
        good_example: "$row = nextRow();\nif ($row != null) {}",
        bad_example: "if ($row = nextRow()) {}",
    },
    RuleMeta {
        name: "No Debug Symbols",
        code: "no-debug-symbols",
        category: RuleCategory::BestPractices,
        description: "Flags debug helper calls (`dd`, `var_dump`, `var_export`, `print_r`) left in code.",
        good_example: "Log::info('payload', $data);",
        bad_example: "dd($data);",
    },
    RuleMeta {
        name: "Excessive Parameter List",
        code: "excessive-parameter-list",
        category: RuleCategory::Maintainability,
        description: "Flags functions or methods with more than 5 parameters.",
        good_example: "function createUser(UserInput $input) {}",
        bad_example: "function createUser($a, $b, $c, $d, $e, $f) {}",
    },
    RuleMeta {
        name: "Variable Casing",
        code: "variable-casing",
        category: RuleCategory::Consistency,
        description: "Enforces `snake_case` naming for variables.",
        good_example: "$user_name = 'Alice';",
        bad_example: "$userName = 'Alice';",
    },
    RuleMeta {
        name: "Class Casing",
        code: "class-casing",
        category: RuleCategory::Consistency,
        description: "Enforces `PascalCase` naming for classes, interfaces, traits, and enums.",
        good_example: "class UserService {}",
        bad_example: "class user_service {}",
    },
    RuleMeta {
        name: "Function Casing",
        code: "function-casing",
        category: RuleCategory::Consistency,
        description: "Enforces `camelCase` naming for functions and methods (with `test_` snake_case exception).",
        good_example: "function getUserName() {}",
        bad_example: "function get_user_name() {}",
    },
    RuleMeta {
        name: "Unformatted Code",
        code: "unformatted-code",
        category: RuleCategory::Consistency,
        description: "Flags files that do not match standard formatting (4-space indentation, spacing, braces).",
        good_example: "if ($ok) {\n    run();\n}",
        bad_example: "if($ok){run();}",
    },
    RuleMeta {
        name: "Optional Param Order",
        code: "required-param-after-optional",
        category: RuleCategory::Correctness,
        description: "Requires all mandatory parameters to precede optional parameters with default values.",
        good_example: "function greet(string $name, string $prefix = 'Hi') {}",
        bad_example: "function greet(string $prefix = 'Hi', string $name) {}",
    },
    RuleMeta {
        name: "Deprecated Superglobal",
        code: "deprecated-superglobal",
        category: RuleCategory::Deprecation,
        description: "Flags legacy PHP superglobals (`$_GET`, `$_POST`, etc.) in favor of RHP Request/Cookie facades.",
        good_example: "$id = Request::query('id');",
        bad_example: "$id = $_GET['id'];",
    },
    RuleMeta {
        name: "Deprecated C-Style For",
        code: "deprecated-c-style-for",
        category: RuleCategory::Deprecation,
        description: "Flags C-style `for` loops in favor of `for ($i in 0..10)` or `foreach`.",
        good_example: "for ($i in 0..10) {}",
        bad_example: "for ($i = 0; $i < 10; $i++) {}",
    },
    RuleMeta {
        name: "Redundant Void Return",
        code: "redundant-void-return",
        category: RuleCategory::Redundancy,
        description: "Flags explicit `: void` return type annotations where void is already implied.",
        good_example: "function logEvent() {}",
        bad_example: "function logEvent(): void {}",
    },
    RuleMeta {
        name: "Division Stored In Int",
        code: "division-stored-in-int",
        category: RuleCategory::Correctness,
        description: "Warns when division result (float) is stored in an integer-typed variable.",
        good_example: "float $avg = $total / $count;",
        bad_example: "int $avg = $total / $count;",
    },
    RuleMeta {
        name: "Dict Return Null Coalesce",
        code: "dict-return-null-coalesce",
        category: RuleCategory::Safety,
        description: "Suggests appending `?? \"\"` when returning a nullable Dict index from a `string`-returning function.",
        good_example: "return $dict[$key] ?? \"\";",
        bad_example: "return $dict[$key];",
    },
    RuleMeta {
        name: "Canonical Method Call",
        code: "canonical-method-call",
        category: RuleCategory::Consistency,
        description: "Always prefer `->method()` on values over legacy global functions. Use `string($val)->method()` when type conversion + copy is needed.",
        good_example: "$s->lowerCase(); string($name)->lowerCase(); $arr->map($fn);",
        bad_example: "strtolower($s); array_map($fn, $arr);",
    },
    RuleMeta {
        name: "Canonical Facade Call",
        code: "canonical-facade-call",
        category: RuleCategory::Consistency,
        description: "When an operation is not a member method, prefer the canonical static Facade call (`Json::encode`, `File::read`, `Math::abs`, `Time::now`, `Env::get`).",
        good_example: "Json::encode($data);",
        bad_example: "json_encode($data);",
    },
    RuleMeta {
        name: "Block Scope Leak",
        code: "block-scope-leak",
        category: RuleCategory::Clarity,
        description: "Warns when a plain variable is first assigned inside a block (`if`/`for`/`foreach`/`{ ... }`) and read outside it. Hoist the declaration or use `#var` for intentional function-wide mutable state.",
        good_example: "$x = null;\nif ($cond) { $x = 1; } else { $x = 2; }\necho $x;",
        bad_example: "if ($cond) { $x = 1; } else { $x = 2; }\necho $x;",
    },
    RuleMeta {
        name: "Conditional Uninitialized Leak",
        code: "conditional-uninitialized-leak",
        category: RuleCategory::Correctness,
        description: "Warns when a plain variable is assigned in only some conditional branches (e.g., `if` without `else`) and read after the block, risking an uninitialized read at runtime.",
        good_example: "$x = null;\nif ($cond) { $x = 10; }\necho $x;",
        bad_example: "if ($cond) { $x = 10; }\necho $x;",
    },
];

/// Look up rule metadata by rule code.
pub fn find_rule_meta(code: &str) -> Option<&'static RuleMeta> {
    ALL_RULES.iter().find(|r| r.code == code)
}

const MAX_PARAMETERS: usize = 5;

/// Run all AST lint rules on RHP source code.
pub fn check_lint_rules(source: &str, file_name: &str) -> Vec<Issue> {
    let mut issues = Vec::new();

    if let Ok(program) = parse(source) {
        let mut visitor = RuleVisitor {
            source,
            file_name,
            issues: Vec::new(),
        };
        visitor.visit_program(&program);
        issues.extend(visitor.issues);
        collect_block_scope_leaks(&program, file_name, &mut issues);
    }

    let (_, arrow_spans) = crate::lint::formatter::normalize_arrow_fn_parens(source);
    for span in arrow_spans {
        issues.push(Issue::new(
            IssueLevel::Warning,
            "arrow-fn-parens",
            "Wrap arrow closure parameter in parentheses (`fn($x) => ...`).",
            file_name,
            span.line,
            span.col,
            span.start,
            span.end,
        ));
    }

    issues
}

struct RuleVisitor<'a> {
    source: &'a str,
    file_name: &'a str,
    issues: Vec<Issue>,
}

impl<'a> RuleVisitor<'a> {
    fn slice(&self, start: usize, end: usize) -> &str {
        self.source.get(start..end).map(str::trim).unwrap_or("")
    }

    fn check_params(&mut self, params: &[crate::ast::stmt::Param<'_>], name: &str, span: crate::lexer::span::Span) {
        if params.len() > MAX_PARAMETERS {
            self.issues.push(
                Issue::new(
                    IssueLevel::Warning,
                    "excessive-parameter-list",
                    format!(
                        "`{}` has {} parameters, which exceeds the maximum of {}.",
                        name,
                        params.len(),
                        MAX_PARAMETERS
                    ),
                    self.file_name,
                    span.line,
                    span.col,
                    span.start,
                    span.end,
                )
                .with_category(RuleCategory::Maintainability)
                .with_note(format!(
                    "Found {} parameters; functions with many parameters are harder to maintain",
                    params.len()
                ))
                .with_help("Consider grouping related parameters into a class or data object."),
            );
        }
    }
}

impl<'a, 's> AstVisitor<'s> for RuleVisitor<'a> {
    fn visit_stmt(&mut self, stmt: &Stmt<'s>) {
        match &stmt.kind {
            StmtKind::TryCatch { catches, .. } => {
                for catch in catches {
                    let catch_src = self.slice(catch.span.start, catch.span.end);
                    let has_comment = catch_src.contains("//")
                        || catch_src.contains('#')
                        || catch_src.contains("/*");
                    if is_stmt_list_empty(&catch.body) && !has_comment {
                        self.issues.push(
                            Issue::new(
                                IssueLevel::Warning,
                                "no-empty-catch-clause",
                                "Do not leave `catch` blocks empty.",
                                self.file_name,
                                catch.span.line,
                                catch.span.col,
                                catch.span.start,
                                catch.span.end,
                            )
                            .with_category(RuleCategory::Safety)
                            .with_note("Empty `catch` block silently swallows exceptions")
                            .with_help("Handle the exception, log it, rethrow it, or add a comment explaining why it is ignored."),
                        );
                    }
                }
            }
            StmtKind::While { condition, body } | StmtKind::DoWhile { condition, body } => {
                check_assign_in_cond(condition, self.file_name, &mut self.issues);
                if is_stmt_empty(body) {
                    self.issues.push(
                        Issue::new(
                            IssueLevel::Warning,
                            "no-empty-loop",
                            "Loop body is empty.",
                            self.file_name,
                            stmt.span.line,
                            stmt.span.col,
                            stmt.span.start,
                            stmt.span.end,
                        )
                        .with_category(RuleCategory::Correctness)
                        .with_note("This loop has an empty body")
                        .with_help("Add logic to the loop body or remove the redundant loop."),
                    );
                }
            }
            StmtKind::For { body, .. }
            | StmtKind::Foreach { body, .. }
            | StmtKind::ForIn { body, .. }
            | StmtKind::Loop { body } => {
                if is_stmt_empty(body) {
                    self.issues.push(
                        Issue::new(
                            IssueLevel::Warning,
                            "no-empty-loop",
                            "Loop body is empty.",
                            self.file_name,
                            stmt.span.line,
                            stmt.span.col,
                            stmt.span.start,
                            stmt.span.end,
                        )
                        .with_category(RuleCategory::Correctness)
                        .with_note("This loop has an empty body")
                        .with_help("Add logic to the loop body or remove the redundant loop."),
                    );
                }
            }
            StmtKind::If {
                condition,
                then_branch,
                elseif_branches,
                else_branch,
            } => {
                check_assign_in_cond(condition, self.file_name, &mut self.issues);
                for branch in elseif_branches {
                    check_assign_in_cond(&branch.condition, self.file_name, &mut self.issues);
                }
                if let Some(else_stmt) = else_branch {
                    let prev_exits = stmt_always_exits(then_branch)
                        && elseif_branches.iter().all(|b| stmt_always_exits(&b.body));
                    if prev_exits {
                        self.issues.push(
                            Issue::new(
                                IssueLevel::Note,
                                "no-redundant-else",
                                "Redundant `else` statement.",
                                self.file_name,
                                else_stmt.span.line,
                                else_stmt.span.col,
                                else_stmt.span.start,
                                else_stmt.span.end,
                            )
                            .with_category(RuleCategory::Redundancy)
                            .with_note("The preceding branch already exits unconditionally")
                            .with_help("Remove the `else` keyword and unindent its body."),
                        );
                    }
                }
            }
            StmtKind::FunctionDecl(func) => {
                self.check_params(&func.params, func.name.name, func.span);
            }
            StmtKind::ClassDecl(cls) => {
                for member in &cls.members {
                    if let ClassMemberKind::Method(method) = &member.kind {
                        self.check_params(
                            &method.function.params,
                            method.function.name.name,
                            method.function.span,
                        );
                    }
                }
            }
            _ => {}
        }

        walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &Expr<'s>) {
        match &expr.kind {
            ExprKind::Assign { op, target, value } => {
                if *op == AssignOp::Assign {
                    let target_str = self.slice(target.span.start, target.span.end);
                    let value_str = self.slice(value.span.start, value.span.end);
                    if !target_str.is_empty() && target_str == value_str && is_simple_lvalue(target) {
                        self.issues.push(
                            Issue::new(
                                IssueLevel::Warning,
                                "no-self-assignment",
                                "Self-assignment has no effect.",
                                self.file_name,
                                expr.span.line,
                                expr.span.col,
                                expr.span.start,
                                expr.span.end,
                            )
                            .with_category(RuleCategory::Correctness)
                            .with_note(format!("`{}` is assigned to itself", target_str))
                            .with_help("Remove this redundant self-assignment or assign a different value."),
                        );
                    } else if let ExprKind::Binary { op: bin_op, left, .. } = &value.kind {
                        if let Some(compound_op) = compound_op_str(*bin_op) {
                            let left_str = self.slice(left.span.start, left.span.end);
                            if !target_str.is_empty()
                                && target_str == left_str
                                && is_simple_lvalue(target)
                            {
                                self.issues.push(
                                    Issue::new(
                                        IssueLevel::Note,
                                        "use-compound-assignment",
                                        "Use compound assignment operator instead of binary assignment.",
                                        self.file_name,
                                        expr.span.line,
                                        expr.span.col,
                                        expr.span.start,
                                        expr.span.end,
                                    )
                                    .with_category(RuleCategory::Consistency)
                                    .with_note("This assignment repeats the target variable on the right-hand side")
                                    .with_help(format!("Replace with `{} {} ...`.", target_str, compound_op)),
                                );
                            }
                        }
                    }
                }
            }
            ExprKind::Binary { op, left, right } => {
                if matches!(op, BinaryOp::Concat | BinaryOp::Add)
                    && is_plain_string_literal(left)
                    && is_plain_string_literal(right)
                {
                    self.issues.push(
                        Issue::new(
                            IssueLevel::Note,
                            "no-redundant-string-concat",
                            "String concatenation of two literal strings is redundant.",
                            self.file_name,
                            expr.span.line,
                            expr.span.col,
                            expr.span.start,
                            expr.span.end,
                        )
                        .with_category(RuleCategory::Redundancy)
                        .with_note("Both operands are static string literals")
                        .with_help("Combine the adjacent string literals into a single string."),
                    );
                }
            }
            ExprKind::Ternary {
                condition,
                if_true,
                if_false,
            } => {
                let is_ternary = |e: &Expr<'_>| {
                    let mut cur = e;
                    while let ExprKind::Grouping(inner) = &cur.kind {
                        cur = inner;
                    }
                    matches!(cur.kind, ExprKind::Ternary { .. })
                };
                let nested = is_ternary(condition)
                    || if_true.as_ref().is_some_and(|e| is_ternary(e))
                    || is_ternary(if_false);
                if nested {
                    self.issues.push(
                        Issue::new(
                            IssueLevel::Warning,
                            "no-nested-ternary",
                            "Nested ternary expressions are hard to read.",
                            self.file_name,
                            expr.span.line,
                            expr.span.col,
                            expr.span.start,
                            expr.span.end,
                        )
                        .with_category(RuleCategory::Clarity)
                        .with_note("This ternary expression contains another ternary expression")
                        .with_help("Refactor nested ternary expressions into `if`/`elseif`/`else` statements or `match`."),
                    );
                }
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(ident) = &callee.kind {
                    check_call_name(ident.name, expr.span, self.file_name, &mut self.issues);
                    if let Some((replacement, code, msg)) =
                        canonical_call_replacement(ident.name, args, self.source)
                    {
                        self.issues.push(
                            Issue::new(
                                IssueLevel::Warning,
                                code,
                                msg,
                                self.file_name,
                                expr.span.line,
                                expr.span.col,
                                expr.span.start,
                                expr.span.end,
                            )
                            .with_category(RuleCategory::Consistency)
                            .with_help(format!("Replace with `{}`.", replacement)),
                        );
                    }
                }
            }
            ExprKind::StaticCall { target, method, args } => {
                if let ExprKind::Ident(t_ident) = &target.kind {
                    if matches!(t_ident.name, "phpFun" | "Glob" | "Sys" | "Debug") {
                        if method.name == "customHelper" {
                            if let Some(first_arg) = args.first() {
                                if let ExprKind::Literal(Literal::String { value, .. }) =
                                    &first_arg.value.kind
                                {
                                    check_call_name(
                                        value,
                                        expr.span,
                                        self.file_name,
                                        &mut self.issues,
                                    );
                                }
                            }
                        } else {
                            check_call_name(
                                method.name,
                                expr.span,
                                self.file_name,
                                &mut self.issues,
                            );
                            if t_ident.name == "phpFun" {
                                if let Some((replacement, code, msg)) =
                                    canonical_call_replacement(method.name, args, self.source)
                                {
                                    self.issues.push(
                                        Issue::new(
                                            IssueLevel::Warning,
                                            code,
                                            msg,
                                            self.file_name,
                                            expr.span.line,
                                            expr.span.col,
                                            expr.span.start,
                                            expr.span.end,
                                        )
                                        .with_category(RuleCategory::Consistency)
                                        .with_help(format!("Replace with `{}`.", replacement)),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            ExprKind::Literal(Literal::String { raw, .. }) => {
                if raw.starts_with('\'') && crate::lexer::token::has_curly_interpolation_str(raw) {
                    self.issues.push(
                        Issue::new(
                            IssueLevel::Warning,
                            "single-quote-interpolation",
                            "Single-quoted strings do not interpolate `{$...}`.",
                            self.file_name,
                            expr.span.line,
                            expr.span.col,
                            expr.span.start,
                            expr.span.end,
                        )
                        .with_category(RuleCategory::Correctness)
                        .with_note("`{$...}` in `'...'` is treated as literal text")
                        .with_help("Use double quotes `\"...\"` to interpolate, or escape as `\\{$...}` if literal text is intended."),
                    );
                }
            }
            _ => {}
        }

        walk_expr(self, expr);
    }
}

fn check_call_name(name: &str, span: crate::lexer::span::Span, file_name: &str, issues: &mut Vec<Issue>) {
    let lower = name.to_ascii_lowercase();
    if matches!(lower.as_str(), "dd" | "var_dump" | "var_export" | "print_r") {
        issues.push(
            Issue::new(
                IssueLevel::Warning,
                "no-debug-symbols",
                format!(
                    "Debug function call `{}()` should not be left in production code.",
                    name
                ),
                file_name,
                span.line,
                span.col,
                span.start,
                span.end,
            )
            .with_category(RuleCategory::BestPractices)
            .with_note(format!("Found debug symbol `{}`", name))
            .with_help("Remove the debug call or replace it with proper logging."),
        );
    }
}

fn format_receiver(expr: &Expr<'_>, source: &str, string_cast_if_complex: bool) -> String {
    let raw = source.get(expr.span.start..expr.span.end).map(str::trim).unwrap_or("");
    match &expr.kind {
        ExprKind::Variable(_) => raw.to_string(),
        ExprKind::Literal(Literal::String { .. }) => raw.to_string(),
        ExprKind::Call { callee, .. } => {
            if matches!(&callee.kind, ExprKind::Ident(id) if id.name == "string") {
                raw.to_string()
            } else if string_cast_if_complex {
                format!("string({})", raw)
            } else {
                format!("({})", raw)
            }
        }
        _ if string_cast_if_complex => format!("string({})", raw),
        _ => format!("({})", raw),
    }
}

/// Pillar A canonicalization:
/// 1. Prefer `->method()` on values (using `string($expr)->method()` when conversion/copy is needed).
/// 2. Prefer static `Facade::method()` when not a member method.
fn canonical_call_replacement(
    name: &str,
    args: &[crate::ast::expr::Argument<'_>],
    source: &str,
) -> Option<(String, &'static str, String)> {
    let arg_src = |i: usize| -> Option<&str> {
        args.get(i)
            .and_then(|a| source.get(a.value.span.start..a.value.span.end))
            .map(str::trim)
    };
    let lower = name.to_ascii_lowercase();
    match (lower.as_str(), args.len()) {
        // 1-arg string member methods
        ("strlen", 1) => {
            let recv = format_receiver(&args[0].value, source, true);
            Some((
                format!("{}->len()", recv),
                "canonical-method-call",
                "Prefer `->len()` over `strlen()`. Use `string($x)->len()` if conversion/copy is needed.".to_string(),
            ))
        }
        ("strtolower", 1) => {
            let recv = format_receiver(&args[0].value, source, true);
            Some((
                format!("{}->lowerCase()", recv),
                "canonical-method-call",
                "Prefer `->lowerCase()` over `strtolower()`. Use `string($x)->lowerCase()` if conversion/copy is needed.".to_string(),
            ))
        }
        ("strtoupper", 1) => {
            let recv = format_receiver(&args[0].value, source, true);
            Some((
                format!("{}->upperCase()", recv),
                "canonical-method-call",
                "Prefer `->upperCase()` over `strtoupper()`. Use `string($x)->upperCase()` if conversion/copy is needed.".to_string(),
            ))
        }
        ("trim", 1) => {
            let recv = format_receiver(&args[0].value, source, true);
            Some((
                format!("{}->trim()", recv),
                "canonical-method-call",
                "Prefer `->trim()` over `trim()`.".to_string(),
            ))
        }
        ("ltrim", 1) => {
            let recv = format_receiver(&args[0].value, source, true);
            Some((
                format!("{}->ltrim()", recv),
                "canonical-method-call",
                "Prefer `->ltrim()` over `ltrim()`.".to_string(),
            ))
        }
        ("rtrim", 1) => {
            let recv = format_receiver(&args[0].value, source, true);
            Some((
                format!("{}->rtrim()", recv),
                "canonical-method-call",
                "Prefer `->rtrim()` over `rtrim()`.".to_string(),
            ))
        }
        // 2-arg & 3-arg string member methods
        ("explode", 2) => {
            let sep = arg_src(0)?;
            let recv = format_receiver(&args[1].value, source, true);
            Some((
                format!("{}->split({})", recv, sep),
                "canonical-method-call",
                "Prefer `->split()` over `explode()`.".to_string(),
            ))
        }
        ("str_contains", 2) => {
            let recv = format_receiver(&args[0].value, source, true);
            let needle = arg_src(1)?;
            Some((
                format!("{}->contains({})", recv, needle),
                "canonical-method-call",
                "Prefer `->contains()` over `str_contains()`.".to_string(),
            ))
        }
        ("str_starts_with", 2) => {
            let recv = format_receiver(&args[0].value, source, true);
            let prefix = arg_src(1)?;
            Some((
                format!("{}->startsWith({})", recv, prefix),
                "canonical-method-call",
                "Prefer `->startsWith()` over `str_starts_with()`.".to_string(),
            ))
        }
        ("str_ends_with", 2) => {
            let recv = format_receiver(&args[0].value, source, true);
            let suffix = arg_src(1)?;
            Some((
                format!("{}->endsWith({})", recv, suffix),
                "canonical-method-call",
                "Prefer `->endsWith()` over `str_ends_with()`.".to_string(),
            ))
        }
        ("str_replace", 3) => {
            let search = arg_src(0)?;
            let repl = arg_src(1)?;
            let recv = format_receiver(&args[2].value, source, true);
            Some((
                format!("{}->replace({}, {})", recv, search, repl),
                "canonical-method-call",
                "Prefer `->replace()` over `str_replace()`.".to_string(),
            ))
        }
        // Array / collection member methods
        ("count", 1) => {
            let recv = format_receiver(&args[0].value, source, false);
            Some((
                format!("{}->len()", recv),
                "canonical-method-call",
                "Prefer `->len()` over `count()`.".to_string(),
            ))
        }
        ("implode", 2) => {
            let sep = arg_src(0)?;
            let recv = format_receiver(&args[1].value, source, false);
            Some((
                format!("{}->join({})", recv, sep),
                "canonical-method-call",
                "Prefer `->join()` over `implode()`.".to_string(),
            ))
        }
        ("array_map", 2) => {
            let cb = arg_src(0)?;
            let recv = format_receiver(&args[1].value, source, false);
            Some((
                format!("{}->map({})", recv, cb),
                "canonical-method-call",
                "Prefer `->map()` over `array_map()`.".to_string(),
            ))
        }
        ("array_filter", 2) => {
            let recv = format_receiver(&args[0].value, source, false);
            let cb = arg_src(1)?;
            Some((
                format!("{}->filter({})", recv, cb),
                "canonical-method-call",
                "Prefer `->filter()` over `array_filter()`.".to_string(),
            ))
        }
        ("array_reverse", 1) => {
            let recv = format_receiver(&args[0].value, source, false);
            Some((
                format!("{}->reverse()", recv),
                "canonical-method-call",
                "Prefer `->reverse()` over `array_reverse()`.".to_string(),
            ))
        }
        ("array_unique", 1) => {
            let recv = format_receiver(&args[0].value, source, false);
            Some((
                format!("{}->unique()", recv),
                "canonical-method-call",
                "Prefer `->unique()` over `array_unique()`.".to_string(),
            ))
        }
        ("array_keys", 1) => {
            let recv = format_receiver(&args[0].value, source, false);
            Some((
                format!("{}->keys()", recv),
                "canonical-method-call",
                "Prefer `->keys()` over `array_keys()`.".to_string(),
            ))
        }
        ("array_values", 1) => {
            let recv = format_receiver(&args[0].value, source, false);
            Some((
                format!("{}->values()", recv),
                "canonical-method-call",
                "Prefer `->values()` over `array_values()`.".to_string(),
            ))
        }
        ("in_array", 2) => {
            let needle = arg_src(0)?;
            let recv = format_receiver(&args[1].value, source, false);
            Some((
                format!("{}->contains({})", recv, needle),
                "canonical-method-call",
                "Prefer `->contains()` over `in_array()`.".to_string(),
            ))
        }
        // Facade static calls (when not a member method)
        ("json_encode", 1) => Some((
            format!("Json::encode({})", arg_src(0)?),
            "canonical-facade-call",
            "Prefer `Json::encode()` over `json_encode()`.".to_string(),
        )),
        ("json_decode", 1) => Some((
            format!("Json::decode({})", arg_src(0)?),
            "canonical-facade-call",
            "Prefer `Json::decode()` over `json_decode()`.".to_string(),
        )),
        ("file_get_contents", 1) => Some((
            format!("File::read({})", arg_src(0)?),
            "canonical-facade-call",
            "Prefer `File::read()` over `file_get_contents()`.".to_string(),
        )),
        ("file_put_contents", 2) => Some((
            format!("File::write({}, {})", arg_src(0)?, arg_src(1)?),
            "canonical-facade-call",
            "Prefer `File::write()` over `file_put_contents()`.".to_string(),
        )),
        ("file_exists", 1) => Some((
            format!("File::exists({})", arg_src(0)?),
            "canonical-facade-call",
            "Prefer `File::exists()` over `file_exists()`.".to_string(),
        )),
        ("time", 0) => Some((
            "Time::now()".to_string(),
            "canonical-facade-call",
            "Prefer `Time::now()` over `time()`.".to_string(),
        )),
        ("getenv", 1) => Some((
            format!("Env::get({})", arg_src(0)?),
            "canonical-facade-call",
            "Prefer `Env::get()` over `getenv()`.".to_string(),
        )),
        ("abs", 1) => Some((
            format!("Math::abs({})", arg_src(0)?),
            "canonical-facade-call",
            "Prefer `Math::abs()` over `abs()`.".to_string(),
        )),
        ("round", 1) => Some((
            format!("Math::round({})", arg_src(0)?),
            "canonical-facade-call",
            "Prefer `Math::round()` over `round()`.".to_string(),
        )),
        ("floor", 1) => Some((
            format!("Math::floor({})", arg_src(0)?),
            "canonical-facade-call",
            "Prefer `Math::floor()` over `floor()`.".to_string(),
        )),
        ("ceil", 1) => Some((
            format!("Math::ceil({})", arg_src(0)?),
            "canonical-facade-call",
            "Prefer `Math::ceil()` over `ceil()`.".to_string(),
        )),
        _ => None,
    }
}

fn check_assign_in_cond(cond: &Expr<'_>, file_name: &str, issues: &mut Vec<Issue>) {
    if let ExprKind::Assign {
        op: AssignOp::Assign,
        ..
    } = &cond.kind
    {
        issues.push(
            Issue::new(
                IssueLevel::Warning,
                "no-assign-in-condition",
                "Assignment in condition.",
                file_name,
                cond.span.line,
                cond.span.col,
                cond.span.start,
                cond.span.end,
            )
            .with_category(RuleCategory::Correctness)
            .with_note("An assignment operator `=` was used inside a boolean condition")
            .with_help("If you intended a comparison, use `==`. Otherwise, move the assignment before the condition."),
        );
    }
}

fn is_stmt_list_empty(stmts: &[Stmt<'_>]) -> bool {
    stmts.is_empty()
}

fn is_stmt_empty(stmt: &Stmt<'_>) -> bool {
    match &stmt.kind {
        StmtKind::Block(stmts) => stmts.is_empty(),
        _ => false,
    }
}

fn stmt_always_exits(stmt: &Stmt<'_>) -> bool {
    match &stmt.kind {
        StmtKind::Return(_) | StmtKind::Throw(_) | StmtKind::Break(_) | StmtKind::Continue(_) => true,
        StmtKind::Block(stmts) => stmts.last().is_some_and(stmt_always_exits),
        _ => false,
    }
}

fn is_simple_lvalue(expr: &Expr<'_>) -> bool {
    matches!(
        expr.kind,
        ExprKind::Variable(_) | ExprKind::PropertyFetch { .. } | ExprKind::ArrayIndex { .. }
    )
}

fn is_plain_string_literal(expr: &Expr<'_>) -> bool {
    matches!(expr.kind, ExprKind::Literal(Literal::String { .. }))
}

fn compound_op_str(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::Add => Some("+="),
        BinaryOp::Sub => Some("-="),
        BinaryOp::Mul => Some("*="),
        BinaryOp::Div => Some("/="),
        BinaryOp::Mod => Some("%="),
        BinaryOp::BitAnd => Some("&="),
        BinaryOp::BitOr => Some("|="),
        BinaryOp::BitXor => Some("^="),
        BinaryOp::Shl => Some("<<="),
        BinaryOp::Shr => Some(">>="),
        _ => None,
    }
}

/// Automatically remove empty comments (`//`, `#`, `/* */`, `/** */`) from source code.
pub fn strip_empty_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut removals: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;

    while i < n {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let q = b;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if (b == b'/' && i + 1 < n && bytes[i + 1] == b'/') || b == b'#' {
            let start = i;
            let prefix_len = if b == b'#' { 1 } else { 2 };
            i += prefix_len;
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            if source[start + prefix_len..i].trim().is_empty() {
                // If only whitespace precedes this comment on its line, remove the whole line
                let line_start = source[..start].rfind('\n').map_or(0, |p| p + 1);
                if source[line_start..start].trim().is_empty() && i < n && bytes[i] == b'\n' {
                    removals.push((line_start, i + 1));
                } else {
                    removals.push((start, i));
                }
            }
            continue;
        }
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            let end = if i + 1 < n {
                i += 2;
                i
            } else {
                i = n;
                n
            };
            if end >= start + 4 {
                let inner = source[start + 2..end - 2].trim().trim_matches('*').trim();
                if inner.is_empty() {
                    let line_start = source[..start].rfind('\n').map_or(0, |p| p + 1);
                    let after_ws = source[end..].find('\n').map_or(n, |p| end + p);
                    if source[line_start..start].trim().is_empty()
                        && source[end..after_ws].trim().is_empty()
                        && after_ws < n
                    {
                        removals.push((line_start, after_ws + 1));
                    } else {
                        removals.push((start, end));
                    }
                }
            }
            continue;
        }
        i += 1;
    }

    if removals.is_empty() {
        return source.to_string();
    }
    let mut out = source.to_string();
    for (start, end) in removals.into_iter().rev() {
        if start <= end && end <= out.len() {
            out.replace_range(start..end, "");
        }
    }
    out
}

#[derive(Debug, Clone)]
struct RuleEdit {
    start: usize,
    end: usize,
    replacement: String,
}

/// Auto-fix solvable lint rules:
/// - Empty comments (`//`, `#`, `/* */`)
/// - `no-self-assignment` (`$x = $x;`)
/// - `use-compound-assignment` (`$x = $x + 1;` -> `$x += 1;`)
/// - `no-redundant-string-concat` (`'a' + 'b'` -> `'ab'`)
/// - `no-empty-loop` (removes empty `while`/`for`/`foreach`/`loop` statements)
/// - `no-empty-catch-clause` (adds `// intentionally ignored` inside empty `catch {}`)
/// - `no-redundant-else` (unwraps `else { ... }` after unconditionally exiting `if`)
pub fn fix_lint_rules(source: &str) -> String {
    let mut current = strip_empty_comments(source);

    // Iteratively apply non-overlapping AST edits until fixed point (max 4 passes)
    for _ in 0..4 {
        let Ok(program) = parse(&current) else {
            break;
        };
        let mut fixer = RuleFixVisitor {
            source: &current,
            edits: Vec::new(),
            dict_vars: std::collections::HashSet::new(),
            return_is_string: false,
        };
        fixer.visit_program(&program);
        if fixer.edits.is_empty() {
            break;
        }

        // Sort descending by start; skip overlapping edits
        fixer.edits.sort_by(|a, b| b.start.cmp(&a.start));
        let mut next = current.clone();
        let mut last_start = usize::MAX;
        let mut applied = false;
        for edit in fixer.edits {
            if edit.end <= last_start && edit.start <= edit.end && edit.end <= next.len() {
                next.replace_range(edit.start..edit.end, &edit.replacement);
                last_start = edit.start;
                applied = true;
            }
        }
        if !applied || next == current {
            break;
        }
        current = next;
    }

    current
}

struct RuleFixVisitor<'a> {
    source: &'a str,
    edits: Vec<RuleEdit>,
    dict_vars: std::collections::HashSet<String>,
    return_is_string: bool,
}

impl<'a> RuleFixVisitor<'a> {
    fn slice(&self, start: usize, end: usize) -> &str {
        self.source.get(start..end).unwrap_or("")
    }
}

fn is_dict_expr(expr: &Expr<'_>, dict_vars: &std::collections::HashSet<String>) -> bool {
    match &expr.kind {
        ExprKind::Variable(v) => dict_vars.contains(v.bare_name()),
        ExprKind::StaticCall { target, method, .. } => {
            if let ExprKind::Ident(cls) = &target.kind {
                let clean = cls.name.strip_prefix('\\').unwrap_or(cls.name);
                return clean == "Arr" && method.name == "dict";
            }
            false
        }
        ExprKind::Call { callee, .. } => {
            matches!(&callee.kind, ExprKind::Ident(id) if id.name == "dict")
        }
        _ => false,
    }
}

fn is_non_null_string_return(return_type: Option<&crate::ast::types::TypeHint<'_>>) -> bool {
    match return_type {
        Some(hint) => {
            !hint.is_nullable()
                && matches!(
                    &hint.kind,
                    crate::ast::types::TypeHintKind::Named(id) if id.name == "string"
                )
        }
        None => false,
    }
}

impl<'a, 's> AstVisitor<'s> for RuleFixVisitor<'a> {
    fn visit_stmt(&mut self, stmt: &Stmt<'s>) {
        match &stmt.kind {
            StmtKind::FunctionDecl(f) => {
                let prev_ret = self.return_is_string;
                let prev_dicts = self.dict_vars.clone();
                self.return_is_string = is_non_null_string_return(f.return_type.as_ref());
                self.dict_vars.clear();
                for p in &f.params {
                    if let Some(ref th) = p.type_hint {
                        if matches!(th.simple_name(), Some("Dict" | "dict")) {
                            self.dict_vars.insert(p.name.bare_name().to_string());
                        }
                    }
                }
                if let Some(ref body) = f.body {
                    for s in body {
                        self.visit_stmt(s);
                    }
                }
                self.return_is_string = prev_ret;
                self.dict_vars = prev_dicts;
                return;
            }
            StmtKind::Return(Some(expr)) if self.return_is_string => {
                if let ExprKind::ArrayIndex {
                    array,
                    index: Some(_),
                } = &expr.kind
                {
                    if is_dict_expr(array, &self.dict_vars) {
                        let expr_src = self.slice(expr.span.start, expr.span.end);
                        self.edits.push(RuleEdit {
                            start: expr.span.start,
                            end: expr.span.end,
                            replacement: format!("{expr_src} ?? \"\""),
                        });
                        return;
                    }
                }
            }
            StmtKind::Expr(expr) => {
                if let ExprKind::Assign {
                    op: AssignOp::Assign,
                    target,
                    value,
                } = &expr.kind
                {
                    if let ExprKind::Variable(v) = &target.kind {
                        if is_dict_expr(value, &self.dict_vars) {
                            self.dict_vars.insert(v.bare_name().to_string());
                        }
                    }
                }
                if let ExprKind::Assign {
                    op: AssignOp::Assign,
                    target,
                    value,
                } = &expr.kind
                {
                    let target_str = self.slice(target.span.start, target.span.end).trim();
                    let value_str = self.slice(value.span.start, value.span.end).trim();
                    if !target_str.is_empty() && target_str == value_str && is_simple_lvalue(target) {
                        let tail = self.source.get(expr.span.end..).unwrap_or("");
                        let mut end = expr.span.end;
                        if let Some(semi_rel) = tail.find(';') {
                            if tail[..semi_rel].trim().is_empty() {
                                end += semi_rel + 1;
                            }
                        }
                        self.edits.push(RuleEdit {
                            start: stmt.span.start,
                            end,
                            replacement: String::new(),
                        });
                        return;
                    }
                }
            }
            StmtKind::TryCatch { catches, .. } => {
                for catch in catches {
                    let catch_src = self.slice(catch.span.start, catch.span.end);
                    let has_comment = catch_src.contains("//")
                        || catch_src.contains('#')
                        || catch_src.contains("/*");
                    if is_stmt_list_empty(&catch.body) && !has_comment {
                        if let Some(open_rel) = catch_src.find('{') {
                            if let Some(close_rel) = catch_src.rfind('}') {
                                if open_rel < close_rel {
                                    self.edits.push(RuleEdit {
                                        start: catch.span.start + open_rel,
                                        end: catch.span.start + close_rel + 1,
                                        replacement: "{\n    // intentionally ignored\n}".to_string(),
                                    });
                                }
                            }
                        }
                    }
                }
            }
            StmtKind::While { body, .. }
            | StmtKind::DoWhile { body, .. }
            | StmtKind::For { body, .. }
            | StmtKind::Foreach { body, .. }
            | StmtKind::ForIn { body, .. }
            | StmtKind::Loop { body } => {
                if is_stmt_empty(body) {
                    let body_src = self.slice(body.span.start, self.source.len());
                    if let Some(open_rel) = body_src.find('{') {
                        if let Some(close_rel) = body_src[open_rel..].find('}') {
                            self.edits.push(RuleEdit {
                                start: stmt.span.start,
                                end: body.span.start + open_rel + close_rel + 1,
                                replacement: String::new(),
                            });
                            return;
                        }
                    }
                }
            }
            StmtKind::If {
                then_branch,
                elseif_branches,
                else_branch,
                ..
            } => {
                if let Some(else_stmt) = else_branch {
                    let prev_exits = stmt_always_exits(then_branch)
                        && elseif_branches.iter().all(|b| stmt_always_exits(&b.body));
                    if prev_exits {
                        let search_from = elseif_branches
                            .last()
                            .map_or(then_branch.span.start, |b| b.body.span.start);
                        let between = self.slice(search_from, else_stmt.span.start);
                        if let Some(else_rel) = between.rfind("else") {
                            let else_kw_start = search_from + else_rel;
                            let after_else = self.slice(else_stmt.span.start, self.source.len());
                            if let Some(open_rel) = after_else.find('{') {
                                // Find matching closing brace for the else block
                                let bytes = after_else.as_bytes();
                                let mut depth = 0usize;
                                let mut close_rel = None;
                                for (idx, &b) in bytes.iter().enumerate().skip(open_rel) {
                                    if b == b'{' {
                                        depth += 1;
                                    } else if b == b'}' {
                                        depth -= 1;
                                        if depth == 0 {
                                            close_rel = Some(idx);
                                            break;
                                        }
                                    }
                                }
                                if let Some(close_idx) = close_rel {
                                    let inner = after_else[open_rel + 1..close_idx].trim();
                                    self.edits.push(RuleEdit {
                                        start: else_kw_start,
                                        end: else_stmt.span.start + close_idx + 1,
                                        replacement: inner.to_string(),
                                    });
                                    return;
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &Expr<'s>) {
        match &expr.kind {
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(ident) = &callee.kind {
                    if let Some((replacement, _, _)) =
                        canonical_call_replacement(ident.name, args, self.source)
                    {
                        self.edits.push(RuleEdit {
                            start: expr.span.start,
                            end: expr.span.end,
                            replacement,
                        });
                        return;
                    }
                }
            }
            ExprKind::StaticCall { target, method, args } => {
                if let ExprKind::Ident(t_ident) = &target.kind {
                    if t_ident.name == "phpFun" {
                        if let Some((replacement, _, _)) =
                            canonical_call_replacement(method.name, args, self.source)
                        {
                            self.edits.push(RuleEdit {
                                start: expr.span.start,
                                end: expr.span.end,
                                replacement,
                            });
                            return;
                        }
                    }
                }
            }
            ExprKind::Assign {
                op: AssignOp::Assign,
                target,
                value,
            } => {
                if let ExprKind::Binary {
                    op: bin_op,
                    left,
                    right,
                } = &value.kind
                {
                    if let Some(compound_op) = compound_op_str(*bin_op) {
                        let target_str = self.slice(target.span.start, target.span.end).trim();
                        let left_str = self.slice(left.span.start, left.span.end).trim();
                        let right_str = self.slice(right.span.start, right.span.end).trim();
                        if !target_str.is_empty()
                            && target_str == left_str
                            && is_simple_lvalue(target)
                        {
                            self.edits.push(RuleEdit {
                                start: expr.span.start,
                                end: expr.span.end,
                                replacement: format!("{} {} {}", target_str, compound_op, right_str),
                            });
                            return;
                        }
                    }
                }
            }
            ExprKind::Binary { op, left, right } => {
                if matches!(op, BinaryOp::Concat | BinaryOp::Add) {
                    if let (
                        ExprKind::Literal(Literal::String {
                            raw: l_raw,
                            value: l_val,
                        }),
                        ExprKind::Literal(Literal::String {
                            raw: r_raw,
                            value: r_val,
                        }),
                    ) = (&left.kind, &right.kind)
                    {
                        let quote = if l_raw.starts_with('\'') && r_raw.starts_with('\'') {
                            '\''
                        } else if l_raw.starts_with('"') && r_raw.starts_with('"') {
                            '"'
                        } else {
                            '\''
                        };
                        let combined = format!("{}{}", l_val, r_val);
                        let escaped = if quote == '\'' {
                            combined.replace('\\', "\\\\").replace('\'', "\\'")
                        } else {
                            combined
                                .replace('\\', "\\\\")
                                .replace('"', "\\\"")
                                .replace('\n', "\\n")
                                .replace('\r', "\\r")
                                .replace('\t', "\\t")
                        };
                        self.edits.push(RuleEdit {
                            start: expr.span.start,
                            end: expr.span.end,
                            replacement: format!("{}{}{}", quote, escaped, quote),
                        });
                        return;
                    }
                }
            }
            _ => {}
        }

        walk_expr(self, expr);
    }
}

#[derive(Debug, Clone)]
struct LeakVarInfo {
    depth: usize,
    is_explicit: bool,
    maybe_uninit: bool,
    warned: bool,
}

struct BlockLeakChecker<'a> {
    file_name: &'a str,
    vars: std::collections::HashMap<String, LeakVarInfo>,
    issues: &'a mut Vec<Issue>,
}

impl<'a> BlockLeakChecker<'a> {
    fn new(file_name: &'a str, issues: &'a mut Vec<Issue>) -> Self {
        Self {
            file_name,
            vars: std::collections::HashMap::new(),
            issues,
        }
    }

    fn normalize(name: &str) -> String {
        if name.starts_with('$') {
            name.to_string()
        } else {
            format!("${}", name)
        }
    }

    fn record_assign(&mut self, raw_name: &str, depth: usize, is_explicit: bool, maybe_uninit: bool) {
        let key = Self::normalize(raw_name);
        if key == "$this" {
            return;
        }
        self.vars.entry(key).or_insert(LeakVarInfo {
            depth,
            is_explicit,
            maybe_uninit,
            warned: false,
        });
    }

    fn check_read(&mut self, raw_name: &str, depth: usize, span: crate::lexer::span::Span) {
        let key = Self::normalize(raw_name);
        if key == "$this" {
            return;
        }
        if let Some(info) = self.vars.get_mut(&key) {
            if info.depth > depth && !info.is_explicit && !info.warned {
                info.warned = true;
                let (code, msg) = if info.maybe_uninit {
                    (
                        "conditional-uninitialized-leak",
                        format!(
                            "Variable `{}` was conditionally assigned inside a block and may be uninitialized when read here. Initialize `{}` before the block or use `#var`.",
                            key, key
                        ),
                    )
                } else {
                    (
                        "block-scope-leak",
                        format!(
                            "Variable `{}` was first assigned inside a block and is read outside it. Hoist `{}` before the block or declare it with `#var`.",
                            key, key
                        ),
                    )
                };
                self.issues.push(Issue::new(
                    IssueLevel::Warning,
                    code,
                    msg,
                    self.file_name,
                    span.line,
                    span.col,
                    span.start,
                    span.end,
                ));
            }
        }
    }

    fn check_expr(&mut self, expr: &Expr<'_>, depth: usize) {
        struct ExprReadVisitor<'a, 'b> {
            checker: &'a mut BlockLeakChecker<'b>,
            depth: usize,
        }
        impl<'s, 'a, 'b> AstVisitor<'s> for ExprReadVisitor<'a, 'b> {
            fn visit_expr(&mut self, expr: &Expr<'s>) {
                match &expr.kind {
                    ExprKind::Variable(v) => {
                        self.checker.check_read(v.name, self.depth, expr.span);
                    }
                    ExprKind::Assign { target, op, value } => {
                        self.visit_expr(value);
                        if *op == AssignOp::Assign {
                            if let ExprKind::Variable(v) = &target.kind {
                                self.checker.record_assign(v.name, self.depth, false, false);
                            } else {
                                self.visit_expr(target);
                            }
                        } else {
                            self.visit_expr(target);
                        }
                    }
                    ExprKind::Closure { .. }
                    | ExprKind::ArrowFunction { .. }
                    | ExprKind::AnonymousClass { .. } => {}
                    _ => walk_expr(self, expr),
                }
            }
        }
        let mut v = ExprReadVisitor {
            checker: self,
            depth,
        };
        v.visit_expr(expr);
    }

    fn check_stmts(&mut self, stmts: &[Stmt<'_>], depth: usize) {
        for s in stmts {
            self.check_stmt(s, depth);
        }
    }

    fn check_stmt(&mut self, stmt: &Stmt<'_>, depth: usize) {
        match &stmt.kind {
            StmtKind::Expr(e) => self.check_expr(e, depth),
            StmtKind::Return(Some(e)) | StmtKind::Throw(e) => self.check_expr(e, depth),
            StmtKind::Echo(exprs) => {
                for e in exprs {
                    self.check_expr(e, depth);
                }
            }
            StmtKind::Global(vars) => {
                for v in vars {
                    self.record_assign(v.name, depth, true, false);
                }
            }
            StmtKind::VarDecl {
                var,
                init,
                contract,
                ..
            } => {
                if let Some(init_e) = init {
                    self.check_expr(init_e, depth);
                }
                let kind = contract.as_ref().and_then(|c| c.local_var_directive()).map(|(_, _, k, _)| k);
                match kind {
                    Some(crate::ast::contract::LocalVarKind::Let)
                    | Some(crate::ast::contract::LocalVarKind::Const) => {
                        // Block-scoped; enforced by TypeChecker.
                    }
                    Some(crate::ast::contract::LocalVarKind::Var) => {
                        self.record_assign(var.name, depth, true, false);
                    }
                    None => {
                        if init.is_some() {
                            self.record_assign(var.name, depth, false, false);
                        }
                    }
                }
            }
            StmtKind::Block(stmts) => self.check_stmts(stmts, depth + 1),
            StmtKind::If {
                condition,
                then_branch,
                elseif_branches,
                else_branch,
            } => {
                self.check_expr(condition, depth);
                let before_keys: std::collections::HashSet<String> = self.vars.keys().cloned().collect();

                let mut branch_new_sets: Vec<std::collections::HashSet<String>> = Vec::new();

                // Then branch
                let mut then_checker = BlockLeakChecker {
                    file_name: self.file_name,
                    vars: self.vars.clone(),
                    issues: self.issues,
                };
                then_checker.check_stmt(then_branch, depth + 1);
                let then_new: std::collections::HashSet<String> = then_checker
                    .vars
                    .keys()
                    .filter(|k| !before_keys.contains(*k))
                    .cloned()
                    .collect();
                branch_new_sets.push(then_new);

                // Elseif branches
                let mut all_new: std::collections::HashMap<String, LeakVarInfo> = then_checker.vars;
                for elif in elseif_branches {
                    self.check_expr(&elif.condition, depth);
                    let mut elif_checker = BlockLeakChecker {
                        file_name: self.file_name,
                        vars: self.vars.clone(),
                        issues: self.issues,
                    };
                    elif_checker.check_stmt(&elif.body, depth + 1);
                    let elif_new: std::collections::HashSet<String> = elif_checker
                        .vars
                        .keys()
                        .filter(|k| !before_keys.contains(*k))
                        .cloned()
                        .collect();
                    branch_new_sets.push(elif_new);
                    for (k, v) in elif_checker.vars {
                        all_new.entry(k).or_insert(v);
                    }
                }

                // Else branch
                if let Some(else_stmt) = else_branch {
                    let mut else_checker = BlockLeakChecker {
                        file_name: self.file_name,
                        vars: self.vars.clone(),
                        issues: self.issues,
                    };
                    else_checker.check_stmt(else_stmt, depth + 1);
                    let else_new: std::collections::HashSet<String> = else_checker
                        .vars
                        .keys()
                        .filter(|k| !before_keys.contains(*k))
                        .cloned()
                        .collect();
                    branch_new_sets.push(else_new);
                    for (k, v) in else_checker.vars {
                        all_new.entry(k).or_insert(v);
                    }
                }

                let has_else = else_branch.is_some();
                for (k, mut info) in all_new {
                    if !before_keys.contains(&k) {
                        let in_all_branches = has_else && branch_new_sets.iter().all(|s| s.contains(&k));
                        info.maybe_uninit = !in_all_branches;
                        self.vars.insert(k, info);
                    }
                }
            }
            StmtKind::While { condition, body } | StmtKind::DoWhile { condition, body } => {
                self.check_expr(condition, depth);
                let before_keys: std::collections::HashSet<String> = self.vars.keys().cloned().collect();
                self.check_stmt(body, depth + 1);
                for (k, info) in self.vars.iter_mut() {
                    if !before_keys.contains(k) {
                        info.maybe_uninit = true;
                    }
                }
            }
            StmtKind::For {
                init,
                condition,
                update,
                body,
            } => {
                for e in init {
                    self.check_expr(e, depth + 1);
                }
                for e in condition {
                    self.check_expr(e, depth + 1);
                }
                let before_keys: std::collections::HashSet<String> = self.vars.keys().cloned().collect();
                self.check_stmt(body, depth + 1);
                for e in update {
                    self.check_expr(e, depth + 1);
                }
                for (k, info) in self.vars.iter_mut() {
                    if !before_keys.contains(k) {
                        info.maybe_uninit = true;
                    }
                }
            }
            StmtKind::Foreach {
                expr,
                key_var,
                value_var,
                body,
            }
            | StmtKind::ForIn {
                expr,
                key_var,
                value_var,
                body,
            } => {
                self.check_expr(expr, depth);
                let before_keys: std::collections::HashSet<String> = self.vars.keys().cloned().collect();
                if let Some(k) = key_var {
                    self.record_assign(k.name, depth + 1, false, true);
                }
                if let ExprKind::Variable(v) = &value_var.kind {
                    self.record_assign(v.name, depth + 1, false, true);
                }
                self.check_stmt(body, depth + 1);
                for (k, info) in self.vars.iter_mut() {
                    if !before_keys.contains(k) {
                        info.maybe_uninit = true;
                    }
                }
            }
            StmtKind::TryCatch {
                try_block,
                catches,
                finally_block,
            } => {
                self.check_stmts(try_block, depth + 1);
                for c in catches {
                    self.record_assign(c.var.name, depth + 1, false, true);
                    self.check_stmts(&c.body, depth + 1);
                }
                if let Some(fin) = finally_block {
                    self.check_stmts(fin, depth + 1);
                }
            }
            _ => {}
        }
    }
}

fn collect_block_scope_leaks(program: &crate::ast::Program<'_>, file_name: &str, issues: &mut Vec<Issue>) {
    // Top-level statements
    let mut top = BlockLeakChecker::new(file_name, issues);
    top.check_stmts(&program.statements, 0);

    for stmt in &program.statements {
        match &stmt.kind {
            StmtKind::FunctionDecl(f) => {
                if let Some(body) = &f.body {
                    let mut checker = BlockLeakChecker::new(file_name, issues);
                    for p in &f.params {
                        checker.record_assign(p.name.name, 0, true, false);
                    }
                    checker.check_stmts(body, 0);
                }
            }
            StmtKind::ClassDecl(c) => {
                for m in &c.members {
                    if let ClassMemberKind::Method(meth) = &m.kind {
                        if let Some(body) = &meth.function.body {
                            let mut checker = BlockLeakChecker::new(file_name, issues);
                            for p in &meth.function.params {
                                checker.record_assign(p.name.name, 0, true, false);
                            }
                            checker.check_stmts(body, 0);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lint::{lint_source_with_options, LintOptions, LintReport};

    #[test]
    fn test_all_new_mago_aligned_rules() {
        let code = r#"
$a = 'hello ' + 'world';
$x = 1;
$x = $x;
$x = $x + 2;
if ($x = 3) {}
while ($x > 0) {}
try {
    doWork();
} catch (Exception $e) {}
fun check($flag) {
    if ($flag) {
        return 1;
    } else {
        return 2;
    }
}
$t = $a ? ($b ? 1 : 2) : 3;
dd($t);
fun many($a, $b, $c, $d, $e, $f) {}
"#;
        let issues = check_lint_rules(code, "test.rhp");
        let codes: Vec<&str> = issues.iter().map(|i| i.code.as_str()).collect();
        for expected in [
            "no-redundant-string-concat",
            "no-self-assignment",
            "use-compound-assignment",
            "no-assign-in-condition",
            "no-empty-loop",
            "no-empty-catch-clause",
            "no-redundant-else",
            "no-nested-ternary",
            "no-debug-symbols",
            "excessive-parameter-list",
        ] {
            assert!(
                codes.contains(&expected),
                "Expected rule '{}' to be reported. Got: {:?}",
                expected,
                codes
            );
        }
    }

    #[test]
    fn test_fix_lint_rules_auto_solves_fixable_rules() {
        let code = r#"
//
$a = 'hello ' + 'world';
$x = 1;
$x = $x;
$x = $x + 2;
while ($x > 0) {}
try {
    doWork();
} catch (Exception $e) {}
fun check($flag) {
    if ($flag) {
        return 1;
    } else {
        return 2;
    }
}
"#;
        let fixed = fix_lint_rules(code);
        assert!(!fixed.contains("//\n"), "Empty comment should be stripped: {}", fixed);
        assert!(fixed.contains("$a = 'hello world';"), "Expected combined string: {}", fixed);
        assert!(!fixed.contains("$x = $x;"), "Self assignment should be removed: {}", fixed);
        assert!(fixed.contains("$x += 2;"), "Expected compound assignment: {}", fixed);
        assert!(!fixed.contains("while ($x > 0)"), "Empty loop should be removed: {}", fixed);
        assert!(fixed.contains("// intentionally ignored"), "Empty catch should be commented: {}", fixed);
        assert!(!fixed.contains("else"), "Redundant else should be unwrapped: {}", fixed);

        // Re-checking the fixed code should have 0 issues for all auto-fixed rules
        let remaining = check_lint_rules(&fixed, "test.rhp");
        assert!(
            remaining.is_empty(),
            "Expected 0 remaining issues after fix_lint_rules, got: {:?}",
            remaining
        );
    }

    #[test]
    fn test_string_style_skips_function_calls_and_literal_only_concat() {
        let opts = LintOptions {
            fix: false,
            case_change: false,
            stream: false,
        };
        let fn_concat = r#"$c = "result: " + strtolower($input);"#;
        let res_fn = lint_source_with_options(fn_concat, "test.rhp", opts);
        assert!(
            res_fn.issues.iter().all(|i| i.code != "string-style"),
            "Function call concat should not trigger string-style: {:?}",
            res_fn.issues
        );

        let lit_concat = r#"$s = "hello " + "world";"#;
        let res_lit = lint_source_with_options(lit_concat, "test.rhp", opts);
        assert!(res_lit.issues.iter().all(|i| i.code != "string-style"));
        assert!(res_lit
            .issues
            .iter()
            .any(|i| i.code == "no-redundant-string-concat"));
    }

    #[test]
    fn test_template_check_mode_reports_string_style_and_rules() {
        let tpl = "<p>Hi</p>\n<@ \"Hello \" . $name @>\n<@?\ndd($name);\n@>";
        let opts = LintOptions {
            fix: false,
            case_change: false,
            stream: false,
        };
        let res = lint_source_with_options(tpl, "views/hello.rade.rhp", opts);
        let codes: Vec<&str> = res.issues.iter().map(|i| i.code.as_str()).collect();
        assert!(
            codes.contains(&"string-style"),
            "Expected string-style in template check mode. Got: {:?}",
            codes
        );
        assert!(
            codes.contains(&"no-debug-symbols"),
            "Expected no-debug-symbols in template check mode. Got: {:?}",
            codes
        );
    }

    #[test]
    fn test_human_and_json_output_include_category_and_help() {
        let mut report = LintReport::new();
        report.files_scanned = 1;
        report.add_issue(
            Issue::new(
                IssueLevel::Note,
                "string-style",
                "String concatenation can be replaced with interpolation.",
                "app.rhp",
                1,
                8,
                7,
                24,
            )
            .with_note("This concatenation contains expressions that support string interpolation")
            .with_help("Use string interpolation like \"Hello {$name}\" instead of concatenation."),
        );

        let human = report.to_human();
        assert!(human.contains("note[string-style]: String concatenation can be replaced with interpolation."));
        assert!(human.contains("--> app.rhp:1:8"));
        assert!(human.contains("= help: Use string interpolation"));
        assert!(human.contains("= note: Category: Consistency"));

        let json = report.to_json();
        assert!(json.contains("\"code\": \"string-style\""));
        assert!(json.contains("\"category\": \"Consistency\""));
        assert!(json.contains("\"help\": \"Use string interpolation"));
    }

    #[test]
    fn test_single_quote_interpolation_warning() {
        let opts = LintOptions {
            fix: false,
            case_change: false,
            stream: false,
        };

        let bad = lint_source_with_options("$s = 'Hi {$name}';", "test.rhp", opts.clone());
        let warn = bad
            .issues
            .iter()
            .find(|i| i.code == "single-quote-interpolation");
        assert!(warn.is_some(), "Expected warning for unescaped {{$ in single quotes");
        assert_eq!(warn.unwrap().level, IssueLevel::Warning);

        let escaped = lint_source_with_options(r#"$s = 'Hi \{$name}';"#, "test.rhp", opts.clone());
        assert!(
            escaped
                .issues
                .iter()
                .all(|i| i.code != "single-quote-interpolation"),
            "Escaped \\{{$ should not warn"
        );

        let double_q = lint_source_with_options(r#"$s = "Hi {$name}";"#, "test.rhp", opts.clone());
        assert!(
            double_q
                .issues
                .iter()
                .all(|i| i.code != "single-quote-interpolation"),
            "Double quotes should not warn"
        );

        let raw_bt = lint_source_with_options("$s = `Hi {$name}`;", "test.rhp", opts);
        assert!(
            raw_bt
                .issues
                .iter()
                .all(|i| i.code != "single-quote-interpolation"),
            "Raw backticks should not warn"
        );
    }

    #[test]
    fn test_block_scope_leak_and_conditional_uninitialized_warnings() {
        let opts = LintOptions {
            fix: false,
            case_change: false,
            stream: false,
        };

        // 1. Assigned in only one branch -> conditional-uninitialized-leak
        let src_uninit = r#"
            fun demo($cond: bool): int {
                if ($cond) {
                    $x = 10;
                }
                return $x;
            }
        "#;
        let rep_uninit = lint_source_with_options(src_uninit, "test.rhp", opts.clone());
        assert!(
            rep_uninit
                .issues
                .iter()
                .any(|i| i.code == "conditional-uninitialized-leak"),
            "Expected conditional-uninitialized-leak, got: {:?}",
            rep_uninit.issues
        );

        // 2. Assigned in all branches -> block-scope-leak
        let src_all = r#"
            fun demo($cond: bool): int {
                if ($cond) {
                    $x = 1;
                } else {
                    $x = 2;
                }
                return $x;
            }
        "#;
        let rep_all = lint_source_with_options(src_all, "test.rhp", opts.clone());
        assert!(
            rep_all.issues.iter().any(|i| i.code == "block-scope-leak"),
            "Expected block-scope-leak, got: {:?}",
            rep_all.issues
        );

        // 3. Hoisted declaration before if -> no leak warning
        let src_hoisted = r#"
            fun demo($cond: bool): int {
                $x = 0;
                if ($cond) {
                    $x = 1;
                } else {
                    $x = 2;
                }
                return $x;
            }
        "#;
        let rep_hoisted = lint_source_with_options(src_hoisted, "test.rhp", opts);
        assert!(
            rep_hoisted
                .issues
                .iter()
                .all(|i| i.code != "block-scope-leak" && i.code != "conditional-uninitialized-leak"),
            "Hoisted variable should not warn, got: {:?}",
            rep_hoisted.issues
        );
    }
}
