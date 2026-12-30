use crate::types::{Ident, Variable};
use rhp_lexer::span::Span;
use serde::Serialize;
use std::fmt;

/// Sized scalar types valid only inside `#` contract directives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SizedScalar {
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
}

impl SizedScalar {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "u8" => Some(Self::U8),
            "u16" => Some(Self::U16),
            "u32" => Some(Self::U32),
            "u64" => Some(Self::U64),
            "i8" => Some(Self::I8),
            "i16" => Some(Self::I16),
            "i32" => Some(Self::I32),
            "i64" => Some(Self::I64),
            "f32" => Some(Self::F32),
            "f64" => Some(Self::F64),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }

    pub fn is_int(self) -> bool {
        matches!(
            self,
            Self::U8
                | Self::U16
                | Self::U32
                | Self::U64
                | Self::I8
                | Self::I16
                | Self::I32
                | Self::I64
        )
    }

    pub fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }
}

impl fmt::Display for SizedScalar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// An atomic contract type node with its source span.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractTypeAtomNode<'s> {
    pub span: Span,
    pub kind: ContractTypeAtom<'s>,
}

impl<'s> ContractTypeAtomNode<'s> {
    #[inline]
    pub fn new(kind: ContractTypeAtom<'s>, span: Span) -> Self {
        Self { span, kind }
    }
}

/// Encoding qualifier for `string<...>` contracts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum StringEncoding {
    #[default]
    Utf8,
    Ascii,
    Sjis,
    EucJp,
}

impl StringEncoding {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "utf8" => Some(Self::Utf8),
            "ascii" => Some(Self::Ascii),
            "sjis" => Some(Self::Sjis),
            "eucjp" => Some(Self::EucJp),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf8",
            Self::Ascii => "ascii",
            Self::Sjis => "sjis",
            Self::EucJp => "eucjp",
        }
    }
}

impl fmt::Display for StringEncoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Optional encoding and length constraints for `string<...>` contracts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Default)]
pub struct StringContractSpec {
    pub encoding: StringEncoding,
    pub has_explicit_encoding: bool,
    pub min_len: Option<usize>,
    pub max_len: Option<usize>,
}

impl StringContractSpec {
    pub fn concat_with(self, other: Self) -> Result<Self, String> {
        let encoding = match (self.encoding, other.encoding) {
            (a, b) if a == b => a,
            (StringEncoding::Ascii, StringEncoding::Utf8)
            | (StringEncoding::Utf8, StringEncoding::Ascii) => StringEncoding::Utf8,
            (a, b) => {
                return Err(format!(
                    "Cannot concatenate string<{}> and string<{}>. Convert explicitly.",
                    a, b
                ));
            }
        };
        let min_len = match (self.min_len, other.min_len) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (Some(a), None) | (None, Some(a)) if a > 0 => Some(a),
            _ => None,
        };
        let max_len = match (self.max_len, other.max_len) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            _ => None,
        };
        Ok(Self {
            encoding,
            has_explicit_encoding: self.has_explicit_encoding || other.has_explicit_encoding,
            min_len,
            max_len,
        })
    }
}

impl fmt::Display for StringContractSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "string<")?;
        let mut first = true;
        if self.has_explicit_encoding || (self.min_len.is_none() && self.max_len.is_none()) {
            write!(f, "{}", self.encoding)?;
            first = false;
        }
        match (self.min_len, self.max_len) {
            (Some(1), None) => {
                if !first {
                    write!(f, ", ")?;
                }
                write!(f, "nonempty")?;
            }
            (Some(min), Some(max)) => {
                if !first {
                    write!(f, ", ")?;
                }
                write!(f, "len {}..{}", min, max)?;
            }
            (Some(min), None) => {
                if !first {
                    write!(f, ", ")?;
                }
                write!(f, "len {}..", min)?;
            }
            (None, Some(max)) => {
                if !first {
                    write!(f, ", ")?;
                }
                write!(f, "max {}", max)?;
            }
            (None, None) => {}
        }
        write!(f, ">")
    }
}

/// Atomic type inside a `#` contract directive.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractTypeAtom<'s> {
    SizedScalar(SizedScalar),
    Int,
    Float,
    String(Option<StringContractSpec>),
    Bytes,
    Rune,
    Bool,
    Null,
    Void,
    Array,
    Class(Ident<'s>),
    List(Box<ContractType<'s>>),
    Map(Box<ContractType<'s>>, Box<ContractType<'s>>),
}

impl<'s> fmt::Display for ContractTypeAtomNode<'s> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            ContractTypeAtom::SizedScalar(s) => write!(f, "{}", s),
            ContractTypeAtom::Int => write!(f, "int"),
            ContractTypeAtom::Float => write!(f, "float"),
            ContractTypeAtom::String(None) => write!(f, "string"),
            ContractTypeAtom::String(Some(spec)) => write!(f, "{}", spec),
            ContractTypeAtom::Bytes => write!(f, "bytes"),
            ContractTypeAtom::Rune => write!(f, "rune"),
            ContractTypeAtom::Bool => write!(f, "bool"),
            ContractTypeAtom::Null => write!(f, "null"),
            ContractTypeAtom::Void => write!(f, "void"),
            ContractTypeAtom::Array => write!(f, "array"),
            ContractTypeAtom::Class(ident) => write!(f, "{}", ident.name),
            ContractTypeAtom::List(inner) => write!(f, "list<{}>", inner),
            ContractTypeAtom::Map(k, v) => write!(f, "map<{}, {}>", k, v),
        }
    }
}

/// A contract type expression: `atom ( "|" atom )*`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractType<'s> {
    pub span: Span,
    pub members: Vec<ContractTypeAtomNode<'s>>,
}

impl<'s> ContractType<'s> {
    #[inline]
    pub fn new(members: Vec<ContractTypeAtomNode<'s>>, span: Span) -> Self {
        Self { span, members }
    }
}

impl<'s> fmt::Display for ContractType<'s> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, m) in self.members.iter().enumerate() {
            if i > 0 {
                write!(f, " | ")?;
            }
            write!(f, "{}", m)?;
        }
        Ok(())
    }
}

/// Target of a `#throws` directive: either `none` or a `Throwable` class name.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractThrowsTarget<'s> {
    None,
    Class(Ident<'s>),
}

impl<'s> fmt::Display for ContractThrowsTarget<'s> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractThrowsTarget::None => write!(f, "none"),
            ContractThrowsTarget::Class(ident) => write!(f, "{}", ident.name),
        }
    }
}

/// A single `#` contract directive line.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractDirective<'s> {
    pub span: Span,
    pub kind: ContractDirectiveKind<'s>,
}

/// Specific kind of contract directive.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractDirectiveKind<'s> {
    Param {
        var: Variable<'s>,
        ty: ContractType<'s>,
    },
    Returns {
        ty: ContractType<'s>,
    },
    Throws {
        target: ContractThrowsTarget<'s>,
    },
    Var {
        var: Variable<'s>,
        ty: ContractType<'s>,
    },
    Let {
        var: Variable<'s>,
        ty: ContractType<'s>,
    },
    Const {
        var: Variable<'s>,
        ty: ContractType<'s>,
    },
    Prop {
        name: Ident<'s>,
        ty: ContractType<'s>,
    },
    Pure,
    Effects {
        effects: Vec<Ident<'s>>,
    },
}

/// Scope and mutability intent for local variable contract directives (`#var`, `#let`, `#const`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalVarKind {
    Var,
    Let,
    Const,
}

impl LocalVarKind {
    #[inline]
    pub fn is_const(self) -> bool {
        matches!(self, Self::Const)
    }

    #[inline]
    pub fn is_block_scoped(self) -> bool {
        matches!(self, Self::Let | Self::Const)
    }

    #[inline]
    pub fn directive_name(self) -> &'static str {
        match self {
            Self::Var => "#var",
            Self::Let => "#let",
            Self::Const => "#const",
        }
    }
}

impl<'s> fmt::Display for ContractDirective<'s> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            ContractDirectiveKind::Param { var, ty } => write!(f, "#param {}: {}", var.name, ty),
            ContractDirectiveKind::Returns { ty } => write!(f, "#returns {}", ty),
            ContractDirectiveKind::Throws { target } => write!(f, "#throws {}", target),
            ContractDirectiveKind::Var { var, ty } => write!(f, "#var {}: {}", var.name, ty),
            ContractDirectiveKind::Let { var, ty } => write!(f, "#let {}: {}", var.name, ty),
            ContractDirectiveKind::Const { var, ty } => write!(f, "#const {}: {}", var.name, ty),
            ContractDirectiveKind::Prop { name, ty } => write!(f, "#prop {}: {}", name.name, ty),
            ContractDirectiveKind::Pure => write!(f, "#pure"),
            ContractDirectiveKind::Effects { effects } => {
                let names: Vec<&str> = effects.iter().map(|e| e.name).collect();
                write!(f, "#effects({})", names.join(", "))
            }
        }
    }
}

/// First-class contract block attached immediately above a function, method, interface method, or local variable declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct Contract<'s> {
    pub span: Span,
    pub directives: Vec<ContractDirective<'s>>,
}

impl<'s> Contract<'s> {
    #[inline]
    pub fn new(directives: Vec<ContractDirective<'s>>, span: Span) -> Self {
        Self { span, directives }
    }

    pub fn params(&self) -> Vec<(&Variable<'s>, &ContractType<'s>, Span)> {
        self.directives
            .iter()
            .filter_map(|d| match &d.kind {
                ContractDirectiveKind::Param { var, ty } => Some((var, ty, d.span)),
                _ => None,
            })
            .collect()
    }

    pub fn returns(&self) -> Option<(&ContractType<'s>, Span)> {
        self.directives.iter().find_map(|d| match &d.kind {
            ContractDirectiveKind::Returns { ty } => Some((ty, d.span)),
            _ => None,
        })
    }

    pub fn throws(&self) -> Vec<(&ContractThrowsTarget<'s>, Span)> {
        self.directives
            .iter()
            .filter_map(|d| match &d.kind {
                ContractDirectiveKind::Throws { target } => Some((target, d.span)),
                _ => None,
            })
            .collect()
    }

    pub fn vars(&self) -> Vec<(&Variable<'s>, &ContractType<'s>, Span)> {
        self.directives
            .iter()
            .filter_map(|d| match &d.kind {
                ContractDirectiveKind::Var { var, ty } => Some((var, ty, d.span)),
                _ => None,
            })
            .collect()
    }

    pub fn consts(&self) -> Vec<(&Variable<'s>, &ContractType<'s>, Span)> {
        self.directives
            .iter()
            .filter_map(|d| match &d.kind {
                ContractDirectiveKind::Const { var, ty } => Some((var, ty, d.span)),
                _ => None,
            })
            .collect()
    }

    /// Returns `(var, ty, kind, span)` if this contract has a `#var`, `#let`, or `#const` directive.
    pub fn local_var_directive(
        &self,
    ) -> Option<(&Variable<'s>, &ContractType<'s>, LocalVarKind, Span)> {
        self.directives.iter().find_map(|d| match &d.kind {
            ContractDirectiveKind::Var { var, ty } => Some((var, ty, LocalVarKind::Var, d.span)),
            ContractDirectiveKind::Let { var, ty } => Some((var, ty, LocalVarKind::Let, d.span)),
            ContractDirectiveKind::Const { var, ty } => {
                Some((var, ty, LocalVarKind::Const, d.span))
            }
            _ => None,
        })
    }

    pub fn props(&self) -> Vec<(&Ident<'s>, &ContractType<'s>, Span)> {
        self.directives
            .iter()
            .filter_map(|d| match &d.kind {
                ContractDirectiveKind::Prop { name, ty } => Some((name, ty, d.span)),
                _ => None,
            })
            .collect()
    }

    pub fn is_pure(&self) -> Option<Span> {
        self.directives.iter().find_map(|d| match &d.kind {
            ContractDirectiveKind::Pure => Some(d.span),
            _ => None,
        })
    }

    pub fn effects(&self) -> Vec<(&Ident<'s>, Span)> {
        self.directives
            .iter()
            .filter_map(|d| match &d.kind {
                ContractDirectiveKind::Effects { effects } => {
                    Some(effects.iter().map(move |e| (e, d.span)))
                }
                _ => None,
            })
            .flatten()
            .collect()
    }
}

impl<'s> fmt::Display for Contract<'s> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, d) in self.directives.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{}", d)?;
        }
        Ok(())
    }
}

impl<'s> Contract<'s> {
    /// Serialize this contract and its per-directive spans into JSON for LSP, linter, and AI tools.
    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "span": {
                "start": self.span.start,
                "end": self.span.end,
                "line": self.span.line,
                "col": self.span.col,
            },
            "directives": self.directives.iter().map(|d| d.to_json_value()).collect::<Vec<_>>(),
        })
    }
}

impl<'s> ContractDirective<'s> {
    pub fn to_json_value(&self) -> serde_json::Value {
        let span_obj = serde_json::json!({
            "start": self.span.start,
            "end": self.span.end,
            "line": self.span.line,
            "col": self.span.col,
        });
        match &self.kind {
            ContractDirectiveKind::Param { var, ty } => serde_json::json!({
                "kind": "param",
                "var": var.name,
                "type": ty.to_string(),
                "span": span_obj,
            }),
            ContractDirectiveKind::Returns { ty } => serde_json::json!({
                "kind": "returns",
                "type": ty.to_string(),
                "span": span_obj,
            }),
            ContractDirectiveKind::Throws { target } => serde_json::json!({
                "kind": "throws",
                "target": target.to_string(),
                "span": span_obj,
            }),
            ContractDirectiveKind::Var { var, ty } => serde_json::json!({
                "kind": "var",
                "var": var.name,
                "type": ty.to_string(),
                "span": span_obj,
            }),
            ContractDirectiveKind::Let { var, ty } => serde_json::json!({
                "kind": "let",
                "var": var.name,
                "type": ty.to_string(),
                "span": span_obj,
            }),
            ContractDirectiveKind::Const { var, ty } => serde_json::json!({
                "kind": "const",
                "var": var.name,
                "type": ty.to_string(),
                "span": span_obj,
            }),
            ContractDirectiveKind::Prop { name, ty } => serde_json::json!({
                "kind": "prop",
                "name": name.name,
                "type": ty.to_string(),
                "span": span_obj,
            }),
            ContractDirectiveKind::Pure => serde_json::json!({
                "kind": "pure",
                "span": span_obj,
            }),
            ContractDirectiveKind::Effects { effects } => serde_json::json!({
                "kind": "effects",
                "effects": effects.iter().map(|e| e.name).collect::<Vec<_>>(),
                "span": span_obj,
            }),
        }
    }
}
