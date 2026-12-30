use crate::ast::{
    expr::{Expr, ExprKind},
    stmt::{
        Attribute, CatchClause, ClassConstDecl, ClassDecl, ClassMember, ClassMemberKind, ConstDecl,
        ElseIfBranch, EnumCase, EnumDecl, FunctionDecl, InterfaceDecl, MethodDecl, PropertyDecl,
        Stmt, StmtKind, StructDecl, StructField, SwitchCase, TraitAdaptation, TraitAlias, TraitDecl,
        TraitInsteadOf, TraitUseDecl, UseImport,
    },
    types::{ClassModifiers, Ident, Visibility},
};
use crate::lexer::{
    facade::{is_static_facade, is_static_only, register_tier3_facade},
    span::Span,
    token::Token,
    SpannedToken,
};
use crate::parser::{
    combinator::CombinatorStream,
    error::{ParseError, ParseErrorKind},
};

impl<'s> CombinatorStream<'s> {
    /// Parse a single top-level or block statement.
    pub fn parse_stmt(&mut self) -> Result<Stmt<'s>, ParseError> {
        self.skip_php_tags();
        self.skip_doc_comments();

        let start_span = self.current_span();

        // 1. Empty statement (stray semicolon)
        if self.matches(&Token::SemiColon) {
            return Ok(Stmt::new(StmtKind::Empty, start_span));
        }

        // 2. Block statement `{ ... }`
        if self.check(&Token::OpenBrace) {
            let stmts = self.parse_block_statements()?;
            let end_span = self.current_span();
            return Ok(Stmt::new(StmtKind::Block(stmts), start_span.merge(end_span)));
        }

        // 2a. Colocated test block: `test "name" { ... }`
        if matches!(self.peek().map(|t| &t.token), Some(Token::Ident("test")))
            && matches!(
                self.peek_nth(1).map(|t| &t.token),
                Some(Token::SingleQuotedString(_) | Token::DoubleQuotedString(_))
            )
            && matches!(self.peek_nth(2).map(|t| &t.token), Some(Token::OpenBrace))
        {
            self.advance(); // consume `test`
            let name_tok = self.advance().unwrap();
            let name = match name_tok.token {
                Token::SingleQuotedString(s) | Token::DoubleQuotedString(s) => {
                    s.get(1..s.len().saturating_sub(1)).unwrap_or(s).to_string()
                }
                _ => unreachable!(),
            };
            let body = self.parse_block_statements()?;
            let end_span = self.current_span();
            return Ok(Stmt::new(
                StmtKind::Test { name, body },
                start_span.merge(end_span),
            ));
        }

        // 3. Attributes preceding declarations (`#[Route(...)]`)
        if self.check(&Token::AttributeStart) {
            let attributes = self.parse_attributes()?;
            return self.parse_declaration_with_attributes(attributes, start_span);
        }

        // 3a. Contract directives preceding functions or local variable declarations
        if let Some(contract) = self.parse_optional_contract()? {
            if let Some((_, _, kind, _)) = contract.local_var_directive() {
                // Local `#var` / `#let` / `#const` contract must be immediately followed by `$var: type [= expr];`
                if let Some(tok) = self.peek() {
                    if matches!(tok.token, Token::Variable(_))
                        && self.peek_nth(1).map(|t| &t.token) == Some(&Token::Colon)
                    {
                        let var = self.expect_variable()?;
                        self.expect(Token::Colon)?;
                        let type_hint = self.parse_type_hint()?;
                        let init = if self.matches(&Token::Assign) {
                            Some(self.parse_expr_lowest()?)
                        } else {
                            None
                        };
                        self.expect_statement_terminator()?;
                        let end_span = init
                            .as_ref()
                            .map(|e| e.span)
                            .unwrap_or(type_hint.span);
                        return Ok(Stmt::new(
                            StmtKind::VarDecl {
                                var,
                                type_hint: Some(type_hint),
                                init,
                                contract: Some(contract),
                            },
                            start_span.merge(end_span),
                        ));
                    }
                }
                let directive = kind.directive_name();
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: format!(
                            "`{}` contract must be immediately followed by a typed local variable declaration (`$name: type = ...;`).",
                            directive
                        ),
                    },
                    contract.span,
                ));
            }
            return self.parse_declaration_with_contract(Vec::new(), Some(contract), start_span);
        }

        // 3b. Disallow template directives in RHP source code
        if self.check(&Token::At) {
            let at_span = self.current_span();
            if let Some(tok) = self.peek_nth(1) {
                if matches!(tok.token, Token::Ident(_) | Token::If | Token::For | Token::Foreach) {
                    let dname = match tok.token {
                        Token::Ident(s) => s,
                        Token::If => "if",
                        Token::For => "for",
                        Token::Foreach => "foreach",
                        _ => "directive",
                    };
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: format!(
                                "Template directives (`@{}`) are only valid inside template files (.rhp.html, .rade.rhp). In RHP source code, use `#[{}]` for attributes or standard PHP control flow instead.",
                                dname, dname
                            ),
                        },
                        at_span.merge(tok.span),
                    ));
                }
            }
        }

        // 3b. Reject legacy dynamic include / require constructs
        if let Some(spanned) = self.peek() {
            if let Token::Ident(name) = spanned.token {
                if matches!(name, "require" | "require_once" | "include" | "include_once") {
                    let err_span = spanned.span;
                    return Err(ParseError::new(
                        ParseErrorKind::DynamicIncludeForbidden {
                            construct: name.to_string(),
                        },
                        err_span,
                    ));
                }
            }
        }

        // 3c. Reject legacy declare(...) directive statements
        if self.check(&Token::Declare) {
            let declare_tok = self.advance().unwrap();
            let start_span = declare_tok.span;
            let mut end_span = start_span;
            let mut depth = 0;
            while let Some(tok) = self.peek() {
                if tok.token == Token::OpenParen {
                    depth += 1;
                    self.advance();
                } else if tok.token == Token::CloseParen {
                    if depth > 0 {
                        depth -= 1;
                    }
                    self.advance();
                } else if depth == 0 && tok.token == Token::SemiColon {
                    let semi = self.advance().unwrap();
                    end_span = semi.span;
                    break;
                } else if depth == 0 && tok.token == Token::OpenBrace {
                    break;
                } else {
                    let t = self.advance().unwrap();
                    end_span = t.span;
                }
            }
            return Err(ParseError::new(
                ParseErrorKind::DeclareDirectiveForbidden,
                start_span.merge(end_span),
            ));
        }

        // 4. Strongly-typed variable declaration: colon syntax `$x: int = 10;` or `$x: int;`.
        // Prefix type syntax `int $x = 10;` is rejected.
        if let Some(tok) = self.peek() {
            if matches!(tok.token, Token::Variable(_))
                && self.peek_nth(1).map(|t| &t.token) == Some(&Token::Colon)
            {
                let var = self.expect_variable()?;
                self.expect(Token::Colon)?;
                let type_hint = self.parse_type_hint()?;
                let init = if self.matches(&Token::Assign) {
                    Some(self.parse_expr_lowest()?)
                } else {
                    None
                };
                self.expect_statement_terminator()?;
                let end_span = init
                    .as_ref()
                    .map(|e| e.span)
                    .unwrap_or(type_hint.span);
                return Ok(Stmt::new(
                    StmtKind::VarDecl {
                        var,
                        type_hint: Some(type_hint),
                        init,
                        contract: None,
                    },
                    start_span.merge(end_span),
                ));
            }
        }

        if self.is_prefix_typed_var_decl() {
            let type_hint = self.parse_type_hint()?;
            let var = self.expect_variable()?;
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: format!(
                        "Prefix type syntax '{} {}' is not supported. Use colon type syntax '{}: {}' instead (e.g., '{}: {} = ...;').",
                        type_hint, var.name, var.name, type_hint, var.name, type_hint
                    ),
                },
                type_hint.span.merge(var.span),
            ));
        }

        // 5. Control Flow: If statement
        if self.matches(&Token::If) {
            return self.parse_if_stmt(start_span);
        }

        // 6. Control Flow: While loop
        if self.matches(&Token::While) {
            self.expect(Token::OpenParen)?;
            let condition = self.parse_expr_lowest()?;
            self.expect(Token::CloseParen)?;
            let body = self.parse_stmt()?;
            let span = start_span.merge(body.span);
            return Ok(Stmt::new(
                StmtKind::While {
                    condition,
                    body: Box::new(body),
                },
                span,
            ));
        }

        // 7. Control Flow: Do-While loop
        if self.matches(&Token::Do) {
            let body = self.parse_stmt()?;
            self.expect(Token::While)?;
            self.expect(Token::OpenParen)?;
            let condition = self.parse_expr_lowest()?;
            self.expect(Token::CloseParen)?;
            self.expect_statement_terminator()?;
            let span = start_span.merge(self.current_span());
            return Ok(Stmt::new(
                StmtKind::DoWhile {
                    body: Box::new(body),
                    condition,
                },
                span,
            ));
        }

        // 8. Control Flow: For loop / For-in loop
        if self.matches(&Token::For) {
            // `for $x in $items` with the body on the next indented line.
            // Parentheses and braces are optional here; the linter inserts them.
            if !self.check(&Token::OpenParen) {
                return self.parse_parenless_for_in(start_span);
            }
            self.expect(Token::OpenParen)?;

            let is_for_in = if self.check(&Token::SemiColon) {
                false
            } else {
                let mut is_in = false;
                let mut i = 0;
                while let Some(tok) = self.peek_nth(i) {
                    if tok.token == Token::SemiColon || tok.token == Token::OpenBrace {
                        break;
                    }
                    if tok.token == Token::In {
                        is_in = true;
                        break;
                    }
                    i += 1;
                }
                is_in
            };

            if is_for_in {
                let (key_var, value_var, expr) = self.parse_for_in_header()?;
                self.expect(Token::CloseParen)?;
                let body = self.parse_stmt()?;
                let span = start_span.merge(body.span);
                return Ok(Stmt::new(
                    StmtKind::ForIn {
                        expr,
                        key_var,
                        value_var,
                        body: Box::new(body),
                    },
                    span,
                ));
            } else {
                let init = self.separated_by(|s| s.parse_expr_lowest(), Token::Comma, &Token::SemiColon)?;
                self.expect(Token::SemiColon)?;
                let condition = self.separated_by(|s| s.parse_expr_lowest(), Token::Comma, &Token::SemiColon)?;
                self.expect(Token::SemiColon)?;
                let update = self.separated_by(|s| s.parse_expr_lowest(), Token::Comma, &Token::CloseParen)?;
                self.expect(Token::CloseParen)?;
                let body = self.parse_stmt()?;
                let span = start_span.merge(body.span);
                return Ok(Stmt::new(
                    StmtKind::For {
                        init,
                        condition,
                        update,
                        body: Box::new(body),
                    },
                    span,
                ));
            }
        }

        // 9. Control Flow: Foreach loop
        if self.matches(&Token::Foreach) {
            self.expect(Token::OpenParen)?;
            let expr = self.parse_expr_lowest()?;
            self.expect(Token::As)?;

            let first_var = self.parse_expr_lowest()?;
            let (key_var, value_var) = if self.matches(&Token::DoubleArrow) {
                let second_var = self.parse_expr_lowest()?;
                let k_var = match &first_var.kind {
                    crate::ast::expr::ExprKind::Variable(v) => Some(v.clone()),
                    _ => None,
                };
                (k_var, Box::new(second_var))
            } else {
                (None, Box::new(first_var))
            };

            self.expect(Token::CloseParen)?;
            let body = self.parse_stmt()?;
            let span = start_span.merge(body.span);
            return Ok(Stmt::new(
                StmtKind::Foreach {
                    expr,
                    key_var,
                    value_var,
                    body: Box::new(body),
                },
                span,
            ));
        }

        // 9b. Control Flow: Loop statement (`loop { ... }`)
        if self.matches(&Token::Loop) {
            let body = self.parse_stmt()?;
            let span = start_span.merge(body.span);
            return Ok(Stmt::new(
                StmtKind::Loop {
                    body: Box::new(body),
                },
                span,
            ));
        }

        // 10. Control Flow: Switch statement
        if self.matches(&Token::Switch) {
            self.expect(Token::OpenParen)?;
            let condition = self.parse_expr_lowest()?;
            self.expect(Token::CloseParen)?;
            self.expect(Token::OpenBrace)?;

            let mut cases = Vec::new();
            while !self.check(&Token::CloseBrace) && !self.is_eof() {
                let case_start = self.current_span();
                let is_default = self.matches(&Token::Default);
                let value = if is_default {
                    None
                } else {
                    self.expect(Token::Case)?;
                    Some(self.parse_expr_lowest()?)
                };
                // Colon or semicolon can follow case
                if !self.matches(&Token::Colon) {
                    self.expect(Token::SemiColon)?;
                }

                let mut body = Vec::new();
                while !self.check(&Token::Case)
                    && !self.check(&Token::Default)
                    && !self.check(&Token::CloseBrace)
                    && !self.is_eof()
                {
                    body.push(self.parse_stmt()?);
                }
                let case_end = self.current_span();
                cases.push(SwitchCase {
                    span: case_start.merge(case_end),
                    value,
                    body,
                });
            }
            let close_brace = self.expect(Token::CloseBrace)?;
            let span = start_span.merge(close_brace.span);
            return Ok(Stmt::new(StmtKind::Switch { condition, cases }, span));
        }

        // 11. Break & Continue
        if self.matches(&Token::Break) {
            let level = if !self.check(&Token::SemiColon)
                && !self.check(&Token::CloseBrace)
                && self.peek().map(|t| t.span.line == start_span.line).unwrap_or(false)
            {
                Some(self.parse_expr_lowest()?)
            } else {
                None
            };
            self.expect_statement_terminator()?;
            let span = start_span.merge(self.current_span());
            return Ok(Stmt::new(StmtKind::Break(level), span));
        }
        if self.matches(&Token::Continue) {
            let level = if !self.check(&Token::SemiColon)
                && !self.check(&Token::CloseBrace)
                && self.peek().map(|t| t.span.line == start_span.line).unwrap_or(false)
            {
                Some(self.parse_expr_lowest()?)
            } else {
                None
            };
            self.expect_statement_terminator()?;
            let span = start_span.merge(self.current_span());
            return Ok(Stmt::new(StmtKind::Continue(level), span));
        }

        // 12. Return & Throw
        if self.matches(&Token::Return) {
            let value = if !self.check(&Token::SemiColon)
                && !self.check(&Token::CloseBrace)
                && self.peek().map(|t| t.span.line == start_span.line).unwrap_or(false)
            {
                Some(self.parse_expr_lowest()?)
            } else {
                None
            };
            self.expect_statement_terminator()?;
            let span = start_span.merge(self.current_span());
            return Ok(Stmt::new(StmtKind::Return(value), span));
        }
        if self.matches(&Token::Throw) {
            let expr = self.parse_expr_lowest()?;
            self.expect_statement_terminator()?;
            let span = start_span.merge(expr.span);
            return Ok(Stmt::new(StmtKind::Throw(expr), span));
        }

        // 13. Try-Catch-Finally
        if self.matches(&Token::Try) {
            let try_block = self.parse_block_statements()?;
            let mut catches = Vec::new();

            while self.matches(&Token::Catch) {
                let catch_start = self.current_span();
                self.expect(Token::OpenParen)?;
                let mut types = vec![self.expect_qualified_ident()?];
                while self.matches(&Token::Pipe) {
                    types.push(self.expect_qualified_ident()?);
                }
                let var = self.expect_variable()?;
                self.expect(Token::CloseParen)?;
                let body = self.parse_block_statements()?;
                let catch_end = self.current_span();
                catches.push(CatchClause {
                    span: catch_start.merge(catch_end),
                    types,
                    var,
                    body,
                });
            }

            let finally_block = if self.matches(&Token::Finally) {
                Some(self.parse_block_statements()?)
            } else {
                None
            };

            let span = start_span.merge(self.current_span());
            return Ok(Stmt::new(
                StmtKind::TryCatch {
                    try_block,
                    catches,
                    finally_block,
                },
                span,
            ));
        }

        // 14. Namespace statement
        if self.matches(&Token::Namespace) {
            let name = if self.matches(&Token::Tilde) {
                // Support `namespace ~;` as explicit global namespace indicator
                None
            } else if !self.check(&Token::SemiColon) && !self.check(&Token::OpenBrace) {
                Some(self.expect_qualified_ident()?)
            } else {
                None
            };

            if self.check(&Token::OpenBrace) {
                let prev_ns = self.scope.namespace.clone();
                self.scope.namespace = name.as_ref().map(|id| id.name.to_string());
                let body = self.parse_block_statements()?;
                self.scope.namespace = prev_ns;
                let span = start_span.merge(self.current_span());
                return Ok(Stmt::new(
                    StmtKind::Namespace {
                        name,
                        body: Some(body),
                    },
                    span,
                ));
            } else {
                self.scope.namespace = name.as_ref().map(|id| id.name.to_string());
                self.expect_statement_terminator()?;
                let span = start_span.merge(self.current_span());
                return Ok(Stmt::new(
                    StmtKind::Namespace { name, body: None },
                    span,
                ));
            }
        }

        // 14b. Package import statement (`import "cache";`, `import "vuenice/cache" as Cache;`, `import Cache from "cache";`)
        if self.matches(&Token::Import) {
            let (path, alias) = if let Some(spanned) = self.peek() {
                if let Some(path_str) = spanned
                    .token
                    .unescape_string()
                    .or_else(|| spanned.token.raw_string_content().map(|s| s.to_string()))
                {
                    self.advance();
                    let alias = if self.matches(&Token::As) {
                        Some(self.expect_ident()?)
                    } else {
                        None
                    };
                    (path_str, alias)
                } else {
                    let alias_ident = self.expect_ident()?;
                    let from_ident = self.expect_ident()?;
                    if from_ident.name != "from" {
                        return Err(ParseError::new(
                            ParseErrorKind::UnexpectedToken {
                                expected: "'from'".to_string(),
                                found: from_ident.name.to_string(),
                            },
                            from_ident.span,
                        ));
                    }
                    let path_spanned = self.advance().ok_or_else(|| {
                        ParseError::new(
                            ParseErrorKind::UnexpectedEof {
                                expected: "string literal package name".to_string(),
                            },
                            self.current_span(),
                        )
                    })?;
                    let path_str = path_spanned
                        .token
                        .unescape_string()
                        .or_else(|| path_spanned.token.raw_string_content().map(|s| s.to_string()))
                        .ok_or_else(|| {
                            ParseError::new(
                                ParseErrorKind::UnexpectedToken {
                                    expected: "string literal package name".to_string(),
                                    found: path_spanned.token.as_str().to_string(),
                                },
                                path_spanned.span,
                            )
                        })?;
                    (path_str, Some(alias_ident))
                }
            } else {
                return Err(ParseError::new(
                    ParseErrorKind::UnexpectedEof {
                        expected: "import package or identifier".to_string(),
                    },
                    self.current_span(),
                ));
            };

            self.expect_statement_terminator()?;
            let span = start_span.merge(self.current_span());

            if path.ends_with(".rs") || path.ends_with(".rs\"") || path.ends_with(".rs'") {
                return Err(ParseError::new(
                    ParseErrorKind::DirectRustImportForbidden { path },
                    span,
                ));
            }

            return Ok(Stmt::new(StmtKind::PackageImport { package: path, alias }, span));
        }

        // 15. Use statement
        if self.matches(&Token::Use) {
            // Check if this is a package import (`use "cache";` or `use "vuenice/cache" as Cache;`)
            if let Some(spanned) = self.peek() {
                if let Some(path_str) = spanned
                    .token
                    .unescape_string()
                    .or_else(|| spanned.token.raw_string_content().map(|s| s.to_string()))
                {
                    self.advance();
                    let alias = if self.matches(&Token::As) {
                        Some(self.expect_ident()?)
                    } else {
                        None
                    };
                    self.expect_statement_terminator()?;
                    let span = start_span.merge(self.current_span());

                    if path_str.ends_with(".rs") || path_str.ends_with(".rs\"") || path_str.ends_with(".rs'") {
                        return Err(ParseError::new(
                            ParseErrorKind::DirectRustImportForbidden { path: path_str },
                            span,
                        ));
                    }

                    return Ok(Stmt::new(StmtKind::PackageImport { package: path_str, alias }, span));
                }
            }

            // Optional `fun` or `const` prefix right after `use`:
            if self.check(&Token::Function) {
                let err_span = self.advance().unwrap().span;
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "PHP 'function' keyword is not supported in RHP. Use 'use fun ...' instead.".to_string(),
                    },
                    err_span,
                ));
            }
            let _ = self.matches(&Token::Fun) || self.matches(&Token::Const);

            let mut imports = Vec::new();

            loop {
                // Check for wildcard import at top level: `use *;` or `use App\*`
                if self.check(&Token::Star) {
                    let err_span = self.advance().unwrap().span;
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: "Wildcard imports ('*') are not supported in RHP. Import symbols explicitly for deterministic static analysis and tree-shaking.".to_string(),
                        },
                        err_span,
                    ));
                }

                // Parse base path segments
                let (has_leading_backslash, leading_span) = if self.matches(&Token::Backslash) {
                    (true, Some(self.current_span()))
                } else {
                    (false, None)
                };

                let first_ident = self.expect_ident()?;
                let mut prefix_span = leading_span.map(|s| s.merge(first_ident.span)).unwrap_or(first_ident.span);
                let mut segments: Vec<&'s str> = vec![first_ident.name];

                // Loop while next separator is `\` or `/`, UNLESS followed immediately by `{`
                loop {
                    let is_backslash = self.check(&Token::Backslash);
                    let is_slash = self.check(&Token::Slash);
                    if is_backslash || is_slash {
                        if self.peek_nth(1).map(|t| &t.token) == Some(&Token::OpenBrace) {
                            break;
                        }
                        self.advance(); // consume `\` or `/`
                        if self.check(&Token::Star) {
                            let err_sp = self.advance().unwrap().span;
                            return Err(ParseError::new(
                                ParseErrorKind::Custom {
                                    message: "Wildcard imports ('*') are not supported in RHP. Import symbols explicitly for deterministic static analysis and tree-shaking.".to_string(),
                                },
                                err_sp,
                            ));
                        }
                        let next_ident = self.expect_ident()?;
                        prefix_span = prefix_span.merge(next_ident.span);
                        segments.push(next_ident.name);
                    } else {
                        break;
                    }
                }

                let mut prefix_str = String::new();
                if has_leading_backslash {
                    prefix_str.push('\\');
                }
                prefix_str.push_str(&segments.join("\\"));

                // Check if followed by wildcard: `\*`, `/*`, or `::*`
                if (self.check(&Token::Backslash) || self.check(&Token::Slash) || self.check(&Token::DoubleColon))
                    && self.peek_nth(1).map(|t| &t.token) == Some(&Token::Star)
                {
                    self.advance(); // consume separator
                    let err_sp = self.advance().unwrap().span;
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: "Wildcard imports ('*') are not supported in RHP. Import symbols explicitly for deterministic static analysis and tree-shaking.".to_string(),
                        },
                        err_sp,
                    ));
                }

                // Check for group import: `::{`, `\{`, `/{`, or `{`
                let is_group = if self.check(&Token::DoubleColon) && self.peek_nth(1).map(|t| &t.token) == Some(&Token::OpenBrace) {
                    self.advance(); // consume `::`
                    self.advance(); // consume `{`
                    true
                } else if (self.check(&Token::Backslash) || self.check(&Token::Slash)) && self.peek_nth(1).map(|t| &t.token) == Some(&Token::OpenBrace) {
                    self.advance(); // consume `\` or `/`
                    self.advance(); // consume `{`
                    true
                } else if self.matches(&Token::OpenBrace) {
                    true
                } else {
                    false
                };

                if is_group {
                    struct RawGroupItem<'a> {
                        is_self: bool,
                        ident: Option<Ident<'a>>,
                        alias: Option<Ident<'a>>,
                        span: Span,
                    }

                    let mut raw_items: Vec<RawGroupItem<'s>> = Vec::new();

                    // Parse comma-separated group items until `}`
                    while !self.check(&Token::CloseBrace) && !self.is_eof() {
                        let item_start = self.current_span();
                        if self.check(&Token::Star) {
                            let err_sp = self.advance().unwrap().span;
                            return Err(ParseError::new(
                                ParseErrorKind::Custom {
                                    message: "Wildcard imports ('*') are not supported in RHP. Import symbols explicitly for deterministic static analysis and tree-shaking.".to_string(),
                                },
                                err_sp,
                            ));
                        }

                        // Optional `fun` or `const` prefix inside group
                        if self.check(&Token::Function) {
                            let err_sp = self.advance().unwrap().span;
                            return Err(ParseError::new(
                                ParseErrorKind::Custom {
                                    message: "PHP 'function' keyword is not supported in RHP. Use 'fun' instead.".to_string(),
                                },
                                err_sp,
                            ));
                        }
                        let _ = self.matches(&Token::Fun) || self.matches(&Token::Const);

                        // Check for `self` or `Self`
                        let is_self = matches!(self.peek().map(|t| &t.token), Some(Token::Ident(s)) if s.eq_ignore_ascii_case("self"));
                        if is_self {
                            let self_token = self.advance().unwrap();
                            let alias = if self.matches(&Token::As) {
                                Some(self.expect_ident()?)
                            } else {
                                None
                            };
                            let span = item_start.merge(alias.as_ref().map(|a| a.span).unwrap_or(self_token.span));
                            raw_items.push(RawGroupItem {
                                is_self: true,
                                ident: None,
                                alias,
                                span,
                            });
                        } else {
                            let item_ident = self.expect_ident()?;
                            let alias = if self.matches(&Token::As) {
                                Some(self.expect_ident()?)
                            } else {
                                None
                            };
                            let span = item_start.merge(alias.as_ref().map(|a| a.span).unwrap_or(item_ident.span));
                            raw_items.push(RawGroupItem {
                                is_self: false,
                                ident: Some(item_ident),
                                alias,
                                span,
                            });
                        }

                        if !self.matches(&Token::Comma) {
                            break;
                        }
                    }
                    self.expect(Token::CloseBrace)?;

                    let (parent_ns, stem) = match prefix_str.rsplit_once('\\') {
                        Some((p, s)) => (Some(p), s),
                        None => (None, prefix_str.as_str()),
                    };

                    let has_self_or_stem = raw_items.iter().any(|item| {
                        item.is_self || (parent_ns.is_some() && item.ident.as_ref().map(|id| id.name) == Some(stem))
                    });

                    for item in raw_items {
                        if item.is_self || (has_self_or_stem && item.ident.as_ref().map(|id| id.name) == Some(stem)) {
                            let leaked_name: &'s str = Box::leak(prefix_str.clone().into_boxed_str());
                            if let Some(ref a) = item.alias {
                                self.register_user_function(a.name);
                            } else {
                                self.register_user_function(stem);
                            }
                            imports.push(UseImport {
                                span: item.span,
                                name: Ident::new(leaked_name, prefix_span),
                                alias: item.alias,
                            });
                        } else {
                            let item_ident = item.ident.unwrap();
                            let base = if has_self_or_stem {
                                parent_ns.unwrap_or(&prefix_str)
                            } else {
                                &prefix_str
                            };
                            let full_target = format!("{}\\{}", base, item_ident.name);
                            let leaked_name: &'s str = Box::leak(full_target.into_boxed_str());
                            if let Some(ref a) = item.alias {
                                self.register_user_function(a.name);
                            } else {
                                self.register_user_function(item_ident.name);
                            }
                            imports.push(UseImport {
                                span: item.span,
                                name: Ident::new(leaked_name, item_ident.span),
                                alias: item.alias,
                            });
                        }
                    }
                } else {
                    // Single import
                    let alias = if self.matches(&Token::As) {
                        Some(self.expect_ident()?)
                    } else {
                        None
                    };
                    let span = prefix_span.merge(alias.as_ref().map(|a| a.span).unwrap_or(prefix_span));
                    let short_name = alias.as_ref().map(|a| a.name).unwrap_or_else(|| {
                        prefix_str.rsplit('\\').next().unwrap_or(&prefix_str)
                    });
                    self.register_user_function(short_name);
                    let leaked_name: &'s str = Box::leak(prefix_str.into_boxed_str());
                    imports.push(UseImport {
                        span,
                        name: Ident::new(leaked_name, prefix_span),
                        alias,
                    });
                }

                if !self.matches(&Token::Comma) {
                    break;
                }
            }

            self.expect_statement_terminator()?;
            let span = start_span.merge(self.current_span());
            return Ok(Stmt::new(StmtKind::Use(imports), span));
        }

        // 16. Global variables
        if self.matches(&Token::Global) {
            let vars = self.separated_by(
                |s| s.expect_variable(),
                Token::Comma,
                &Token::SemiColon,
            )?;
            self.expect_statement_terminator()?;
            let span = start_span.merge(self.current_span());
            return Ok(Stmt::new(StmtKind::Global(vars), span));
        }

        // 17. Unset statement: unset($x), unset($arr['k']), unset($a, $b)
        if self.matches(&Token::Unset) {
            let _open_paren = self.expect(Token::OpenParen)?;
            let mut stmts = Vec::new();
            let mut vars = Vec::new();
            while !self.check(&Token::CloseParen) && !self.is_eof() {
                let expr = self.parse_expr_lowest()?;
                match &expr.kind {
                    ExprKind::ArrayIndex { index: None, .. } => {
                        return Err(ParseError::new(
                            ParseErrorKind::InvalidUnsetTarget {
                                reason: "Cannot unset empty array subscript `[]`".to_string(),
                            },
                            expr.span,
                        ));
                    }
                    ExprKind::ArrayIndex { .. } | ExprKind::Variable(_) => {
                        vars.push(expr);
                    }
                    _ => {
                        return Err(ParseError::new(
                            ParseErrorKind::InvalidUnsetTarget {
                                reason: "Only variables and array/map elements can be unset".to_string(),
                            },
                            expr.span,
                        ));
                    }
                }
                if !self.matches(&Token::Comma) {
                    break;
                }
            }
            let close_paren = self.expect(Token::CloseParen)?;
            self.expect_statement_terminator()?;
            let span = start_span.merge(close_paren.span);

            if !vars.is_empty() {
                stmts.push(Stmt::new(StmtKind::Unset(vars), span));
            }
            if stmts.len() == 1 {
                return Ok(stmts.pop().unwrap());
            } else {
                return Ok(Stmt::new(StmtKind::Block(stmts), span));
            }
        }

        // 18. `echo` was removed. Output is print() / println().
        if self.matches(&Token::Echo) {
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: "echo was removed. Use print() for output without a newline, or println() to add one.".to_string(),
                },
                start_span,
            ));
        }

        // 18. Defer statement. `defer(...)` is the Future::defer call, not a statement.
        if self.check(&Token::Defer)
            && self.peek_nth(1).map(|t| &t.token) != Some(&Token::OpenParen)
        {
            self.advance();
            let body = self.parse_stmt()?;
            let span = start_span.merge(body.span);
            return Ok(Stmt::new(StmtKind::Defer(Box::new(body)), span));
        }

        // 18b. Constant declaration (`const PI = 3.14;`, `const PI: float = 3.14;`, `private const ...`, `public const ...`)
        let is_const_start = self.check(&Token::Const)
            || ((self.check(&Token::Private) || self.check(&Token::Public))
                && self.peek_nth(1).map(|t| &t.token) == Some(&Token::Const));
        if is_const_start {
            let visibility = if self.matches(&Token::Private) {
                Visibility::Private
            } else {
                let _ = self.matches(&Token::Public);
                Visibility::Public
            };
            self.expect(Token::Const)?;
            let consts = self.separated_by(
                |s| {
                    let start_sp = s.current_span();
                    let name = s.expect_ident()?;
                    let type_hint = if s.matches(&Token::Colon) {
                        Some(s.parse_type_hint()?)
                    } else {
                        None
                    };
                    s.expect(Token::Assign)?;
                    let value = s.parse_expr_lowest()?;
                    let span = start_sp.merge(value.span);
                    Ok(ConstDecl {
                        span,
                        visibility,
                        name,
                        type_hint,
                        value,
                    })
                },
                Token::Comma,
                &Token::SemiColon,
            )?;
            self.expect_statement_terminator()?;
            let span = start_span.merge(self.current_span());
            return Ok(Stmt::new(StmtKind::Const(consts), span));
        }

        // 19. Declarations: Function, Class, Interface, Trait, Enum
        if self.check_declaration_start() {
            return self.parse_declaration_with_attributes(Vec::new(), start_span);
        }

        // 20. Default Fallback: Expression statement
        let expr = self.parse_expr_lowest()?;
        // Optional statement terminator (semicolon is required except before closing brace or EOF)
        if !self.check(&Token::CloseBrace) && !self.is_eof() {
            self.expect_statement_terminator()?;
        }
        let span = start_span.merge(expr.span);
        Ok(Stmt::new(StmtKind::Expr(expr), span))
    }

    /// Check if current tokens signal the beginning of a top-level declaration.
    fn check_declaration_start(&self) -> bool {
        match self.peek().map(|t| &t.token) {
            Some(
                Token::Fun
                | Token::Function
                | Token::Async
                | Token::Class
                | Token::Abstract
                | Token::Final
                | Token::Readonly
                | Token::Shared
                | Token::Interface
                | Token::Trait
                | Token::Enum
                | Token::Struct,
            ) => true,
            Some(Token::Static) => {
                matches!(
                    self.peek_nth(1).map(|t| &t.token),
                    Some(Token::Class | Token::Fun | Token::Function)
                )
            }
            _ => false,
        }
    }

    /// Parse declarations that may carry attribute annotations.
    fn parse_declaration_with_attributes(
        &mut self,
        attributes: Vec<Attribute<'s>>,
        start_span: Span,
    ) -> Result<Stmt<'s>, ParseError> {
        let contract = self.parse_optional_contract()?;
        if let Some(ref c) = contract {
            if let Some((_, _, kind, _)) = c.local_var_directive() {
                let directive = kind.directive_name();
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: format!(
                            "`{}` contract is only valid immediately above a local variable declaration.",
                            directive
                        ),
                    },
                    c.span,
                ));
            }
        }
        self.parse_declaration_with_contract(attributes, contract, start_span)
    }

    /// Parse declarations that may carry attribute annotations and/or a contract.
    fn parse_declaration_with_contract(
        &mut self,
        attributes: Vec<Attribute<'s>>,
        contract: Option<crate::ast::contract::Contract<'s>>,
        start_span: Span,
    ) -> Result<Stmt<'s>, ParseError> {
        let is_async = self.matches(&Token::Async);

        if self.check(&Token::Function) {
            let err_span = self.advance().unwrap().span;
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: "PHP 'function' keyword is not supported in RHP. Use 'fun' for function declarations or 'fn' for closures.".to_string(),
                },
                err_span,
            ));
        }

        // Standalone Function
        if self.matches(&Token::Fun) {
            let name = self.expect_ident()?;
            self.register_user_function(name.name);
            let (params, return_type, body) = self.with_function_scope(name.name, |stream| {
                let params = stream.parse_formal_parameters()?;
                let return_type = if stream.matches(&Token::Arrow) {
                    Some(stream.parse_type_hint()?)
                } else if stream.check(&Token::Colon) {
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: "Return type operator ':' has been replaced with '->'.".to_string(),
                        },
                        stream.current_span(),
                    ));
                } else {
                    None
                };
                let body = if stream.matches(&Token::SemiColon) {
                    None
                } else {
                    Some(stream.parse_block_statements()?)
                };
                Ok((params, return_type, body))
            })?;
            let span = start_span.merge(self.current_span());
            return Ok(Stmt::new(
                StmtKind::FunctionDecl(FunctionDecl {
                    span,
                    attributes,
                    contract,
                    is_async,
                    name,
                    params,
                    return_type,
                    body,
                }),
                span,
            ));
        }

        if let Some(ref c) = contract {
            if c.props().is_empty() {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Function contract (`#param`, `#returns`, `#throws`) must be immediately followed by a function or method declaration.".to_string(),
                    },
                    c.span,
                ));
            }
            if !self.check(&Token::Struct) && !self.check(&Token::Class) {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Property contract (`#prop`) must be immediately followed by a struct or class declaration.".to_string(),
                    },
                    c.span,
                ));
            }
        }

        // Class Modifiers (can appear in any combination: `static class`, `final readonly class`, `shared class`, etc.)
        let mut is_abstract = false;
        let mut is_final = false;
        let mut is_readonly = false;
        let mut is_static_mod = false;
        let mut is_shared = false;

        loop {
            if self.matches(&Token::Static) {
                is_static_mod = true;
            } else if self.matches(&Token::Abstract) {
                is_abstract = true;
            } else if self.matches(&Token::Final) {
                is_final = true;
            } else if self.matches(&Token::Readonly) {
                is_readonly = true;
            } else if self.matches(&Token::Shared) {
                is_shared = true;
            } else {
                break;
            }
        }

        // Script-land static facades can also be declared via attributes (#[StaticOnly], #[Facade], #[StaticFacade])
        // and shared classes via #[Shared]
        for attr in &attributes {
            let attr_name = attr.name.name;
            if attr_name == "StaticOnly" || attr_name == "Facade" || attr_name == "StaticFacade" {
                is_static_mod = true;
            } else if attr_name == "Shared" {
                is_shared = true;
            }
        }

        let modifiers = ClassModifiers {
            is_abstract,
            is_final,
            is_readonly,
            is_static_only: is_static_mod,
            is_shared,
        };

        // Class declaration
        if self.matches(&Token::Class) {
            let name = self.expect_ident()?;
            if is_static_mod {
                register_tier3_facade(name.name, "User-defined Tier 3 script static facade", true);
            }
            let extends = if self.matches(&Token::Extends) {
                let parent = self.expect_qualified_ident()?;
                // Extending static facades (e.g., `extends Arr`, `extends Str`, or Tier 2/3 static facades) is strictly forbidden
                let check_name = parent.name.strip_prefix('\\').unwrap_or(parent.name);
                if is_static_facade(check_name) || is_static_only(check_name) {
                    return Err(ParseError::new(
                        ParseErrorKind::StaticFacadeInheritanceForbidden {
                            class_name: parent.name.to_string(),
                        },
                        parent.span,
                    ));
                }
                Some(parent)
            } else {
                None
            };
            let implements = if self.matches(&Token::Implements) {
                self.separated_by(|s| s.expect_qualified_ident(), Token::Comma, &Token::OpenBrace)?
            } else {
                Vec::new()
            };

            let class_fqn = match &self.scope.namespace {
                Some(ns) => format!("{}\\{}", ns, name.name),
                None => name.name.to_string(),
            };
            self.expect(Token::OpenBrace)?;
            let members = self.with_class_scope(class_fqn, |stream| {
                let mut members = Vec::new();
                while !stream.check(&Token::CloseBrace) && !stream.is_eof() {
                    stream.skip_doc_comments();
                    if stream.check(&Token::CloseBrace) {
                        break;
                    }
                    members.push(stream.parse_class_member()?);
                }
                Ok(members)
            })?;
            let close_brace = self.expect(Token::CloseBrace)?;
            let span = start_span.merge(close_brace.span);
            return Ok(Stmt::new(
                StmtKind::ClassDecl(ClassDecl {
                    span,
                    attributes,
                    modifiers,
                    name,
                    extends,
                    implements,
                    members,
                }),
                span,
            ));
        }

        // Interface declaration
        if self.matches(&Token::Interface) {
            let name = self.expect_ident()?;
            let extends = if self.matches(&Token::Extends) {
                self.separated_by(|s| s.expect_qualified_ident(), Token::Comma, &Token::OpenBrace)?
            } else {
                Vec::new()
            };
            let iface_fqn = match &self.scope.namespace {
                Some(ns) => format!("{}\\{}", ns, name.name),
                None => name.name.to_string(),
            };
            self.expect(Token::OpenBrace)?;
            let methods = self.with_class_scope(iface_fqn, |stream| {
                let mut methods = Vec::new();
                while !stream.check(&Token::CloseBrace) && !stream.is_eof() {
                    stream.skip_doc_comments();
                    if stream.check(&Token::CloseBrace) {
                        break;
                    }
                    let member = stream.parse_class_member()?;
                    if let ClassMemberKind::Method(m) = member.kind {
                        methods.push(m);
                    }
                }
                Ok(methods)
            })?;
            let close_brace = self.expect(Token::CloseBrace)?;
            let span = start_span.merge(close_brace.span);
            return Ok(Stmt::new(
                StmtKind::InterfaceDecl(InterfaceDecl {
                    span,
                    attributes,
                    name,
                    extends,
                    methods,
                }),
                span,
            ));
        }

        // Trait declaration
        if self.matches(&Token::Trait) {
            let name = self.expect_ident()?;
            let trait_fqn = match &self.scope.namespace {
                Some(ns) => format!("{}\\{}", ns, name.name),
                None => name.name.to_string(),
            };
            self.expect(Token::OpenBrace)?;
            let members = self.with_trait_scope(trait_fqn, |stream| {
                let mut members = Vec::new();
                while !stream.check(&Token::CloseBrace) && !stream.is_eof() {
                    stream.skip_doc_comments();
                    if stream.check(&Token::CloseBrace) {
                        break;
                    }
                    members.push(stream.parse_class_member()?);
                }
                Ok(members)
            })?;
            let close_brace = self.expect(Token::CloseBrace)?;
            let span = start_span.merge(close_brace.span);
            return Ok(Stmt::new(
                StmtKind::TraitDecl(TraitDecl {
                    span,
                    attributes,
                    name,
                    members,
                }),
                span,
            ));
        }

        // Enum declaration
        if self.matches(&Token::Enum) {
            let name = self.expect_ident()?;
            let backing_type = if self.matches(&Token::Colon) {
                Some(self.parse_type_hint()?)
            } else {
                None
            };
            let implements = if self.matches(&Token::Implements) {
                self.separated_by(|s| s.expect_qualified_ident(), Token::Comma, &Token::OpenBrace)?
            } else {
                Vec::new()
            };
            let enum_fqn = match &self.scope.namespace {
                Some(ns) => format!("{}\\{}", ns, name.name),
                None => name.name.to_string(),
            };
            self.expect(Token::OpenBrace)?;
            let (cases, methods) = self.with_class_scope(enum_fqn, |stream| {
                let mut cases = Vec::new();
                let mut methods = Vec::new();

                while !stream.check(&Token::CloseBrace) && !stream.is_eof() {
                    stream.skip_doc_comments();
                    if stream.check(&Token::CloseBrace) {
                        break;
                    }
                    let member_attrs = stream.parse_attributes()?;
                    if stream.matches(&Token::Case) {
                        let case_start = stream.current_span();
                        let case_name = stream.expect_ident()?;
                        let case_val = if stream.matches(&Token::Assign) {
                            Some(stream.parse_expr_lowest()?)
                        } else {
                            None
                        };
                        stream.expect_statement_terminator()?;
                        let case_span = case_start.merge(stream.current_span());
                        cases.push(EnumCase {
                            span: case_span,
                            attributes: member_attrs,
                            name: case_name,
                            value: case_val,
                        });
                    } else {
                        let member = stream.parse_class_member()?;
                        if let ClassMemberKind::Method(m) = member.kind {
                            methods.push(m);
                        }
                    }
                }
                Ok((cases, methods))
            })?;
            let close_brace = self.expect(Token::CloseBrace)?;
            let span = start_span.merge(close_brace.span);
            return Ok(Stmt::new(
                StmtKind::EnumDecl(EnumDecl {
                    span,
                    attributes,
                    name,
                    backing_type,
                    implements,
                    cases,
                    methods,
                }),
                span,
            ));
        }

        // Struct declaration
        if self.matches(&Token::Struct) {
            if is_abstract || is_final || is_readonly || is_static_mod || is_shared || is_async {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "struct cannot have behavior, use class.".to_string(),
                    },
                    start_span,
                ));
            }
            let name = self.expect_ident()?;
            if self.check(&Token::Extends) || self.check(&Token::Implements) {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "struct cannot have behavior, use class.".to_string(),
                    },
                    self.current_span(),
                ));
            }
            self.expect(Token::OpenBrace)?;
            let mut fields = Vec::new();
            while !self.check(&Token::CloseBrace) && !self.is_eof() {
                self.skip_doc_comments();
                if self.check(&Token::CloseBrace) {
                    break;
                }
                let field_start = self.current_span();
                let field_attrs = self.parse_attributes()?;
                if matches!(
                    self.peek().map(|t| &t.token),
                    Some(
                        Token::Fun
                            | Token::Function
                            | Token::Fn
                            | Token::Public
                            | Token::Protected
                            | Token::Private
                            | Token::Static
                            | Token::Const
                            | Token::Use
                            | Token::Readonly
                            | Token::Shared
                            | Token::Abstract
                            | Token::Final
                    )
                ) {
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: "struct cannot have behavior, use class.".to_string(),
                        },
                        self.current_span(),
                    ));
                }
                let field_name = self.expect_ident()?;
                if !self.matches(&Token::Colon) {
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: format!(
                                "struct field '{}' requires a type annotation (e.g. '{}: int').",
                                field_name.name, field_name.name
                            ),
                        },
                        field_name.span,
                    ));
                }
                let type_hint = self.parse_type_hint()?;
                if self.check(&Token::Assign) {
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: "struct fields cannot have default values in v1.".to_string(),
                        },
                        self.current_span(),
                    ));
                }
                let field_span = field_start.merge(type_hint.span);
                fields.push(StructField {
                    span: field_span,
                    attributes: field_attrs,
                    name: field_name,
                    type_hint,
                });
                if !self.matches(&Token::Comma) && !self.check(&Token::CloseBrace) {
                    self.expect(Token::Comma)?;
                }
            }
            let close_brace = self.expect(Token::CloseBrace)?;
            let span = start_span.merge(close_brace.span);
            return Ok(Stmt::new(
                StmtKind::StructDecl(StructDecl {
                    span,
                    attributes,
                    contract,
                    name,
                    fields,
                }),
                span,
            ));
        }

        Err(ParseError::new(
            ParseErrorKind::UnexpectedToken {
                expected: "declaration (function, class, interface, trait, enum, struct)".to_string(),
                found: self.peek().map(|t| t.token.as_str()).unwrap_or("EOF").to_string(),
            },
            start_span,
        ))
    }

    /// Parse a single member inside a class, trait, or interface body.
    pub fn parse_class_member(&mut self) -> Result<ClassMember<'s>, ParseError> {
        let start_span = self.current_span();
        let attributes = self.parse_attributes()?;
        let contract = self.parse_optional_contract()?;
        if let Some(ref c) = contract {
            if let Some((_, _, kind, _)) = c.local_var_directive() {
                let directive = kind.directive_name();
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: format!(
                            "`{}` contract is only valid immediately above a local variable declaration.",
                            directive
                        ),
                    },
                    c.span,
                ));
            }
        }

        // Trait use statement inside class or trait
        if self.matches(&Token::Use) {
            let mut traits = Vec::new();
            traits.push(self.expect_qualified_ident()?);
            while self.matches(&Token::Comma) {
                traits.push(self.expect_qualified_ident()?);
            }

            let mut adaptations = Vec::new();
            if self.matches(&Token::OpenBrace) {
                while !self.check(&Token::CloseBrace) && !self.is_eof() {
                    if self.matches(&Token::SemiColon) {
                        continue;
                    }

                    let item_start = self.current_span();
                    let first_ident = self.expect_qualified_ident()?;
                    let (trait_name, method) = if self.matches(&Token::DoubleColon) {
                        let method_ident = self.expect_ident()?;
                        (Some(first_ident), method_ident)
                    } else {
                        (None, first_ident)
                    };

                    if self.matches(&Token::Insteadof) {
                        let mut instead_of = Vec::new();
                        instead_of.push(self.expect_qualified_ident()?);
                        while self.matches(&Token::Comma) {
                            instead_of.push(self.expect_qualified_ident()?);
                        }
                        if self.check(&Token::SemiColon) {
                            self.advance();
                        } else if !self.check(&Token::CloseBrace) {
                            self.expect_statement_terminator()?;
                        }
                        let span = item_start.merge(self.current_span());
                        adaptations.push(TraitAdaptation::InsteadOf(TraitInsteadOf {
                            span,
                            trait_name,
                            method,
                            instead_of,
                        }));
                    } else if self.matches(&Token::As) {
                        let visibility = if self.matches(&Token::Public) {
                            Some(Visibility::Public)
                        } else if self.matches(&Token::Protected) {
                            Some(Visibility::Protected)
                        } else if self.matches(&Token::Private) {
                            Some(Visibility::Private)
                        } else {
                            None
                        };

                        let alias = if !self.check(&Token::SemiColon) && !self.check(&Token::CloseBrace) {
                            Some(self.expect_ident()?)
                        } else {
                            None
                        };

                        if visibility.is_none() && alias.is_none() {
                            return Err(ParseError::new(
                                ParseErrorKind::UnexpectedToken {
                                    expected: "method alias name or visibility modifier (public, protected, private)".to_string(),
                                    found: self.peek().map(|t| t.token.as_str()).unwrap_or("EOF").to_string(),
                                },
                                self.current_span(),
                            ));
                        }

                        if self.check(&Token::SemiColon) {
                            self.advance();
                        } else if !self.check(&Token::CloseBrace) {
                            self.expect_statement_terminator()?;
                        }
                        let span = item_start.merge(self.current_span());
                        adaptations.push(TraitAdaptation::Alias(TraitAlias {
                            span,
                            trait_name,
                            method,
                            visibility,
                            alias,
                        }));
                    } else {
                        return Err(ParseError::new(
                            ParseErrorKind::UnexpectedToken {
                                expected: "'insteadof' or 'as'".to_string(),
                                found: self.peek().map(|t| t.token.as_str()).unwrap_or("EOF").to_string(),
                            },
                            self.current_span(),
                        ));
                    }
                }
                self.expect(Token::CloseBrace)?;
                if self.check(&Token::SemiColon) {
                    self.advance();
                }
            } else {
                self.expect_statement_terminator()?;
            }

            let span = start_span.merge(self.current_span());
            return Ok(ClassMember {
                span,
                kind: ClassMemberKind::TraitUse(TraitUseDecl { traits, adaptations }),
            });
        }

        // Modifiers: visibility, static, abstract, final, readonly, open, override in any order
        let mut visibility = Visibility::Public;
        let mut is_static = false;
        let mut is_abstract = false;
        let mut is_final = false;
        let mut is_readonly = false;
        let mut is_override = false;

        loop {
            if self.matches(&Token::Public) {
                visibility = Visibility::Public;
            } else if self.matches(&Token::Protected) {
                visibility = Visibility::Protected;
            } else if self.matches(&Token::Private) {
                visibility = Visibility::Private;
            } else if self.matches(&Token::Static) {
                is_static = true;
            } else if self.matches(&Token::Abstract) {
                is_abstract = true;
            } else if self.matches(&Token::Final) {
                is_final = true;
            } else if self.matches(&Token::Readonly) {
                is_readonly = true;
            } else {
                break;
            }
        }

        for attr in &attributes {
            let attr_name = attr.name.name.strip_prefix('\\').unwrap_or(attr.name.name);
            if attr_name.eq_ignore_ascii_case("Override") {
                is_override = true;
            }
        }

        // Constant member `const NAME = value;`
        if self.matches(&Token::Const) {
            let name = self.expect_ident()?;
            self.expect(Token::Assign)?;
            let value = self.parse_expr_lowest()?;
            self.expect_statement_terminator()?;
            let span = start_span.merge(value.span);
            return Ok(ClassMember {
                span,
                kind: ClassMemberKind::Constant(ClassConstDecl {
                    attributes,
                    visibility,
                    is_final,
                    name,
                    value,
                }),
            });
        }

        // Method member `fun name(params): return_type { ... }`
        let is_async = self.matches(&Token::Async);
        if self.check(&Token::Function) {
            let err_span = self.advance().unwrap().span;
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: "PHP 'function' keyword is not supported in RHP. Use 'fun' for method declarations.".to_string(),
                },
                err_span,
            ));
        }
        if self.matches(&Token::Fun) {
            let name = self.expect_ident()?;
            let (params, return_type, body) = self.with_function_scope(name.name, |stream| {
                let params = stream.parse_formal_parameters()?;
                let return_type = if stream.matches(&Token::Arrow) {
                    Some(stream.parse_type_hint()?)
                } else if stream.check(&Token::Colon) {
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: "Return type operator ':' has been replaced with '->'.".to_string(),
                        },
                        stream.current_span(),
                    ));
                } else {
                    None
                };
                let body = if stream.matches(&Token::SemiColon) {
                    None
                } else {
                    Some(stream.parse_block_statements()?)
                };
                Ok((params, return_type, body))
            })?;
            let span = start_span.merge(self.current_span());
            return Ok(ClassMember {
                span,
                kind: ClassMemberKind::Method(MethodDecl {
                    attributes: attributes.clone(),
                    visibility,
                    is_static,
                    is_abstract,
                    is_final,
                    is_override,
                    function: FunctionDecl {
                        span,
                        attributes,
                        contract,
                        is_async,
                        name,
                        params,
                        return_type,
                        body,
                    },
                }),
            });
        }

        if let Some(c) = contract {
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: "Method contract (`#param`, `#returns`, `#throws`) must be immediately followed by a method declaration.".to_string(),
                },
                c.span,
            ));
        }

        // Property member `[visibility] [static] [readonly] $name[: type] [= default];`
        // Prefix type syntax `int $name` is rejected with an informative error.
        if !self.check_fn(|t| matches!(t, Token::Variable(_))) {
            let prefix_type = self.parse_type_hint()?;
            let name = self.expect_variable()?;
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: format!(
                        "Prefix type syntax '{} {}' is not supported for properties. Use colon syntax '{}: {}' instead.",
                        prefix_type, name.name, name.name, prefix_type
                    ),
                },
                prefix_type.span.merge(name.span),
            ));
        }

        let name = self.expect_variable()?;
        let type_hint = if self.matches(&Token::Colon) {
            Some(self.parse_type_hint()?)
        } else {
            None
        };
        let default = if self.matches(&Token::Assign) {
            Some(self.parse_expr_lowest()?)
        } else {
            None
        };
        self.expect_statement_terminator()?;
        let span = start_span.merge(self.current_span());

        Ok(ClassMember {
            span,
            kind: ClassMemberKind::Property(PropertyDecl {
                attributes,
                visibility,
                is_static,
                is_readonly,
                type_hint,
                name,
                default,
            }),
        })
    }

    /// `for $x in $items` or `for $k => $v in $items`, without parentheses.
    ///
    /// A brace block is always accepted. A bare body is accepted only when it
    /// starts on a later line and is indented further than `for`.
    fn parse_parenless_for_in(&mut self, start_span: Span) -> Result<Stmt<'s>, ParseError> {
        let header_line = start_span.line;
        let header_col = start_span.col;
        let (key_var, value_var, expr) = self.parse_for_in_header()?;
        self.skip_ignored_comments();
        self.expect_parenless_for_in_body(header_line, header_col)?;
        let body = self.parse_stmt()?;
        let span = start_span.merge(body.span);
        Ok(Stmt::new(
            StmtKind::ForIn {
                expr,
                key_var,
                value_var,
                body: Box::new(body),
            },
            span,
        ))
    }

    /// Binding and iterable of a for-in header: `$v in $items` or `$k => $v in $items`.
    fn parse_for_in_header(
        &mut self,
    ) -> Result<
        (
            Option<crate::ast::types::Variable<'s>>,
            Box<Expr<'s>>,
            Expr<'s>,
        ),
        ParseError,
    > {
        let first_expr = self.parse_expr_lowest()?;
        let (key_var, value_var) = if self.matches(&Token::DoubleArrow) {
            let second_expr = self.parse_expr_lowest()?;
            let k_var = match &first_expr.kind {
                crate::ast::expr::ExprKind::Variable(v) => Some(v.clone()),
                _ => None,
            };
            (k_var, Box::new(second_expr))
        } else {
            (None, Box::new(first_expr))
        };
        self.expect(Token::In)?;
        let expr = self.parse_expr_lowest()?;
        Ok((key_var, value_var, expr))
    }

    fn skip_ignored_comments(&mut self) {
        while let Some(tok) = self.peek() {
            if matches!(tok.token, Token::BlockComment | Token::DocComment(_)) {
                self.advance();
            } else {
                break;
            }
        }
    }

    fn expect_parenless_for_in_body(&self, header_line: usize, header_col: usize) -> Result<(), ParseError> {
        let Some(tok) = self.peek() else {
            return Err(ParseError::new(
                ParseErrorKind::UnexpectedEof {
                    expected: "an indented for-in body".to_string(),
                },
                self.current_span(),
            ));
        };
        if matches!(tok.token, Token::OpenBrace) {
            return Ok(());
        }
        if tok.span.line > header_line && tok.span.col > header_col {
            return Ok(());
        }
        Err(ParseError::new(
            ParseErrorKind::Custom {
                message: "A for-in loop without parentheses is valid only when the body is on the next line and indented further than `for`. Use `for ($x in $items) { ... }` or indent the body.".to_string(),
            },
            tok.span,
        ))
    }

    /// Parse an if statement with optional elseif and else branches.
    fn parse_if_stmt(&mut self, start_span: Span) -> Result<Stmt<'s>, ParseError> {
        self.expect(Token::OpenParen)?;
        let condition = self.parse_expr_lowest()?;
        self.expect(Token::CloseParen)?;
        let then_branch = self.parse_stmt()?;

        let mut elseif_branches = Vec::new();
        while self.matches(&Token::Elseif) {
            let branch_start = self.current_span();
            self.expect(Token::OpenParen)?;
            let elif_cond = self.parse_expr_lowest()?;
            self.expect(Token::CloseParen)?;
            let elif_body = self.parse_stmt()?;
            let branch_span = branch_start.merge(elif_body.span);
            elseif_branches.push(ElseIfBranch {
                span: branch_span,
                condition: elif_cond,
                body: elif_body,
            });
        }

        let else_branch = if self.matches(&Token::Else) {
            if self.check(&Token::If) {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Use the single keyword 'elseif' instead of 'else if' for conditional chaining.".to_string(),
                    },
                    self.current_span(),
                ));
            }
            Some(Box::new(self.parse_stmt()?))
        } else {
            None
        };

        let end_span = else_branch
            .as_ref()
            .map(|e| e.span)
            .or_else(|| elseif_branches.last().map(|b| b.span))
            .unwrap_or(then_branch.span);
        let span = start_span.merge(end_span);

        Ok(Stmt::new(
            StmtKind::If {
                condition,
                then_branch: Box::new(then_branch),
                elseif_branches,
                else_branch,
            },
            span,
        ))
    }

    /// Expect statement terminator (semicolon `;` or newline/closing brace/EOF).
    fn expect_statement_terminator(&mut self) -> Result<SpannedToken<'s>, ParseError> {
        if self.matches(&Token::SemiColon) {
            let span = self.previous_token().map(|t| t.span).unwrap_or_else(|| self.current_span());
            return Ok(SpannedToken::new(Token::SemiColon, span));
        }
        let prev_span = self.previous_token().map(|t| t.span).unwrap_or_else(|| self.current_span());
        // Allow automatic semicolon termination across newlines, before closing brace, or at EOF
        if let Some(next) = self.peek() {
            if next.token == Token::CloseBrace || next.span.line > prev_span.line {
                return Ok(SpannedToken::new(Token::SemiColon, prev_span));
            }
        } else if self.is_eof() {
            return Ok(SpannedToken::new(Token::SemiColon, prev_span));
        }
        self.expect(Token::SemiColon)
    }
}
