use crate::ast::contract::{StringContractSpec, StringEncoding};
use crate::lexer::span::Span;
use crate::type_system::{
    error::{TypeError, TypeErrorKind},
    types::{CollectionSubtype, RhpType, TypeHierarchy},
};
use crate::collections::FxHashMap as HashMap;

/// Tracks a local variable's dynamically inferred type and optional locked type annotation (`int $x`).
#[derive(Debug, Clone, PartialEq)]
pub struct VariableBinding {
    pub name: String,
    pub inferred_type: RhpType,
    pub locked_type: Option<RhpType>,
    pub is_const: bool,
    pub span: Span,
}

impl VariableBinding {
    /// Effective current type of the variable in the local scope.
    pub fn effective_type(&self) -> &RhpType {
        self.locked_type.as_ref().unwrap_or(&self.inferred_type)
    }
}

/// Scoped variable symbol table for dynamic type inference within function/method bodies.
#[derive(Debug, Clone, Default)]
pub struct TypeEnvironment {
    vars: HashMap<String, VariableBinding>,
    /// Stack of lexical block scopes for `#let` and `#const` bindings.
    block_scopes: Vec<HashMap<String, VariableBinding>>,
    /// Block-scoped `#let`/`#const` bindings that have gone out of scope (used to reject out-of-block reads).
    out_of_scope_block_vars: HashMap<String, (bool, Span)>,
    string_specs: HashMap<String, StringContractSpec>,
    readonly_prop_overrides: HashMap<String, RhpType>,
}

impl TypeEnvironment {
    pub fn new() -> Self {
        Self {
            vars: HashMap::default(),
            block_scopes: Vec::new(),
            out_of_scope_block_vars: HashMap::default(),
            string_specs: HashMap::default(),
            readonly_prop_overrides: HashMap::default(),
        }
    }

    /// Push a new lexical block scope for `#let` and `#const` bindings.
    pub fn enter_block(&mut self) {
        self.block_scopes.push(HashMap::default());
    }

    /// Pop the innermost lexical block scope, dropping its `#let` and `#const` bindings.
    pub fn exit_block(&mut self) {
        if let Some(popped) = self.block_scopes.pop() {
            for (name, binding) in popped {
                if self.lookup_binding(&name).is_none() {
                    self.out_of_scope_block_vars
                        .insert(name, (binding.is_const, binding.span));
                }
            }
        }
    }

    /// Check if `name` was declared as `#let`/`#const` in an exited inner block and is not in scope here.
    pub fn get_out_of_scope_block_var(&self, name: &str) -> Option<(bool, Span)> {
        let key = normalize_var_name(name.to_string());
        if self.lookup_binding(&key).is_some() {
            return None;
        }
        self.out_of_scope_block_vars.get(&key).copied()
    }

    fn lookup_binding(&self, key: &str) -> Option<&VariableBinding> {
        for scope in self.block_scopes.iter().rev() {
            if let Some(b) = scope.get(key) {
                return Some(b);
            }
        }
        self.vars.get(key)
    }

    fn lookup_binding_mut(&mut self, key: &str) -> Option<&mut VariableBinding> {
        for scope in self.block_scopes.iter_mut().rev() {
            if let Some(b) = scope.get_mut(key) {
                return Some(b);
            }
        }
        self.vars.get_mut(key)
    }

    /// Declare a variable with an explicit locked type annotation (`int $x = 10;` or parameter `int $x`).
    pub fn declare_typed(
        &mut self,
        name: impl Into<String>,
        declared_type: RhpType,
        init_type: Option<&RhpType>,
        span: Span,
        hierarchy: Option<&TypeHierarchy>,
    ) -> Result<(), TypeError> {
        self.declare_typed_inner(name, declared_type, init_type, false, false, span, hierarchy)
    }

    /// Declare a `#let` variable with an explicit locked type annotation in the current block scope.
    pub fn declare_let(
        &mut self,
        name: impl Into<String>,
        declared_type: RhpType,
        init_type: Option<&RhpType>,
        span: Span,
        hierarchy: Option<&TypeHierarchy>,
    ) -> Result<(), TypeError> {
        self.declare_typed_inner(name, declared_type, init_type, false, true, span, hierarchy)
    }

    /// Declare a `#const` variable with an explicit locked type annotation in the current block scope.
    pub fn declare_const(
        &mut self,
        name: impl Into<String>,
        declared_type: RhpType,
        init_type: Option<&RhpType>,
        span: Span,
        hierarchy: Option<&TypeHierarchy>,
    ) -> Result<(), TypeError> {
        self.declare_typed_inner(name, declared_type, init_type, true, true, span, hierarchy)
    }

    fn declare_typed_inner(
        &mut self,
        name: impl Into<String>,
        declared_type: RhpType,
        init_type: Option<&RhpType>,
        is_const: bool,
        block_scoped: bool,
        span: Span,
        hierarchy: Option<&TypeHierarchy>,
    ) -> Result<(), TypeError> {
        let var_name = normalize_var_name(name.into());

        let target_map = if block_scoped && !self.block_scopes.is_empty() {
            self.block_scopes.last().unwrap()
        } else {
            &self.vars
        };

        if let Some(existing) = target_map.get(&var_name) {
            if existing.is_const {
                return Err(TypeError::new(
                    TypeErrorKind::ContractViolation {
                        rule: "Rule 6: Local #const".to_string(),
                        message: format!("Cannot redeclare or reassign `#const` variable '{}'", var_name),
                    },
                    span,
                )
                .with_secondary_label(
                    existing.span,
                    format!("`#const` variable '{}' declared here", var_name),
                ));
            }
        }

        if let Some(actual) = init_type {
            if !actual.is_assignable_to(&declared_type, hierarchy) {
                return Err(TypeError::new(
                    TypeErrorKind::VariableTypeMismatch {
                        var_name,
                        expected: declared_type.to_string(),
                        found: actual.to_string(),
                    },
                    span,
                ));
            }
        }

        let inferred = declared_type.clone();
        let binding = VariableBinding {
            name: var_name.clone(),
            inferred_type: inferred,
            locked_type: Some(declared_type),
            is_const,
            span,
        };
        if block_scoped {
            if let Some(scope) = self.block_scopes.last_mut() {
                scope.insert(var_name, binding);
                return Ok(());
            }
        }
        self.vars.insert(var_name, binding);
        Ok(())
    }

    /// Assign or dynamically infer a variable's type within a function body (`$subtotal = $q * $p;`).
    ///
    /// - If the variable was declared as `#const`, rejects reassignment.
    /// - If the variable was declared with an explicit locked type (`int $x` or a typed parameter),
    ///   enforces compatibility against the locked type.
    /// - If the variable is untyped, dynamically updates its inferred type to `value_type`.
    pub fn assign_inferred(
        &mut self,
        name: impl Into<String>,
        value_type: RhpType,
        span: Span,
        hierarchy: Option<&TypeHierarchy>,
    ) -> Result<RhpType, TypeError> {
        let var_name = normalize_var_name(name.into());

        if let Some(existing) = self.lookup_binding_mut(&var_name) {
            if existing.is_const {
                return Err(TypeError::new(
                    TypeErrorKind::ContractViolation {
                        rule: "Rule 6: Local #const".to_string(),
                        message: format!("Cannot reassign `#const` variable '{}'", var_name),
                    },
                    span,
                )
                .with_secondary_label(
                    existing.span,
                    format!("`#const` variable '{}' declared here", var_name),
                ));
            }
            if let Some(ref locked) = existing.locked_type {
                if !value_type.is_assignable_to(locked, hierarchy) {
                    return Err(TypeError::new(
                        TypeErrorKind::VariableTypeMismatch {
                            var_name,
                            expected: locked.to_string(),
                            found: value_type.to_string(),
                        },
                        span,
                    ));
                }
                existing.inferred_type = value_type;
                return Ok(locked.clone());
            } else {
                existing.inferred_type = value_type.clone();
                existing.span = span;
                return Ok(value_type);
            }
        }

        self.vars.insert(
            var_name.clone(),
            VariableBinding {
                name: var_name,
                inferred_type: value_type.clone(),
                locked_type: None,
                is_const: false,
                span,
            },
        );
        Ok(value_type)
    }

    /// Returns `true` if `name` is declared as `#const` in this scope.
    pub fn is_const(&self, name: &str) -> bool {
        let key = normalize_var_name(name.to_string());
        self.lookup_binding(&key).map_or(false, |b| b.is_const)
    }

    /// Look up the current type of a variable in the scope.
    pub fn get_type(&self, name: &str) -> Option<RhpType> {
        let key = normalize_var_name(name.to_string());
        self.lookup_binding(&key).map(|b| {
            // Return the most specific known type (inferred_type if more specific than locked_type, or locked_type)
            if let Some(ref locked) = b.locked_type {
                if matches!(b.inferred_type, RhpType::Dynamic | RhpType::Mixed) {
                    locked.clone()
                } else {
                    b.inferred_type.clone()
                }
            } else {
                b.inferred_type.clone()
            }
        })
    }

    /// Look up the full `VariableBinding` entry.
    pub fn get_binding(&self, name: &str) -> Option<&VariableBinding> {
        let key = normalize_var_name(name.to_string());
        self.lookup_binding(&key)
    }

    /// Remove a variable binding from the scope (`unset($var)`).
    pub fn unset(&mut self, name: &str) -> Option<VariableBinding> {
        let key = normalize_var_name(name.to_string());
        for scope in self.block_scopes.iter_mut().rev() {
            if let Some(removed) = scope.remove(&key) {
                return Some(removed);
            }
        }
        self.vars.remove(&key)
    }

    /// Export all variable bindings as a map of `variable_name -> RhpType`.
    pub fn snapshot_types(&self) -> HashMap<String, RhpType> {
        let mut out: HashMap<String, RhpType> = self
            .vars
            .iter()
            .map(|(k, v)| (k.clone(), v.inferred_type.clone()))
            .collect();
        for scope in &self.block_scopes {
            for (k, v) in scope {
                out.insert(k.clone(), v.inferred_type.clone());
            }
        }
        out
    }

    pub fn set_string_spec(&mut self, name: impl Into<String>, spec: StringContractSpec) {
        let var_name = normalize_var_name(name.into());
        self.string_specs.insert(var_name, spec);
    }

    pub fn get_string_spec(&self, name: &str) -> Option<StringContractSpec> {
        let var_name = if name.starts_with('$') {
            name.to_string()
        } else {
            format!("${}", name)
        };
        self.string_specs.get(&var_name).copied()
    }

    pub fn clear_string_spec(&mut self, name: &str) {
        let var_name = if name.starts_with('$') {
            name.to_string()
        } else {
            format!("${}", name)
        };
        self.string_specs.remove(&var_name);
    }

    /// Narrow a local variable's current inferred type without altering its `locked_type`.
    pub fn narrow_var(&mut self, name: &str, narrowed_type: RhpType) {
        let key = normalize_var_name(name.to_string());
        if let Some(binding) = self.lookup_binding_mut(&key) {
            binding.inferred_type = narrowed_type;
        }
    }

    /// Narrow a readonly property on `$this` in the current control-flow scope.
    pub fn set_readonly_prop_override(&mut self, prop_name: impl Into<String>, narrowed_type: RhpType) {
        self.readonly_prop_overrides.insert(prop_name.into(), narrowed_type);
    }

    /// Look up a narrowed type override for a readonly property on `$this`.
    pub fn get_readonly_prop_override(&self, prop_name: &str) -> Option<&RhpType> {
        self.readonly_prop_overrides.get(prop_name)
    }

    /// Merge variable inferences from two conditional execution branches (`if` / `else`).
    pub fn merge_branch(&mut self, other: &TypeEnvironment) {
        for (name, other_binding) in &other.vars {
            if let Some(existing) = self.vars.get_mut(name) {
                existing.inferred_type =
                    RhpType::unify(&existing.inferred_type, &other_binding.inferred_type);
            } else {
                self.vars.insert(name.clone(), other_binding.clone());
            }
        }
        for (name, info) in &other.out_of_scope_block_vars {
            if self.lookup_binding(name).is_none() {
                self.out_of_scope_block_vars
                    .entry(name.clone())
                    .or_insert(*info);
            }
        }
        let prop_keys: Vec<String> = self.readonly_prop_overrides.keys().cloned().collect();
        for prop_name in prop_keys {
            if let Some(other_ty) = other.readonly_prop_overrides.get(&prop_name) {
                if let Some(existing_ty) = self.readonly_prop_overrides.get_mut(&prop_name) {
                    *existing_ty = RhpType::unify(existing_ty, other_ty);
                }
            } else {
                self.readonly_prop_overrides.remove(&prop_name);
            }
        }
        let keys: Vec<String> = self.string_specs.keys().cloned().collect();
        for name in keys {
            match (self.string_specs.get(&name).copied(), other.string_specs.get(&name).copied()) {
                (Some(a), Some(b)) => {
                    let encoding = match (a.encoding, b.encoding) {
                        (x, y) if x == y => Some(x),
                        (StringEncoding::Ascii, StringEncoding::Utf8)
                        | (StringEncoding::Utf8, StringEncoding::Ascii) => Some(StringEncoding::Utf8),
                        _ => None,
                    };
                    if let Some(enc) = encoding {
                        self.string_specs.insert(
                            name,
                            StringContractSpec {
                                encoding: enc,
                                has_explicit_encoding: a.has_explicit_encoding || b.has_explicit_encoding,
                                min_len: match (a.min_len, b.min_len) {
                                    (Some(x), Some(y)) => Some(x.min(y)),
                                    _ => None,
                                },
                                max_len: match (a.max_len, b.max_len) {
                                    (Some(x), Some(y)) => Some(x.max(y)),
                                    _ => None,
                                },
                            },
                        );
                    } else {
                        self.string_specs.remove(&name);
                    }
                }
                _ => {
                    self.string_specs.remove(&name);
                }
            }
        }
    }
}

#[inline]
fn normalize_var_name(name: String) -> String {
    if name.starts_with('$') {
        name
    } else {
        format!("${}", name)
    }
}

/// Resolve the return type and validate arguments for a built-in native static facade call (`Facade::method(args)`).
fn callback_return(ty: &RhpType) -> Option<RhpType> {
    match ty {
        RhpType::Callable {
            return_type: Some(ret),
            ..
        } => Some((**ret).clone()),
        _ => None,
    }
}

fn joined_task_list(arg_types: &[RhpType]) -> RhpType {
    if let Some(RhpType::Tuple(items)) = arg_types.first() {
        let resolved: Vec<RhpType> = items
            .iter()
            .map(|item| match item {
                RhpType::Callable {
                    return_type: Some(ret),
                    ..
                } => (**ret).clone(),
                RhpType::Future(inner) => (**inner).clone(),
                other => other.clone(),
            })
            .collect();
        RhpType::Tuple(resolved)
    } else {
        RhpType::Array(Box::new(RhpType::Mixed))
    }
}

pub fn resolve_facade_static_call(
    facade: &str,
    method: &str,
    arg_types: &[RhpType],
    call_span: Span,
    hierarchy: Option<&TypeHierarchy>,
) -> Result<RhpType, TypeError> {
    // Allow runtime macro registration on any facade (`Facade::macro('name', callable)`)
    if method == "macro" {
        return Ok(RhpType::Void);
    }

    match facade {
        "Int" => match method {
            "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64"
            | "u128" | "usize" => {
                Err(TypeError::new(
                    TypeErrorKind::Custom {
                        message: format!(
                            "Int::{}() is not a declaration. Use int for i64, or a stored width inferred from a schema",
                            method
                        ),
                    },
                    call_span,
                ))
            }
            "compare" => Ok(RhpType::Bool),
            "random" | "max" | "min" | "abs" | "clamp" => Ok(RhpType::Int),
            _ => Ok(RhpType::Int),
        },

        "Float" => match method {
            "compare" => Ok(RhpType::Bool),
            "format" => Ok(RhpType::String),
            "abs" | "min" | "max" | "random" => Ok(RhpType::Float),
            "f32" | "f64" | "i64" => Err(TypeError::new(
                TypeErrorKind::Custom {
                    message: format!(
                        "Float::{}() is not a declaration. Use float",
                        method
                    ),
                },
                call_span,
            )),
            _ => Ok(RhpType::Float),
        },

        "Bool" => Ok(RhpType::Bool),

        "Arr" | "Array" => match method {
            "compareJson" | "compareRef" | "compareJoined" | "compareUnordered"
            | "jsonCompare" | "compareByJson" | "sameRef" | "compareAddress" | "compareMemory"
            | "compareToString" | "compareImplode" | "compareJoin"
            | "compareValuesUnordered" | "compareIgnoreOrder" | "unorderedCompare" => Ok(RhpType::Bool),
            "list" => {
                let elem_ty = arg_types
                    .first()
                    .map(extract_collection_element_type)
                    .unwrap_or(RhpType::Mixed);
                Ok(RhpType::Collection(CollectionSubtype::List(Box::new(
                    elem_ty,
                ))))
            }
            "dict" => {
                let elem_ty = arg_types
                    .first()
                    .map(extract_collection_element_type)
                    .unwrap_or(RhpType::Mixed);
                Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(
                    elem_ty,
                ))))
            }
            "set" => {
                let elem_ty = arg_types
                    .first()
                    .map(extract_collection_element_type)
                    .unwrap_or(RhpType::Mixed);
                Ok(RhpType::Collection(CollectionSubtype::Set(Box::new(
                    elem_ty,
                ))))
            }
            "hashMap" | "map_collection" => {
                let elem_ty = arg_types
                    .first()
                    .map(extract_collection_element_type)
                    .unwrap_or(RhpType::Mixed);
                Ok(RhpType::Collection(CollectionSubtype::HashMap(
                    Box::new(RhpType::Mixed),
                    Box::new(elem_ty),
                )))
            }
            "range" => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(
                RhpType::Int,
            )))),
            "wrap" | "repeat" | "flatten" | "chunk" | "pluck" => {
                Ok(RhpType::Collection(CollectionSubtype::List(Box::new(
                    RhpType::Mixed,
                ))))
            }
            "from" => {
                match arg_types.first() {
                    Some(RhpType::Collection(sub)) => Ok(RhpType::Collection(sub.clone())),
                    Some(RhpType::Array(inner)) => Ok(RhpType::Collection(CollectionSubtype::List(inner.clone()))),
                    Some(RhpType::String) => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::String)))),
                    Some(RhpType::Int) => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Int)))),
                    Some(RhpType::Float) => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Float)))),
                    Some(RhpType::Bool) => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Bool)))),
                    _ => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Mixed)))),
                }
            }
            "merge" | "keys" | "values" | "unique" | "slice" | "reverse" | "filter" | "map"
            | "fill" | "fillKeys" | "pad" => {
                Ok(RhpType::Array(Box::new(RhpType::Mixed)))
            }
            "count" | "length" | "size" | "len" | "push" | "unshift" => Ok(RhpType::Int),
            "check" | "contains" | "hasKey" | "hasValue" => Ok(RhpType::Bool),
            "firstKey" | "lastKey" => Ok(RhpType::Union(vec![RhpType::Int, RhpType::String, RhpType::Null])),
            "sum" | "product" => Ok(RhpType::Union(vec![RhpType::Int, RhpType::Float])),
            "search" => Ok(RhpType::Union(vec![
                RhpType::Int,
                RhpType::String,
                RhpType::Bool,
            ])),
            "first" | "last" | "pop" | "shift" | "reduce" => Ok(RhpType::Mixed),
            _ => Ok(RhpType::Mixed),
        },

        "Rune" => match method {
            "from" | "ofFirst" => Ok(RhpType::Rune),
            "tryFrom" => Ok(RhpType::Nullable(Box::new(RhpType::Rune))),
            "toInt" | "utf8Len" | "width" => Ok(RhpType::Int),
            "toString" | "toUpper" | "toLower" => Ok(RhpType::String),
            "isAlpha" | "isDigit" | "isAlnum" | "isWhitespace" | "isUpper" | "isLower"
            | "isPunct" | "isControl" | "isAscii" => Ok(RhpType::Bool),
            _ => Ok(RhpType::Rune),
        },

        "Str" => match method {
            "check" | "compare" | "digit" | "isDigit" | "alpha" | "isAlpha" | "alnum"
            | "isAlnum" | "isAscii" | "is_ascii" => Ok(RhpType::Bool),
            "utf8" => Ok(RhpType::String),
            "bytes" => Ok(RhpType::Bytes),
            "runes" => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Rune)))),
            "fromRunes" => Ok(RhpType::String),
            "runeLen" | "byteLen" | "byteAt" => Ok(RhpType::Int),
            "fromByte" => Ok(RhpType::Bytes),
            "len" | "mbStrlen" | "mb_strlen" | "graphemeLen" | "grapheme_len"
            | "strcmp" | "cmp" | "compareBinary" | "binaryCompare"
            | "strcasecmp" | "casecmp" | "caseCmp" | "caseCompare" | "compareCase"
            | "strncmp" | "ncmp" | "nCmp" | "compareN" | "compareBinaryN"
            | "strncasecmp" | "ncasecmp" | "nCaseCmp" | "caseNCmp" | "caseCompareN" => Ok(RhpType::Int),
            "mbSubstr" | "mb_substr" => Ok(RhpType::String),
            "convertEncoding" => Ok(RhpType::Bytes),
            "detectEncoding" => Ok(RhpType::Nullable(Box::new(RhpType::String))),
            "slug" => {
                check_arg_type(
                    "Str::slug",
                    "$title",
                    1,
                    arg_types.first(),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::String)
            }
            "random" => {
                check_arg_type(
                    "Str::random",
                    "$length",
                    1,
                    arg_types.first(),
                    &RhpType::Int,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::String)
            }
            "contains" | "startsWith" | "endsWith" | "testRegex" | "regex" => {
                check_arg_type(
                    &format!("Str::{}", method),
                    "$haystack",
                    1,
                    arg_types.first(),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                check_arg_type(
                    &format!("Str::{}", method),
                    "$needle",
                    2,
                    arg_types.get(1),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::Bool)
            }
            "from" => Ok(RhpType::String),
            "upperCase" | "lowerCase" | "camelCase" | "pascalCase" | "snakeCase"
            | "trim" | "ltrim" | "rtrim" | "slice" | "substr" | "take" | "takeLast" | "replace" | "replaceWithCount"
            | "format" => {
                check_arg_type(
                    &format!("Str::{}", method),
                    "$string",
                    1,
                    arg_types.first(),
                    &RhpType::Union(vec![
                        RhpType::String,
                        RhpType::Array(Box::new(RhpType::Mixed)),
                    ]),
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::String)
            }
            "length" | "size" => {
                check_arg_type(
                    &format!("Str::{}", method),
                    "$string",
                    1,
                    arg_types.first(),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::Int)
            }
            "split" => Ok(RhpType::Array(Box::new(RhpType::String))),
            "countOccurrences" => Ok(RhpType::Int),
            "fromLast" | "substringFromLast" | "lastFrom" | "strrchr" | "afterLast" => Ok(RhpType::String),
            "indexOf" | "lastIndexOf" => Ok(RhpType::Nullable(Box::new(RhpType::Int))),
            _ => Ok(RhpType::String),
        },

        "Regex" => match method {
            "isValid" | "testString" | "matches" | "isMatch" => Ok(RhpType::Bool),
            "match" => Ok(RhpType::Nullable(Box::new(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::String)))))),
            "replace" | "escape" | "quote" => Ok(RhpType::String),
            _ => Ok(RhpType::Dynamic),
        },

        "RegexMatch" => match method {
            "get" => Ok(RhpType::Class("RegexMatch".to_string())),
            "first" => Ok(RhpType::Nullable(Box::new(RhpType::String))),
            _ => Ok(RhpType::Dynamic),
        },

        "File" => match method {
            "read" | "getContent" | "get_content" => {
                check_arg_type(
                    &format!("File::{}", method),
                    "$path",
                    1,
                    arg_types.first(),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::String)
            }
            "readBytes" => {
                check_arg_type(
                    "File::readBytes",
                    "$path",
                    1,
                    arg_types.first(),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::Bytes)
            }
            "write" => {
                check_arg_type(
                    "File::write",
                    "$path",
                    1,
                    arg_types.first(),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::Int)
            }
            "exists" | "delete" | "remove" | "copy" | "rename" | "move" | "chown" | "touch"
            | "isReadable" | "is_readable" | "isWritable" | "is_writable"
            | "mkdir" | "makeDirectory" | "make_directory"
            | "rmdir" | "removeDirectory" | "deleteDirectory" => {
                check_arg_type(
                    &format!("File::{}", method),
                    "$path",
                    1,
                    arg_types.first(),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::Bool)
            }
            "info" => Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::String)))),
            "modifiedAt" | "modified_at" => Ok(RhpType::Int),
            "chmod" | "parseMode" | "parse_mode" => Ok(RhpType::Mixed),
            "clearstatcache" | "clearStatCache" => Ok(RhpType::Void),
            "diskFreeSpace" | "disk_free_space" | "diskfreespace" | "diskTotalSpace" | "disk_total_space" => {
                Ok(RhpType::Union(vec![RhpType::Float, RhpType::Bool]))
            }
            "sysGetTempDir" | "sys_get_temp_dir" => Ok(RhpType::String),
            "tempDir" => Ok(RhpType::Mixed),
            "tempnam" | "createTempFile" | "tempFile" | "createTempDirectory" | "tempDirectory" | "createTempDir" => {
                Ok(RhpType::Dynamic)
            }
            "tmpfile" | "createTempStream" | "tempStream" => {
                Ok(RhpType::Mixed)
            }
            "realpath" | "realPath" | "canonicalize" => {
                check_arg_type(
                    &format!("File::{}", method),
                    "$path",
                    1,
                    arg_types.first(),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::Mixed)
            }
            "dirname" | "basename" => {
                check_arg_type(
                    &format!("File::{}", method),
                    "$path",
                    1,
                    arg_types.first(),
                    &RhpType::String,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::String)
            }
            "writeStream" | "write_stream" => Ok(RhpType::Mixed),
            "readStream" | "read_stream" => Ok(RhpType::Mixed),
            "fromRequest" => {
                if arg_types.is_empty() || matches!(arg_types.first(), Some(RhpType::Null)) {
                    Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(
                        RhpType::Class("UploadedFile".to_string()),
                    ))))
                } else {
                    Ok(RhpType::Nullable(Box::new(RhpType::Class(
                        "UploadedFile".to_string(),
                    ))))
                }
            }
            "createUploadedFile" => Ok(RhpType::Class("UploadedFile".to_string())),
            _ => Ok(RhpType::Mixed),
        },

        "AFile" => match method {
            "read" => Ok(RhpType::Future(Box::new(RhpType::String))),
            "readBytes" => Ok(RhpType::Future(Box::new(RhpType::Bytes))),
            "write" | "exists" | "delete" | "remove" | "append" | "copy" | "rename" | "move"
            | "mkdir" | "makeDirectory" | "make_directory" => {
                Ok(RhpType::Future(Box::new(RhpType::Bool)))
            }
            "size" => Ok(RhpType::Future(Box::new(RhpType::Int))),
            "sysGetTempDir" | "sys_get_temp_dir" | "tempDir" => {
                Ok(RhpType::Future(Box::new(RhpType::String)))
            }
            "tempnam" | "createTempFile" | "tempFile" | "createTempDirectory" | "tempDirectory" | "createTempDir" => {
                Ok(RhpType::Future(Box::new(RhpType::Dynamic)))
            }
            "realpath" | "realPath" | "canonicalize" => {
                Ok(RhpType::Future(Box::new(RhpType::Mixed)))
            }
            _ => Ok(RhpType::Future(Box::new(RhpType::Mixed))),
        },

        "Future" => match method {
            "run" | "async" => {
                let inner_ret = arg_types
                    .first()
                    .and_then(|t| match t {
                        RhpType::Callable {
                            return_type: Some(r),
                            ..
                        } => Some((**r).clone()),
                        _ => None,
                    })
                    .unwrap_or(RhpType::Mixed);
                Ok(RhpType::Future(Box::new(inner_ret)))
            }
            "delayed" => {
                check_arg_type(
                    "Future::delayed",
                    "$milliseconds",
                    1,
                    arg_types.first(),
                    &RhpType::Int,
                    call_span,
                    hierarchy,
                )?;
                let ret = arg_types
                    .get(1)
                    .and_then(callback_return)
                    .unwrap_or(RhpType::Void);
                Ok(RhpType::Future(Box::new(ret)))
            }
            "delay" | "sleep" => {
                check_arg_type(
                    "Future::delay",
                    "$milliseconds",
                    1,
                    arg_types.first(),
                    &RhpType::Int,
                    call_span,
                    hierarchy,
                )?;
                Ok(RhpType::Future(Box::new(RhpType::Null)))
            }
            "timeout" => {
                let inner = arg_types.first().and_then(|t| match t {
                    RhpType::Future(inner) => Some((**inner).clone()),
                    RhpType::Callable { return_type: Some(r), .. } => Some((**r).clone()),
                    _ => None,
                }).unwrap_or(RhpType::Mixed);
                Ok(RhpType::Future(Box::new(inner)))
            }
            "value" => {
                let inner = arg_types.first().cloned().unwrap_or(RhpType::Mixed);
                Ok(RhpType::Future(Box::new(inner)))
            }
            "error" => Ok(RhpType::Future(Box::new(RhpType::Never))),
            "wait" => Err(TypeError::new(
                TypeErrorKind::Custom {
                    message: "Future::wait() is an instance method. Use Future::all([...]) to join tasks, or $future->wait() to read one future.".to_string(),
                },
                call_span,
            )),
            "all" => Ok(joined_task_list(arg_types)),
            "concurrent" | "join" => Ok(RhpType::Future(Box::new(joined_task_list(arg_types)))),
            "select" => {
                if let Some(RhpType::Tuple(items)) = arg_types.first() {
                    let mut acc: Option<RhpType> = None;
                    for item in items {
                        let resolved = match item {
                            RhpType::Callable {
                                return_type: Some(r),
                                ..
                            } => (**r).clone(),
                            RhpType::Future(inner) => (**inner).clone(),
                            other => other.clone(),
                        };
                        acc = Some(match acc {
                            None => resolved,
                            Some(prev) => RhpType::unify(&prev, &resolved),
                        });
                    }
                    if let Some(unified) = acc {
                        return Ok(RhpType::Future(Box::new(unified)));
                    }
                }
                Ok(RhpType::Future(Box::new(RhpType::Mixed)))
            }
            "allSettled" => Ok(RhpType::Future(Box::new(RhpType::Array(Box::new(
                RhpType::Mixed,
            ))))),
            "any" | "race" => {
                if let Some(RhpType::Tuple(items)) = arg_types.first() {
                    let mut acc: Option<RhpType> = None;
                    for item in items {
                        let resolved = match item {
                            RhpType::Callable {
                                return_type: Some(r),
                                ..
                            } => (**r).clone(),
                            RhpType::Future(inner) => (**inner).clone(),
                            other => other.clone(),
                        };
                        acc = Some(match acc {
                            None => resolved,
                            Some(prev) => RhpType::unify(&prev, &resolved),
                        });
                    }
                    if let Some(unified) = acc {
                        return Ok(unified);
                    }
                }
                Ok(RhpType::Mixed)
            }
            "defer" => {
                let inner = arg_types
                    .first()
                    .and_then(callback_return)
                    .unwrap_or(RhpType::Mixed);
                Ok(RhpType::Future(Box::new(inner)))
            }
            _ => Ok(RhpType::Future(Box::new(RhpType::Mixed))),
        },

        "Task" => match method {
            "dispatch" => Ok(RhpType::Void),
            "blocking" => {
                let inner_ret = arg_types
                    .first()
                    .and_then(callback_return)
                    .unwrap_or(RhpType::Mixed);
                Ok(RhpType::Future(Box::new(inner_ret)))
            }
            _ => Ok(RhpType::Mixed),
        },

        "Semaphore" => match method {
            "create" | "new" => Ok(RhpType::Class("Semaphore".to_string())),
            "with" | "run" | "acquire" => {
                let ret = arg_types.get(1).and_then(callback_return).unwrap_or(RhpType::Mixed);
                Ok(ret)
            }
            "available" | "availablePermits" => Ok(RhpType::Int),
            _ => Ok(RhpType::Mixed),
        },

        "HTTP" | "Http" => match method {
            "withHeaders" | "withToken" | "withBasicAuth" | "timeout" | "connectTimeout"
            | "asJson" | "asForm" | "withoutVerifying" => Ok(RhpType::Class("HTTPClient".to_string())),
            _ => Ok(RhpType::Class("HTTPResponse".to_string())),
        },
        "AHTTP" | "AHttp" => match method {
            "withHeaders" | "withToken" | "withBasicAuth" | "timeout" | "connectTimeout"
            | "asJson" | "asForm" | "withoutVerifying" => Ok(RhpType::Class("AHTTPClient".to_string())),
            _ => Ok(RhpType::Future(Box::new(RhpType::Class("HTTPResponse".to_string())))),
        },
        "Image" => Ok(RhpType::Class("ImageInstance".to_string())),
        "URL" | "Url" => match method {
            "to" | "route" | "current" | "full"
            | "httpBuildQuery" | "http_build_query" | "buildQuery"
            | "base64Encode" | "base64_encode" | "base64UrlEncode" | "base64_url_encode"
            | "encode" | "urlencode" | "urlEncode" | "decode" | "urldecode" | "urlDecode"
            | "rawUrlEncode" | "raw_url_encode" | "rawurlencode"
            | "rawUrlDecode" | "raw_url_decode" | "rawurldecode" => Ok(RhpType::String),
            "parseUrl" | "parse_url" | "parseQuery" | "parse_query" => Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))),
            "base64Decode" | "base64_decode" | "base64UrlDecode" | "base64_url_decode" => {
                Ok(RhpType::Union(vec![RhpType::String, RhpType::Bool]))
            }
            _ => Ok(RhpType::Mixed),
        },
        "Ip" => match method {
            "toLong" | "to_long" => Ok(RhpType::Int),
            "fromLong" | "from_long" => Ok(RhpType::String),
            _ => Ok(RhpType::Mixed),
        },
        "Compress" => match method {
            "zlib" | "unzlib" | "gzip" | "gunzip" => Ok(RhpType::String),
            _ => Ok(RhpType::String),
        },
        "Uniq" => match method {
            "uniqid" | "id" | "uuid4" | "v4" | "uuid5" | "v5" | "uuid7" | "v7" | "uuid3" | "v3"
            | "uuid" | "nil" | "max" => Ok(RhpType::String),
            "isValid" | "is_valid" => Ok(RhpType::Bool),
            "version" => Ok(RhpType::Union(vec![RhpType::Int, RhpType::Null])),
            "parse" => Ok(RhpType::Collection(CollectionSubtype::Dict(
                Box::new(RhpType::Mixed),
            ))),
            _ => Ok(RhpType::Mixed),
        },
        "Crypt" => match method {
            "hash" | "hashHmac" | "hash_hmac" | "opensslEncrypt" | "openssl_encrypt"
            | "randomBytes" | "random_bytes" | "randomHex" | "random_hex"
            | "md5" | "sha1" | "sha256" | "sha512" => Ok(RhpType::String),
            "opensslDecrypt" | "openssl_decrypt" => Ok(RhpType::Union(vec![RhpType::String, RhpType::Bool])),
            "hashAlgos" | "hash_algos" | "algos" | "opensslCipherMethods" | "openssl_cipher_methods" | "ciphers" => {
                Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::String))))
            }
            _ => Ok(RhpType::Mixed),
        },
        "Html" => match method {
            "specialChars" | "special_chars" | "htmlspecialchars" | "escape"
            | "specialCharsDecode" | "special_chars_decode" | "htmlspecialchars_decode"
            | "stripTags" | "strip_tags"
            | "entities" | "htmlentities"
            | "entityDecode" | "entity_decode" | "html_entity_decode" | "decodeEntities" | "decode"
            | "clean" | "tag" | "attributes" => Ok(RhpType::String),
            _ => Ok(RhpType::Mixed),
        },
        "View" | "Rade" => match method {
            "render" | "make" | "renderString" | "render_string" | "compile" => Ok(RhpType::String),
            "exists" => Ok(RhpType::Bool),
            "cache" | "clear" | "clearCache" | "clear_cache" => Ok(RhpType::Int),
            _ => Ok(RhpType::Mixed),
        },
        "Session" => match method {
            "has" => Ok(RhpType::Bool),
            "set" | "put" => Ok(RhpType::Mixed),
            "forget" | "remove" | "delete" | "clear" | "flush" => Ok(RhpType::Void),
            "get" => Ok(RhpType::Mixed),
            "all" => Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))),
            _ => Ok(RhpType::Mixed),
        },
        "Cookie" => match method {
            "has" => Ok(RhpType::Bool),
            "set" | "put" => Ok(RhpType::Mixed),
            "forget" | "delete" | "remove" | "clear" => Ok(RhpType::Void),
            "get" => Ok(RhpType::Mixed),
            "all" => Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))),
            _ => Ok(RhpType::Mixed),
        },
        "Request" => match method {
            "has" | "hasFile" => Ok(RhpType::Bool),
            "file" => {
                if arg_types.is_empty() || matches!(arg_types.first(), Some(RhpType::Null)) {
                    Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(
                        RhpType::Class("UploadedFile".to_string()),
                    ))))
                } else {
                    Ok(RhpType::Nullable(Box::new(RhpType::Class(
                        "UploadedFile".to_string(),
                    ))))
                }
            }
            "set" => Ok(RhpType::String),
            "clear" => Ok(RhpType::Void),
            "query" | "body" => Ok(RhpType::String),
            "get" | "input" => Ok(RhpType::Dynamic),
            "all" | "only" | "format" | "merge" => {
                Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Dynamic))))
            }
            _ => Ok(RhpType::Dynamic),
        },
        "Response" => match method {
            "json" | "html" | "make" | "redirect" | "redirectTo" | "noContent" | "download" => {
                Ok(RhpType::Class("Response".to_string()))
            }
            "status" | "setStatusCode" | "getStatusCode" => Ok(RhpType::Int),
            "getContent" => Ok(RhpType::String),
            "getHeaders" | "headers" => {
                Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed))))
            }
            "header" => Ok(RhpType::Mixed),
            "withoutHeader" | "without_header" | "clear" => Ok(RhpType::Void),
            "headerSent" | "header_sent" | "headersSent" | "rawCookie" | "raw_cookie" => Ok(RhpType::Bool),
            _ => Ok(RhpType::Class("Response".to_string())),
        },
        "DB" => Ok(RhpType::Class("QueryBuilder".to_string())),
        "ADB" => match method {
            "table" => Ok(RhpType::Class("ADBQuery".to_string())),
            "find" => Ok(RhpType::Future(Box::new(RhpType::Class("ModelRecord".to_string())))),
            "select" | "selectBatch" | "query" => Ok(RhpType::Future(Box::new(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Mixed)))))),
            "insert" | "update" | "delete" => Ok(RhpType::Future(Box::new(RhpType::Int))),
            _ => Ok(RhpType::Future(Box::new(RhpType::Mixed))),
        },
        "Log" => match method {
            "channel" => Ok(RhpType::Class("LoggerChannel".to_string())),
            "fake" => Ok(RhpType::Class("TestLogHandler".to_string())),
            "isEnabled" | "is_enabled" | "has" => Ok(RhpType::Bool),
            "getLevel" | "get_level" => Ok(RhpType::String),
            "count" => Ok(RhpType::Int),
            "history" | "getHistory" => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Mixed)))),
            "last" | "lastLog" => Ok(RhpType::Union(vec![
                RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed))),
                RhpType::Null,
            ])),
            _ => Ok(RhpType::Void),
        },
        "Sys" => match method {
            "dump" | "clearstatcache" | "clearStatCache" | "registerShutdownFunction" | "register_shutdown_function" | "usleep" => Ok(RhpType::Void),
            "halt" => Ok(RhpType::Never),
            "print_r" => Ok(RhpType::Mixed),
            "env" | "osEnv" | "os_env" => Ok(RhpType::Mixed),
            "os" | "version" => Ok(RhpType::String),
            "timestamp" | "sleep" => Ok(RhpType::Int),
            "setErrorHandler" | "set_error_handler" | "setExceptionHandler" | "set_exception_handler" => Ok(RhpType::Mixed),
            "restoreErrorHandler" | "restore_error_handler" | "restoreExceptionHandler" | "restore_exception_handler" | "triggerError" | "trigger_error" => Ok(RhpType::Bool),
            "disk_free_space" | "diskFreeSpace" | "diskfreespace" | "disk_total_space" | "diskTotalSpace" => {
                Ok(RhpType::Union(vec![RhpType::Float, RhpType::Bool]))
            }
            _ => Ok(RhpType::Mixed),
        },
        "Glob" => match method {
            "getClass" => Ok(RhpType::String),
            "match" => Ok(RhpType::Bool),
            "customHelper" => Ok(RhpType::Dynamic),
            _ => Ok(RhpType::Dynamic),
        },
        "Fiber" => match method {
            "current" => Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))),
            "isFiber" => Ok(RhpType::Bool),
            "yield" => Ok(RhpType::Bool),
            "stats" => Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))),
            "context" => Ok(RhpType::Mixed),
            "all" => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(
                RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed))),
            )))),
            _ => Ok(RhpType::Mixed),
        },
        "Weak" => match method {
            "to" => Ok(RhpType::Class("WeakReference".to_string())),
            "get" => Ok(RhpType::Nullable(Box::new(RhpType::Mixed))),
            "isValid" => Ok(RhpType::Bool),
            _ => Ok(RhpType::Mixed),
        },
        "Trace" | "Telemetry" => match method {
            "startSpan" | "currentSpan" | "extractContext" | "injectContext" | "metrics"
            | "metricSummary" => {
                Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed))))
            }
            "traceId" | "spanId" | "parentSpanId" | "exportOtlp" | "exportOtlpMetrics"
            | "exportSentry" | "exportDatadog" => Ok(RhpType::String),
            "spans" | "crashes" => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(
                RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed))),
            )))),
            "endSpan" => Ok(RhpType::Nullable(Box::new(RhpType::Collection(
                CollectionSubtype::Dict(Box::new(RhpType::Mixed)),
            )))),
            "span" => {
                let ret = arg_types
                    .get(1)
                    .and_then(|t| match t {
                        RhpType::Callable {
                            return_type: Some(r),
                            ..
                        } => Some((**r).clone()),
                        _ => None,
                    })
                    .unwrap_or(RhpType::Mixed);
                Ok(ret)
            }
            "baggage" => {
                if arg_types.len() == 1 {
                    Ok(RhpType::Nullable(Box::new(RhpType::String)))
                } else if arg_types.len() > 1 {
                    Ok(RhpType::Void)
                } else {
                    Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::String))))
                }
            }
            "setAttribute" | "setAttributes" | "addEvent" | "recordException" | "setStatus"
            | "counter" | "gauge" | "histogram" | "clearSpans" | "clearMetrics"
            | "clearCrashes" | "configure" => Ok(RhpType::Void),
            _ => Ok(RhpType::Mixed),
        },
        "Reflect" => match method {
            "classExists" | "class_exists" | "functionExists" | "function_exists" => {
                Ok(RhpType::Bool)
            }
            _ => Ok(RhpType::Mixed),
        },
        "Validate" => match method {
            "null" | "int" | "integer" | "bool" | "boolean" | "float" | "double" | "real"
            | "numeric" | "scalar" | "resource" | "isA" | "is_a" | "instanceof" => Ok(RhpType::Bool),
            _ => Ok(RhpType::Mixed),
        },
        "Debug" => match method {
            "dump" | "print" | "println" | "expect" => Ok(RhpType::Void),
            "dd" => Ok(RhpType::Never),
            "format" | "type" => Ok(RhpType::String),
            _ => Ok(RhpType::Mixed),
        },
        "Csv" => match method {
            "fgetcsv" | "readRow" => Ok(RhpType::Union(vec![
                RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Mixed))),
                RhpType::Bool,
            ])),
            "fputcsv" | "writeRow" => Ok(RhpType::Union(vec![RhpType::Int, RhpType::Bool])),
            "parse" | "readFile" => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(
                RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::String))),
            )))),
            "parseRow" | "str_getcsv" => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::String)))),
            "generate" | "formatRow" | "stringify" => Ok(RhpType::String),
            "writeFile" | "close" | "feof" | "eof" | "rewind" => Ok(RhpType::Bool),
            "open" | "memory" => Ok(RhpType::Mixed),
            _ => Ok(RhpType::Mixed),
        },
        "Path" => match method {
            "isAbsolute" | "is_absolute" => Ok(RhpType::Bool),
            "basename" | "dirname" | "extname" | "tempDir" | "sysGetTempDir" => Ok(RhpType::String),
            "parse" => Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::String)))),
            "glob" => Ok(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::String)))),
            _ => Ok(RhpType::Mixed),
        },
        "Socket" => match method {
            "server" | "createServer" => Ok(RhpType::Mixed),
            "getName" | "get_name" => Ok(RhpType::Union(vec![RhpType::String, RhpType::Bool])),
            "close" => Ok(RhpType::Bool),
            _ => Ok(RhpType::Mixed),
        },
        "Binary" => match method {
            "bin2hex" | "toHex" | "hex" => Ok(RhpType::String),
            "hex2bin" | "fromHex" => Ok(RhpType::Union(vec![RhpType::String, RhpType::Bool])),
            "randomBytes" | "random_bytes" | "random" => Ok(RhpType::String),
            _ => Ok(RhpType::Mixed),
        },
        "Duration" => match method {
            "spec" | "format" | "forHumans" | "toString" | "toIso8601String" | "toDateInterval" => {
                Ok(RhpType::String)
            }
            "total" | "totalYears" | "totalMonths" | "totalWeeks" | "totalDays" | "totalHours"
            | "totalMinutes" | "totalSeconds" | "totalMilliseconds" | "totalMicroseconds" => {
                Ok(RhpType::Float)
            }
            "compare" => Ok(RhpType::Int),
            "eq" | "equalTo" | "ne" | "notEqualTo" | "gt" | "greaterThan"
            | "gte" | "greaterThanOrEqualTo" | "lt" | "lessThan" | "lte"
            | "lessThanOrEqualTo" | "between" | "betweenIncluded" | "betweenExcluded"
            | "isEmpty" | "isNegative" | "isPositive" => Ok(RhpType::Bool),
            "toArray" => Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))),
            _ => Ok(RhpType::Class("Duration".to_string())),
        },
        "Time" => match method {
            "toDateTimeString" | "toDateString" | "toDatString" | "toTimeString"
            | "toISOString" | "toIso8601String" | "toAtomString" | "toRfc2822String"
            | "toRfc822String" | "toRfc3339String" | "toFormattedDateString"
            | "toDayDateTimeString" | "format" | "diffForHumans" | "date" => Ok(RhpType::String),
            "getTimestamp" | "timestamp" | "getTimestampMs" | "timestampMs"
            | "year" | "month" | "day" | "hour" | "minute" | "second" | "micro"
            | "millisecond" | "dayOfWeek" | "dayOfWeekIso" | "dayOfYear"
            | "weekOfYear" | "quarter" | "daysInMonth" | "age"
            | "diffInSeconds" | "diffInMinutes" | "diffInHours" | "diffInDays"
            | "diffInWeeks" | "diffInMonths" | "diffInQuarters" | "diffInYears"
            | "sleep" => Ok(RhpType::Int),
            "isToday" | "isYesterday" | "isTomorrow" | "isFuture" | "isPast"
            | "isCurrentYear" | "isCurrentMonth" | "isWeekend" | "isWeekday"
            | "isMonday" | "isTuesday" | "isWednesday" | "isThursday" | "isFriday"
            | "isSaturday" | "isSunday" | "isLeapYear" | "isStartOfDay" | "isEndOfDay"
            | "isSameDay" | "isSameMonth" | "isSameYear" | "isBirthday"
            | "eq" | "equalTo" | "ne" | "notEqualTo" | "gt" | "greaterThan"
            | "gte" | "greaterThanOrEqualTo" | "lt" | "lessThan" | "lte"
            | "lessThanOrEqualTo" | "between" | "hasTestNow" => Ok(RhpType::Bool),
            "setTestNow" | "sleepMs" => Ok(RhpType::Void),
            _ => Ok(RhpType::Class("Time".to_string())),
        },
        "Json" => match method {
            "encode" | "stringify" | "serialize" | "lastErrorMsg" => Ok(RhpType::String),
            "lastError" => Ok(RhpType::Int),
            "parse" => Ok(RhpType::Collection(CollectionSubtype::Dict(Box::new(
                RhpType::Dynamic,
            )))),
            "validate" => Ok(RhpType::Bool),
            "decode" | "deserialize" => Ok(RhpType::Dynamic),
            _ => Ok(RhpType::Dynamic),
        },
        "phpFun" => {
            if method == "serialize" {
                return Ok(RhpType::String);
            }
            if method == "unserialize" {
                return Ok(RhpType::Dynamic);
            }
            if let Some(mapping) = crate::lexer::facade::get_legacy_php_function(method) {
                if mapping.rhp_facade != "phpFun" {
                    resolve_facade_static_call(
                        mapping.rhp_facade,
                        mapping.rhp_method,
                        arg_types,
                        call_span,
                        hierarchy,
                    )
                } else {
                    Ok(RhpType::Dynamic)
                }
            } else {
                Ok(RhpType::Dynamic)
            }
        }
        _ => Ok(RhpType::Dynamic),
    }
}

/// Resolve fluent instance method calls on built-in types (numeric wrappers, collections, futures, HTTP/Image/DB builders).
pub fn resolve_builtin_fluent_method(
    receiver_type: &RhpType,
    method: &str,
    arg_types: &[RhpType],
) -> Option<RhpType> {
    match receiver_type {
        // Fluent numeric APIs (`Int::i64()->random()->add()->subtract()`, `Float::f64()->toDecimal(2)`)
        RhpType::Int => match method {
            "random" | "add" | "subtract" | "sub" | "multiply" | "mul" | "divide" | "div" | "abs" | "clamp" | "round" | "floor" | "ceil" | "ciel" => {
                Some(RhpType::Int)
            }
            "toDecimal" => Some(RhpType::Float),
            "toString" => Some(RhpType::String),
            _ => None,
        },
        RhpType::Float => match method {
            "toDecimal" | "round" | "floor" | "ceil" | "ciel" | "add" | "subtract" | "sub" | "multiply" | "mul" | "divide" | "div"
            | "bAdd" | "bSub" | "bMul" | "bDiv"
            | "abs" | "random" => Some(receiver_type.clone()),
            "toInt" => Some(RhpType::Int),
            "toFloat" => Some(RhpType::Float),
            "toString" => Some(RhpType::String),
            _ => None,
        },
        RhpType::Rune => match method {
            "toInt" | "utf8Len" | "width" => Some(RhpType::Int),
            "toString" | "toUpper" | "toLower" => Some(RhpType::String),
            "isAlpha" | "isDigit" | "isAlnum" | "isWhitespace" | "isAscii" | "isUpper" | "isLower"
            | "isPunct" | "isControl" => Some(RhpType::Bool),
            _ => None,
        },

        // Fluent Collection subtype chaining (`Arr::list([1, 2, 3])->map(...)->filter(...)`)
        RhpType::Collection(sub) => match method {
            "map" => {
                let mapped_elem = arg_types
                    .first()
                    .and_then(|cb| match cb {
                        RhpType::Callable {
                            return_type: Some(r),
                            ..
                        } => Some((**r).clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| sub.element_type().clone());
                Some(RhpType::Collection(sub.with_element_type(mapped_elem)))
            }
            "filter" | "reject" | "unique" | "reverse" | "slice" | "sort" | "sortBy"
            | "sortKeys" | "sortKeysDesc" | "sortKeysBy" | "usort" | "uasort" | "uksort"
            | "ksort" | "asort" | "diff" | "diffKey" | "diffKeys" | "intersect"
            | "intersectKey" | "intersectKeys" | "array_diff" | "array_diff_key"
            | "array_intersect" | "array_intersect_key" | "chunk" | "array_chunk"
            | "flip" | "array_flip" | "shuffle"
            | "natsort" | "natSort" | "sortNatural"
            | "natcasesort" | "natCaseSort" | "sortNaturalCase" => Some(RhpType::Collection(sub.clone())),
            "column" | "array_column" | "combine" | "array_combine" | "countValues"
            | "count_values" | "array_count_values" | "countBy" | "randomKey" | "randomKeys"
            | "randKey" | "array_rand" | "random" => Some(RhpType::Dynamic),
            "reduce" => {
                let reduced = arg_types
                    .first()
                    .and_then(|cb| match cb {
                        RhpType::Callable {
                            return_type: Some(r),
                            ..
                        } => Some((**r).clone()),
                        _ => None,
                    })
                    .or_else(|| arg_types.get(1).cloned())
                    .unwrap_or_else(|| sub.element_type().clone());
                Some(reduced)
            }
            "find" | "first" | "last" => Some(sub.element_type().clone().into_nullable()),
            "get" => Some(sub.element_type().clone()),
            "set" | "put" => Some(RhpType::Collection(sub.clone())),
            "count" | "length" | "size" | "len" => Some(RhpType::Int),
            "check" | "contains" | "isEmpty" | "isNotEmpty" | "hasKey" | "hasValue" => Some(RhpType::Bool),
            "keys" => Some(RhpType::Array(Box::new(RhpType::Mixed))),
            "values" => Some(RhpType::Array(Box::new(sub.element_type().clone()))),
            "all" | "toArray" => Some(RhpType::Array(Box::new(sub.element_type().clone()))),
            _ => {
                // Check if registered as a runtime macro on `Arr`
                if crate::lexer::facade::has_macro("Arr", method) {
                    Some(RhpType::Dynamic)
                } else {
                    Some(RhpType::Dynamic)
                }
            }
        },

        // Fluent array helper methods (`$arr->sort()`, `array $arr->filter(...)`, etc.)
        RhpType::Array(inner) => match method {
            "map" => {
                let mapped_elem = arg_types
                    .first()
                    .and_then(|cb| match cb {
                        RhpType::Callable {
                            return_type: Some(r),
                            ..
                        } => Some((**r).clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| (**inner).clone());
                Some(RhpType::Array(Box::new(mapped_elem)))
            }
            "filter" | "reject" | "unique" | "reverse" | "slice" | "sort" | "sortBy"
            | "sortKeys" | "sortKeysDesc" | "sortKeysBy" | "usort" | "uasort" | "uksort"
            | "ksort" | "asort" | "diff" | "diffKey" | "diffKeys" | "intersect"
            | "intersectKey" | "intersectKeys" | "array_diff" | "array_diff_key"
            | "array_intersect" | "array_intersect_key" | "chunk" | "array_chunk"
            | "flip" | "array_flip" | "shuffle"
            | "natsort" | "natSort" | "sortNatural"
            | "natcasesort" | "natCaseSort" | "sortNaturalCase" => Some(RhpType::Array(inner.clone())),
            "column" | "array_column" | "combine" | "array_combine" | "countValues"
            | "count_values" | "array_count_values" | "countBy" | "randomKey" | "randomKeys"
            | "randKey" | "array_rand" | "random" => Some(RhpType::Dynamic),
            "reduce" => {
                let reduced = arg_types
                    .first()
                    .and_then(|cb| match cb {
                        RhpType::Callable {
                            return_type: Some(r),
                            ..
                        } => Some((**r).clone()),
                        _ => None,
                    })
                    .or_else(|| arg_types.get(1).cloned())
                    .unwrap_or_else(|| (**inner).clone());
                Some(reduced)
            }
            "find" | "first" | "last" => Some((**inner).clone().into_nullable()),
            "count" | "length" | "size" | "len" => Some(RhpType::Int),
            "check" | "contains" | "isEmpty" | "isNotEmpty" | "hasKey" | "hasValue" => Some(RhpType::Bool),
            "all" | "toArray" | "values" => Some(RhpType::Array(inner.clone())),
            "keys" => Some(RhpType::Array(Box::new(RhpType::Mixed))),
            "sum" | "avg" | "min" | "max" => Some(RhpType::Mixed),
            "get" => Some(RhpType::Mixed),
            _ => {
                if crate::lexer::facade::has_macro("Arr", method) {
                    Some(RhpType::Dynamic)
                } else {
                    Some(RhpType::Dynamic)
                }
            }
        },

        // Fluent string helper methods (`$str->trim()`, `$str->lowerCase()`, `$str->upperCase()`, etc.)
        RhpType::String => match method {
            "trim" | "ltrim" | "rtrim" | "upperCase" | "lowerCase"
            | "camelCase" | "pascalCase" | "snakeCase" | "slug"
            | "replace" | "slice" | "substr" | "take" | "takeLast" | "reverse" | "repeat"
            | "utf8" | "toString" | "toStringLossy" | "toHex" | "toBase64" => Some(RhpType::String),
            "length" | "len" | "size" | "countOccurrences" | "graphemeLen" | "grapheme_len"
            | "runeLen" | "byteLen" | "byteAt"
            | "strcmp" | "cmp" | "compareBinary" | "binaryCompare"
            | "strcasecmp" | "casecmp" | "caseCmp" | "caseCompare" | "compareCase"
            | "strncmp" | "ncmp" | "nCmp" | "compareN" | "compareBinaryN"
            | "strncasecmp" | "ncasecmp" | "nCaseCmp" | "caseNCmp" | "caseCompareN" => Some(RhpType::Int),
            "indexOf" | "lastIndexOf" => Some(RhpType::Nullable(Box::new(RhpType::Int))),
            "check" | "compare" | "contains" | "startsWith" | "endsWith" | "testRegex" | "regex" | "isUtf8" | "isValidUtf8" | "isEmpty" | "digit" | "isDigit" | "alpha" | "isAlpha" | "alnum" | "isAlnum" => Some(RhpType::Bool),
            "split" => Some(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::String)))),
            "runes" => Some(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Rune)))),
            "bytes" => Some(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Int)))),
            "toEncoding" => Some(RhpType::Bytes),
            _ => {
                if crate::lexer::facade::has_macro("Str", method) {
                    Some(RhpType::Dynamic)
                } else {
                    Some(RhpType::Dynamic)
                }
            }
        },

        // Fluent bytes helper methods (`$bytes->len()`, `$bytes->slice()`, `$bytes->decode()`, `$bytes->convert()`, `$bytes->toHex()`)
        RhpType::Bytes => match method {
            "len" | "length" | "size" | "countOccurrences"
            | "strcmp" | "cmp" | "compareBinary" | "binaryCompare"
            | "strcasecmp" | "casecmp" | "caseCmp" | "caseCompare" | "compareCase"
            | "strncmp" | "ncmp" | "nCmp" | "compareN" | "compareBinaryN"
            | "strncasecmp" | "ncasecmp" | "nCaseCmp" | "caseNCmp" | "caseCompareN" => Some(RhpType::Int),
            "slice" | "substr" | "take" | "takeLast" | "upperCase" | "lowerCase" | "convert" => Some(RhpType::Bytes),
            "decode" | "toString" | "toStringLossy" | "toHex" | "toBase64" => Some(RhpType::String),
            "metaData" => Some(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))),
            "indexOf" | "lastIndexOf" => Some(RhpType::Nullable(Box::new(RhpType::Int))),
            "check" | "contains" | "startsWith" | "endsWith" | "isEmpty" | "isValidUtf8" => Some(RhpType::Bool),
            "split" => Some(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Bytes)))),
            _ => None,
        },

        // Future handle (`$future->wait()`, `$future->then(...)`, etc.)
        RhpType::Future(inner) => match method {
            "wait" => Some((**inner).clone()),
            "then" => {
                let next_ty = arg_types
                    .first()
                    .and_then(|cb| match cb {
                        RhpType::Callable {
                            return_type: Some(r),
                            ..
                        } => Some((**r).clone()),
                        _ => None,
                    })
                    .unwrap_or(RhpType::Mixed);
                Some(RhpType::Future(Box::new(next_ty)))
            }
            "catch" | "catchError" => Some(RhpType::Future(inner.clone())),
            "isCompleted" => Some(RhpType::Bool),
            "isPending" => Some(RhpType::Bool),
            "isReady" => Some(RhpType::Bool),
            "state" | "getState" | "status" => Some(RhpType::String),
            "poll" => Some(RhpType::Mixed),
            "hasError" => Some(RhpType::Bool),
            "value" => Some((**inner).clone()),
            "error" => Some(RhpType::String),
            "timeout" => Some(RhpType::Future(inner.clone())),
            "cancel" => Some(RhpType::Void),
            _ => Some(RhpType::Dynamic),
        },

        // Built-in fluent facade return objects (`HTTPResponse`, `ImageInstance`, `QueryBuilder`)
        RhpType::Class(name) => match name.as_str() {
            "Semaphore" => match method {
                "acquire" | "tryAcquire" => Some(RhpType::Bool),
                "release" => Some(RhpType::Void),
                "available" | "availablePermits" | "permits" => Some(RhpType::Int),
                "run" | "with" => Some(RhpType::Mixed),
                _ => Some(RhpType::Dynamic),
            },
            "Response" => match method {
                "header" | "withHeaders" | "status" | "setStatusCode" | "content" | "setContent" | "cookie" | "withCookie" | "send" | "sendHeaders" => {
                    Some(RhpType::Class("Response".to_string()))
                }
                "getStatusCode" => Some(RhpType::Int),
                "getContent" => Some(RhpType::String),
                "getHeaders" | "headers" => {
                    Some(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed))))
                }
                _ => Some(RhpType::Dynamic),
            },
            "RegexMatch" => match method {
                "start" => Some(RhpType::Class("RegexMatch".to_string())),
                "end" | "all" | "matches" => {
                    Some(RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::String))))
                }
                "first" => Some(RhpType::Nullable(Box::new(RhpType::String))),
                _ => Some(RhpType::Dynamic),
            },
            "HTTPResponse" => match method {
                "post" | "get" | "put" | "delete" | "withHeaders" | "timeout" => {
                    Some(RhpType::Class("HTTPResponse".to_string()))
                }
                "json" => Some(RhpType::Array(Box::new(RhpType::Mixed))),
                "body" => Some(RhpType::String),
                "bytes" => Some(RhpType::Bytes),
                "status" => Some(RhpType::Int),
                "ok" | "successful" | "failed" => Some(RhpType::Bool),
                "header" => Some(RhpType::String),
                "headers" => Some(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))),
                _ => Some(RhpType::Dynamic),
            },
            "HTTPClient" => match method {
                "withHeaders" | "withToken" | "withBasicAuth" | "timeout" | "connectTimeout"
                | "asJson" | "asForm" | "withoutVerifying" => {
                    Some(RhpType::Class("HTTPClient".to_string()))
                }
                "post" | "get" | "put" | "delete" | "patch" | "request" | "head" => {
                    Some(RhpType::Class("HTTPResponse".to_string()))
                }
                _ => Some(RhpType::Dynamic),
            },
            "AHTTPClient" => match method {
                "withHeaders" | "withToken" | "withBasicAuth" | "timeout" | "connectTimeout"
                | "asJson" | "asForm" | "withoutVerifying" => {
                    Some(RhpType::Class("AHTTPClient".to_string()))
                }
                "post" | "get" | "put" | "delete" | "patch" | "request" | "head" => {
                    Some(RhpType::Future(Box::new(RhpType::Class("HTTPResponse".to_string()))))
                }
                _ => Some(RhpType::Dynamic),
            },
            "ImageInstance" => match method {
                "resize" | "crop" | "rotate" | "watermark" => {
                    Some(RhpType::Class("ImageInstance".to_string()))
                }
                "save" => Some(RhpType::Bool),
                _ => Some(RhpType::Dynamic),
            },
            "QueryBuilder" => match method {
                "where" | "orderBy" | "limit" | "select" => {
                    Some(RhpType::Class("QueryBuilder".to_string()))
                }
                "paginate" => Some(RhpType::Class("LengthAwarePaginator".to_string())),
                "get" => Some(RhpType::Collection(CollectionSubtype::List(Box::new(
                    RhpType::Dynamic,
                )))),
                "find" | "first" => Some(RhpType::Dynamic),
                "count" => Some(RhpType::Int),
                _ => Some(RhpType::Dynamic),
            },
            "ADBQuery" => match method {
                "where" | "orderBy" | "limit" | "offset" | "select" => {
                    Some(RhpType::Class("ADBQuery".to_string()))
                }
                "get" | "all" => Some(RhpType::Future(Box::new(RhpType::Collection(CollectionSubtype::List(Box::new(
                    RhpType::Class("ModelRecord".to_string()),
                )))))),
                "find" | "first" => Some(RhpType::Future(Box::new(RhpType::Class("ModelRecord".to_string())))),
                "count" | "insert" | "update" | "delete" => Some(RhpType::Future(Box::new(RhpType::Int))),
                _ => Some(RhpType::Dynamic),
            },
            "WeakReference" => match method {
                "get" => Some(RhpType::Nullable(Box::new(RhpType::Mixed))),
                "isValid" => Some(RhpType::Bool),
                _ => Some(RhpType::Dynamic),
            },
            "LoggerChannel" => match method {
                "debug" | "info" | "notice" | "warn" | "warning" | "error" | "critical"
                | "alert" | "emergency" | "log" => Some(RhpType::Void),
                "isEnabled" | "is_enabled" => Some(RhpType::Bool),
                "getChannel" | "channel" => Some(RhpType::String),
                _ => None,
            },
            "TestLogHandler" => match method {
                "records" | "history" | "getRecords" => Some(RhpType::Collection(
                    CollectionSubtype::List(Box::new(RhpType::Dynamic)),
                )),
                "count" => Some(RhpType::Int),
                "clear" => Some(RhpType::Void),
                "last" | "lastLog" => Some(RhpType::Nullable(Box::new(RhpType::Collection(
                    CollectionSubtype::Dict(Box::new(RhpType::Dynamic)),
                )))),
                "has" | "hasMessage" | "assertLogged" | "assertCount" => Some(RhpType::Bool),
                _ => None,
            },
            "UploadedFile" => match method {
                "path" | "getRealPath" | "getPath"
                | "clientName" | "getClientOriginalName"
                | "mimeType" | "getMimeType"
                | "clientMimeType" | "getClientMimeType"
                | "extension" | "getClientOriginalExtension"
                | "guessExtension"
                | "move" | "store"
                | "getContent" | "read" => Some(RhpType::String),
                "size" | "getSize" => Some(RhpType::Int),
                "isValid" => Some(RhpType::Bool),
                _ => None,
            },
            "ArrayIterator" => match method {
                "count" => Some(RhpType::Int),
                "getArrayCopy" => Some(RhpType::Array(Box::new(RhpType::Dynamic))),
                "rewind" | "next" => Some(RhpType::Void),
                "valid" => Some(RhpType::Bool),
                "current" => Some(RhpType::Dynamic),
                "key" => Some(RhpType::Union(vec![RhpType::Int, RhpType::String])),
                "getIterator" => Some(RhpType::Class("ArrayIterator".to_string())),
                _ => None,
            },
            "Collection" | "Illuminate\\Support\\Collection" => match method {
                "all" | "toArray" | "items" => Some(RhpType::Array(Box::new(RhpType::Dynamic))),
                "count" => Some(RhpType::Int),
                "getIterator" => Some(RhpType::Class("ArrayIterator".to_string())),
                _ => Some(RhpType::Dynamic),
            },
            "LengthAwarePaginator"
            | "Paginator"
            | "Illuminate\\Pagination\\LengthAwarePaginator"
            | "Illuminate\\Pagination\\Paginator" => match method {
                "items" => Some(RhpType::Array(Box::new(RhpType::Dynamic))),
                "total" | "perPage" | "currentPage" | "count" => Some(RhpType::Int),
                "getIterator" => Some(RhpType::Class("ArrayIterator".to_string())),
                _ => None,
            },
            "Duration" => match method {
                "spec" | "format" | "forHumans" | "toString" | "toIso8601String" | "toDateInterval" => {
                    Some(RhpType::String)
                }
                "total" | "totalYears" | "totalMonths" | "totalWeeks" | "totalDays" | "totalHours"
                | "totalMinutes" | "totalSeconds" | "totalMilliseconds" | "totalMicroseconds" => {
                    Some(RhpType::Float)
                }
                "compare" | "get" => Some(RhpType::Int),
                "eq" | "equalTo" | "ne" | "notEqualTo" | "gt" | "greaterThan"
                | "gte" | "greaterThanOrEqualTo" | "lt" | "lessThan" | "lte"
                | "lessThanOrEqualTo" | "between" | "betweenIncluded" | "betweenExcluded"
                | "isEmpty" | "isNegative" | "isPositive" => Some(RhpType::Bool),
                "toArray" => Some(RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))),
                _ => Some(RhpType::Class("Duration".to_string())),
            },
            "Time" => match method {
                "toDateTimeString" | "toDateString" | "toDatString" | "toTimeString"
                | "toISOString" | "toIso8601String" | "toAtomString" | "toRfc2822String"
                | "toRfc822String" | "toRfc3339String" | "toFormattedDateString"
                | "toDayDateTimeString" | "format" | "diffForHumans" | "timezoneName"
                | "getTimezone" | "getTimezoneName" | "date" => Some(RhpType::String),
                "getTimestamp" | "timestamp" | "getTimestampMs" | "timestampMs"
                | "year" | "month" | "day" | "hour" | "minute" | "second" | "micro"
                | "millisecond" | "dayOfWeek" | "dayOfWeekIso" | "dayOfYear"
                | "weekOfYear" | "quarter" | "daysInMonth" | "age"
                | "diffInSeconds" | "diffInMinutes" | "diffInHours" | "diffInDays"
                | "diffInWeeks" | "diffInMonths" | "diffInQuarters" | "diffInYears" => Some(RhpType::Int),
                "isToday" | "isYesterday" | "isTomorrow" | "isFuture" | "isPast"
                | "isCurrentYear" | "isCurrentMonth" | "isWeekend" | "isWeekday"
                | "isMonday" | "isTuesday" | "isWednesday" | "isThursday" | "isFriday"
                | "isSaturday" | "isSunday" | "isLeapYear" | "isStartOfDay" | "isEndOfDay"
                | "isSameDay" | "isSameMonth" | "isSameYear" | "isBirthday"
                | "eq" | "equalTo" | "ne" | "notEqualTo" | "gt" | "greaterThan"
                | "gte" | "greaterThanOrEqualTo" | "lt" | "lessThan" | "lte"
                | "lessThanOrEqualTo" | "between" => Some(RhpType::Bool),
                "copy" | "clone" | "addDay" | "addDays" | "subDay" | "subDays"
                | "addWeek" | "addWeeks" | "subWeek" | "subWeeks"
                | "addMonth" | "addMonths" | "addMonthsNoOverflow"
                | "subMonth" | "subMonths" | "subMonthsNoOverflow"
                | "addQuarter" | "addQuarters" | "subQuarter" | "subQuarters"
                | "addYear" | "addYears" | "addYearsNoOverflow"
                | "subYear" | "subYears" | "subYearsNoOverflow"
                | "addDecade" | "addDecades" | "subDecade" | "subDecades"
                | "addCentury" | "addCenturies" | "subCentury" | "subCenturies"
                | "addHour" | "addHours" | "subHour" | "subHours"
                | "addMinute" | "addMinutes" | "subMinute" | "subMinutes"
                | "addSecond" | "addSeconds" | "subSecond" | "subSeconds"
                | "addMilliseconds" | "addMillisecond" | "subMilliseconds" | "subMillisecond"
                | "addMicroseconds" | "addMicrosecond" | "subMicroseconds" | "subMicrosecond"
                | "addUnit" | "subUnit" | "startOfDay" | "endOfDay"
                | "startOfMonth" | "firstOfMonth" | "endOfMonth" | "lastOfMonth"
                | "startOfYear" | "endOfYear" | "lastOfYear" | "startOfWeek" | "endOfWeek"
                | "startOfQuarter" | "endOfQuarter" | "startOfHour" | "endOfHour"
                | "startOfMinute" | "endOfMinute" | "setYear" | "setMonth" | "setDay"
                | "setHour" | "setMinute" | "setSecond" | "setTime" | "setDate"
                | "setTimezone" | "next" | "previous" | "min" | "max"
                | "add" | "sub" => {
                    Some(RhpType::Class("Time".to_string()))
                }
                "diff" | "diffAsDuration" | "diffAsInterval" => {
                    Some(RhpType::Class("Duration".to_string()))
                }
                _ => Some(RhpType::Dynamic),
            },
            _ => None,
        },

        _ if method == "wait" => Some(receiver_type.clone()),
        _ => None,
    }
}

fn extract_collection_element_type(arg: &RhpType) -> RhpType {
    match arg {
        RhpType::Array(inner) | RhpType::Iterable(inner) => (**inner).clone(),
        RhpType::Collection(sub) => sub.element_type().clone(),
        RhpType::Tuple(items) => {
            let mut acc: Option<RhpType> = None;
            for item in items {
                acc = Some(match acc {
                    None => item.clone(),
                    Some(prev) => RhpType::unify(&prev, item),
                });
            }
            acc.unwrap_or(RhpType::Mixed)
        }
        _ => RhpType::Mixed,
    }
}

fn check_arg_type(
    callable_name: &str,
    param_name: &str,
    arg_index: usize,
    actual: Option<&RhpType>,
    expected: &RhpType,
    call_span: Span,
    hierarchy: Option<&TypeHierarchy>,
) -> Result<(), TypeError> {
    if let Some(arg_ty) = actual {
        if !arg_ty.is_assignable_to(expected, hierarchy) {
            return Err(TypeError::new(
                TypeErrorKind::ArgumentTypeMismatch {
                    callable_name: callable_name.to_string(),
                    param_name: param_name.to_string(),
                    arg_index,
                    expected: expected.to_string(),
                    found: arg_ty.to_string(),
                },
                call_span,
            ));
        }
    }
    Ok(())
}
