use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::ast::{
    expr::Argument,
    stmt::Attribute,
    types::{Ident, TypeHint, TypeHintKind, Variable},
};
use crate::lexer::{span::Span, token::Token, SpannedToken};
use crate::parser::error::{ParseError, ParseErrorKind};

/// Active lexical scope tracker during parsing for resolving magic constants
/// (`__CLASS__`, `__METHOD__`, `__FUNCTION__`, `__TRAIT__`, `__NAMESPACE__`).
#[derive(Debug, Clone, Default)]
pub struct ScopeContext {
    pub namespace: Option<String>,
    pub class_stack: Vec<String>,
    pub trait_stack: Vec<String>,
    pub function_stack: Vec<String>,
}

impl ScopeContext {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn current_class(&self) -> Option<&str> {
        self.class_stack.last().map(|s| s.as_str())
    }

    #[inline]
    pub fn current_trait(&self) -> Option<&str> {
        self.trait_stack.last().map(|s| s.as_str())
    }

    #[inline]
    pub fn current_function(&self) -> Option<&str> {
        self.function_stack.last().map(|s| s.as_str())
    }

    #[inline]
    pub fn current_namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    pub fn current_method_fqn(&self) -> Option<String> {
        if let Some(func) = self.current_function() {
            if let Some(cls) = self.current_class() {
                Some(format!("{}::{}", cls, func))
            } else if let Some(tr) = self.current_trait() {
                Some(format!("{}::{}", tr, func))
            } else if func == "{closure}" {
                Some("{closure}".to_string())
            } else if let Some(ref ns) = self.namespace {
                Some(format!("{}\\{}", ns, func))
            } else {
                Some(func.to_string())
            }
        } else {
            None
        }
    }
}

/// Lookahead and combinatorial parser helpers operating over a stream of spanned tokens.
pub struct CombinatorStream<'s> {
    pub(crate) tokens: Vec<SpannedToken<'s>>,
    pub(crate) cursor: usize,
    pub(crate) file_id: usize,
    pub(crate) file_path: Option<String>,
    pub(crate) inferred_namespace: Option<String>,
    pub(crate) source: Option<&'s str>,
    pub(crate) user_functions: HashSet<String>,
    pub(crate) scope: ScopeContext,
    pub(crate) delimiter_stack: Vec<(Token<'s>, Span)>,
    pub(crate) allow_named_arguments: bool,
}

impl<'s> CombinatorStream<'s> {
    pub fn new(tokens: Vec<SpannedToken<'s>>, file_id: usize) -> Self {
        let mut user_functions = HashSet::new();
        // Pre-scan token stream to collect declared user function names (`function name(`)
        // so that calls before or after declaration are recognized as user-defined functions.
        let mut i = 0;
        while i + 2 < tokens.len() {
            if tokens[i].token == Token::Function || tokens[i].token == Token::Fn {
                // Only standalone function declarations (not method declarations inside a class or anonymous closures)
                if let Token::Ident(name) = tokens[i + 1].token {
                    if tokens[i + 2].token == Token::OpenParen {
                        // Ensure it's not preceded by visibility/static/abstract/final modifiers of a class method
                        let is_method = if i > 0 {
                            matches!(
                                tokens[i - 1].token,
                                Token::Public
                                    | Token::Protected
                                    | Token::Private
                                    | Token::Static
                                    | Token::Abstract
                                    | Token::Final
                            ) || (i > 1
                                && tokens[i - 1].token == Token::Async
                                && matches!(
                                    tokens[i - 2].token,
                                    Token::Public
                                        | Token::Protected
                                        | Token::Private
                                        | Token::Static
                                        | Token::Abstract
                                        | Token::Final
                                ))
                        } else {
                            false
                        };
                        if !is_method {
                            user_functions.insert(name.to_string());
                        }
                    }
                }
            }
            i += 1;
        }

        Self {
            tokens,
            cursor: 0,
            file_id,
            file_path: None,
            inferred_namespace: None,
            source: None,
            user_functions,
            scope: ScopeContext::new(),
            delimiter_stack: Vec::new(),
            allow_named_arguments: false,
        }
    }

    /// Check if the token stream contains an explicit namespace declaration (`namespace ...;`, `namespace;`, `namespace ~;`, etc.).
    pub fn has_explicit_namespace(&self) -> bool {
        self.tokens.iter().enumerate().any(|(i, t)| {
            if t.token != Token::Namespace {
                return false;
            }
            let mut j = i + 1;
            while j < self.tokens.len() && matches!(self.tokens[j].token, Token::DocComment(_)) {
                j += 1;
            }
            self.tokens.get(j).map_or(true, |next| next.token != Token::Backslash)
        })
    }

    /// Attach the original source code slice to this stream for qualified identifier slicing.
    #[inline]
    pub fn with_source(mut self, source: &'s str) -> Self {
        self.source = Some(source);
        self
    }

    /// Attach an explicit file path to this stream for `__FILE__` and `__DIR__` resolution,
    /// and derive the default convention-based namespace from `rhp.toml` or relative path.
    #[inline]
    pub fn with_file_path(mut self, path: impl Into<String>) -> Self {
        let p = path.into();
        let inferred = infer_namespace_from_path(Path::new(&p));
        self.inferred_namespace = inferred.clone();
        if !self.has_explicit_namespace() {
            self.scope.namespace = inferred;
        }
        self.file_path = Some(p);
        self
    }

    /// Return the current source file path for `__FILE__`.
    #[inline]
    pub fn current_file_path(&self) -> String {
        self.file_path.clone().unwrap_or_default()
    }

    /// Return the current source file directory for `__DIR__`.
    #[inline]
    pub fn current_dir_path(&self) -> String {
        if let Some(ref path) = self.file_path {
            std::path::Path::new(path)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            String::new()
        }
    }

    #[inline]
    pub fn scope(&self) -> &ScopeContext {
        &self.scope
    }

    #[inline]
    pub fn scope_mut(&mut self) -> &mut ScopeContext {
        &mut self.scope
    }

    pub fn with_class_scope<T, F>(&mut self, name: impl Into<String>, f: F) -> Result<T, ParseError>
    where
        F: FnOnce(&mut Self) -> Result<T, ParseError>,
    {
        self.scope.class_stack.push(name.into());
        let res = f(self);
        self.scope.class_stack.pop();
        res
    }

    pub fn with_trait_scope<T, F>(&mut self, name: impl Into<String>, f: F) -> Result<T, ParseError>
    where
        F: FnOnce(&mut Self) -> Result<T, ParseError>,
    {
        self.scope.trait_stack.push(name.into());
        let res = f(self);
        self.scope.trait_stack.pop();
        res
    }

    pub fn with_function_scope<T, F>(&mut self, name: impl Into<String>, f: F) -> Result<T, ParseError>
    where
        F: FnOnce(&mut Self) -> Result<T, ParseError>,
    {
        self.scope.function_stack.push(name.into());
        let res = f(self);
        self.scope.function_stack.pop();
        res
    }

    /// Register a declared user-defined function name in the parser symbol table.
    #[inline]
    pub fn register_user_function(&mut self, name: impl Into<String>) {
        self.user_functions.insert(name.into());
    }

    /// Check if the given identifier is a declared user-defined function.
    #[inline]
    pub fn is_user_defined_function(&self, name: &str) -> bool {
        self.user_functions.contains(name)
    }

    /// Peek at the current token without consuming it.
    #[inline]
    pub fn peek(&self) -> Option<&SpannedToken<'s>> {
        self.tokens.get(self.cursor)
    }

    /// Peek at the nth token ahead without consuming it (0-indexed).
    #[inline]
    pub fn peek_nth(&self, n: usize) -> Option<&SpannedToken<'s>> {
        self.tokens.get(self.cursor + n)
    }

    /// Current source span (or the end of previous token / default span if at EOF).
    pub fn current_span(&self) -> Span {
        if let Some(t) = self.peek() {
            t.span
        } else if let Some(last) = self.tokens.last() {
            Span::new(self.file_id, last.span.end, last.span.end, last.span.line, last.span.col)
        } else {
            Span::new(self.file_id, 0, 0, 1, 1)
        }
    }

    /// Check if the stream has reached the end of tokens.
    #[inline]
    pub fn is_eof(&self) -> bool {
        self.cursor >= self.tokens.len()
    }

    /// Consume and return the current token.
    #[inline]
    pub fn advance(&mut self) -> Option<SpannedToken<'s>> {
        if self.cursor < self.tokens.len() {
            let tok = self.tokens[self.cursor].clone();
            self.cursor += 1;
            match &tok.token {
                Token::OpenParen | Token::OpenBrace | Token::OpenBracket => {
                    self.delimiter_stack.push((tok.token.clone(), tok.span));
                }
                Token::CloseParen => {
                    if let Some((Token::OpenParen, _)) = self.delimiter_stack.last() {
                        self.delimiter_stack.pop();
                    }
                }
                Token::CloseBrace => {
                    if let Some((Token::OpenBrace, _)) = self.delimiter_stack.last() {
                        self.delimiter_stack.pop();
                    }
                }
                Token::CloseBracket => {
                    if let Some((Token::OpenBracket, _)) = self.delimiter_stack.last() {
                        self.delimiter_stack.pop();
                    }
                }
                _ => {}
            }
            Some(tok)
        } else {
            None
        }
    }

    /// Return the currently active innermost open delimiter (e.g. `(`, `{`, `[`).
    #[inline]
    pub fn innermost_open_delimiter(&self) -> Option<&(Token<'s>, Span)> {
        self.delimiter_stack.last()
    }

    /// Return the previous token before the current cursor, if any.
    #[inline]
    pub fn previous_token(&self) -> Option<&SpannedToken<'s>> {
        if self.cursor > 0 && self.cursor - 1 < self.tokens.len() {
            Some(&self.tokens[self.cursor - 1])
        } else {
            None
        }
    }

    /// Check if the current token matches a discriminant or equality.
    #[inline]
    pub fn check(&self, expected: &Token<'s>) -> bool {
        match self.peek() {
            Some(t) => &t.token == expected,
            None => false,
        }
    }

    /// Check if the current token satisfies a predicate.
    #[inline]
    pub fn check_fn<F: Fn(&Token<'s>) -> bool>(&self, f: F) -> bool {
        match self.peek() {
            Some(t) => f(&t.token),
            None => false,
        }
    }

    /// Advance if the current token matches `expected`, returning `true`.
    pub fn matches(&mut self, expected: &Token<'s>) -> bool {
        if self.check(expected) {
            self.advance();
            true
        } else {
            false
        }
    }

    /// Expect a specific token or return an `UnexpectedToken` / `UnexpectedEof` error.
    pub fn expect(&mut self, expected: Token<'s>) -> Result<SpannedToken<'s>, ParseError> {
        let span = self.current_span();
        match self.advance() {
            Some(spanned) => {
                if spanned.token == expected {
                    Ok(spanned)
                } else {
                    Err(ParseError::new(
                        ParseErrorKind::UnexpectedToken {
                            expected: expected.as_str().to_string(),
                            found: spanned.token.as_str().to_string(),
                        },
                        spanned.span,
                    ))
                }
            }
            None => Err(ParseError::new(
                ParseErrorKind::UnexpectedEof {
                    expected: expected.as_str().to_string(),
                },
                span,
            )),
        }
    }

    /// Expect an identifier token, allowing contextual keywords as identifiers where appropriate.
    pub fn expect_ident(&mut self) -> Result<Ident<'s>, ParseError> {
        let span = self.current_span();
        match self.advance() {
            Some(spanned) => {
                if let Token::Ident(name) = spanned.token {
                    Ok(Ident::new(name, spanned.span))
                } else if spanned.token.is_keyword()
                    || spanned.token.is_type()
                    || spanned.token.is_magic_constant()
                    || matches!(spanned.token, Token::Null | Token::True | Token::False)
                {
                    // Allow keywords, type names, boolean/null literals, and magic constants in identifier positions (e.g., method names like ->match(), ->null(), Validate::null(), ->class)
                    Ok(Ident::new(spanned.token.as_str(), spanned.span))
                } else {
                    Err(ParseError::new(
                        ParseErrorKind::UnexpectedToken {
                            expected: "identifier".to_string(),
                            found: spanned.token.as_str().to_string(),
                        },
                        spanned.span,
                    ))
                }
            }
            None => Err(ParseError::new(
                ParseErrorKind::UnexpectedEof {
                    expected: "identifier".to_string(),
                },
                span,
            )),
        }
    }

    /// Expect an identifier or namespace-qualified identifier (e.g. `App\Services\Worker`, `\Exception`, or `\App\Models\User`).
    pub fn expect_qualified_ident(&mut self) -> Result<Ident<'s>, ParseError> {
        let (has_leading_backslash, leading_span) = if self.check(&Token::Backslash) {
            let sp = self.advance().unwrap().span;
            (true, Some(sp))
        } else {
            (false, None)
        };

        let first = self.expect_ident()?;
        if !has_leading_backslash && !self.check(&Token::Backslash) {
            return Ok(first);
        }

        let start = leading_span.map(|s| s.start).unwrap_or(first.span.start);
        let mut span = leading_span.map(|s| s.merge(first.span)).unwrap_or(first.span);
        let mut end = first.span.end;
        let mut segments: Vec<&'s str> = Vec::new();
        segments.push(first.name);

        while self.matches(&Token::Backslash) {
            let next = self.expect_ident()?;
            end = next.span.end;
            span = span.merge(next.span);
            segments.push(next.name);
        }

        let name = if let Some(src) = self.source {
            let raw = &src[start..end];
            if raw.contains(char::is_whitespace) {
                let mut s = String::new();
                if has_leading_backslash {
                    s.push('\\');
                }
                s.push_str(&segments.join("\\"));
                Box::leak(s.into_boxed_str())
            } else {
                raw
            }
        } else {
            let mut s = String::new();
            if has_leading_backslash {
                s.push('\\');
            }
            s.push_str(&segments.join("\\"));
            Box::leak(s.into_boxed_str())
        };

        Ok(Ident::new(name, span))
    }

    /// Expect a variable token (`$var`).
    pub fn expect_variable(&mut self) -> Result<Variable<'s>, ParseError> {
        let span = self.current_span();
        match self.advance() {
            Some(spanned) => {
                if let Token::Variable(name) = spanned.token {
                    Ok(Variable::new(name, spanned.span))
                } else {
                    Err(ParseError::new(
                        ParseErrorKind::UnexpectedToken {
                            expected: "variable ($name)".to_string(),
                            found: spanned.token.as_str().to_string(),
                        },
                        spanned.span,
                    ))
                }
            }
            None => Err(ParseError::new(
                ParseErrorKind::UnexpectedEof {
                    expected: "variable ($name)".to_string(),
                },
                span,
            )),
        }
    }

    /// Combinator: Parse an item enclosed by `open` and `close` delimiter tokens.
    pub fn delimited<T, F>(&mut self, open: Token<'s>, mut inner: F, close: Token<'s>) -> Result<T, ParseError>
    where
        F: FnMut(&mut Self) -> Result<T, ParseError>,
    {
        self.expect(open)?;
        let result = inner(self)?;
        self.expect(close)?;
        Ok(result)
    }

    /// Combinator: Parse 0 or more items separated by `separator`, with optional trailing separator.
    pub fn separated_by<T, F>(
        &mut self,
        mut item_parser: F,
        separator: Token<'s>,
        terminator: &Token<'s>,
    ) -> Result<Vec<T>, ParseError>
    where
        F: FnMut(&mut Self) -> Result<T, ParseError>,
    {
        let mut items = Vec::new();
        if self.check(terminator) {
            return Ok(items);
        }

        loop {
            if self.check(terminator) {
                break;
            }
            let item = item_parser(self)?;
            items.push(item);

            if self.matches(&separator) {
                if self.check(terminator) {
                    break;
                }
            } else {
                break;
            }
        }

        Ok(items)
    }

    /// Skip opening and closing PHP tags (`<?php`, `?>`, etc.) if present.
    pub fn skip_php_tags(&mut self) {
        while let Some(tok) = self.peek() {
            match tok.token {
                Token::PhpOpen | Token::PhpShortOpen | Token::PhpEchoOpen | Token::PhpClose => {
                    self.advance();
                }
                _ => break,
            }
        }
    }

    /// Skip standalone doc comments between statements or expressions.
    pub fn skip_doc_comments(&mut self) {
        while let Some(tok) = self.peek() {
            if matches!(tok.token, Token::DocComment(_)) {
                self.advance();
            } else {
                break;
            }
        }
    }

    /// Combinator: Parse language attributes (`#[Route('/api')]`).
    pub fn parse_attributes(&mut self) -> Result<Vec<Attribute<'s>>, ParseError> {
        let mut attributes = Vec::new();

        while self.matches(&Token::AttributeStart) {
            let start_span = self.current_span();
            let name = self.expect_qualified_ident()?;
            let mut args = Vec::new();

            if self.matches(&Token::OpenParen) {
                args = self.separated_by(
                    |s| {
                        // Argument can be named or positional
                        let arg_start = s.current_span();
                        if let Some(tok) = s.peek() {
                            if (tok.token.is_keyword() || matches!(tok.token, Token::Ident(_)))
                                && s.peek_nth(1).map(|t| &t.token) == Some(&Token::Colon)
                            {
                                let arg_name = s.expect_ident()?;
                                s.expect(Token::Colon)?;
                                let val = s.parse_expr_lowest()?;
                                let span = arg_start.merge(val.span);
                                return Ok(Argument::named(arg_name, val, span));
                            }
                        }
                        let val = s.parse_expr_lowest()?;
                        let span = arg_start.merge(val.span);
                        Ok(Argument::new(val, span))
                    },
                    Token::Comma,
                    &Token::CloseParen,
                )?;
                self.expect(Token::CloseParen)?;
            }

            self.expect(Token::CloseBracket)?;
            let end_span = self.current_span();
            attributes.push(Attribute {
                span: start_span.merge(end_span),
                name,
                args,
            });
        }

        Ok(attributes)
    }

    /// Combinator: Parse a strongly-typed type hint (including prefix nullable `?Type`, union `|`, intersection `&`, and DNF `(A&B)|C`).
    pub fn parse_type_hint(&mut self) -> Result<TypeHint<'s>, ParseError> {
        let start_span = self.current_span();

        // Prefix nullable `?Type`: applies to a single base type only.
        if self.check(&Token::Question) {
            let q_span = self.current_span();
            self.advance();
            if self.check(&Token::Question) {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Nullable prefix '?' cannot be repeated.".to_string(),
                    },
                    self.current_span(),
                ));
            }
            let first = self.parse_type_segment()?;
            if matches!(first.kind, TypeHintKind::Intersection(_)) {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Prefix '?' applies to a single type. Write '(A&B)|null' for a nullable intersection.".to_string(),
                    },
                    q_span.merge(first.span),
                ));
            }
            if self.check(&Token::Pipe) {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: format!(
                            "Nullable prefix '?' cannot be combined with '|'. Write '{first}|...|null' instead of '?{first}|...'."
                        ),
                    },
                    q_span.merge(first.span),
                ));
            }
            if self.check(&Token::Ampersand)
                && !matches!(
                    self.peek_nth(1).map(|t| &t.token),
                    Some(Token::Variable(_) | Token::Ellipsis)
                )
            {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Nullable prefix '?' cannot be combined with '&'. Write '(A&B)|null' instead.".to_string(),
                    },
                    q_span.merge(first.span),
                ));
            }
            let first = self.reject_postfix_nullable(first)?;
            let span = q_span.merge(first.span);
            return Ok(TypeHint::new(TypeHintKind::Nullable(Box::new(first)), span));
        }

        let first = self.parse_type_segment()?;
        let first = self.reject_postfix_nullable(first)?;

        // Union types `Type1 | Type2`.
        if self.check(&Token::Pipe) {
            let mut types = vec![first];
            while self.matches(&Token::Pipe) {
                if self.check(&Token::Question) {
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: "Nullable prefix '?' cannot be combined with '|'. Write 'int|string|null' instead of 'string|?int'.".to_string(),
                        },
                        self.current_span(),
                    ));
                }
                let next_seg = self.parse_type_segment()?;
                let next_seg = self.reject_postfix_nullable(next_seg)?;
                if self.check(&Token::Ampersand) {
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: "Cannot combine unparenthesized '&' with '|'. Intersection types within union types must be parenthesized (DNF), e.g. '(A&B)|C'.".to_string(),
                        },
                        self.current_span(),
                    ));
                }
                types.push(next_seg);
            }
            let end_span = types.last().unwrap().span;
            let span = start_span.merge(end_span);
            return Ok(TypeHint::new(TypeHintKind::Union(types), span));
        }

        // Intersection types `Type1 & Type2` (only when `&` is not followed by `$var` or `...$var`)
        if self.check(&Token::Ampersand)
            && !matches!(
                self.peek_nth(1).map(|t| &t.token),
                Some(Token::Variable(_) | Token::Ellipsis)
            )
        {
            if matches!(first.kind, TypeHintKind::Intersection(_)) {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Cannot combine parenthesized intersection with unparenthesized '&'".to_string(),
                    },
                    self.current_span(),
                ));
            }
            let mut types = vec![first];
            while self.check(&Token::Ampersand)
                && !matches!(
                    self.peek_nth(1).map(|t| &t.token),
                    Some(Token::Variable(_) | Token::Ellipsis)
                )
            {
                self.advance();
                if self.check(&Token::Question) {
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: "Nullable prefix '?' cannot be combined with '&'. Write '(A&B)|null' instead.".to_string(),
                        },
                        self.current_span(),
                    ));
                }
                let member = self.parse_single_type_hint()?;
                let member = self.reject_postfix_nullable(member)?;
                types.push(member);
            }
            if self.check(&Token::Pipe) {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Cannot combine unparenthesized '&' with '|'. Intersection types within union types must be parenthesized (DNF), e.g. '(A&B)|C'.".to_string(),
                    },
                    self.current_span(),
                ));
            }
            let end_span = types.last().unwrap().span;
            let span = start_span.merge(end_span);
            let inter = TypeHint::new(TypeHintKind::Intersection(types), span);
            return self.reject_postfix_nullable(inter);
        }

        Ok(first)
    }

    /// Reject postfix `?` on types (`int?`, `User?`). RHP uses prefix `?` (`?int`, `?User`).
    fn reject_postfix_nullable(&self, hint: TypeHint<'s>) -> Result<TypeHint<'s>, ParseError> {
        if self.check(&Token::Question) {
            let q_span = self.current_span();
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: format!(
                        "Postfix nullable syntax '{hint}?' is not supported. Use prefix nullable syntax '?{hint}' instead (or '{hint}|null' in unions/intersections)."
                    ),
                },
                hint.span.merge(q_span),
            ));
        }
        Ok(hint)
    }

    /// Parse a type segment: either a parenthesized intersection `(A & B)` or a single base type.
    fn parse_type_segment(&mut self) -> Result<TypeHint<'s>, ParseError> {
        if self.matches(&Token::OpenParen) {
            let start_span = self.current_span();
            let first = self.parse_single_type_hint()?;
            let mut members = vec![first];
            while self.matches(&Token::Ampersand) {
                members.push(self.parse_single_type_hint()?);
            }
            self.expect(Token::CloseParen)?;
            let span = start_span.merge(self.current_span());
            if members.len() < 2 {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Parenthesized type in DNF must be an intersection of two or more types separated by '&' (e.g. '(A&B)')".to_string(),
                    },
                    span,
                ));
            }
            Ok(TypeHint::new(TypeHintKind::Intersection(members), span))
        } else {
            self.parse_single_type_hint()
        }
    }

    /// Parse a single base type hint token.
    fn parse_single_type_hint(&mut self) -> Result<TypeHint<'s>, ParseError> {
        let span = self.current_span();

        // 1. Qualified type hint with leading backslash (e.g. `\Exception`, `\App\Models\User`)
        if self.check(&Token::Backslash) {
            let ident = self.expect_qualified_ident()?;
            let span = ident.span;
            return Ok(TypeHint::new(TypeHintKind::Named(ident), span));
        }

        // 2. Qualified type hint with multiple segments (e.g. `App\Models\User`)
        if matches!(self.peek().map(|t| &t.token), Some(Token::Ident(_)))
            && matches!(self.peek_nth(1).map(|t| &t.token), Some(Token::Backslash))
        {
            let ident = self.expect_qualified_ident()?;
            let span = ident.span;
            return Ok(TypeHint::new(TypeHintKind::Named(ident), span));
        }

        let result = match self.advance() {
            Some(spanned) => match spanned.token {
                Token::TypeInt
                | Token::TypeFloat
                | Token::TypeString
                | Token::TypeBytes
                | Token::TypeRune
                | Token::TypeBool
                | Token::TypeVoid
                | Token::TypeMixed
                | Token::TypeNever
                | Token::TypeObject
                | Token::Null
                | Token::True
                | Token::False
                | Token::Static
                | Token::TypeList
                | Token::TypeDict
                | Token::TypeSet
                | Token::TypeHashMap => {
                    let ident = Ident::new(spanned.token.as_str(), spanned.span);
                    Ok(TypeHint::new(TypeHintKind::Named(ident), spanned.span))
                }
                Token::Ident(name) => {
                    if let Some(sized) = crate::ast::contract::SizedScalar::from_name(name) {
                        let base_suggestion = if sized.is_int() { "int" } else { "float" };
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: format!(
                                    "Sized scalar type '{}' is not allowed in regular code; use '{}' in regular code and `#param`/`#returns`/`#var` contracts for sized scalars.",
                                    name, base_suggestion
                                ),
                            },
                            spanned.span,
                        ));
                    }
                    if matches!(name, "String" | "Boolean" | "Integer" | "boolean" | "integer" | "Float") {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: format!(
                                    "Invalid primitive type '{}': primitive types must be strictly lowercase (string, bool, int, float).",
                                    name
                                ),
                            },
                            spanned.span,
                        ));
                    }
                    let ident = Ident::new(name, spanned.span);
                    Ok(TypeHint::new(TypeHintKind::Named(ident), spanned.span))
                }
                Token::TypeCallable => Ok(TypeHint::new(TypeHintKind::Callable, spanned.span)),
                Token::TypeArray => Ok(TypeHint::new(TypeHintKind::Array, spanned.span)),
                Token::TypeIterable => Ok(TypeHint::new(TypeHintKind::Iterable, spanned.span)),
                _ => Err(ParseError::new(
                    ParseErrorKind::UnexpectedToken {
                        expected: "type hint".to_string(),
                        found: spanned.token.as_str().to_string(),
                    },
                    spanned.span,
                )),
            },
            None => Err(ParseError::new(
                ParseErrorKind::UnexpectedEof {
                    expected: "type hint".to_string(),
                },
                span,
            )),
        }?;

        if self.check(&Token::LessThan) {
            let lt_span = self.current_span();
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: "Generic type syntax `<...>` is not allowed in regular code; use base types (such as `array`) in regular code and `#param`/`#returns`/`#var` contracts for `list<T>` or `map<K, V>`.".to_string(),
                },
                result.span.merge(lt_span),
            ));
        }

        Ok(result)
    }

    /// Check if the upcoming token stream matches a prefix-typed variable declaration (`Type $var = ...`, `Type? $var`, or `Type $var;`).
    pub fn is_prefix_typed_var_decl(&self) -> bool {
        let mut idx = 0;
        // A leading `?` is the nullable prefix (e.g. `?int $x`).
        if matches!(self.peek_nth(idx).map(|t| &t.token), Some(Token::Question)) {
            idx += 1;
        }

        let mut found_type = false;
        loop {
            // Check for parenthesized type segment `(` ... `)`
            if matches!(self.peek_nth(idx).map(|t| &t.token), Some(Token::OpenParen)) {
                idx += 1;
                let mut paren_depth = 1;
                while paren_depth > 0 {
                    match self.peek_nth(idx).map(|t| &t.token) {
                        Some(Token::OpenParen) => {
                            paren_depth += 1;
                            idx += 1;
                        }
                        Some(Token::CloseParen) => {
                            paren_depth -= 1;
                            idx += 1;
                        }
                        Some(_) => {
                            idx += 1;
                        }
                        None => return false,
                    }
                }
                found_type = true;
                if matches!(self.peek_nth(idx).map(|t| &t.token), Some(Token::Pipe)) {
                    idx += 1;
                    continue;
                }
                break;
            }

            // Optional leading backslash
            if matches!(self.peek_nth(idx).map(|t| &t.token), Some(Token::Backslash)) {
                idx += 1;
            }

            match self.peek_nth(idx).map(|t| &t.token) {
                Some(t)
                    if t.is_type()
                        || matches!(
                            t,
                            Token::Null | Token::False | Token::True | Token::Static
                        ) =>
                {
                    found_type = true;
                    idx += 1;
                }
                Some(Token::Ident(_)) => {
                    found_type = true;
                    idx += 1;
                    // Skip any subsequent \Ident segments
                    while matches!(self.peek_nth(idx).map(|t| &t.token), Some(Token::Backslash))
                        && matches!(self.peek_nth(idx + 1).map(|t| &t.token), Some(Token::Ident(_)))
                    {
                        idx += 2;
                    }
                }
                _ => break,
            }

            // Support union `|` or intersection `&`
            match self.peek_nth(idx).map(|t| &t.token) {
                Some(Token::Pipe | Token::Ampersand) => {
                    idx += 1;
                }
                _ => break,
            }
        }

        if found_type {
            // `int? $x` — one postfix `?` sits between the type and `$var`.
            // Also `int?|string`, so the parser reports that `?` cannot sit beside `|`.
            if matches!(self.peek_nth(idx).map(|t| &t.token), Some(Token::Question)) {
                return true;
            }
            if let Some(t) = self.peek_nth(idx) {
                return matches!(t.token, Token::Variable(_));
            }
        }
        false
    }
}

/// Infer the default namespace from a file path and the nearest `rhp.toml` (or `rpm.toml`) manifest.
///
/// Rules:
/// 1. Walk up parent directories to find `rhp.toml` or `rpm.toml`.
/// 2. If no manifest is found:
///    - If `path` is an absolute path without a manifest root, return `None` (avoid arbitrary system path pollution).
///    - If `path` has relative directory components (e.g. `src/Services/Auth/User.rhp`),
///      convert the directory segments to PascalCase (`Src\Services\Auth`).
///    - If `path` is in current root or has no parent directory (e.g. `index.rhp`), return `None` (global scope).
/// 3. If a manifest is found at `project_root`:
///    - Compute relative path of the file from `project_root`.
///    - If the file is at the project root itself (e.g. `index.rhp`, `app.rhp`), return `None` (global scope).
///    - If `rhp.toml` specifies explicit `[autoload.psr-4]` mappings, check if the parent directory
///      matches any declared PSR-4 directory prefix:
///      - If matched, strip the directory prefix, prepend the PSR-4 namespace prefix, and PascalCase sub-segments.
///    - If no PSR-4 mapping matched (or no `psr-4` in `rhp.toml`):
///      - Take the relative directory segments from `project_root` and PascalCase each segment:
///        e.g., `src/Services/Auth` -> `Src\Services\Auth`.
pub fn infer_namespace_from_path(path: &Path) -> Option<String> {
    let is_file = path.is_file() || path.extension().is_some();
    let file_dir = if is_file {
        path.parent().unwrap_or(Path::new("."))
    } else {
        path
    };

    // 1. Search upwards for `rhp.toml` or `rpm.toml`
    let mut curr = Some(file_dir.to_path_buf());
    let mut project_root_and_mappings: Option<(PathBuf, Vec<(String, String)>)> = None;

    while let Some(dir) = curr {
        let rhp_toml = dir.join("rhp.toml");
        let rpm_toml = dir.join("rpm.toml");
        let manifest_path = if rhp_toml.exists() {
            Some(rhp_toml)
        } else if rpm_toml.exists() {
            Some(rpm_toml)
        } else {
            None
        };

        if let Some(mp) = manifest_path {
            if let Ok(manifest) = crate::pkg::manifest::Manifest::load_from_file(&mp) {
                let effective = manifest.effective_autoload();
                let mappings: Vec<(String, String)> = effective.psr4.into_iter().collect();
                project_root_and_mappings = Some((dir, mappings));
                break;
            }
        }

        if dir.as_os_str().is_empty() || dir == Path::new(".") {
            break;
        }
        curr = dir.parent().map(|p| p.to_path_buf());
    }

    // 2. Resolve relative path from project root
    let (project_root, psr4_mappings) = match project_root_and_mappings {
        Some((root, mappings)) => (root, mappings),
        None => return None,
    };

    let rel_path = if let Ok(stripped) = path.strip_prefix(&project_root) {
        stripped.to_path_buf()
    } else if let Ok(abs_path) = std::fs::canonicalize(path) {
        if let Ok(abs_root) = std::fs::canonicalize(&project_root) {
            abs_path
                .strip_prefix(&abs_root)
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|_| path.to_path_buf())
        } else {
            path.to_path_buf()
        }
    } else {
        path.to_path_buf()
    };

    let parent_dir = rel_path.parent()?;
    let parent_str = parent_dir.to_str()?.replace('\\', "/");
    let trimmed_parent = parent_str.trim_matches('/');
    if trimmed_parent.is_empty() || trimmed_parent == "." {
        return None;
    }

    // 3. Match against declared PSR-4 prefixes if any
    for (ns_prefix, dir_prefix) in &psr4_mappings {
        let clean_dir = dir_prefix.trim_matches('/').replace('\\', "/");
        let clean_ns = ns_prefix.trim_end_matches('\\');

        if trimmed_parent == clean_dir {
            return Some(clean_ns.to_string());
        }

        let prefix_with_slash = format!("{}/", clean_dir);
        if trimmed_parent.starts_with(&prefix_with_slash) {
            let remainder = &trimmed_parent[prefix_with_slash.len()..];
            let sub_segments: Vec<&str> = remainder.split('/').filter(|s| !s.is_empty()).collect();
            let mut ns = clean_ns.to_string();
            for seg in sub_segments {
                ns.push('\\');
                ns.push_str(&crate::lint::to_pascal_case(seg));
            }
            return Some(ns);
        }
    }

    // 4. Derive directly from relative path segments (PascalCase)
    let segments: Vec<String> = trimmed_parent
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .map(crate::lint::to_pascal_case)
        .collect();

    if segments.is_empty() {
        None
    } else {
        Some(segments.join("\\"))
    }
}

