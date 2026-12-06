pub mod contract;
pub mod expr;
pub mod stmt;
pub mod types;
pub mod visitor;

pub use contract::{
    Contract, ContractDirective, ContractDirectiveKind, ContractThrowsTarget, ContractType,
    ContractTypeAtom, ContractTypeAtomNode, SizedScalar,
};

pub use expr::{
    Argument, ArrayElement, AssignOp, BinaryOp, ClosureUse, Expr, ExprKind, Literal, MatchArm,
    StringPart, UnaryOp,
};
pub use stmt::{
    Attribute, CatchClause, ClassConstDecl, ClassDecl, ClassMember, ClassMemberKind, ConstDecl, ElseIfBranch,
    EnumCase, EnumDecl, FunctionDecl, InterfaceDecl, MethodDecl, Param, PropertyDecl, Stmt,
    StmtKind, SwitchCase, TraitAdaptation, TraitAlias, TraitDecl, TraitInsteadOf, TraitUseDecl,
    UseImport,
};
pub use types::{
    CastType, ClassModifiers, Ident, TypeHint, TypeHintKind, Variable, Visibility,
};
pub use visitor::{walk_expr, walk_program, walk_stmt, AstVisitor};

use crate::lexer::span::Span;

/// Root program node representing a parsed RHP script or compilation unit.
#[derive(Debug, Clone, PartialEq)]
pub struct Program<'s> {
    pub span: Span,
    pub statements: Vec<Stmt<'s>>,
    pub file_path: Option<String>,
}

impl<'s> Program<'s> {
    #[inline]
    pub fn new(statements: Vec<Stmt<'s>>, span: Span) -> Self {
        Self {
            span,
            statements,
            file_path: None,
        }
    }

    #[inline]
    pub fn with_file_path(mut self, path: impl Into<String>) -> Self {
        self.file_path = Some(path.into());
        self
    }

    /// Dump all parsed contracts in the program as machine-readable JSON for LSP, linter, and AI agents.
    pub fn contracts_to_json(&self) -> String {
        fn collect_from_stmts<'s>(
            stmts: &[Stmt<'s>],
            out: &mut Vec<serde_json::Value>,
        ) {
            for stmt in stmts {
                match &stmt.kind {
                    StmtKind::FunctionDecl(f) => {
                        if let Some(ref c) = f.contract {
                            out.push(serde_json::json!({
                                "target_kind": "function",
                                "target_name": f.name.name,
                                "target_line": f.span.line,
                                "contract": c.to_json_value(),
                            }));
                        }
                        if let Some(ref body) = f.body {
                            collect_from_stmts(body, out);
                        }
                    }
                    StmtKind::VarDecl { var, contract, .. } => {
                        if let Some(c) = contract {
                            out.push(serde_json::json!({
                                "target_kind": "var",
                                "target_name": var.name,
                                "target_line": stmt.span.line,
                                "contract": c.to_json_value(),
                            }));
                        }
                    }
                    StmtKind::ClassDecl(cls) => {
                        for m in &cls.members {
                            if let ClassMemberKind::Method(meth) = &m.kind {
                                if let Some(ref c) = meth.function.contract {
                                    out.push(serde_json::json!({
                                        "target_kind": "method",
                                        "target_name": format!("{}::{}", cls.name.name, meth.function.name.name),
                                        "target_line": meth.function.span.line,
                                        "contract": c.to_json_value(),
                                    }));
                                }
                                if let Some(ref body) = meth.function.body {
                                    collect_from_stmts(body, out);
                                }
                            }
                        }
                    }
                    StmtKind::InterfaceDecl(iface) => {
                        for meth in &iface.methods {
                            if let Some(ref c) = meth.function.contract {
                                out.push(serde_json::json!({
                                    "target_kind": "interface_method",
                                    "target_name": format!("{}::{}", iface.name.name, meth.function.name.name),
                                    "target_line": meth.function.span.line,
                                    "contract": c.to_json_value(),
                                }));
                            }
                        }
                    }
                    StmtKind::TraitDecl(tr) => {
                        for m in &tr.members {
                            if let ClassMemberKind::Method(meth) = &m.kind {
                                if let Some(ref c) = meth.function.contract {
                                    out.push(serde_json::json!({
                                        "target_kind": "trait_method",
                                        "target_name": format!("{}::{}", tr.name.name, meth.function.name.name),
                                        "target_line": meth.function.span.line,
                                        "contract": c.to_json_value(),
                                    }));
                                }
                                if let Some(ref body) = meth.function.body {
                                    collect_from_stmts(body, out);
                                }
                            }
                        }
                    }
                    StmtKind::EnumDecl(enm) => {
                        for meth in &enm.methods {
                            if let Some(ref c) = meth.function.contract {
                                out.push(serde_json::json!({
                                    "target_kind": "enum_method",
                                    "target_name": format!("{}::{}", enm.name.name, meth.function.name.name),
                                    "target_line": meth.function.span.line,
                                    "contract": c.to_json_value(),
                                }));
                            }
                            if let Some(ref body) = meth.function.body {
                                collect_from_stmts(body, out);
                            }
                        }
                    }
                    StmtKind::Block(b) => collect_from_stmts(b, out),
                    StmtKind::Namespace { body: Some(b), .. } => collect_from_stmts(b, out),
                    StmtKind::If { then_branch, elseif_branches, else_branch, .. } => {
                        collect_from_stmts(std::slice::from_ref(then_branch), out);
                        for eb in elseif_branches {
                            collect_from_stmts(std::slice::from_ref(&eb.body), out);
                        }
                        if let Some(el) = else_branch {
                            collect_from_stmts(std::slice::from_ref(el), out);
                        }
                    }
                    StmtKind::While { body, .. }
                    | StmtKind::DoWhile { body, .. }
                    | StmtKind::For { body, .. }
                    | StmtKind::Foreach { body, .. }
                    | StmtKind::ForIn { body, .. }
                    | StmtKind::Loop { body } => {
                        collect_from_stmts(std::slice::from_ref(body), out);
                    }
                    StmtKind::TryCatch { try_block, catches, finally_block } => {
                        collect_from_stmts(try_block, out);
                        for c in catches {
                            collect_from_stmts(&c.body, out);
                        }
                        if let Some(f) = finally_block {
                            collect_from_stmts(f, out);
                        }
                    }
                    _ => {}
                }
            }
        }

        let mut contracts = Vec::new();
        collect_from_stmts(&self.statements, &mut contracts);
        serde_json::json!({
            "file": self.file_path,
            "contracts": contracts,
        })
        .to_string()
    }
}

/// Compatibility alias to support the architecture specification evaluator sketch:
/// `pub fn eval_expr(node: &ASTNode, env: &mut Environment) -> Result<Value, RuntimeError>`
pub type ASTNode<'s> = Expr<'s>;

/// Compatibility alias for `ASTKind`
pub type ASTKind<'s> = ExprKind<'s>;
