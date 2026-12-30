use crate::ast::contract::{
    Contract, ContractDirective, ContractDirectiveKind, ContractThrowsTarget, ContractType,
    ContractTypeAtom, ContractTypeAtomNode, SizedScalar,
};
use crate::ast::types::Ident;
use crate::lexer::{span::Span, token::Token};
use crate::parser::combinator::CombinatorStream;
use crate::parser::error::{ParseError, ParseErrorKind};

pub fn is_contract_token(tok: &Token<'_>) -> bool {
    matches!(
        tok,
        Token::ContractParam
            | Token::ContractReturns
            | Token::ContractThrows
            | Token::ContractVar
            | Token::ContractLet
            | Token::ContractConst
            | Token::ContractProp
            | Token::ContractPure
            | Token::ContractEffects
    )
}

impl<'s> CombinatorStream<'s> {
    /// Parse an optional `#param` / `#returns` / `#throws` / `#var` / `#let` / `#const` / `#pure` / `#effects` contract block
    /// immediately preceding a declaration, enforcing strict adjacency and single-line rules.
    pub fn parse_optional_contract(&mut self) -> Result<Option<Contract<'s>>, ParseError> {
        if !self.peek().map_or(false, |t| is_contract_token(&t.token)) {
            return Ok(None);
        }

        let mut directives: Vec<ContractDirective<'s>> = Vec::new();
        let mut seen_returns = false;
        let mut seen_var = false;
        let mut seen_let = false;
        let mut seen_const = false;
        let mut seen_prop = false;
        let mut seen_pure = false;
        let mut seen_effects = false;
        let mut seen_fn_directive = false;

        while self.peek().map_or(false, |t| is_contract_token(&t.token)) {
            let next_start = self.current_span();
            if let Some(prev) = directives.last() {
                let prev_span: Span = prev.span;
                self.check_contract_adjacency(prev_span, next_start, "contract directives")?;
            }

            let dir = self.parse_contract_directive()?;
            match &dir.kind {
                ContractDirectiveKind::Returns { .. } => {
                    if seen_returns {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: "Duplicate `#returns` directive in contract; at most one `#returns` is allowed.".to_string(),
                            },
                            dir.span,
                        ));
                    }
                    seen_returns = true;
                    seen_fn_directive = true;
                }
                ContractDirectiveKind::Param { .. } | ContractDirectiveKind::Throws { .. } => {
                    seen_fn_directive = true;
                }
                ContractDirectiveKind::Pure => {
                    if seen_pure {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: "Duplicate `#pure` directive in contract; at most one `#pure` is allowed.".to_string(),
                            },
                            dir.span,
                        ));
                    }
                    if seen_effects {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: "Cannot combine `#pure` and `#effects` in the same contract.".to_string(),
                            },
                            dir.span,
                        ));
                    }
                    seen_pure = true;
                    seen_fn_directive = true;
                }
                ContractDirectiveKind::Effects { .. } => {
                    if seen_pure {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: "Cannot combine `#effects` and `#pure` in the same contract.".to_string(),
                            },
                            dir.span,
                        ));
                    }
                    seen_effects = true;
                    seen_fn_directive = true;
                }
                ContractDirectiveKind::Var { .. } => {
                    if seen_var {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: "Duplicate `#var` directive in contract; at most one `#var` is allowed.".to_string(),
                            },
                            dir.span,
                        ));
                    }
                    seen_var = true;
                }
                ContractDirectiveKind::Let { .. } => {
                    if seen_let {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: "Duplicate `#let` directive in contract; at most one `#let` is allowed.".to_string(),
                            },
                            dir.span,
                        ));
                    }
                    seen_let = true;
                }
                ContractDirectiveKind::Const { .. } => {
                    if seen_const {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: "Duplicate `#const` directive in contract; at most one `#const` is allowed.".to_string(),
                            },
                            dir.span,
                        ));
                    }
                    seen_const = true;
                }
                ContractDirectiveKind::Prop { .. } => {
                    seen_prop = true;
                }
            }

            if (seen_var as u8 + seen_let as u8 + seen_const as u8) > 1 {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Cannot mix `#var`, `#let`, and `#const` in the same contract.".to_string(),
                    },
                    dir.span,
                ));
            }
            if (seen_var || seen_let || seen_const) && seen_fn_directive {
                let name = if seen_const {
                    "#const"
                } else if seen_let {
                    "#let"
                } else {
                    "#var"
                };
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: format!(
                            "Cannot mix `{}` with `#param`, `#returns`, `#throws`, `#pure`, or `#effects` in the same contract.",
                            name
                        ),
                    },
                    dir.span,
                ));
            }
            if seen_prop && (seen_var || seen_let || seen_const || seen_fn_directive) {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Cannot mix `#prop` with `#var`, `#let`, `#const`, `#param`, `#returns`, `#throws`, `#pure`, or `#effects` in the same contract.".to_string(),
                    },
                    dir.span,
                ));
            }

            directives.push(dir);
        }

        let last_span = directives.last().unwrap().span;
        if self.is_eof() {
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: "Detached contract: contract at end of file has no target declaration.".to_string(),
                },
                last_span,
            ));
        }

        let target_span = self.current_span();
        self.check_contract_adjacency(last_span, target_span, "a contract and its target declaration")?;

        let full_span = directives.first().unwrap().span.merge(last_span);
        Ok(Some(Contract::new(directives, full_span)))
    }

    fn check_contract_adjacency(
        &self,
        prev_span: Span,
        next_span: Span,
        between_desc: &str,
    ) -> Result<(), ParseError> {
        if next_span.line == prev_span.line {
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: format!(
                        "Contract directives must be one per line (found unexpected token on line {}).",
                        next_span.line
                    ),
                },
                next_span,
            ));
        }
        if next_span.line > prev_span.line + 1 {
            return Err(ParseError::new(
                ParseErrorKind::Custom {
                    message: format!(
                        "Detached contract: blank lines or comments are not allowed between {}.",
                        between_desc
                    ),
                },
                prev_span.merge(next_span),
            ));
        }
        if let Some(src) = self.source {
            if prev_span.end <= next_span.start && next_span.start <= src.len() {
                let gap = &src[prev_span.end..next_span.start];
                // A `/* ... */` block comment anywhere in the gap, or a `//` comment on a line after `\n`, detaches the contract.
                if gap.contains("/*") {
                    return Err(ParseError::new(
                        ParseErrorKind::Custom {
                            message: format!(
                                "Detached contract: comments are not allowed between {}.",
                                between_desc
                            ),
                        },
                        prev_span.merge(next_span),
                    ));
                }
                if let Some(nl_pos) = gap.find('\n') {
                    if gap[nl_pos + 1..].contains("//") {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: format!(
                                    "Detached contract: comments are not allowed between {}.",
                                    between_desc
                                ),
                            },
                            prev_span.merge(next_span),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn ensure_same_line(&self, dir_line: usize) -> Result<(), ParseError> {
        if let Some(tok) = self.peek() {
            if tok.span.line != dir_line {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: "Multi-line contract types are not allowed; each contract directive must fit on a single line.".to_string(),
                    },
                    tok.span,
                ));
            }
        }
        Ok(())
    }

    fn parse_contract_directive(&mut self) -> Result<ContractDirective<'s>, ParseError> {
        let kw_tok = self.advance().unwrap();
        let start_span = kw_tok.span;
        let dir_line = start_span.line;

        let (kind, end_span) = match kw_tok.token {
            Token::ContractParam => {
                self.ensure_same_line(dir_line)?;
                let var = self.expect_variable()?;
                self.ensure_same_line(dir_line)?;
                self.expect(Token::Colon)?;
                let ty = self.parse_contract_type(dir_line)?;
                let end = ty.span;
                (ContractDirectiveKind::Param { var, ty }, end)
            }
            Token::ContractVar | Token::ContractLet | Token::ContractConst => {
                let tok_kind = kw_tok.token.clone();
                self.ensure_same_line(dir_line)?;
                let var = self.expect_variable()?;
                self.ensure_same_line(dir_line)?;
                self.expect(Token::Colon)?;
                let ty = self.parse_contract_type(dir_line)?;
                let end = ty.span;
                let kind = match tok_kind {
                    Token::ContractConst => ContractDirectiveKind::Const { var, ty },
                    Token::ContractLet => ContractDirectiveKind::Let { var, ty },
                    _ => ContractDirectiveKind::Var { var, ty },
                };
                (kind, end)
            }
            Token::ContractProp => {
                self.ensure_same_line(dir_line)?;
                let name = if matches!(self.peek().map(|t| &t.token), Some(Token::Variable(_))) {
                    let var = self.expect_variable()?;
                    Ident::new(var.bare_name(), var.span)
                } else {
                    self.expect_ident()?
                };
                self.ensure_same_line(dir_line)?;
                self.expect(Token::Colon)?;
                let ty = self.parse_contract_type(dir_line)?;
                let end = ty.span;
                (ContractDirectiveKind::Prop { name, ty }, end)
            }
            Token::ContractReturns => {
                let ty = self.parse_contract_type(dir_line)?;
                let end = ty.span;
                (ContractDirectiveKind::Returns { ty }, end)
            }
            Token::ContractThrows => {
                self.ensure_same_line(dir_line)?;
                let (target, end) = if self.check(&Token::Ident("none")) {
                    let t = self.advance().unwrap();
                    (ContractThrowsTarget::None, t.span)
                } else {
                    let ident = self.expect_qualified_ident()?;
                    if ident.span.line != dir_line {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: "Multi-line `#throws` directive is not allowed.".to_string(),
                            },
                            ident.span,
                        ));
                    }
                    let s = ident.span;
                    (ContractThrowsTarget::Class(ident), s)
                };
                (ContractDirectiveKind::Throws { target }, end)
            }
            Token::ContractPure => (ContractDirectiveKind::Pure, start_span),
            Token::ContractEffects => {
                self.ensure_same_line(dir_line)?;
                let mut effects = Vec::new();
                let has_parens = self.check(&Token::OpenParen);
                if has_parens {
                    self.advance();
                }
                loop {
                    self.ensure_same_line(dir_line)?;
                    let ident = self.expect_ident()?;
                    if ident.span.line != dir_line {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: "Multi-line `#effects` directive is not allowed.".to_string(),
                            },
                            ident.span,
                        ));
                    }
                    effects.push(ident);
                    if self.check(&Token::Comma) {
                        self.advance();
                        continue;
                    }
                    break;
                }
                let end = if has_parens {
                    self.ensure_same_line(dir_line)?;
                    self.expect(Token::CloseParen)?.span
                } else {
                    effects.last().map(|e| e.span).unwrap_or(start_span)
                };
                (ContractDirectiveKind::Effects { effects }, end)
            }
            _ => unreachable!(),
        };

        if let Some(next_tok) = self.peek() {
            if next_tok.span.line == dir_line {
                return Err(ParseError::new(
                    ParseErrorKind::Custom {
                        message: format!(
                            "Unexpected `{}` on contract directive line; only one directive per line is allowed (no `;` separators).",
                            next_tok.token.as_str()
                        ),
                    },
                    next_tok.span,
                ));
            }
        }

        Ok(ContractDirective {
            span: start_span.merge(end_span),
            kind,
        })
    }

    fn parse_contract_type(&mut self, dir_line: usize) -> Result<ContractType<'s>, ParseError> {
        let mut pending_gt: usize = 0;
        self.parse_contract_type_inner(dir_line, &mut pending_gt)
    }

    fn parse_contract_type_inner(
        &mut self,
        dir_line: usize,
        pending_gt: &mut usize,
    ) -> Result<ContractType<'s>, ParseError> {
        let first = self.parse_contract_atom(dir_line, pending_gt)?;
        let start_span = first.span;
        let mut members = vec![first];

        while *pending_gt == 0
            && self
                .peek()
                .map_or(false, |t| t.span.line == dir_line && t.token == Token::Pipe)
        {
            self.advance();
            members.push(self.parse_contract_atom(dir_line, pending_gt)?);
        }

        let end_span = members.last().unwrap().span;
        Ok(ContractType::new(members, start_span.merge(end_span)))
    }

    fn consume_contract_gt(
        &mut self,
        dir_line: usize,
        pending_gt: &mut usize,
    ) -> Result<Span, ParseError> {
        if *pending_gt > 0 {
            *pending_gt -= 1;
            return Ok(self.current_span());
        }
        self.ensure_same_line(dir_line)?;
        match self.peek() {
            Some(tok) if tok.token == Token::GreaterThan => {
                let s = tok.span;
                self.advance();
                Ok(s)
            }
            Some(tok) if tok.token == Token::ShiftRight => {
                let s = tok.span;
                self.advance();
                *pending_gt += 1;
                Ok(s)
            }
            Some(tok) => Err(ParseError::new(
                ParseErrorKind::UnexpectedToken {
                    expected: "'>'".to_string(),
                    found: tok.token.as_str().to_string(),
                },
                tok.span,
            )),
            None => Err(ParseError::new(
                ParseErrorKind::UnexpectedEof {
                    expected: "'>'".to_string(),
                },
                self.current_span(),
            )),
        }
    }

    fn parse_contract_atom(
        &mut self,
        dir_line: usize,
        pending_gt: &mut usize,
    ) -> Result<ContractTypeAtomNode<'s>, ParseError> {
        self.ensure_same_line(dir_line)?;

        if self.check(&Token::Backslash)
            || (matches!(self.peek().map(|t| &t.token), Some(Token::Ident(_)))
                && matches!(self.peek_nth(1).map(|t| &t.token), Some(Token::Backslash)))
        {
            let ident = self.expect_qualified_ident()?;
            let s = ident.span;
            return Ok(ContractTypeAtomNode::new(ContractTypeAtom::Class(ident), s));
        }

        let tok = match self.advance() {
            Some(t) => t,
            None => {
                return Err(ParseError::new(
                    ParseErrorKind::UnexpectedEof {
                        expected: "contract type".to_string(),
                    },
                    self.current_span(),
                ))
            }
        };

        let start_span = tok.span;
        match tok.token {
            Token::TypeInt => Ok(ContractTypeAtomNode::new(ContractTypeAtom::Int, start_span)),
            Token::TypeFloat => Ok(ContractTypeAtomNode::new(ContractTypeAtom::Float, start_span)),
            Token::TypeString => {
                if !self.check(&Token::LessThan) {
                    return Ok(ContractTypeAtomNode::new(
                        ContractTypeAtom::String(None),
                        start_span,
                    ));
                }
                self.ensure_same_line(dir_line)?;
                self.advance(); // consume '<'
                let mut spec = crate::ast::StringContractSpec::default();
                let mut seen_encoding = false;

                loop {
                    self.ensure_same_line(dir_line)?;
                    let mod_tok = match self.advance() {
                        Some(t) => t,
                        None => {
                            return Err(ParseError::new(
                                ParseErrorKind::UnexpectedEof {
                                    expected: "string contract qualifier".to_string(),
                                },
                                self.current_span(),
                            ))
                        }
                    };
                    let mod_span = mod_tok.span;
                    match mod_tok.token {
                        Token::Ident(name) => {
                            if let Some(enc) = crate::ast::StringEncoding::from_name(name) {
                                if seen_encoding {
                                    return Err(ParseError::new(
                                        ParseErrorKind::Custom {
                                            message: format!(
                                                "Duplicate encoding '{}' in string<...> contract",
                                                name
                                            ),
                                        },
                                        mod_span,
                                    ));
                                }
                                spec.encoding = enc;
                                spec.has_explicit_encoding = true;
                                seen_encoding = true;
                            } else if name == "nonempty" {
                                spec.min_len = Some(spec.min_len.unwrap_or(1).max(1));
                            } else if name == "max" {
                                self.ensure_same_line(dir_line)?;
                                let num_tok = self.advance().ok_or_else(|| {
                                    ParseError::new(
                                        ParseErrorKind::UnexpectedEof {
                                            expected: "non-negative integer for `max`".to_string(),
                                        },
                                        self.current_span(),
                                    )
                                })?;
                                let max_val = match num_tok.token {
                                    Token::IntLiteral(_) => {
                                        num_tok.token.parse_int().and_then(|v| usize::try_from(v).ok())
                                    }
                                    _ => None,
                                }
                                .ok_or_else(|| {
                                    ParseError::new(
                                        ParseErrorKind::Custom {
                                            message: "Expected non-negative integer after `max` in string<...> contract".to_string(),
                                        },
                                        num_tok.span,
                                    )
                                })?;
                                spec.max_len = Some(match spec.max_len {
                                    Some(prev) => prev.min(max_val),
                                    None => max_val,
                                });
                            } else if name == "len" {
                                self.ensure_same_line(dir_line)?;
                                let min_tok = self.advance().ok_or_else(|| {
                                    ParseError::new(
                                        ParseErrorKind::UnexpectedEof {
                                            expected: "range start integer for `len`".to_string(),
                                        },
                                        self.current_span(),
                                    )
                                })?;
                                let min_val = match min_tok.token {
                                    Token::IntLiteral(_) => {
                                        min_tok.token.parse_int().and_then(|v| usize::try_from(v).ok())
                                    }
                                    _ => None,
                                }
                                .ok_or_else(|| {
                                    ParseError::new(
                                        ParseErrorKind::Custom {
                                            message: "Expected non-negative integer after `len` in string<...> contract".to_string(),
                                        },
                                        min_tok.span,
                                    )
                                })?;
                                self.ensure_same_line(dir_line)?;
                                self.expect(Token::DotDot)?;
                                self.ensure_same_line(dir_line)?;
                                let max_tok = self.advance().ok_or_else(|| {
                                    ParseError::new(
                                        ParseErrorKind::UnexpectedEof {
                                            expected: "range end integer for `len`".to_string(),
                                        },
                                        self.current_span(),
                                    )
                                })?;
                                let max_val = match max_tok.token {
                                    Token::IntLiteral(_) => {
                                        max_tok.token.parse_int().and_then(|v| usize::try_from(v).ok())
                                    }
                                    _ => None,
                                }
                                .ok_or_else(|| {
                                    ParseError::new(
                                        ParseErrorKind::Custom {
                                            message: "Expected non-negative integer after `..` in `len` contract".to_string(),
                                        },
                                        max_tok.span,
                                    )
                                })?;
                                if min_val > max_val {
                                    return Err(ParseError::new(
                                        ParseErrorKind::Custom {
                                            message: format!(
                                                "Invalid string length range {}..{}: min cannot exceed max",
                                                min_val, max_val
                                            ),
                                        },
                                        min_tok.span.merge(max_tok.span),
                                    ));
                                }
                                spec.min_len = Some(match spec.min_len {
                                    Some(prev) => prev.max(min_val),
                                    None => min_val,
                                });
                                spec.max_len = Some(match spec.max_len {
                                    Some(prev) => prev.min(max_val),
                                    None => max_val,
                                });
                            } else {
                                return Err(ParseError::new(
                                    ParseErrorKind::Custom {
                                        message: format!(
                                            "Unknown string contract qualifier '{}'. Expected utf8, ascii, sjis, eucjp, nonempty, max N, or len A..B.",
                                            name
                                        ),
                                    },
                                    mod_span,
                                ));
                            }
                        }
                        other => {
                            return Err(ParseError::new(
                                ParseErrorKind::UnexpectedToken {
                                    expected: "string contract qualifier".to_string(),
                                    found: other.as_str().to_string(),
                                },
                                mod_span,
                            ));
                        }
                    }

                    self.ensure_same_line(dir_line)?;
                    if self.check(&Token::Comma) {
                        self.advance();
                        continue;
                    }
                    break;
                }

                if let (Some(min), Some(max)) = (spec.min_len, spec.max_len) {
                    if min > max {
                        return Err(ParseError::new(
                            ParseErrorKind::Custom {
                                message: format!(
                                    "Conflicting string length bounds: min {} exceeds max {}",
                                    min, max
                                ),
                            },
                            start_span,
                        ));
                    }
                }

                let end_span = self.consume_contract_gt(dir_line, pending_gt)?;
                Ok(ContractTypeAtomNode::new(
                    ContractTypeAtom::String(Some(spec)),
                    start_span.merge(end_span),
                ))
            }
            Token::TypeBytes => Ok(ContractTypeAtomNode::new(ContractTypeAtom::Bytes, start_span)),
            Token::TypeRune => Ok(ContractTypeAtomNode::new(ContractTypeAtom::Rune, start_span)),
            Token::TypeBool => Ok(ContractTypeAtomNode::new(ContractTypeAtom::Bool, start_span)),
            Token::Null => Ok(ContractTypeAtomNode::new(ContractTypeAtom::Null, start_span)),
            Token::TypeVoid => Ok(ContractTypeAtomNode::new(ContractTypeAtom::Void, start_span)),
            Token::TypeArray => Ok(ContractTypeAtomNode::new(ContractTypeAtom::Array, start_span)),
            Token::TypeList => {
                self.ensure_same_line(dir_line)?;
                self.expect(Token::LessThan)?;
                let inner = self.parse_contract_type_inner(dir_line, pending_gt)?;
                let end_span = self.consume_contract_gt(dir_line, pending_gt)?;
                Ok(ContractTypeAtomNode::new(
                    ContractTypeAtom::List(Box::new(inner)),
                    start_span.merge(end_span),
                ))
            }
            Token::Ident("map") => {
                self.ensure_same_line(dir_line)?;
                self.expect(Token::LessThan)?;
                let key_ty = self.parse_contract_type_inner(dir_line, pending_gt)?;
                self.ensure_same_line(dir_line)?;
                self.expect(Token::Comma)?;
                let val_ty = self.parse_contract_type_inner(dir_line, pending_gt)?;
                let end_span = self.consume_contract_gt(dir_line, pending_gt)?;
                Ok(ContractTypeAtomNode::new(
                    ContractTypeAtom::Map(Box::new(key_ty), Box::new(val_ty)),
                    start_span.merge(end_span),
                ))
            }
            Token::Ident(name) => {
                if let Some(sized) = SizedScalar::from_name(name) {
                    Ok(ContractTypeAtomNode::new(
                        ContractTypeAtom::SizedScalar(sized),
                        start_span,
                    ))
                } else {
                    Ok(ContractTypeAtomNode::new(
                        ContractTypeAtom::Class(Ident::new(name, start_span)),
                        start_span,
                    ))
                }
            }
            _ => Err(ParseError::new(
                ParseErrorKind::UnexpectedToken {
                    expected: "contract type".to_string(),
                    found: tok.token.as_str().to_string(),
                },
                start_span,
            )),
        }
    }
}
