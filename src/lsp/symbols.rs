//! `textDocument/documentSymbol` from the AST.

use serde_json::{Value, json};

use crate::ast::stmt::{ClassMember, ClassMemberKind, FunctionDecl, MethodDecl, Stmt, StmtKind};
use crate::diagnostic::check::is_template_file;
use crate::lexer::{Lexer, SourceFile, Span, SpannedToken, Token};
use crate::parser::parse;

use super::analysis::{catch_panic, position_at};

/// LSP `SymbolKind` values.
mod kind {
    pub const NAMESPACE: u8 = 3;
    pub const CLASS: u8 = 5;
    pub const METHOD: u8 = 6;
    pub const PROPERTY: u8 = 7;
    pub const FIELD: u8 = 8;
    pub const CONSTRUCTOR: u8 = 9;
    pub const ENUM: u8 = 10;
    pub const INTERFACE: u8 = 11;
    pub const FUNCTION: u8 = 12;
    pub const CONSTANT: u8 = 14;
    pub const ENUM_MEMBER: u8 = 22;
    pub const STRUCT: u8 = 23;
}

/// Return the LSP `DocumentSymbol` array of a document, empty for templates and for code that does
/// not parse.
pub fn document_symbols(source: &str, file_name: &str) -> Result<Value, String> {
    catch_panic(|| {
        if is_template_file(file_name, source) {
            return json!([]);
        }
        let (Ok(program), Ok(tokens)) = (parse(source), Lexer::tokenize(source)) else {
            return json!([]);
        };
        let collector = Collector {
            file: SourceFile::new(0, file_name, source),
            tokens,
        };
        Value::Array(collector.statements(&program.statements))
    })
}

struct Collector<'s> {
    file: SourceFile,
    tokens: Vec<SpannedToken<'s>>,
}

impl Collector<'_> {
    fn statements(&self, statements: &[Stmt<'_>]) -> Vec<Value> {
        let mut symbols = Vec::new();
        for stmt in statements {
            match &stmt.kind {
                StmtKind::FunctionDecl(func) => symbols.push(self.function(func, kind::FUNCTION)),
                StmtKind::ClassDecl(class) => {
                    let members = self.members(&class.members);
                    symbols.push(self.symbol(
                        class.name.name,
                        kind::CLASS,
                        class.span,
                        class.name.span,
                        members,
                    ));
                }
                StmtKind::TraitDecl(decl) => {
                    // LSP has no trait kind.
                    let members = self.members(&decl.members);
                    let mut symbol = self.symbol(
                        decl.name.name,
                        kind::CLASS,
                        decl.span,
                        decl.name.span,
                        members,
                    );
                    symbol["detail"] = json!("trait");
                    symbols.push(symbol);
                }
                StmtKind::InterfaceDecl(decl) => {
                    let methods = decl
                        .methods
                        .iter()
                        .map(|method| self.method(method))
                        .collect();
                    symbols.push(self.symbol(
                        decl.name.name,
                        kind::INTERFACE,
                        decl.span,
                        decl.name.span,
                        methods,
                    ));
                }
                StmtKind::EnumDecl(decl) => {
                    let mut members: Vec<Value> = decl
                        .cases
                        .iter()
                        .map(|case| {
                            // The span of a case starts at its name, after the keyword.
                            let start = self
                                .token_before(case.name.span.start)
                                .map_or(case.span.start, |t| t.span.start);
                            let span = Span {
                                start,
                                end: self.member_end(case.span, case.name.span),
                                ..case.span
                            };
                            self.symbol(
                                case.name.name,
                                kind::ENUM_MEMBER,
                                span,
                                case.name.span,
                                Vec::new(),
                            )
                        })
                        .collect();
                    members.extend(decl.methods.iter().map(|method| self.method(method)));
                    symbols.push(self.symbol(
                        decl.name.name,
                        kind::ENUM,
                        decl.span,
                        decl.name.span,
                        members,
                    ));
                }
                StmtKind::StructDecl(decl) => {
                    let fields = decl
                        .fields
                        .iter()
                        .map(|f| {
                            self.symbol(f.name.name, kind::FIELD, f.span, f.name.span, Vec::new())
                        })
                        .collect();
                    symbols.push(self.symbol(
                        decl.name.name,
                        kind::STRUCT,
                        decl.span,
                        decl.name.span,
                        fields,
                    ));
                }
                StmtKind::Const(consts) => symbols.extend(consts.iter().map(|c| {
                    self.symbol(c.name.name, kind::CONSTANT, c.span, c.name.span, Vec::new())
                })),
                StmtKind::Namespace {
                    name: Some(name),
                    body: Some(body),
                } => {
                    let span = Span {
                        end: self.body_end(stmt.span, name.span),
                        ..stmt.span
                    };
                    symbols.push(self.symbol(
                        name.name,
                        kind::NAMESPACE,
                        span,
                        name.span,
                        self.statements(body),
                    ));
                }
                StmtKind::Namespace {
                    name: None,
                    body: Some(body),
                }
                | StmtKind::Block(body) => {
                    symbols.extend(self.statements(body));
                }
                _ => {}
            }
        }
        symbols
    }

    fn members(&self, members: &[ClassMember<'_>]) -> Vec<Value> {
        members
            .iter()
            .filter_map(|member| match &member.kind {
                ClassMemberKind::Property(property) => {
                    let name = &property.name;
                    let span = Span {
                        end: self.member_end(member.span, name.span),
                        ..member.span
                    };
                    Some(self.symbol(name.name, kind::PROPERTY, span, name.span, Vec::new()))
                }
                ClassMemberKind::Method(method) => Some(self.method(method)),
                ClassMemberKind::Constant(constant) => {
                    let name = &constant.name;
                    Some(self.symbol(
                        name.name,
                        kind::CONSTANT,
                        member.span,
                        name.span,
                        Vec::new(),
                    ))
                }
                ClassMemberKind::TraitUse(_) => None,
            })
            .collect()
    }

    fn method(&self, method: &MethodDecl<'_>) -> Value {
        let is_constructor = method.function.name.name == "__construct";
        self.function(
            &method.function,
            if is_constructor {
                kind::CONSTRUCTOR
            } else {
                kind::METHOD
            },
        )
    }

    fn function(&self, func: &FunctionDecl<'_>, kind: u8) -> Value {
        let span = Span {
            end: self.body_end(func.span, func.name.span),
            ..func.span
        };
        self.symbol(func.name.name, kind, span, func.name.span, Vec::new())
    }

    /// Build one `DocumentSymbol`. `selectionRange` must lie inside `range`, or clients reject the
    /// whole answer, so the range is widened to hold the name.
    fn symbol(
        &self,
        name: &str,
        kind: u8,
        span: Span,
        name_span: Span,
        children: Vec<Value>,
    ) -> Value {
        let range = span.merge(name_span);
        json!({
            "name": name,
            "kind": kind,
            "range": self.range(range),
            "selectionRange": self.range(name_span),
            "children": children,
        })
    }

    fn range(&self, span: Span) -> Value {
        json!({
            "start": position_at(&self.file, span.start),
            "end": position_at(&self.file, span.end),
        })
    }

    /// End of a declaration with a body or a closing `;`.
    ///
    /// The parser closes the span of functions and namespaces on the token that *follows* them, so the
    /// real end is the first `}` or `;` outside any nesting after the name.
    fn body_end(&self, span: Span, name_span: Span) -> usize {
        let after_name = self
            .tokens
            .partition_point(|t| t.span.start < name_span.end);
        let mut depth = 0usize;
        for spanned in &self.tokens[after_name..] {
            match spanned.token {
                Token::OpenParen | Token::OpenBrace => depth += 1,
                Token::CloseParen => depth = depth.saturating_sub(1),
                Token::CloseBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return spanned.span.end;
                    }
                }
                Token::SemiColon if depth == 0 => return spanned.span.end,
                _ => {}
            }
        }
        span.end
    }

    /// End of a property or an enum case, whose span also runs to the end of the following token.
    /// There always is one: the brace that closes the class or the enum.
    fn member_end(&self, span: Span, name_span: Span) -> usize {
        let following = self.tokens.partition_point(|t| t.span.end < span.end);
        following
            .checked_sub(1)
            .and_then(|previous| self.tokens.get(previous))
            .map_or(name_span.end, |t| t.span.end.max(name_span.end))
    }

    fn token_before(&self, offset: usize) -> Option<&SpannedToken<'_>> {
        let index = self.tokens.partition_point(|t| t.span.start < offset);
        index
            .checked_sub(1)
            .and_then(|previous| self.tokens.get(previous))
    }
}
