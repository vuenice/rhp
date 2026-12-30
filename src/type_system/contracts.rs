use crate::ast::contract::{
    Contract, ContractDirectiveKind, ContractThrowsTarget, ContractType, ContractTypeAtom,
    SizedScalar, StringContractSpec, StringEncoding,
};
use crate::lexer::span::Span;
use crate::type_system::types::{CollectionSubtype, RhpType, TypeHierarchy};
use std::fmt;

/// Owned contract type atom for semantic validation and IR/JIT lowering.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractAtomInfo {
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
    Class(String),
    List(Box<ContractTypeInfo>),
    Map(Box<ContractTypeInfo>, Box<ContractTypeInfo>),
}

impl fmt::Display for ContractAtomInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractAtomInfo::SizedScalar(s) => write!(f, "{}", s),
            ContractAtomInfo::Int => write!(f, "int"),
            ContractAtomInfo::Float => write!(f, "float"),
            ContractAtomInfo::String(None) => write!(f, "string"),
            ContractAtomInfo::String(Some(spec)) => write!(f, "{}", spec),
            ContractAtomInfo::Bytes => write!(f, "bytes"),
            ContractAtomInfo::Rune => write!(f, "rune"),
            ContractAtomInfo::Bool => write!(f, "bool"),
            ContractAtomInfo::Null => write!(f, "null"),
            ContractAtomInfo::Void => write!(f, "void"),
            ContractAtomInfo::Array => write!(f, "array"),
            ContractAtomInfo::Class(name) => write!(f, "{}", name),
            ContractAtomInfo::List(inner) => write!(f, "list<{}>", inner),
            ContractAtomInfo::Map(k, v) => write!(f, "map<{}, {}>", k, v),
        }
    }
}

/// Owned contract union type (`atom | atom | ...`).
#[derive(Debug, Clone, PartialEq)]
pub struct ContractTypeInfo {
    pub members: Vec<ContractAtomInfo>,
    pub span: Span,
}

impl ContractTypeInfo {
    pub fn from_ast(ty: &ContractType<'_>, resolver: &dyn Fn(&str) -> String) -> Self {
        let members = ty
            .members
            .iter()
            .map(|m| match &m.kind {
                ContractTypeAtom::SizedScalar(s) => ContractAtomInfo::SizedScalar(*s),
                ContractTypeAtom::Int => ContractAtomInfo::Int,
                ContractTypeAtom::Float => ContractAtomInfo::Float,
                ContractTypeAtom::String(spec) => ContractAtomInfo::String(*spec),
                ContractTypeAtom::Bytes => ContractAtomInfo::Bytes,
                ContractTypeAtom::Rune => ContractAtomInfo::Rune,
                ContractTypeAtom::Bool => ContractAtomInfo::Bool,
                ContractTypeAtom::Null => ContractAtomInfo::Null,
                ContractTypeAtom::Void => ContractAtomInfo::Void,
                ContractTypeAtom::Array => ContractAtomInfo::Array,
                ContractTypeAtom::Class(ident) => {
                    let resolved = resolver(ident.name);
                    let clean = resolved.strip_prefix('\\').unwrap_or(&resolved).to_string();
                    ContractAtomInfo::Class(clean)
                }
                ContractTypeAtom::List(inner) => {
                    ContractAtomInfo::List(Box::new(Self::from_ast(inner, resolver)))
                }
                ContractTypeAtom::Map(k, v) => ContractAtomInfo::Map(
                    Box::new(Self::from_ast(k, resolver)),
                    Box::new(Self::from_ast(v, resolver)),
                ),
            })
            .collect();
        Self {
            members,
            span: ty.span,
        }
    }
}

impl fmt::Display for ContractTypeInfo {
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

/// Owned `#throws` specification on a function or method contract.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractThrowsInfo {
    None(Span),
    Classes(Vec<(String, Span)>),
}

/// Owned `#pure` or `#effects(...)` specification on a function or method contract.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractEffectsInfo {
    Pure(Span),
    Effects(Vec<(String, Span)>),
}

impl ContractEffectsInfo {
    /// Returns true if this contract declares `#pure`.
    pub fn is_pure(&self) -> bool {
        matches!(self, ContractEffectsInfo::Pure(_))
    }

    /// Returns the allowed effect names (empty slice for `#pure`).
    pub fn allowed_effects(&self) -> Vec<&str> {
        match self {
            ContractEffectsInfo::Pure(_) => Vec::new(),
            ContractEffectsInfo::Effects(list) => list.iter().map(|(s, _)| s.as_str()).collect(),
        }
    }
}

/// Returns `true` if `name` is a recognized RHP effect capability name.
pub fn is_valid_effect_name(name: &str) -> bool {
    matches!(name, "io" | "net" | "fs" | "db" | "env" | "state" | "proc")
}

/// Canonical effect names for built-in global functions.
/// Empty slice means pure.
pub fn builtin_function_effects(name: &str) -> &'static [&'static str] {
    match name {
        // I/O & debugging
        "print" | "println" | "echo" | "printf" | "vprintf" | "var_dump" | "print_r" | "dd"
        | "error_log" => &["io"],
        // Filesystem
        "file_get_contents" | "file_put_contents" | "fopen" | "fclose" | "fread" | "fwrite"
        | "file_exists" | "is_file" | "is_dir" | "mkdir" | "rmdir" | "unlink" | "rename"
        | "copy" | "scandir" | "glob" | "readfile" => &["fs"],
        // Network / HTTP
        "curl_init" | "curl_exec" | "curl_setopt" | "curl_close" | "header" | "http_response_code" => {
            &["net"]
        }
        // Environment / non-deterministic time & randomness
        "getenv" | "putenv" | "time" | "microtime" | "date" | "gmdate" | "strtotime" | "rand"
        | "mt_rand" | "random_int" | "random_bytes" | "uniqid" => &["env"],
        // Process execution
        "exec" | "shell_exec" | "system" | "passthru" | "proc_open" | "sleep" | "usleep" => &["proc"],
        // State / session / cookie
        "session_start" | "setcookie" | "setrawcookie" => &["state"],
        // Everything else in stdlib (math, string, array, json, etc.) is pure
        _ => &[],
    }
}

/// Canonical effect names for built-in facade/static/instance methods.
pub fn builtin_method_effects(class_name: &str, method_name: &str) -> &'static [&'static str] {
    let clean = class_name.strip_prefix('\\').unwrap_or(class_name);
    match clean {
        "Log" | "Debug" | "Sys" => &["io"],
        "HTTP" | "AHTTP" | "Http" | "Request" | "Response" => &["net"],
        "File" => &["fs"],
        "Db" | "PDO" | "Pg" | "Sqlite" => &["db"],
        "Env" | "Time" => &["env"],
        "Session" | "Cookie" => &["state"],
        "Str" if method_name == "random" || method_name == "uuid" => &["env"],
        _ => &[],
    }
}

/// Owned parameter contract entry.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractParamInfo {
    pub name: String,
    pub ty: ContractTypeInfo,
    pub span: Span,
}

/// Owned contract metadata stored on `FunctionSignature`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractInfo {
    pub span: Span,
    pub params: Vec<ContractParamInfo>,
    pub returns: Option<(ContractTypeInfo, Span)>,
    pub throws: Option<ContractThrowsInfo>,
    pub effects: Option<ContractEffectsInfo>,
}

impl ContractInfo {
    pub fn from_ast(contract: &Contract<'_>, resolver: &dyn Fn(&str) -> String) -> Self {
        let mut params = Vec::new();
        let mut returns = None;
        let mut throws_none: Option<Span> = None;
        let mut throws_classes: Vec<(String, Span)> = Vec::new();
        let mut pure_span: Option<Span> = None;
        let mut effects_list: Vec<(String, Span)> = Vec::new();

        for dir in &contract.directives {
            match &dir.kind {
                ContractDirectiveKind::Param { var, ty } => {
                    params.push(ContractParamInfo {
                        name: var.name.to_string(),
                        ty: ContractTypeInfo::from_ast(ty, resolver),
                        span: dir.span,
                    });
                }
                ContractDirectiveKind::Returns { ty } => {
                    returns = Some((ContractTypeInfo::from_ast(ty, resolver), dir.span));
                }
                ContractDirectiveKind::Throws { target } => match target {
                    ContractThrowsTarget::None => {
                        throws_none = Some(dir.span);
                    }
                    ContractThrowsTarget::Class(ident) => {
                        let resolved = resolver(ident.name);
                        let clean = resolved.strip_prefix('\\').unwrap_or(&resolved).to_string();
                        throws_classes.push((clean, dir.span));
                    }
                },
                ContractDirectiveKind::Pure => {
                    pure_span = Some(dir.span);
                }
                ContractDirectiveKind::Effects { effects } => {
                    for eff in effects {
                        effects_list.push((eff.name.to_ascii_lowercase(), eff.span));
                    }
                }
                ContractDirectiveKind::Var { .. }
                | ContractDirectiveKind::Let { .. }
                | ContractDirectiveKind::Const { .. }
                | ContractDirectiveKind::Prop { .. } => {}
            }
        }

        let throws = if let Some(s) = throws_none {
            Some(ContractThrowsInfo::None(s))
        } else if !throws_classes.is_empty() {
            Some(ContractThrowsInfo::Classes(throws_classes))
        } else {
            None
        };

        let effects = if let Some(s) = pure_span {
            Some(ContractEffectsInfo::Pure(s))
        } else if !effects_list.is_empty() {
            Some(ContractEffectsInfo::Effects(effects_list))
        } else {
            None
        };

        Self {
            span: contract.span,
            params,
            returns,
            throws,
            effects,
        }
    }
}

/// Returns `true` if `name` is a built-in `Throwable` / `Exception` / `Error` class.
pub fn is_builtin_throwable(name: &str) -> bool {
    let clean = name.strip_prefix('\\').unwrap_or(name);
    matches!(
        clean,
        "Throwable"
            | "Exception"
            | "Error"
            | "RuntimeException"
            | "LogicException"
            | "InvalidArgumentException"
            | "DomainException"
            | "RangeException"
            | "OutOfBoundsException"
            | "OverflowException"
            | "UnderflowException"
            | "UnexpectedValueException"
            | "BadMethodCallException"
            | "BadFunctionCallException"
            | "LengthException"
            | "OutOfRangeException"
            | "TypeError"
            | "ValueError"
            | "ArithmeticError"
            | "DivisionByZeroError"
            | "AssertionError"
            | "ParseError"
    )
}

/// Integer range bounds for sized integer scalars.
pub fn sized_int_bounds(s: SizedScalar) -> Option<(i128, i128)> {
    match s {
        SizedScalar::U8 => Some((0, u8::MAX as i128)),
        SizedScalar::U16 => Some((0, u16::MAX as i128)),
        SizedScalar::U32 => Some((0, u32::MAX as i128)),
        SizedScalar::U64 => Some((0, u64::MAX as i128)),
        SizedScalar::I8 => Some((i8::MIN as i128, i8::MAX as i128)),
        SizedScalar::I16 => Some((i16::MIN as i128, i16::MAX as i128)),
        SizedScalar::I32 => Some((i32::MIN as i128, i32::MAX as i128)),
        SizedScalar::I64 => Some((i64::MIN as i128, i64::MAX as i128)),
        SizedScalar::F32 | SizedScalar::F64 => None,
    }
}

/// Rule 1: Check whether every member of `contract_ty` refines some member of `sig_ty`.
pub fn is_contract_type_refinement(
    contract_ty: &ContractTypeInfo,
    sig_ty: &RhpType,
    hierarchy: &TypeHierarchy,
) -> bool {
    contract_ty
        .members
        .iter()
        .all(|atom| atom_refines_rhp_type(atom, sig_ty, hierarchy))
}

fn atom_refines_rhp_type(
    atom: &ContractAtomInfo,
    sig_ty: &RhpType,
    hierarchy: &TypeHierarchy,
) -> bool {
    match sig_ty {
        RhpType::Mixed => true,
        RhpType::Nullable(inner) => {
            matches!(atom, ContractAtomInfo::Null) || atom_refines_rhp_type(atom, inner, hierarchy)
        }
        RhpType::Union(members) => members
            .iter()
            .any(|m| atom_refines_rhp_type(atom, m, hierarchy)),
        RhpType::Int => match atom {
            ContractAtomInfo::Int => true,
            ContractAtomInfo::SizedScalar(s) => s.is_int(),
            _ => false,
        },
        RhpType::Float => match atom {
            ContractAtomInfo::Float => true,
            ContractAtomInfo::SizedScalar(s) => s.is_float(),
            _ => false,
        },
        RhpType::String => matches!(atom, ContractAtomInfo::String(_)),
        RhpType::Bytes => matches!(atom, ContractAtomInfo::Bytes),
        RhpType::Rune => matches!(atom, ContractAtomInfo::Rune),
        RhpType::Bool => matches!(atom, ContractAtomInfo::Bool),
        RhpType::Null => matches!(atom, ContractAtomInfo::Null),
        RhpType::Void => matches!(atom, ContractAtomInfo::Void),
        RhpType::Array(_) | RhpType::Iterable(_) => matches!(
            atom,
            ContractAtomInfo::Array | ContractAtomInfo::List(_) | ContractAtomInfo::Map(_, _)
        ),
        RhpType::Collection(sub) => match (atom, sub) {
            (ContractAtomInfo::Array, _) => true,
            (ContractAtomInfo::List(_), CollectionSubtype::List(_)) => true,
            (ContractAtomInfo::List(_), CollectionSubtype::Set(_)) => true,
            (ContractAtomInfo::Map(_, _), CollectionSubtype::Dict(_)) => true,
            (ContractAtomInfo::Map(_, _), CollectionSubtype::HashMap(..)) => true,
            _ => false,
        },
        RhpType::Object => matches!(atom, ContractAtomInfo::Class(_)),
        RhpType::Class(sig_cls) => match atom {
            ContractAtomInfo::Class(c_cls) => {
                let c_clean = c_cls.strip_prefix('\\').unwrap_or(c_cls);
                let s_clean = sig_cls.strip_prefix('\\').unwrap_or(sig_cls);
                c_clean == s_clean || hierarchy.is_subtype_of(c_clean, s_clean)
            }
            _ => false,
        },
        _ => false,
    }
}

/// Subtype relation between two `ContractTypeInfo`s (`sub <: sup`), used for interface variance.
pub fn is_contract_type_subtype(
    sub: &ContractTypeInfo,
    sup: &ContractTypeInfo,
    hierarchy: &TypeHierarchy,
) -> bool {
    sub.members.iter().all(|sub_atom| {
        sup.members
            .iter()
            .any(|sup_atom| atom_is_subtype(sub_atom, sup_atom, hierarchy))
    })
}

fn sized_scalar_subtype(sub: SizedScalar, sup: SizedScalar) -> bool {
    if sub == sup {
        return true;
    }
    match (sub, sup) {
        // Unsigned into wider unsigned
        (SizedScalar::U8, SizedScalar::U16 | SizedScalar::U32 | SizedScalar::U64) => true,
        (SizedScalar::U16, SizedScalar::U32 | SizedScalar::U64) => true,
        (SizedScalar::U32, SizedScalar::U64) => true,
        // Unsigned into strictly wider signed
        (SizedScalar::U8, SizedScalar::I16 | SizedScalar::I32 | SizedScalar::I64) => true,
        (SizedScalar::U16, SizedScalar::I32 | SizedScalar::I64) => true,
        (SizedScalar::U32, SizedScalar::I64) => true,
        // Signed into wider signed
        (SizedScalar::I8, SizedScalar::I16 | SizedScalar::I32 | SizedScalar::I64) => true,
        (SizedScalar::I16, SizedScalar::I32 | SizedScalar::I64) => true,
        (SizedScalar::I32, SizedScalar::I64) => true,
        // Float
        (SizedScalar::F32, SizedScalar::F64) => true,
        _ => false,
    }
}

fn atom_is_subtype(
    sub: &ContractAtomInfo,
    sup: &ContractAtomInfo,
    hierarchy: &TypeHierarchy,
) -> bool {
    match (sub, sup) {
        (ContractAtomInfo::SizedScalar(a), ContractAtomInfo::SizedScalar(b)) => {
            sized_scalar_subtype(*a, *b)
        }
        (ContractAtomInfo::SizedScalar(s), ContractAtomInfo::Int) => s.is_int(),
        (ContractAtomInfo::SizedScalar(s), ContractAtomInfo::Float) => s.is_float(),
        (ContractAtomInfo::Int, ContractAtomInfo::Int) => true,
        (ContractAtomInfo::Float, ContractAtomInfo::Float) => true,
        (ContractAtomInfo::String(a), ContractAtomInfo::String(b)) => {
            let sub_spec = a.unwrap_or_default();
            let sup_spec = b.unwrap_or_default();
            string_spec_is_subtype(sub_spec, sup_spec)
        }
        (ContractAtomInfo::Bytes, ContractAtomInfo::Bytes) => true,
        (ContractAtomInfo::Rune, ContractAtomInfo::Rune) => true,
        (ContractAtomInfo::Bool, ContractAtomInfo::Bool) => true,
        (ContractAtomInfo::Null, ContractAtomInfo::Null) => true,
        (ContractAtomInfo::Void, ContractAtomInfo::Void) => true,
        (ContractAtomInfo::Array, ContractAtomInfo::Array) => true,
        (ContractAtomInfo::List(_), ContractAtomInfo::Array) => true,
        (ContractAtomInfo::Map(_, _), ContractAtomInfo::Array) => true,
        (ContractAtomInfo::List(a), ContractAtomInfo::List(b)) => {
            is_contract_type_subtype(a, b, hierarchy)
        }
        (ContractAtomInfo::Map(ak, av), ContractAtomInfo::Map(bk, bv)) => {
            is_contract_type_subtype(ak, bk, hierarchy)
                && is_contract_type_subtype(av, bv, hierarchy)
        }
        (ContractAtomInfo::Class(a), ContractAtomInfo::Class(b)) => {
            let a_clean = a.strip_prefix('\\').unwrap_or(a);
            let b_clean = b.strip_prefix('\\').unwrap_or(b);
            a_clean == b_clean || hierarchy.is_subtype_of(a_clean, b_clean)
        }
        _ => false,
    }
}

/// Returns `true` if `sub` string contract is a subtype of `sup` (`sub <: sup`).
///
/// Rules:
/// - `ascii <: utf8` (and bare `string` defaults to `utf8`), never the reverse.
/// - `sjis` and `eucjp` are disjoint from each other and from `utf8`/`ascii`.
/// - Length bounds: `sub.min_len >= sup.min_len` and `sub.max_len <= sup.max_len`.
pub fn string_spec_is_subtype(sub: StringContractSpec, sup: StringContractSpec) -> bool {
    let enc_ok = match (sub.encoding, sup.encoding) {
        (a, b) if a == b => true,
        (StringEncoding::Ascii, StringEncoding::Utf8) => true,
        _ => false,
    };
    if !enc_ok {
        return false;
    }
    if let Some(sup_min) = sup.min_len {
        if sub.min_len.map_or(true, |m| m < sup_min) {
            return false;
        }
    }
    if let Some(sup_max) = sup.max_len {
        if sub.max_len.map_or(true, |m| m > sup_max) {
            return false;
        }
    }
    true
}

/// Runtime profiler accumulator for observing string properties (encoding & length)
/// to suggest `string<ascii, max N>` / `string<utf8, nonempty>` contracts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StringProfileStats {
    pub samples: u64,
    pub all_ascii: bool,
    pub min_len: usize,
    pub max_len: usize,
}

impl Default for StringProfileStats {
    fn default() -> Self {
        Self::new()
    }
}

impl StringProfileStats {
    pub fn new() -> Self {
        Self {
            samples: 0,
            all_ascii: true,
            min_len: usize::MAX,
            max_len: 0,
        }
    }

    #[inline]
    pub fn observe(&mut self, s: &str) {
        let ascii = s.is_ascii();
        let len = if ascii { s.len() } else { s.chars().count() };
        self.samples += 1;
        self.all_ascii &= ascii;
        if len < self.min_len {
            self.min_len = len;
        }
        if len > self.max_len {
            self.max_len = len;
        }
    }

    pub fn suggest_contract(&self) -> Option<StringContractSpec> {
        if self.samples == 0 {
            return None;
        }
        Some(StringContractSpec {
            encoding: if self.all_ascii {
                StringEncoding::Ascii
            } else {
                StringEncoding::Utf8
            },
            has_explicit_encoding: true,
            min_len: if self.min_len >= 1 { Some(1) } else { None },
            max_len: Some(self.max_len),
        })
    }
}


