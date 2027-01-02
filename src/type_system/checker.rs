use crate::collections::FxHashMap as HashMap;

use crate::ast::{
    expr::{Argument, AssignOp, BinaryOp, Expr, ExprKind, Literal, UnaryOp},
    stmt::{
        ClassDecl, ClassMemberKind, EnumDecl, FunctionDecl, InterfaceDecl, MethodDecl, Param,
        PropertyDecl, Stmt, StmtKind, TraitAdaptation, TraitDecl,
    },
    types::{CastType, TypeHint, Visibility},
    visitor::AstVisitor,
    Program,
};
use crate::lexer::{
    facade::{is_static_facade, is_static_only},
    span::Span,
};
use crate::type_system::{
    env::{resolve_builtin_fluent_method, resolve_facade_static_call, TypeEnvironment},
    error::{TypeError, TypeErrorKind},
    types::{
        ClassTypeInfo, CollectionSubtype, EnumTypeInfo, FunctionSignature, InterfaceTypeInfo,
        ParamSignature, PropertyTypeInfo, RhpType, TraitAdaptationInfo, TraitUseInfo,
        TypeHierarchy,
    },
};

/// Output of the Medium/Gradual Type Checker containing resolved boundary contracts
/// and dynamically inferred body types.
#[derive(Debug, Clone, Default)]
pub struct TypeCheckResult {
    /// Strict boundary signatures for all standalone functions.
    pub functions: HashMap<String, FunctionSignature>,
    /// Class, interface, trait, and enum type hierarchy and member contracts.
    pub hierarchy: TypeHierarchy,
    /// Dynamically inferred local variable types per function or `Class::method` body.
    pub function_body_inferences: HashMap<String, HashMap<String, RhpType>>,
    /// Dynamically inferred variable types in the top-level script scope.
    pub top_level_inferences: HashMap<String, RhpType>,
    /// Inferred semantic type for every expression node indexed by its source `Span`.
    pub expr_types: HashMap<Span, RhpType>,
    /// Compile-time warnings that do not fail the check.
    pub warnings: Vec<TypeWarning>,
}

/// A compile-time warning that leaves the program runnable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeWarning {
    /// Lint code, later mapped to an `RHP04xx` diagnostic.
    pub code: &'static str,
    pub message: String,
    pub span: Span,
}

/// Emitted for every C-style `for (init; cond; step)` loop.
pub const C_STYLE_FOR_DEPRECATION: &str =
    "C-style for (init; cond; step) loop will be deprecated in the future. Please use range or a for-in loop.";

impl TypeCheckResult {
    /// Retrieve the inferred type of a local variable inside a function or `Class::method`.
    pub fn inferred_var_type(&self, callable_key: &str, var_name: &str) -> Option<&RhpType> {
        let key = if var_name.starts_with('$') {
            var_name.to_string()
        } else {
            format!("${}", var_name)
        };
        self.function_body_inferences
            .get(callable_key)
            .and_then(|map| map.get(&key))
    }

    /// Retrieve the inferred type of a top-level script variable.
    pub fn top_level_var_type(&self, var_name: &str) -> Option<&RhpType> {
        let key = if var_name.starts_with('$') {
            var_name.to_string()
        } else {
            format!("${}", var_name)
        };
        self.top_level_inferences.get(&key)
    }

    /// Retrieve the inferred type of an expression by its `Span`.
    pub fn expr_type(&self, span: &Span) -> Option<&RhpType> {
        self.expr_types.get(span)
    }
}

/// Active callable context during Pass 2 body type inference.
#[derive(Debug, Clone)]
struct CallableContext {
    callable_kind: String,
    callable_name: String,
    return_type: RhpType,
    enclosing_class: Option<String>,
    is_constructor: bool,
    throws_contract: Option<crate::type_system::contracts::ContractThrowsInfo>,
    return_contract: Option<crate::type_system::contracts::ContractTypeInfo>,
    effects_contract: Option<crate::type_system::contracts::ContractEffectsInfo>,
    catch_stack: Vec<Vec<String>>,
}

/// RHP Medium/Gradual Type Checker.
///
/// Enforces strict parameter and return type signatures across function and method boundaries
/// while performing dynamic type inference inside function bodies.
pub struct TypeChecker {
    result: TypeCheckResult,
    current_namespace: Option<String>,
    use_aliases: HashMap<String, String>,
}

impl TypeChecker {
    pub fn new() -> Self {
        Self {
            result: TypeCheckResult::default(),
            current_namespace: None,
            use_aliases: HashMap::default(),
        }
    }

    /// Consume the checker and return the partial or complete [`TypeCheckResult`].
    pub fn into_result(self) -> TypeCheckResult {
        self.result
    }

    /// Construct a new [`TypeChecker`] pre-seeded with a parent [`TypeHierarchy`].
    pub fn with_hierarchy(hierarchy: TypeHierarchy) -> Self {
        Self {
            result: TypeCheckResult {
                hierarchy,
                ..Default::default()
            },
            current_namespace: None,
            use_aliases: HashMap::default(),
        }
    }

    /// Execute the two-pass type checker over a parsed `Program`.
    pub fn check_program(mut self, program: &Program<'_>) -> Result<TypeCheckResult, TypeError> {
        // Pass 1: Collect and enforce strict boundary signatures across functions, classes, interfaces, traits, enums
        self.collect_declarations(&program.statements)?;
        self.compose_and_validate_traits()?;
        self.validate_hierarchy_contracts()?;
        self.validate_all_contracts()?;

        self.current_namespace = None;
        self.use_aliases.clear();

        // Pass 2: Perform dynamic type inference within function/method bodies & top-level statements
        let mut top_env = TypeEnvironment::new();
        self.check_statements(&program.statements, &mut top_env, None)?;
        self.result.top_level_inferences = top_env.snapshot_types();

        Ok(self.result)
    }

    // =========================================================================
    // PASS 1: Strict Boundary Signature Collection & Hierarchy Validation
    // =========================================================================

    fn collect_declarations(&mut self, stmts: &[Stmt<'_>]) -> Result<(), TypeError> {
        self.collect_declarations_in_stmts(stmts)?;
        self.collect_anonymous_classes(stmts)?;
        Ok(())
    }

    fn collect_declarations_in_stmts(&mut self, stmts: &[Stmt<'_>]) -> Result<(), TypeError> {
        for stmt in stmts {
            self.collect_declarations_in_stmt(stmt)?;
        }
        Ok(())
    }

    fn collect_declarations_in_stmt(&mut self, stmt: &Stmt<'_>) -> Result<(), TypeError> {
        match &stmt.kind {
                StmtKind::Namespace { name, body } => {
                    let prev_ns = self.current_namespace.clone();
                    let prev_aliases = self.use_aliases.clone();
                    if body.is_none() && prev_ns.is_some() {
                        self.use_aliases.clear();
                    }
                    self.current_namespace = name.as_ref().map(|id| {
                        let n = id.name.strip_prefix('\\').unwrap_or(id.name);
                        n.to_string()
                    });
                    if let Some(inner) = body {
                        self.collect_declarations_in_stmts(inner)?;
                        self.current_namespace = prev_ns;
                        self.use_aliases = prev_aliases;
                    }
                }
                StmtKind::Use(imports) => {
                    for imp in imports {
                        let target = imp.name.name.strip_prefix('\\').unwrap_or(imp.name.name);
                        let alias = imp
                            .alias
                            .as_ref()
                            .map(|a| a.name.to_string())
                            .unwrap_or_else(|| {
                                target
                                    .rsplit('\\')
                                    .next()
                                    .unwrap_or(target)
                                    .to_string()
                            });
                        self.use_aliases.insert(alias, target.to_string());
                    }
                }
                StmtKind::FunctionDecl(func) => {
                    let func_name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, func.name.name)
                    } else {
                        func.name.name.to_string()
                    };
                    let sig = self.build_function_signature(
                        func,
                        "function",
                        &func_name,
                        None,
                        Visibility::Public,
                        false,
                        false,
                        false,
                        false,
                    )?;
                    self.result.functions.insert(func_name.clone(), sig.clone());
                    if func_name != func.name.name {
                        self.result.functions.insert(func.name.name.to_string(), sig);
                    }
                }
                StmtKind::InterfaceDecl(iface) => {
                    let info = self.build_interface_info(iface)?;
                    let iface_name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, iface.name.name)
                    } else {
                        iface.name.name.to_string()
                    };
                    self.result
                        .hierarchy
                        .interfaces
                        .insert(iface_name.clone(), info.clone());
                    if iface_name != iface.name.name {
                        self.result
                            .hierarchy
                            .interfaces
                            .insert(iface.name.name.to_string(), info);
                    }
                }
                StmtKind::TraitDecl(tr) => {
                    let info = self.build_trait_info(tr)?;
                    let trait_name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, tr.name.name)
                    } else {
                        tr.name.name.to_string()
                    };
                    self.result
                        .hierarchy
                        .traits
                        .insert(trait_name.clone(), info.clone());
                    if trait_name != tr.name.name {
                        self.result
                            .hierarchy
                            .traits
                            .insert(tr.name.name.to_string(), info);
                    }
                }
                StmtKind::EnumDecl(enm) => {
                    let info = self.build_enum_info(enm)?;
                    let enum_name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, enm.name.name)
                    } else {
                        enm.name.name.to_string()
                    };
                    self.result
                        .hierarchy
                        .enums
                        .insert(enum_name.clone(), info.clone());
                    if enum_name != enm.name.name {
                        self.result
                            .hierarchy
                            .enums
                            .insert(enm.name.name.to_string(), info);
                    }
                }
                StmtKind::PackageImport { package, alias } => {
                    let alias_str = alias.as_ref().map(|a| a.name);
                    let _ = crate::vm::rust_loader::load_and_register_package_plugin(package, alias_str, None);
                }
                StmtKind::ClassDecl(cls) => {
                    let info = self.build_class_info(cls)?;
                    let class_name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, cls.name.name)
                    } else {
                        cls.name.name.to_string()
                    };
                    self.result
                        .hierarchy
                        .classes
                        .insert(class_name.clone(), info.clone());
                    if class_name != cls.name.name {
                        self.result
                            .hierarchy
                            .classes
                            .insert(cls.name.name.to_string(), info);
                    }
                }
                StmtKind::StructDecl(st) => {
                    let info = self.build_struct_info(st)?;
                    let struct_name = info.name.clone();
                    self.result
                        .hierarchy
                        .structs
                        .insert(struct_name.clone(), info.clone());
                    if struct_name != st.name.name {
                        self.result
                            .hierarchy
                            .structs
                            .insert(st.name.name.to_string(), info);
                    }
                }
                StmtKind::Block(inner) => {
                    self.collect_declarations_in_stmts(inner)?;
                }
                StmtKind::If {
                    then_branch,
                    elseif_branches,
                    else_branch,
                    ..
                } => {
                    self.collect_declarations_in_stmt(then_branch)?;
                    for branch in elseif_branches {
                        self.collect_declarations_in_stmt(&branch.body)?;
                    }
                    if let Some(eb) = else_branch {
                        self.collect_declarations_in_stmt(eb)?;
                    }
                }
                StmtKind::While { body, .. }
                | StmtKind::DoWhile { body, .. }
                | StmtKind::For { body, .. }
                | StmtKind::Foreach { body, .. }
                | StmtKind::ForIn { body, .. }
                | StmtKind::Loop { body }
                | StmtKind::Defer(body) => {
                    self.collect_declarations_in_stmt(body)?;
                }
                StmtKind::Switch { cases, .. } => {
                    for c in cases {
                        self.collect_declarations_in_stmts(&c.body)?;
                    }
                }
                StmtKind::TryCatch {
                    try_block,
                    catches,
                    finally_block,
                } => {
                    self.collect_declarations_in_stmts(try_block)?;
                    for c in catches {
                        self.collect_declarations_in_stmts(&c.body)?;
                    }
                    if let Some(fb) = finally_block {
                        self.collect_declarations_in_stmts(fb)?;
                    }
                }
                _ => {}
        }
        Ok(())
    }

    fn collect_anonymous_classes(&mut self, stmts: &[Stmt<'_>]) -> Result<(), TypeError> {
        for stmt in stmts {
            self.collect_anon_classes_from_stmt(stmt)?;
        }
        Ok(())
    }

    fn collect_anon_classes_from_stmt(&mut self, stmt: &Stmt<'_>) -> Result<(), TypeError> {
        match &stmt.kind {
            StmtKind::Expr(e) | StmtKind::Return(Some(e)) | StmtKind::Throw(e) => {
                self.collect_anon_classes_from_expr(e)?;
            }
            StmtKind::Echo(exprs) => {
                for e in exprs {
                    self.collect_anon_classes_from_expr(e)?;
                }
            }
            StmtKind::VarDecl { init, .. } => {
                if let Some(e) = init {
                    self.collect_anon_classes_from_expr(e)?;
                }
            }
            StmtKind::Block(stmts) => {
                for s in stmts {
                    self.collect_anon_classes_from_stmt(s)?;
                }
            }
            StmtKind::If {
                condition,
                then_branch,
                elseif_branches,
                else_branch,
            } => {
                self.collect_anon_classes_from_expr(condition)?;
                self.collect_anon_classes_from_stmt(then_branch)?;
                for branch in elseif_branches {
                    self.collect_anon_classes_from_expr(&branch.condition)?;
                    self.collect_anon_classes_from_stmt(&branch.body)?;
                }
                if let Some(eb) = else_branch {
                    self.collect_anon_classes_from_stmt(eb)?;
                }
            }
            StmtKind::While { condition, body } | StmtKind::DoWhile { condition, body } => {
                self.collect_anon_classes_from_expr(condition)?;
                self.collect_anon_classes_from_stmt(body)?;
            }
            StmtKind::For {
                init,
                condition,
                update,
                body,
            } => {
                for e in init {
                    self.collect_anon_classes_from_expr(e)?;
                }
                for e in condition {
                    self.collect_anon_classes_from_expr(e)?;
                }
                for e in update {
                    self.collect_anon_classes_from_expr(e)?;
                }
                self.collect_anon_classes_from_stmt(body)?;
            }
            StmtKind::Foreach { expr, body, .. } | StmtKind::ForIn { expr, body, .. } => {
                self.collect_anon_classes_from_expr(expr)?;
                self.collect_anon_classes_from_stmt(body)?;
            }
            StmtKind::Loop { body } => {
                self.collect_anon_classes_from_stmt(body)?;
            }
            StmtKind::Switch { condition, cases } => {
                self.collect_anon_classes_from_expr(condition)?;
                for c in cases {
                    if let Some(v) = &c.value {
                        self.collect_anon_classes_from_expr(v)?;
                    }
                    for s in &c.body {
                        self.collect_anon_classes_from_stmt(s)?;
                    }
                }
            }
            StmtKind::TryCatch {
                try_block,
                catches,
                finally_block,
            } => {
                for s in try_block {
                    self.collect_anon_classes_from_stmt(s)?;
                }
                for c in catches {
                    for s in &c.body {
                        self.collect_anon_classes_from_stmt(s)?;
                    }
                }
                if let Some(fb) = finally_block {
                    for s in fb {
                        self.collect_anon_classes_from_stmt(s)?;
                    }
                }
            }
            StmtKind::FunctionDecl(f) => {
                if let Some(body) = &f.body {
                    for s in body {
                        self.collect_anon_classes_from_stmt(s)?;
                    }
                }
            }
            StmtKind::ClassDecl(cls) => {
                for member in &cls.members {
                    match &member.kind {
                        ClassMemberKind::Property(p) => {
                            if let Some(e) = &p.default {
                                self.collect_anon_classes_from_expr(e)?;
                            }
                        }
                        ClassMemberKind::Method(m) => {
                            if let Some(body) = &m.function.body {
                                for s in body {
                                    self.collect_anon_classes_from_stmt(s)?;
                                }
                            }
                        }
                        ClassMemberKind::Constant(c) => {
                            self.collect_anon_classes_from_expr(&c.value)?;
                        }
                        _ => {}
                    }
                }
            }
            StmtKind::Namespace { body, .. } => {
                if let Some(inner) = body {
                    for s in inner {
                        self.collect_anon_classes_from_stmt(s)?;
                    }
                }
            }
            StmtKind::Const(items) => {
                for c in items {
                    self.collect_anon_classes_from_expr(&c.value)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn collect_anon_classes_from_expr(&mut self, expr: &Expr<'_>) -> Result<(), TypeError> {
        match &expr.kind {
            ExprKind::AnonymousClass { class_decl, args } => {
                let info = self.build_class_info(class_decl)?;
                let class_name = class_decl.name.name.to_string();
                self.result
                    .hierarchy
                    .classes
                    .insert(class_name, info);
                for member in &class_decl.members {
                    match &member.kind {
                        ClassMemberKind::Property(p) => {
                            if let Some(e) = &p.default {
                                self.collect_anon_classes_from_expr(e)?;
                            }
                        }
                        ClassMemberKind::Method(m) => {
                            if let Some(body) = &m.function.body {
                                for s in body {
                                    self.collect_anon_classes_from_stmt(s)?;
                                }
                            }
                        }
                        ClassMemberKind::Constant(c) => {
                            self.collect_anon_classes_from_expr(&c.value)?;
                        }
                        _ => {}
                    }
                }
                for a in args {
                    self.collect_anon_classes_from_expr(&a.value)?;
                }
            }
            ExprKind::Unary { expr, .. }
            | ExprKind::Clone(expr)
            | ExprKind::Await(expr)
            | ExprKind::Grouping(expr) => {
                self.collect_anon_classes_from_expr(expr)?;
            }
            ExprKind::Binary { left, right, .. }
            | ExprKind::Assign {
                target: left,
                value: right,
                ..
            } => {
                self.collect_anon_classes_from_expr(left)?;
                self.collect_anon_classes_from_expr(right)?;
            }
            ExprKind::Ternary {
                condition,
                if_true,
                if_false,
            } => {
                self.collect_anon_classes_from_expr(condition)?;
                if let Some(t) = if_true {
                    self.collect_anon_classes_from_expr(t)?;
                }
                self.collect_anon_classes_from_expr(if_false)?;
            }
            ExprKind::Call { callee, args } => {
                self.collect_anon_classes_from_expr(callee)?;
                for a in args {
                    self.collect_anon_classes_from_expr(&a.value)?;
                }
            }
            ExprKind::MethodCall { object, args, .. } => {
                self.collect_anon_classes_from_expr(object)?;
                for a in args {
                    self.collect_anon_classes_from_expr(&a.value)?;
                }
            }
            ExprKind::DynamicMethodCall { object, method, args, .. } => {
                self.collect_anon_classes_from_expr(object)?;
                self.collect_anon_classes_from_expr(method)?;
                for a in args {
                    self.collect_anon_classes_from_expr(&a.value)?;
                }
            }
            ExprKind::StaticCall { target, args, .. } => {
                self.collect_anon_classes_from_expr(target)?;
                for a in args {
                    self.collect_anon_classes_from_expr(&a.value)?;
                }
            }
            ExprKind::PropertyFetch { object, .. } => {
                self.collect_anon_classes_from_expr(object)?;
            }
            ExprKind::DynamicPropertyFetch { object, property, .. } => {
                self.collect_anon_classes_from_expr(object)?;
                self.collect_anon_classes_from_expr(property)?;
            }
            ExprKind::Array(elements) => {
                for el in elements {
                    if let Some(k) = &el.key {
                        self.collect_anon_classes_from_expr(k)?;
                    }
                    self.collect_anon_classes_from_expr(&el.value)?;
                }
            }
            ExprKind::ArrayIndex { array, index } => {
                self.collect_anon_classes_from_expr(array)?;
                if let Some(i) = index {
                    self.collect_anon_classes_from_expr(i)?;
                }
            }
            ExprKind::ArrowFunction { body, .. } => {
                self.collect_anon_classes_from_expr(body)?;
            }
            ExprKind::Closure { body, .. } => {
                for s in body {
                    self.collect_anon_classes_from_stmt(s)?;
                }
            }
            ExprKind::Match { condition, arms } => {
                self.collect_anon_classes_from_expr(condition)?;
                for arm in arms {
                    for pat in &arm.patterns {
                        self.collect_anon_classes_from_expr(pat)?;
                    }
                    self.collect_anon_classes_from_expr(&arm.body)?;
                }
            }
            ExprKind::New { class, args } => {
                self.collect_anon_classes_from_expr(class)?;
                for a in args {
                    self.collect_anon_classes_from_expr(&a.value)?;
                }
            }
            ExprKind::Instanceof { expr, class } => {
                self.collect_anon_classes_from_expr(expr)?;
                self.collect_anon_classes_from_expr(class)?;
            }
            ExprKind::Cast { expr, .. } => {
                self.collect_anon_classes_from_expr(expr)?;
            }
            ExprKind::Yield { key, value, .. } => {
                if let Some(k) = key {
                    self.collect_anon_classes_from_expr(k)?;
                }
                if let Some(v) = value {
                    self.collect_anon_classes_from_expr(v)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_function_signature(
        &self,
        func: &FunctionDecl<'_>,
        callable_kind: &str,
        display_name: &str,
        current_class: Option<&str>,
        visibility: Visibility,
        is_static: bool,
        is_abstract: bool,
        is_final: bool,
        is_override: bool,
    ) -> Result<FunctionSignature, TypeError> {
        let is_lifecycle_hook =
            current_class.is_some() && matches!(func.name.name, "__construct" | "__destruct");

        let mut param_sigs = Vec::with_capacity(func.params.len());
        let mut has_seen_optional = false;
        let mut first_opt_name = String::new();
        for param in &func.params {
            if param.default_value.is_some() {
                has_seen_optional = true;
                if first_opt_name.is_empty() {
                    first_opt_name = param.name.name.to_string();
                }
            } else if !param.is_variadic && has_seen_optional {
                return Err(TypeError::new(
                    TypeErrorKind::RequiredParameterAfterOptional {
                        callable_name: display_name.to_string(),
                        param_name: param.name.name.to_string(),
                        optional_param_name: first_opt_name.clone(),
                    },
                    param.span,
                ));
            }

            // Strict parameter type signature requirement across function/method boundaries
            let type_hint = param.type_hint.as_ref().ok_or_else(|| {
                TypeError::new(
                    TypeErrorKind::MissingParameterType {
                        callable_kind: callable_kind.to_string(),
                        callable_name: display_name.to_string(),
                        param_name: param.name.name.to_string(),
                    },
                    param.span,
                )
            })?;

            let rhp_type = self.resolve_type_hint(type_hint, current_class)?;
            if matches!(rhp_type, RhpType::Void | RhpType::Never) {
                return Err(TypeError::new(
                    TypeErrorKind::InvalidTypeAnnotation {
                        type_name: rhp_type.to_string(),
                        reason: format!(
                            "'{}' cannot be used as a parameter type for '{}'",
                            rhp_type, param.name.name
                        ),
                    },
                    type_hint.span,
                ));
            }

            param_sigs.push(ParamSignature {
                name: param.name.name.to_string(),
                rhp_type,
                has_default: param.default_value.is_some(),
                is_variadic: param.is_variadic,
                is_reference: param.is_reference,
                span: param.span,
            });
        }

        // 3. Strict return type signature requirement across function/method boundaries
        let return_type = if is_lifecycle_hook {
            if let Some(ref ret_hint) = func.return_type {
                let resolved = self.resolve_type_hint(ret_hint, current_class)?;
                if !matches!(resolved, RhpType::Void) {
                    return Err(TypeError::new(
                        TypeErrorKind::ConstructorReturnTypeForbidden {
                            class_name: current_class.unwrap_or_default().to_string(),
                            method_name: func.name.name.to_string(),
                            found_type: resolved.to_string(),
                        },
                        ret_hint.span,
                    ));
                }
            }
            RhpType::Void
        } else if let Some(ref ret_hint) = func.return_type {
            self.resolve_type_hint(ret_hint, current_class)?
        } else {
            let has_value_return = func
                .body
                .as_ref()
                .map(|b| Self::stmts_have_value_return(b))
                .unwrap_or(false);

            if has_value_return {
                return Err(TypeError::new(
                    TypeErrorKind::MissingReturnType {
                        callable_kind: callable_kind.to_string(),
                        callable_name: display_name.to_string(),
                    },
                    func.name.span,
                ));
            } else {
                RhpType::Void
            }
        };

        let contract = func.contract.as_ref().map(|c| {
            crate::type_system::contracts::ContractInfo::from_ast(c, &|name| {
                self.resolve_class_name(name, None)
            })
        });

        Ok(FunctionSignature {
            name: func.name.name.to_string(),
            params: param_sigs,
            return_type,
            is_async: func.is_async,
            is_static,
            is_abstract,
            is_final,
            is_override,
            visibility,
            span: func.span,
            contract,
        })
    }

    fn build_interface_info(
        &self,
        iface: &InterfaceDecl<'_>,
    ) -> Result<InterfaceTypeInfo, TypeError> {
        let iface_name = iface.name.name;
        let mut methods = HashMap::default();
        for m in &iface.methods {
            let display_name = format!("{}::{}", iface_name, m.function.name.name);
            let sig = self.build_function_signature(
                &m.function,
                "interface method",
                &display_name,
                Some(iface_name),
                m.visibility,
                m.is_static,
                true,
                m.is_final,
                false,
            )?;
            methods.insert(m.function.name.name.to_string(), sig);
        }

        Ok(InterfaceTypeInfo {
            name: iface_name.to_string(),
            extends: iface.extends.iter().map(|i| self.resolve_class_name(i.name, None)).collect(),
            methods,
            span: iface.span,
        })
    }

    fn build_trait_info(&self, tr: &TraitDecl<'_>) -> Result<ClassTypeInfo, TypeError> {
        let trait_name = tr.name.name;
        let mut properties = HashMap::default();
        let mut constants = HashMap::default();
        let mut methods = HashMap::default();
        let mut traits = Vec::new();
        let mut trait_uses = Vec::new();

        for member in &tr.members {
            match &member.kind {
                ClassMemberKind::Property(prop) => {
                    let prop_info = self.build_property_info(prop, trait_name, member.span)?;
                    properties.insert(prop.name.name.to_string(), prop_info);
                }
                ClassMemberKind::Method(m) => {
                    let display_name = format!("{}::{}", trait_name, m.function.name.name);
                    let sig = self.build_function_signature(
                        &m.function,
                        "trait method",
                        &display_name,
                        Some(trait_name),
                        m.visibility,
                        m.is_static,
                        m.is_abstract,
                        m.is_final,
                        m.is_override,
                    )?;
                    methods.insert(m.function.name.name.to_string(), sig);
                }
                ClassMemberKind::Constant(c) => {
                    constants.insert(c.name.name.to_string(), RhpType::Mixed);
                }
                ClassMemberKind::TraitUse(tu) => {
                    let mut use_traits = Vec::new();
                    for t in &tu.traits {
                        let resolved = self.resolve_class_name(t.name, None);
                        use_traits.push(resolved.clone());
                        traits.push(resolved);
                    }
                    let mut adaptations = Vec::new();
                    for adapt in &tu.adaptations {
                        match adapt {
                            TraitAdaptation::InsteadOf(io) => {
                                adaptations.push(TraitAdaptationInfo::InsteadOf {
                                    span: io.span,
                                    trait_name: io
                                        .trait_name
                                        .as_ref()
                                        .map(|t| self.resolve_class_name(t.name, None)),
                                    method: io.method.name.to_string(),
                                    instead_of: io
                                        .instead_of
                                        .iter()
                                        .map(|t| self.resolve_class_name(t.name, None))
                                        .collect(),
                                });
                            }
                            TraitAdaptation::Alias(al) => {
                                adaptations.push(TraitAdaptationInfo::Alias {
                                    span: al.span,
                                    trait_name: al
                                        .trait_name
                                        .as_ref()
                                        .map(|t| self.resolve_class_name(t.name, None)),
                                    method: al.method.name.to_string(),
                                    visibility: al.visibility,
                                    alias: al.alias.as_ref().map(|a| a.name.to_string()),
                                });
                            }
                        }
                    }
                    trait_uses.push(TraitUseInfo {
                        traits: use_traits,
                        adaptations,
                        span: member.span,
                    });
                }
            }
        }

        Ok(ClassTypeInfo {
            name: trait_name.to_string(),
            is_abstract: false,
            is_final: false,
            is_readonly: false,
            is_static_only: false,
            is_shared: false,
            extends: None,
            implements: Vec::new(),
            traits,
            trait_uses,
            properties,
            constants,
            methods,
            span: tr.span,
        })
    }

    fn build_enum_info(&self, enm: &EnumDecl<'_>) -> Result<EnumTypeInfo, TypeError> {
        let enum_name = enm.name.name;
        let backing_type = if let Some(ref hint) = enm.backing_type {
            let ty = self.resolve_type_hint(hint, Some(enum_name))?;
            if !matches!(ty, RhpType::Int | RhpType::String) {
                return Err(TypeError::new(
                    TypeErrorKind::InvalidTypeAnnotation {
                        type_name: ty.to_string(),
                        reason: "backed enum type must be 'int' or 'string'".to_string(),
                    },
                    hint.span,
                ));
            }
            Some(ty)
        } else {
            None
        };

        let mut methods = HashMap::default();
        for m in &enm.methods {
            let display_name = format!("{}::{}", enum_name, m.function.name.name);
            let sig = self.build_function_signature(
                &m.function,
                "enum method",
                &display_name,
                Some(enum_name),
                m.visibility,
                m.is_static,
                m.is_abstract,
                m.is_final,
                false,
            )?;
            methods.insert(m.function.name.name.to_string(), sig);
        }

        // Built-in synthetic enum method: cases() -> List<Enum>
        if !methods.contains_key("cases") {
            methods.insert(
                "cases".to_string(),
                FunctionSignature {
                    name: "cases".to_string(),
                    params: vec![],
                    return_type: RhpType::Collection(CollectionSubtype::List(Box::new(RhpType::Class(
                        enum_name.to_string(),
                    )))),
                    is_async: false,
                    is_static: true,
                    is_abstract: false,
                    is_final: false,
                    is_override: false,
                    visibility: Visibility::Public,
                    span: enm.span,
                    contract: None,
                },
            );
        }

        // Built-in synthetic backed enum methods: from($value), tryFrom($value)
        if let Some(ref b_ty) = backing_type {
            if !methods.contains_key("from") {
                methods.insert(
                    "from".to_string(),
                    FunctionSignature {
                        name: "from".to_string(),
                        params: vec![ParamSignature {
                            name: "value".to_string(),
                            rhp_type: b_ty.clone(),
                            has_default: false,
                            is_variadic: false,
                            is_reference: false,
                            span: enm.span,
                        }],
                        return_type: RhpType::Class(enum_name.to_string()),
                        is_async: false,
                        is_static: true,
                        is_abstract: false,
                        is_final: false,
                        is_override: false,
                        visibility: Visibility::Public,
                        span: enm.span,
                        contract: None,
                    },
                );
            }
            if !methods.contains_key("tryFrom") {
                methods.insert(
                    "tryFrom".to_string(),
                    FunctionSignature {
                        name: "tryFrom".to_string(),
                        params: vec![ParamSignature {
                            name: "value".to_string(),
                            rhp_type: RhpType::Nullable(Box::new(b_ty.clone())),
                            has_default: false,
                            is_variadic: false,
                            is_reference: false,
                            span: enm.span,
                        }],
                        return_type: RhpType::Nullable(Box::new(RhpType::Class(enum_name.to_string()))),
                        is_async: false,
                        is_static: true,
                        is_abstract: false,
                        is_final: false,
                        is_override: false,
                        visibility: Visibility::Public,
                        span: enm.span,
                        contract: None,
                    },
                );
            }
        }

        let mut properties = HashMap::default();
        properties.insert(
            "name".to_string(),
            PropertyTypeInfo {
                name: "name".to_string(),
                rhp_type: RhpType::String,
                visibility: Visibility::Public,
                is_static: false,
                is_readonly: true,
                has_default: true,
                span: enm.span,
            },
        );
        if let Some(ref b_ty) = backing_type {
            properties.insert(
                "value".to_string(),
                PropertyTypeInfo {
                    name: "value".to_string(),
                    rhp_type: b_ty.clone(),
                    visibility: Visibility::Public,
                    is_static: false,
                    is_readonly: true,
                    has_default: true,
                    span: enm.span,
                },
            );
        }

        Ok(EnumTypeInfo {
            name: enum_name.to_string(),
            backing_type,
            implements: enm.implements.iter().map(|i| self.resolve_class_name(i.name, None)).collect(),
            cases: enm.cases.iter().map(|c| c.name.name.to_string()).collect(),
            methods,
            properties,
            span: enm.span,
        })
    }

    fn build_struct_info(&self, st: &crate::ast::stmt::StructDecl<'_>) -> Result<crate::type_system::types::StructTypeInfo, TypeError> {
        use crate::type_system::contracts::{is_contract_type_refinement, ContractTypeInfo};
        use crate::type_system::types::{StructFieldTypeInfo, StructTypeInfo};

        let struct_name = if let Some(ref ns) = self.current_namespace {
            format!("{}\\{}", ns, st.name.name)
        } else {
            st.name.name.to_string()
        };

        let mut fields = Vec::with_capacity(st.fields.len());
        let mut field_indices = HashMap::with_capacity_and_hasher(st.fields.len(), crate::collections::FxBuildHasher);

        for (slot_index, f) in st.fields.iter().enumerate() {
            let fname = f.name.name.to_string();
            if field_indices.contains_key(&fname) {
                return Err(TypeError::new(
                    TypeErrorKind::Custom {
                        message: format!(
                            "Duplicate field '{}' in struct '{}'.",
                            fname, struct_name
                        ),
                    },
                    f.span,
                ));
            }
            let ty = self.resolve_type_hint(&f.type_hint, None)?;
            let is_optional = matches!(ty, RhpType::Nullable(_) | RhpType::Mixed | RhpType::Null);
            field_indices.insert(fname.clone(), slot_index);
            fields.push(StructFieldTypeInfo {
                name: fname,
                ty,
                is_optional,
                slot_index,
                span: f.span,
            });
        }

        if let Some(ref contract) = st.contract {
            for (prop_ident, prop_ty, prop_span) in contract.props() {
                let Some(&idx) = field_indices.get(prop_ident.name) else {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Struct #prop".to_string(),
                            message: format!(
                                "`#prop {}` does not match any field on struct '{}'.",
                                prop_ident.name, struct_name
                            ),
                        },
                        prop_span,
                    ));
                };
                let c_info = ContractTypeInfo::from_ast(prop_ty, &|n| self.resolve_class_name(n, None));
                if !is_contract_type_refinement(&c_info, &fields[idx].ty, &self.result.hierarchy) {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Struct #prop".to_string(),
                            message: format!(
                                "`#prop {}: {}` is not a valid refinement of field type `{}` on struct '{}'.",
                                prop_ident.name, c_info, fields[idx].ty, struct_name
                            ),
                        },
                        prop_span,
                    ));
                }
            }
        }

        let next_id = self
            .result
            .hierarchy
            .structs
            .values()
            .map(|s| s.id + 1)
            .max()
            .unwrap_or(0);

        Ok(StructTypeInfo {
            id: next_id,
            name: struct_name,
            fields,
            field_indices,
            span: st.span,
        })
    }

    fn check_struct_fields_init(
        &mut self,
        struct_info: &crate::type_system::types::StructTypeInfo,
        provided: Vec<(&str, Span, &Expr<'_>)>,
        env: &mut TypeEnvironment,
        ctx: Option<&CallableContext>,
        span: Span,
    ) -> Result<RhpType, TypeError> {
        let mut seen = vec![false; struct_info.fields.len()];
        for (field_name, field_span, val_expr) in provided {
            let Some(&slot) = struct_info.field_indices.get(field_name) else {
                return Err(TypeError::new(
                    TypeErrorKind::Custom {
                        message: format!(
                            "Unknown field '{}' in initialization of struct '{}'.",
                            field_name, struct_info.name
                        ),
                    },
                    field_span,
                ));
            };
            if seen[slot] {
                return Err(TypeError::new(
                    TypeErrorKind::Custom {
                        message: format!(
                            "Duplicate field '{}' in initialization of struct '{}'.",
                            field_name, struct_info.name
                        ),
                    },
                    field_span,
                ));
            }
            seen[slot] = true;
            let expected_field_ty = struct_info.fields[slot].ty.clone();
            let actual_ty =
                self.infer_expr_with_expected(val_expr, env, ctx, None, Some(&expected_field_ty))?;
            if !actual_ty.is_assignable_to(&expected_field_ty, Some(&self.result.hierarchy)) {
                return Err(TypeError::new(
                    TypeErrorKind::Custom {
                        message: format!(
                            "Type mismatch for field '{}' of struct '{}': expected {}, got {}.",
                            field_name, struct_info.name, expected_field_ty, actual_ty
                        ),
                    },
                    val_expr.span,
                ));
            }
        }

        let missing: Vec<&str> = struct_info
            .fields
            .iter()
            .enumerate()
            .filter(|(i, f)| !seen[*i] && !f.is_optional)
            .map(|(_, f)| f.name.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(TypeError::new(
                TypeErrorKind::Custom {
                    message: format!(
                        "Missing required field(s) [{}] in initialization of struct '{}'.",
                        missing.join(", "),
                        struct_info.name
                    ),
                },
                span,
            ));
        }

        Ok(RhpType::Class(struct_info.name.clone()))
    }

    fn build_class_info(&self, cls: &ClassDecl<'_>) -> Result<ClassTypeInfo, TypeError> {
        let class_name = cls.name.name;
        let mut properties = HashMap::default();
        let mut constants = HashMap::default();
        let mut methods = HashMap::default();
        let mut traits = Vec::new();
        let mut trait_uses = Vec::new();

        for member in &cls.members {
            match &member.kind {
                ClassMemberKind::Property(prop) => {
                    if cls.modifiers.is_shared {
                        if let Some(ref def_expr) = prop.default {
                            let is_non_static_closure = match &def_expr.kind {
                                ExprKind::Closure { is_static, .. } => !*is_static,
                                ExprKind::ArrowFunction { .. } => true,
                                _ => false,
                            };
                            if is_non_static_closure {
                                return Err(TypeError::new(
                                    TypeErrorKind::SharedFieldClosureCaptureForbidden {
                                        shared_class: class_name.to_string(),
                                        property: prop.name.name.strip_prefix('$').unwrap_or(prop.name.name).to_string(),
                                    },
                                    def_expr.span,
                                ));
                            }
                        }
                    }
                    let prop_info = self.build_property_info(prop, class_name, member.span)?;
                    properties.insert(prop.name.name.to_string(), prop_info);
                }
                ClassMemberKind::Method(m) => {
                    let display_name = format!("{}::{}", class_name, m.function.name.name);
                    let sig = self.build_function_signature(
                        &m.function,
                        "method",
                        &display_name,
                        Some(class_name),
                        m.visibility,
                        m.is_static,
                        m.is_abstract,
                        m.is_final,
                        m.is_override,
                    )?;

                    // Handle constructor property promotion (`public readonly string $name` in `__construct`)
                    if m.function.name.name == "__construct" {
                        for (idx, param) in m.function.params.iter().enumerate() {
                            if let Some(vis) = param.visibility {
                                if cls.modifiers.is_shared {
                                    if let Some(ref def_expr) = param.default_value {
                                        let is_non_static_closure = match &def_expr.kind {
                                            ExprKind::Closure { is_static, .. } => !*is_static,
                                            ExprKind::ArrowFunction { .. } => true,
                                            _ => false,
                                        };
                                        if is_non_static_closure {
                                            return Err(TypeError::new(
                                                TypeErrorKind::SharedFieldClosureCaptureForbidden {
                                                    shared_class: class_name.to_string(),
                                                    property: param.name.name.strip_prefix('$').unwrap_or(param.name.name).to_string(),
                                                },
                                                def_expr.span,
                                            ));
                                        }
                                    }
                                }
                                let promoted_type = sig.params[idx].rhp_type.clone();
                                properties.insert(
                                    param.name.name.to_string(),
                                    PropertyTypeInfo {
                                        name: param.name.name.to_string(),
                                        rhp_type: promoted_type,
                                        visibility: vis,
                                        is_static: false,
                                        is_readonly: param.is_readonly || cls.modifiers.is_readonly,
                                        has_default: param.default_value.is_some(),
                                        span: param.span,
                                    },
                                );
                            }
                        }
                    }

                    methods.insert(m.function.name.name.to_string(), sig);
                }
                ClassMemberKind::Constant(c) => {
                    constants.insert(c.name.name.to_string(), RhpType::Mixed);
                }
                ClassMemberKind::TraitUse(tu) => {
                    let mut use_traits = Vec::new();
                    for t in &tu.traits {
                        let resolved = self.resolve_class_name(t.name, None);
                        use_traits.push(resolved.clone());
                        traits.push(resolved);
                    }
                    let mut adaptations = Vec::new();
                    for adapt in &tu.adaptations {
                        match adapt {
                            TraitAdaptation::InsteadOf(io) => {
                                adaptations.push(TraitAdaptationInfo::InsteadOf {
                                    span: io.span,
                                    trait_name: io
                                        .trait_name
                                        .as_ref()
                                        .map(|t| self.resolve_class_name(t.name, None)),
                                    method: io.method.name.to_string(),
                                    instead_of: io
                                        .instead_of
                                        .iter()
                                        .map(|t| self.resolve_class_name(t.name, None))
                                        .collect(),
                                });
                            }
                            TraitAdaptation::Alias(al) => {
                                adaptations.push(TraitAdaptationInfo::Alias {
                                    span: al.span,
                                    trait_name: al
                                        .trait_name
                                        .as_ref()
                                        .map(|t| self.resolve_class_name(t.name, None)),
                                    method: al.method.name.to_string(),
                                    visibility: al.visibility,
                                    alias: al.alias.as_ref().map(|a| a.name.to_string()),
                                });
                            }
                        }
                    }
                    trait_uses.push(TraitUseInfo {
                        traits: use_traits,
                        adaptations,
                        span: member.span,
                    });
                }
            }
        }

        Ok(ClassTypeInfo {
            name: class_name.to_string(),
            is_abstract: cls.modifiers.is_abstract,
            is_final: cls.modifiers.is_final,
            is_readonly: cls.modifiers.is_readonly,
            is_static_only: cls.modifiers.is_static_only,
            is_shared: cls.modifiers.is_shared,
            extends: cls.extends.as_ref().map(|e| self.resolve_class_name(e.name, None)),
            implements: cls.implements.iter().map(|i| self.resolve_class_name(i.name, None)).collect(),
            traits,
            trait_uses,
            properties,
            constants,
            methods,
            span: cls.span,
        })
    }

    fn build_property_info(
        &self,
        prop: &PropertyDecl<'_>,
        class_name: &str,
        span: Span,
    ) -> Result<PropertyTypeInfo, TypeError> {
        let rhp_type = if let Some(ref hint) = prop.type_hint {
            let resolved = self.resolve_type_hint(hint, Some(class_name))?;
            if matches!(
                resolved,
                RhpType::Void | RhpType::Never | RhpType::Callable { .. }
            ) {
                return Err(TypeError::new(
                    TypeErrorKind::InvalidTypeAnnotation {
                        type_name: resolved.to_string(),
                        reason: format!(
                            "property '{}::{}' cannot have type '{}'",
                            class_name, prop.name.name, resolved
                        ),
                    },
                    hint.span,
                ));
            }
            resolved
        } else {
            RhpType::Dynamic
        };

        Ok(PropertyTypeInfo {
            name: prop.name.name.to_string(),
            rhp_type,
            visibility: prop.visibility,
            is_static: prop.is_static,
            is_readonly: prop.is_readonly,
            has_default: prop.default.is_some(),
            span,
        })
    }

    /// Compose used traits into declared traits and classes, resolving conflict adaptation rules (`insteadof`, `as`).
    fn compose_and_validate_traits(&mut self) -> Result<(), TypeError> {
        // Step 1: Compose traits that use other traits
        let trait_names: Vec<String> = self.result.hierarchy.traits.keys().cloned().collect();
        for tr_name in &trait_names {
            let mut tr_info = self.result.hierarchy.traits.get(tr_name).unwrap().clone();
            if !tr_info.traits.is_empty() {
                Self::compose_traits_into_type_info(tr_name, &mut tr_info, &self.result.hierarchy.traits)?;
                self.result.hierarchy.traits.insert(tr_name.clone(), tr_info);
            }
        }

        // Step 2: Compose traits into declared classes
        let class_names: Vec<String> = self.result.hierarchy.classes.keys().cloned().collect();
        for cls_name in &class_names {
            let mut cls_info = self.result.hierarchy.classes.get(cls_name).unwrap().clone();
            if !cls_info.traits.is_empty() {
                Self::compose_traits_into_type_info(cls_name, &mut cls_info, &self.result.hierarchy.traits)?;
                self.result.hierarchy.classes.insert(cls_name.clone(), cls_info);
            }
        }

        Ok(())
    }

    fn compose_traits_into_type_info(
        target_name: &str,
        target_info: &mut ClassTypeInfo,
        all_traits: &HashMap<String, ClassTypeInfo>,
    ) -> Result<(), TypeError> {
        // 1. Validate used traits exist
        for tr_name in &target_info.traits {
            let clean = tr_name.strip_prefix('\\').unwrap_or(tr_name);
            if !all_traits.contains_key(clean) && !all_traits.contains_key(tr_name) {
                return Err(TypeError::new(
                    TypeErrorKind::TraitAdaptationError {
                        class_name: target_name.to_string(),
                        reason: format!("Trait '{}' not found", tr_name),
                    },
                    target_info.span,
                ));
            }
        }

        let find_trait = |name: &str| -> Option<&ClassTypeInfo> {
            let clean = name.strip_prefix('\\').unwrap_or(name);
            all_traits.get(clean).or_else(|| all_traits.get(name))
        };

        let trait_matches = |t1: &str, t2: &str| -> bool {
            let c1 = t1.strip_prefix('\\').unwrap_or(t1);
            let c2 = t2.strip_prefix('\\').unwrap_or(t2);
            c1 == c2 || c1.ends_with(&format!("\\{}", c2)) || c2.ends_with(&format!("\\{}", c1))
        };

        // 2. Validate adaptations
        for use_decl in &target_info.trait_uses {
            for adapt in &use_decl.adaptations {
                match adapt {
                    TraitAdaptationInfo::InsteadOf { span, trait_name, method, instead_of } => {
                        if let Some(tn) = trait_name {
                            if !target_info.traits.iter().any(|t| trait_matches(t, tn)) {
                                return Err(TypeError::new(
                                    TypeErrorKind::TraitAdaptationError {
                                        class_name: target_name.to_string(),
                                        reason: format!("Trait '{}' is not used by '{}'", tn, target_name),
                                    },
                                    *span,
                                ));
                            }
                            let tn_info = find_trait(tn).unwrap();
                            if !tn_info.methods.contains_key(method) {
                                return Err(TypeError::new(
                                    TypeErrorKind::TraitAdaptationError {
                                        class_name: target_name.to_string(),
                                        reason: format!("Trait method '{}::{}' does not exist", tn, method),
                                    },
                                    *span,
                                ));
                            }
                        }

                        for ex in instead_of {
                            if !target_info.traits.iter().any(|t| trait_matches(t, ex)) {
                                return Err(TypeError::new(
                                    TypeErrorKind::TraitAdaptationError {
                                        class_name: target_name.to_string(),
                                        reason: format!("Trait '{}' is not used by '{}'", ex, target_name),
                                    },
                                    *span,
                                ));
                            }
                            if let Some(tn) = trait_name {
                                if trait_matches(tn, ex) {
                                    return Err(TypeError::new(
                                        TypeErrorKind::TraitAdaptationError {
                                            class_name: target_name.to_string(),
                                            reason: format!("Cannot exclude trait '{}' from itself in insteadof rule", ex),
                                        },
                                        *span,
                                    ));
                                }
                            }
                            let ex_info = find_trait(ex).unwrap();
                            if !ex_info.methods.contains_key(method) {
                                return Err(TypeError::new(
                                    TypeErrorKind::TraitAdaptationError {
                                        class_name: target_name.to_string(),
                                        reason: format!("Trait method '{}::{}' does not exist", ex, method),
                                    },
                                    *span,
                                ));
                            }
                        }
                    }
                    TraitAdaptationInfo::Alias { span, trait_name, method, visibility: _, alias: _ } => {
                        if let Some(tn) = trait_name {
                            if !target_info.traits.iter().any(|t| trait_matches(t, tn)) {
                                return Err(TypeError::new(
                                    TypeErrorKind::TraitAdaptationError {
                                        class_name: target_name.to_string(),
                                        reason: format!("Trait '{}' is not used by '{}'", tn, target_name),
                                    },
                                    *span,
                                ));
                            }
                            let tn_info = find_trait(tn).unwrap();
                            if !tn_info.methods.contains_key(method) {
                                return Err(TypeError::new(
                                    TypeErrorKind::TraitAdaptationError {
                                        class_name: target_name.to_string(),
                                        reason: format!("Trait method '{}::{}' does not exist", tn, method),
                                    },
                                    *span,
                                ));
                            }
                        } else {
                            let matches_count = target_info
                                .traits
                                .iter()
                                .filter(|t| find_trait(t).map(|ti| ti.methods.contains_key(method)).unwrap_or(false))
                                .count();
                            if matches_count == 0 {
                                return Err(TypeError::new(
                                    TypeErrorKind::TraitAdaptationError {
                                        class_name: target_name.to_string(),
                                        reason: format!("Trait method '{}' does not exist on any used traits", method),
                                    },
                                    *span,
                                ));
                            }
                            if matches_count > 1 {
                                return Err(TypeError::new(
                                    TypeErrorKind::TraitAdaptationError {
                                        class_name: target_name.to_string(),
                                        reason: format!("An alias rule for method '{}' is ambiguous; specify the trait explicitly (e.g. 'TraitName::{} as ...')", method, method),
                                    },
                                    *span,
                                ));
                            }
                        }
                    }
                }
            }
        }

        // 3. Collect candidates for each method provided by used traits
        let mut candidates_map: HashMap<String, Vec<(String, FunctionSignature)>> = HashMap::default();
        for tr_name in &target_info.traits {
            if let Some(tr_info) = find_trait(tr_name) {
                for (m_name, sig) in &tr_info.methods {
                    candidates_map
                        .entry(m_name.clone())
                        .or_default()
                        .push((tr_name.clone(), sig.clone()));
                }
            }
        }

        // 4. Resolve collisions and compose methods
        for (m_name, mut candidates) in candidates_map {
            // Class/trait's own method takes precedence
            if target_info.methods.contains_key(&m_name) {
                continue;
            }

            if candidates.len() > 1 {
                // Apply insteadof exclusions
                for use_decl in &target_info.trait_uses {
                    for adapt in &use_decl.adaptations {
                        if let TraitAdaptationInfo::InsteadOf { method, instead_of, .. } = adapt {
                            if method == &m_name {
                                for ex in instead_of {
                                    candidates.retain(|(t, _)| !trait_matches(t, ex));
                                }
                            }
                        }
                    }
                }

                if candidates.len() == 1 {
                    let (_, sig) = candidates.remove(0);
                    target_info.methods.insert(m_name, sig);
                } else if candidates.len() > 1 {
                    return Err(TypeError::new(
                        TypeErrorKind::TraitMethodCollision {
                            class_name: target_name.to_string(),
                            trait_name: candidates[0].0.clone(),
                            conflicting_trait: candidates[1].0.clone(),
                            method_name: m_name,
                        },
                        target_info.span,
                    ));
                } else {
                    return Err(TypeError::new(
                        TypeErrorKind::TraitAdaptationError {
                            class_name: target_name.to_string(),
                            reason: format!("All traits providing method '{}' were excluded via insteadof", m_name),
                        },
                        target_info.span,
                    ));
                }
            } else if candidates.len() == 1 {
                let (_, sig) = candidates.remove(0);
                target_info.methods.insert(m_name, sig);
            }
        }

        // 5. Apply alias and visibility adaptations
        for use_decl in &target_info.trait_uses {
            for adapt in &use_decl.adaptations {
                if let TraitAdaptationInfo::Alias { trait_name, method, visibility, alias, .. } = adapt {
                    let orig_sig = if let Some(tn) = trait_name {
                        find_trait(tn).and_then(|ti| ti.methods.get(method)).cloned()
                    } else {
                        target_info
                            .traits
                            .iter()
                            .find_map(|t| find_trait(t).and_then(|ti| ti.methods.get(method)))
                            .cloned()
                    };

                    if let Some(orig) = orig_sig {
                        if let Some(alias_name) = alias {
                            let mut alias_sig = orig.clone();
                            alias_sig.name = format!("{}::{}", target_name, alias_name);
                            if let Some(vis) = visibility {
                                alias_sig.visibility = *vis;
                            }
                            target_info.methods.insert(alias_name.clone(), alias_sig);
                        } else if let Some(vis) = visibility {
                            // Visibility change on existing method
                            if let Some(m_sig) = target_info.methods.get_mut(method) {
                                m_sig.visibility = *vis;
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn is_concurrency_primitive_type(ty: &RhpType) -> bool {
        let base = ty.non_null_type();
        let name = match &base {
            RhpType::Class(n) => n.as_str(),
            _ => return false,
        };
        let clean = name.strip_prefix('\\').unwrap_or(name);
        let short_name = clean.rsplit('\\').next().unwrap_or(clean);
        matches!(
            short_name,
            "Atomic"
                | "AtomicInt"
                | "AtomicFloat"
                | "AtomicBool"
                | "Pool"
                | "ConnectionPool"
                | "Channel"
                | "Lock"
                | "Mutex"
        ) || short_name.starts_with("Atomic")
            || short_name.starts_with("Pool")
            || short_name.starts_with("Channel")
            || short_name.starts_with("Lock")
            || short_name.starts_with("Mutex")
    }

    fn is_scoped_service_type(ty: &RhpType) -> Option<String> {
        let base = ty.non_null_type();
        let name = match &base {
            RhpType::Class(n) => n.as_str(),
            _ => return None,
        };
        let clean = name.strip_prefix('\\').unwrap_or(name);
        let short_name = clean.rsplit('\\').next().unwrap_or(clean);
        let is_scoped = matches!(
            short_name,
            "Request"
                | "ServerRequest"
                | "ServerRequestInterface"
                | "RequestInterface"
                | "Response"
                | "ResponseInterface"
                | "Container"
                | "ContainerInterface"
                | "Application"
                | "Session"
                | "WorkerRequest"
        );
        if is_scoped {
            Some(short_name.to_string())
        } else {
            None
        }
    }

    /// Validate inheritance (`extends`) and interface (`implements`) boundary contracts across all declared classes.
    fn validate_hierarchy_contracts(&self) -> Result<(), TypeError> {
        let hierarchy = &self.result.hierarchy;

        for (class_name, class_info) in &hierarchy.classes {
            // 1. Validate parent class overrides (`extends`)
            if let Some(ref parent_name) = class_info.extends {
                if is_static_facade(parent_name) || is_static_only(parent_name) {
                    return Err(TypeError::new(
                        TypeErrorKind::StaticFacadeInheritanceForbidden {
                            class_name: parent_name.clone(),
                        },
                        class_info.span,
                    ));
                }

                if let Some(parent_info) = hierarchy.classes.get(parent_name) {
                    if parent_info.is_shared && !class_info.is_shared {
                        return Err(TypeError::new(
                            TypeErrorKind::NonSharedExtendsSharedForbidden {
                                class_name: class_name.clone(),
                                parent_name: parent_name.clone(),
                            },
                            class_info.span,
                        ));
                    }

                    if class_info.is_shared && !parent_info.is_shared {
                        let mut curr_p = Some(parent_name.clone());
                        while let Some(ref p_n) = curr_p {
                            if let Some(p_i) = hierarchy.classes.get(p_n) {
                                for (prop_name, prop_info) in &p_i.properties {
                                    if !prop_info.is_static && !prop_info.is_readonly {
                                        return Err(TypeError::new(
                                            TypeErrorKind::SharedClassInheritedMutablePropertyForbidden {
                                                shared_class: class_name.clone(),
                                                parent_class: p_n.clone(),
                                                property: prop_name.strip_prefix('$').unwrap_or(prop_name).to_string(),
                                            },
                                            class_info.span,
                                        ));
                                    }
                                }
                                curr_p = p_i.extends.clone();
                            } else {
                                break;
                            }
                        }
                    }

                    if parent_info.is_static_only {
                        return Err(TypeError::new(
                            TypeErrorKind::StaticFacadeInheritanceForbidden {
                                class_name: parent_name.clone(),
                            },
                            class_info.span,
                        ));
                    }

                    if parent_info.is_final {
                        return Err(TypeError::new(
                            TypeErrorKind::MethodOverrideContractViolation {
                                class_name: class_name.clone(),
                                parent_name: parent_name.clone(),
                                method_name: "<class>".to_string(),
                                reason: format!("cannot extend final class '{}'", parent_name),
                            },
                            class_info.span,
                        ));
                    }

                    for (method_name, child_sig) in &class_info.methods {
                        if method_name == "__construct" || method_name == "__destruct" {
                            continue;
                        }
                        let parent_method = hierarchy.lookup_method(parent_name, method_name)
                            .or_else(|| {
                                class_info.implements.iter().find_map(|iface| hierarchy.lookup_method(iface, method_name))
                            });

                        if child_sig.is_override && parent_method.is_none() {
                            return Err(TypeError::new(
                                TypeErrorKind::MethodOverrideContractViolation {
                                    class_name: class_name.clone(),
                                    parent_name: parent_name.clone(),
                                    method_name: method_name.clone(),
                                    reason: format!(
                                        "method '{}::{}()' has '#[Override]' attribute but no matching parent or interface method was found",
                                        class_name, method_name
                                    ),
                                },
                                child_sig.span,
                            ));
                        }

                        if let Some(parent_sig) = parent_method {
                            if parent_sig.is_final {
                                return Err(TypeError::new(
                                    TypeErrorKind::MethodOverrideContractViolation {
                                        class_name: class_name.clone(),
                                        parent_name: parent_name.clone(),
                                        method_name: method_name.clone(),
                                        reason: format!(
                                            "cannot override final method '{}::{}'",
                                            parent_name, method_name
                                        ),
                                    },
                                    child_sig.span,
                                ));
                            }

                            self.verify_signature_compatibility(
                                child_sig,
                                parent_sig,
                                class_name,
                                parent_name,
                                false,
                            )?;
                        }
                    }
                }
            } else {
                for (method_name, child_sig) in &class_info.methods {
                    if child_sig.is_override {
                        let iface_method = class_info
                            .implements
                            .iter()
                            .find_map(|iface| hierarchy.lookup_method(iface, method_name));
                        if iface_method.is_none() {
                            return Err(TypeError::new(
                                TypeErrorKind::MethodOverrideContractViolation {
                                    class_name: class_name.clone(),
                                    parent_name: String::new(),
                                    method_name: method_name.clone(),
                                    reason: format!(
                                        "method '{}::{}()' has '#[Override]' attribute but no matching parent or interface method was found",
                                        class_name, method_name
                                    ),
                                },
                                child_sig.span,
                            ));
                        }
                    }
                }
            }

            // 2. Validate interface implementations (`implements`)
            if !class_info.is_abstract {
                for iface_name in &class_info.implements {
                    self.verify_interface_implementation(class_name, class_info, iface_name)?;
                }

                // 3. Validate abstract methods from parents
                let mut cursor = class_info.extends.clone();
                while let Some(parent_cls) = cursor {
                    if let Some(parent_info) = hierarchy.classes.get(&parent_cls) {
                        for (m_name, p_sig) in &parent_info.methods {
                            if p_sig.is_abstract {
                                let impl_sig = hierarchy.lookup_method(class_name, m_name);
                                if impl_sig.map(|s| s.is_abstract).unwrap_or(true) {
                                    return Err(TypeError::new(
                                        TypeErrorKind::UnimplementedAbstractMethod {
                                            class_name: class_name.clone(),
                                            method_name: m_name.clone(),
                                            declaring_class: parent_cls.clone(),
                                        },
                                        class_info.span,
                                    ));
                                }
                            }
                        }
                        cursor = parent_info.extends.clone();
                    } else {
                        break;
                    }
                }

                // 4. Validate abstract methods from used traits
                for tr_name in &class_info.traits {
                    let clean_tr = tr_name.strip_prefix('\\').unwrap_or(tr_name);
                    if let Some(tr_info) = hierarchy.traits.get(clean_tr).or_else(|| hierarchy.traits.get(tr_name)) {
                        for (m_name, tr_sig) in &tr_info.methods {
                            if tr_sig.is_abstract {
                                let impl_sig = hierarchy.lookup_method(class_name, m_name);
                                if impl_sig.map(|s| s.is_abstract).unwrap_or(true) {
                                    return Err(TypeError::new(
                                        TypeErrorKind::TraitAbstractMethodUnimplemented {
                                            class_name: class_name.clone(),
                                            trait_name: tr_name.clone(),
                                            method_name: m_name.clone(),
                                        },
                                        class_info.span,
                                    ));
                                }
                            }
                        }
                    }
                }
            }

            // 5. Validate shared class deep immutability & constructor injection
            if class_info.is_shared {
                for (prop_name, prop_info) in &class_info.properties {
                    if !prop_info.is_static {
                        if !prop_info.is_readonly {
                            return Err(TypeError::new(
                                TypeErrorKind::SharedClassMutablePropertyForbidden {
                                    shared_class: class_name.clone(),
                                    property: prop_name.strip_prefix('$').unwrap_or(prop_name).to_string(),
                                },
                                prop_info.span,
                            ));
                        }
                    } else {
                        // Static property
                        if !prop_info.is_readonly && !Self::is_concurrency_primitive_type(&prop_info.rhp_type) {
                            return Err(TypeError::new(
                                TypeErrorKind::SharedClassMutableStaticForbidden {
                                    shared_class: class_name.clone(),
                                    property: prop_name.strip_prefix('$').unwrap_or(prop_name).to_string(),
                                },
                                prop_info.span,
                            ));
                        }
                    }
                }

                // Check constructor parameters for request-scoped services
                if let Some(construct_sig) = class_info.methods.get("__construct") {
                    for param in &construct_sig.params {
                        if let Some(service_type) = Self::is_scoped_service_type(&param.rhp_type) {
                            return Err(TypeError::new(
                                TypeErrorKind::SharedClassCapturesScopedService {
                                    shared_class: class_name.clone(),
                                    param: param.name.strip_prefix('$').unwrap_or(&param.name).to_string(),
                                    service_type,
                                },
                                param.span,
                            ));
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn verify_interface_implementation(
        &self,
        class_name: &str,
        class_info: &ClassTypeInfo,
        iface_name: &str,
    ) -> Result<(), TypeError> {
        let clean_iface = iface_name.strip_prefix('\\').unwrap_or(iface_name);
        let hierarchy = &self.result.hierarchy;
        if let Some(iface_info) = hierarchy
            .interfaces
            .get(clean_iface)
            .or_else(|| hierarchy.interfaces.get(iface_name))
        {
            for (method_name, iface_sig) in &iface_info.methods {
                let impl_sig = hierarchy
                    .lookup_method(class_name, method_name)
                    .ok_or_else(|| {
                        TypeError::new(
                            TypeErrorKind::InterfaceContractViolation {
                                class_name: class_name.to_string(),
                                interface_name: iface_name.to_string(),
                                reason: format!("missing required method '{}'", method_name),
                            },
                            class_info.span,
                        )
                    })?;

                self.verify_signature_compatibility(
                    impl_sig,
                    iface_sig,
                    class_name,
                    iface_name,
                    true,
                )?;
            }

            for parent_iface in &iface_info.extends {
                self.verify_interface_implementation(class_name, class_info, parent_iface)?;
            }
        }
        Ok(())
    }

    fn verify_signature_compatibility(
        &self,
        child_sig: &FunctionSignature,
        contract_sig: &FunctionSignature,
        class_name: &str,
        contract_owner: &str,
        is_interface: bool,
    ) -> Result<(), TypeError> {
        let hierarchy = Some(&self.result.hierarchy);

        // Required parameter count must not increase
        if child_sig.min_arity() > contract_sig.min_arity()
            || child_sig.params.len() < contract_sig.params.len()
        {
            let reason = format!(
                "parameter count mismatch: '{}' requires {} parameter(s), but '{}' has {}",
                contract_owner,
                contract_sig.params.len(),
                class_name,
                child_sig.params.len()
            );
            return Err(if is_interface {
                TypeError::new(
                    TypeErrorKind::InterfaceContractViolation {
                        class_name: class_name.to_string(),
                        interface_name: contract_owner.to_string(),
                        reason,
                    },
                    child_sig.span,
                )
            } else {
                TypeError::new(
                    TypeErrorKind::MethodOverrideContractViolation {
                        class_name: class_name.to_string(),
                        parent_name: contract_owner.to_string(),
                        method_name: child_sig.name.clone(),
                        reason,
                    },
                    child_sig.span,
                )
            });
        }

        // Parameter contravariance: contract parameter type must be assignable to child parameter type
        for (idx, contract_param) in contract_sig.params.iter().enumerate() {
            let child_param = &child_sig.params[idx];
            if !contract_param
                .rhp_type
                .is_assignable_to(&child_param.rhp_type, hierarchy)
            {
                let reason = format!(
                    "parameter #{} ('{}') type '{}' is not compatible with contract type '{}'",
                    idx + 1,
                    child_param.name,
                    child_param.rhp_type,
                    contract_param.rhp_type
                );
                return Err(if is_interface {
                    TypeError::new(
                        TypeErrorKind::InterfaceContractViolation {
                            class_name: class_name.to_string(),
                            interface_name: contract_owner.to_string(),
                            reason,
                        },
                        child_param.span,
                    )
                } else {
                    TypeError::new(
                        TypeErrorKind::MethodOverrideContractViolation {
                            class_name: class_name.to_string(),
                            parent_name: contract_owner.to_string(),
                            method_name: child_sig.name.clone(),
                            reason,
                        },
                        child_param.span,
                    )
                });
            }
        }

        // Return type covariance: child return type must be assignable to contract return type
        let return_compat = (is_interface && matches!(child_sig.return_type, RhpType::Mixed | RhpType::Dynamic))
            || child_sig
                .return_type
                .is_assignable_to(&contract_sig.return_type, hierarchy);

        if !return_compat {
            let reason = format!(
                "return type '{}' is not compatible with contract return type '{}'",
                child_sig.return_type, contract_sig.return_type
            );
            return Err(if is_interface {
                TypeError::new(
                    TypeErrorKind::InterfaceContractViolation {
                        class_name: class_name.to_string(),
                        interface_name: contract_owner.to_string(),
                        reason,
                    },
                    child_sig.span,
                )
            } else {
                TypeError::new(
                    TypeErrorKind::MethodOverrideContractViolation {
                        class_name: class_name.to_string(),
                        parent_name: contract_owner.to_string(),
                        method_name: child_sig.name.clone(),
                        reason,
                    },
                    child_sig.span,
                )
            });
        }

        self.verify_contract_compatibility(child_sig, contract_sig, class_name, contract_owner, is_interface)?;

        Ok(())
    }

    /// Rule 7: Verify interface/override contract variance:
    /// - params contravariant or equal (`iface_param <: impl_param`)
    /// - return covariant or equal (`impl_ret <: iface_ret`)
    /// - `#throws` a subset (`impl_throws ⊆ iface_throws`)
    fn verify_contract_compatibility(
        &self,
        child_sig: &FunctionSignature,
        contract_sig: &FunctionSignature,
        class_name: &str,
        contract_owner: &str,
        is_interface: bool,
    ) -> Result<(), TypeError> {
        use crate::type_system::contracts::{is_contract_type_subtype, ContractThrowsInfo};

        let Some(ref iface_c) = contract_sig.contract else {
            return Ok(());
        };
        let hierarchy = &self.result.hierarchy;

        let Some(ref impl_c) = child_sig.contract else {
            return Err(TypeError::new(
                TypeErrorKind::ContractViolation {
                    rule: "Rule 7: Interface Contract".to_string(),
                    message: format!(
                        "Method '{}::{}()' implements '{}::{}()' which has a `#` contract, so the implementing method must also declare a compatible contract.",
                        class_name, child_sig.name, contract_owner, contract_sig.name
                    ),
                },
                child_sig.span,
            )
            .with_secondary_label(
                iface_c.span,
                format!(
                    "{} contract declared on '{}::{}()'",
                    if is_interface { "Interface" } else { "Parent" },
                    contract_owner,
                    contract_sig.name
                ),
            ));
        };

        // 1. Parameter contravariance: iface_param <: impl_param
        for (idx, iface_p) in iface_c.params.iter().enumerate() {
            if let Some(impl_p) = impl_c.params.get(idx) {
                if !is_contract_type_subtype(&iface_p.ty, &impl_p.ty, hierarchy) {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Rule 7: Interface Contract".to_string(),
                            message: format!(
                                "Parameter '{}' contract '{}' in '{}::{}()' is not contravariant with interface contract '{}'",
                                impl_p.name, impl_p.ty, class_name, child_sig.name, iface_p.ty
                            ),
                        },
                        impl_p.span,
                    )
                    .with_secondary_label(iface_p.span, "Interface `#param` contract declared here"));
                }
            }
        }

        // 2. Return covariance: impl_ret <: iface_ret
        if let Some((ref iface_ret, iface_ret_span)) = iface_c.returns {
            match &impl_c.returns {
                Some((impl_ret, impl_ret_span)) => {
                    if !is_contract_type_subtype(impl_ret, iface_ret, hierarchy) {
                        return Err(TypeError::new(
                            TypeErrorKind::ContractViolation {
                                rule: "Rule 7: Interface Contract".to_string(),
                                message: format!(
                                    "Return contract '{}' in '{}::{}()' is not covariant with interface contract '{}'",
                                    impl_ret, class_name, child_sig.name, iface_ret
                                ),
                            },
                            *impl_ret_span,
                        )
                        .with_secondary_label(iface_ret_span, "Interface `#returns` contract declared here"));
                    }
                }
                None => {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Rule 7: Interface Contract".to_string(),
                            message: format!(
                                "Method '{}::{}()' must declare `#returns` compatible with interface `#returns {}`",
                                class_name, child_sig.name, iface_ret
                            ),
                        },
                        impl_c.span,
                    )
                    .with_secondary_label(iface_ret_span, "Interface `#returns` contract declared here"));
                }
            }
        }

        // 3. `#throws` subset: impl_throws ⊆ iface_throws
        if let Some(ref iface_throws) = iface_c.throws {
            match (iface_throws, &impl_c.throws) {
                (ContractThrowsInfo::None(iface_t_span), Some(ContractThrowsInfo::None(_))) => {
                    let _ = iface_t_span;
                }
                (ContractThrowsInfo::None(iface_t_span), Some(ContractThrowsInfo::Classes(impl_excs))) => {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Rule 7: Interface Contract".to_string(),
                            message: format!(
                                "Method '{}::{}()' declares `#throws {}` which violates interface `#throws none`",
                                class_name, child_sig.name, impl_excs[0].0
                            ),
                        },
                        impl_excs[0].1,
                    )
                    .with_secondary_label(*iface_t_span, "Interface `#throws none` declared here"));
                }
                (ContractThrowsInfo::None(iface_t_span), None) => {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Rule 7: Interface Contract".to_string(),
                            message: format!(
                                "Method '{}::{}()' omits `#throws`, which is not a subset of interface `#throws none`",
                                class_name, child_sig.name
                            ),
                        },
                        impl_c.span,
                    )
                    .with_secondary_label(*iface_t_span, "Interface `#throws none` declared here"));
                }
                (ContractThrowsInfo::Classes(_), Some(ContractThrowsInfo::None(_))) => {
                    // Empty set is a subset of any set.
                }
                (ContractThrowsInfo::Classes(iface_excs), Some(ContractThrowsInfo::Classes(impl_excs))) => {
                    for (impl_exc, impl_exc_span) in impl_excs {
                        let covered = iface_excs.iter().any(|(iface_exc, _)| {
                            impl_exc == iface_exc || hierarchy.is_subtype_of(impl_exc, iface_exc)
                        });
                        if !covered {
                            return Err(TypeError::new(
                                TypeErrorKind::ContractViolation {
                                    rule: "Rule 7: Interface Contract".to_string(),
                                    message: format!(
                                        "Method '{}::{}()' declares `#throws {}` which is not a subset of interface `#throws`",
                                        class_name, child_sig.name, impl_exc
                                    ),
                                },
                                *impl_exc_span,
                            )
                            .with_secondary_label(iface_excs[0].1, "Interface `#throws` declared here"));
                        }
                    }
                }
                (ContractThrowsInfo::Classes(iface_excs), None) => {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Rule 7: Interface Contract".to_string(),
                            message: format!(
                                "Method '{}::{}()' omits `#throws`, which is not a subset of interface `#throws`",
                                class_name, child_sig.name
                            ),
                        },
                        impl_c.span,
                    )
                    .with_secondary_label(iface_excs[0].1, "Interface `#throws` declared here"));
                }
            }
        }

        // 4. `#pure` / `#effects` subset: impl_effects ⊆ iface_effects
        if let Some(ref iface_eff) = iface_c.effects {
            use crate::type_system::contracts::ContractEffectsInfo;
            match (iface_eff, &impl_c.effects) {
                (ContractEffectsInfo::Pure(_iface_e_span), Some(ContractEffectsInfo::Pure(_))) => {}
                (ContractEffectsInfo::Pure(iface_e_span), Some(ContractEffectsInfo::Effects(impl_effs))) => {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Rule 7: Interface Contract".to_string(),
                            message: format!(
                                "Method '{}::{}()' declares `#effects(...)` which violates interface `#pure`",
                                class_name, child_sig.name
                            ),
                        },
                        impl_effs[0].1,
                    )
                    .with_secondary_label(*iface_e_span, "Interface `#pure` declared here"));
                }
                (ContractEffectsInfo::Pure(iface_e_span), None) => {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Rule 7: Interface Contract".to_string(),
                            message: format!(
                                "Method '{}::{}()' omits `#pure`, which violates interface `#pure`",
                                class_name, child_sig.name
                            ),
                        },
                        impl_c.span,
                    )
                    .with_secondary_label(*iface_e_span, "Interface `#pure` declared here"));
                }
                (ContractEffectsInfo::Effects(_), Some(ContractEffectsInfo::Pure(_))) => {}
                (ContractEffectsInfo::Effects(iface_effs), Some(ContractEffectsInfo::Effects(impl_effs))) => {
                    for (impl_e, impl_e_span) in impl_effs {
                        if !iface_effs.iter().any(|(ie, _)| ie == impl_e) {
                            return Err(TypeError::new(
                                TypeErrorKind::ContractViolation {
                                    rule: "Rule 7: Interface Contract".to_string(),
                                    message: format!(
                                        "Method '{}::{}()' declares `#effects({})` which is not a subset of interface `#effects`",
                                        class_name, child_sig.name, impl_e
                                    ),
                                },
                                *impl_e_span,
                            )
                            .with_secondary_label(iface_effs[0].1, "Interface `#effects` declared here"));
                        }
                    }
                }
                (ContractEffectsInfo::Effects(iface_effs), None) => {
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Rule 7: Interface Contract".to_string(),
                            message: format!(
                                "Method '{}::{}()' omits `#effects` / `#pure`, which is not a subset of interface `#effects`",
                                class_name, child_sig.name
                            ),
                        },
                        impl_c.span,
                    )
                    .with_secondary_label(iface_effs[0].1, "Interface `#effects` declared here"));
                }
            }
        }

        Ok(())
    }

    /// Validate Rules 1–4 for all registered functions, classes, interfaces, traits, and enums.
    fn validate_all_contracts(&self) -> Result<(), TypeError> {
        for (name, sig) in &self.result.functions {
            self.validate_callable_contract(sig, name)?;
        }
        for (cls_name, cls_info) in &self.result.hierarchy.classes {
            for (m_name, sig) in &cls_info.methods {
                self.validate_callable_contract(sig, &format!("{}::{}", cls_name, m_name))?;
            }
        }
        for (iface_name, iface_info) in &self.result.hierarchy.interfaces {
            for (m_name, sig) in &iface_info.methods {
                self.validate_callable_contract(sig, &format!("{}::{}", iface_name, m_name))?;
            }
        }
        for (tr_name, tr_info) in &self.result.hierarchy.traits {
            for (m_name, sig) in &tr_info.methods {
                self.validate_callable_contract(sig, &format!("{}::{}", tr_name, m_name))?;
            }
        }
        for (enum_name, enum_info) in &self.result.hierarchy.enums {
            for (m_name, sig) in &enum_info.methods {
                self.validate_callable_contract(sig, &format!("{}::{}", enum_name, m_name))?;
            }
        }
        Ok(())
    }

    fn validate_callable_contract(
        &self,
        sig: &FunctionSignature,
        display_name: &str,
    ) -> Result<(), TypeError> {
        use crate::type_system::contracts::{
            is_builtin_throwable, is_contract_type_refinement, ContractThrowsInfo,
        };

        let Some(ref contract) = sig.contract else {
            return Ok(());
        };
        let hierarchy = &self.result.hierarchy;

        // Rule 2: Params must match count, order, and names, and Rule 1: refine signature types
        if contract.params.len() != sig.params.len() {
            return Err(TypeError::new(
                TypeErrorKind::ContractViolation {
                    rule: "Rule 2: Params".to_string(),
                    message: format!(
                        "Contract for '{}()' has {} `#param` directive(s), but signature has {} parameter(s).",
                        display_name,
                        contract.params.len(),
                        sig.params.len()
                    ),
                },
                contract.span,
            )
            .with_secondary_label(
                sig.span,
                format!("Target signature '{}()' declared here", display_name),
            ));
        }

        for (idx, (c_param, sig_param)) in
            contract.params.iter().zip(sig.params.iter()).enumerate()
        {
            let c_bare = c_param.name.strip_prefix('$').unwrap_or(&c_param.name);
            let s_bare = sig_param.name.strip_prefix('$').unwrap_or(&sig_param.name);
            if c_bare != s_bare {
                return Err(TypeError::new(
                    TypeErrorKind::ContractViolation {
                        rule: "Rule 2: Params".to_string(),
                        message: format!(
                            "`#param` #{} in contract for '{}()' is '${}', but signature parameter #{} is '${}' (must match in order and name).",
                            idx + 1,
                            display_name,
                            c_bare,
                            idx + 1,
                            s_bare
                        ),
                    },
                    c_param.span,
                )
                .with_secondary_label(
                    sig_param.span,
                    format!("Signature parameter '${}' declared here", s_bare),
                ));
            }
            if !is_contract_type_refinement(&c_param.ty, &sig_param.rhp_type, hierarchy) {
                return Err(TypeError::new(
                    TypeErrorKind::ContractViolation {
                        rule: "Rule 1: Refinement".to_string(),
                        message: format!(
                            "`#param ${}` contract type '{}' is not a refinement of signature parameter type '{}' in '{}()'.",
                            s_bare, c_param.ty, sig_param.rhp_type, display_name
                        ),
                    },
                    c_param.span,
                )
                .with_secondary_label(
                    sig_param.span,
                    format!("Signature parameter '${}: {}' declared here", s_bare, sig_param.rhp_type),
                ));
            }
        }

        // Rule 3: Returns
        if let Some((ref ret_ty, ret_span)) = contract.returns {
            if !is_contract_type_refinement(ret_ty, &sig.return_type, hierarchy) {
                return Err(TypeError::new(
                    TypeErrorKind::ContractViolation {
                        rule: "Rule 1: Refinement".to_string(),
                        message: format!(
                            "`#returns` contract type '{}' is not a refinement of signature return type '{}' in '{}()'.",
                            ret_ty, sig.return_type, display_name
                        ),
                    },
                    ret_span,
                )
                .with_secondary_label(
                    sig.span,
                    format!("Signature return type '{}' declared here", sig.return_type),
                ));
            }
        } else if sig.return_type != RhpType::Void {
            return Err(TypeError::new(
                TypeErrorKind::ContractViolation {
                    rule: "Rule 3: Returns".to_string(),
                    message: format!(
                        "Contract for '{}()' is missing `#returns` (signature returns '{}'; use `#returns void` for none).",
                        display_name, sig.return_type
                    ),
                },
                contract.span,
            )
            .with_secondary_label(
                sig.span,
                format!("Signature '{}()' declared here", display_name),
            ));
        }

        // Rule 4: Throws class existence & Throwable check
        if let Some(ContractThrowsInfo::Classes(ref classes)) = contract.throws {
            for (cls_name, cls_span) in classes {
                let clean = cls_name.strip_prefix('\\').unwrap_or(cls_name);
                if !is_builtin_throwable(clean) {
                    if !hierarchy.classes.contains_key(clean) && !hierarchy.interfaces.contains_key(clean) {
                        return Err(TypeError::new(
                            TypeErrorKind::ContractViolation {
                                rule: "Rule 4: Throws".to_string(),
                                message: format!(
                                    "`#throws` class '{}' in '{}()' does not exist.",
                                    cls_name, display_name
                                ),
                            },
                            *cls_span,
                        )
                        .with_secondary_label(sig.span, format!("Function '{}()' declared here", display_name)));
                    }
                    if !hierarchy.is_subtype_of(clean, "Throwable") {
                        return Err(TypeError::new(
                            TypeErrorKind::ContractViolation {
                                rule: "Rule 4: Throws".to_string(),
                                message: format!(
                                    "`#throws` class '{}' in '{}()' does not implement `Throwable`.",
                                    cls_name, display_name
                                ),
                            },
                            *cls_span,
                        )
                        .with_secondary_label(sig.span, format!("Function '{}()' declared here", display_name)));
                    }
                }
            }
        }

        // Rule 5: Validate `#effects(...)` capability names
        if let Some(crate::type_system::contracts::ContractEffectsInfo::Effects(ref effs)) = contract.effects {
            for (eff_name, eff_span) in effs {
                if !crate::type_system::contracts::is_valid_effect_name(eff_name) {
                    return Err(TypeError::new(
                        TypeErrorKind::UnknownEffectName {
                            effect_name: eff_name.clone(),
                        },
                        *eff_span,
                    ));
                }
            }
        }

        Ok(())
    }

    fn check_thrown_exception(
        &self,
        exc_name: &str,
        expr_span: Span,
        ctx: Option<&CallableContext>,
    ) -> Result<(), TypeError> {
        use crate::type_system::contracts::ContractThrowsInfo;

        let Some(fctx) = ctx else {
            return Ok(());
        };
        let Some(ref throws_info) = fctx.throws_contract else {
            return Ok(());
        };

        let clean_exc = exc_name.strip_prefix('\\').unwrap_or(exc_name);
        for caught_list in &fctx.catch_stack {
            for caught in caught_list {
                let clean_caught = caught.strip_prefix('\\').unwrap_or(caught);
                if clean_exc == clean_caught
                    || self.result.hierarchy.is_subtype_of(clean_exc, clean_caught)
                {
                    return Ok(());
                }
            }
        }

        match throws_info {
            ContractThrowsInfo::None(throws_span) => Err(TypeError::new(
                TypeErrorKind::ContractViolation {
                    rule: "Rule 4: Throws".to_string(),
                    message: format!(
                        "Function '{}' declares `#throws none`, but may throw uncaught '{}'.",
                        fctx.callable_name, exc_name
                    ),
                },
                expr_span,
            )
            .with_secondary_label(*throws_span, "`#throws none` declared here")),
            ContractThrowsInfo::Classes(allowed) => {
                let covered = allowed.iter().any(|(a, _)| {
                    let clean_a = a.strip_prefix('\\').unwrap_or(a);
                    clean_exc == clean_a || self.result.hierarchy.is_subtype_of(clean_exc, clean_a)
                });
                if !covered {
                    Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: "Rule 4: Throws".to_string(),
                            message: format!(
                                "Function '{}' may throw uncaught '{}' which is not declared in `#throws`.",
                                fctx.callable_name, exc_name
                            ),
                        },
                        expr_span,
                    )
                    .with_secondary_label(allowed[0].1, "`#throws` contract declared here"))
                } else {
                    Ok(())
                }
            }
        }
    }

    fn check_callee_throws(
        &self,
        callee_sig: &FunctionSignature,
        call_span: Span,
        ctx: Option<&CallableContext>,
    ) -> Result<(), TypeError> {
        use crate::type_system::contracts::ContractThrowsInfo;
        if let Some(ref c) = callee_sig.contract {
            if let Some(ContractThrowsInfo::Classes(ref exc_classes)) = c.throws {
                for (exc_cls, _) in exc_classes {
                    self.check_thrown_exception(exc_cls, call_span, ctx)?;
                }
            }
        }
        Ok(())
    }

    fn check_effect_allowed(
        &self,
        effect: &str,
        target: &str,
        span: Span,
        ctx: Option<&CallableContext>,
    ) -> Result<(), TypeError> {
        use crate::type_system::contracts::ContractEffectsInfo;
        let Some(c) = ctx else {
            return Ok(());
        };
        let Some(ref eff_contract) = c.effects_contract else {
            return Ok(());
        };
        match eff_contract {
            ContractEffectsInfo::Pure(contract_span) => Err(TypeError::new(
                TypeErrorKind::EffectNotAllowed {
                    caller_kind: c.callable_kind.clone(),
                    caller_name: c.callable_name.clone(),
                    effect: effect.to_string(),
                    target: target.to_string(),
                },
                span,
            )
            .with_secondary_label(*contract_span, "`#pure` contract declared here")),
            ContractEffectsInfo::Effects(allowed) => {
                if allowed.iter().any(|(e, _)| e == effect) {
                    Ok(())
                } else {
                    Err(TypeError::new(
                        TypeErrorKind::EffectNotAllowed {
                            caller_kind: c.callable_kind.clone(),
                            caller_name: c.callable_name.clone(),
                            effect: effect.to_string(),
                            target: target.to_string(),
                        },
                        span,
                    )
                    .with_secondary_label(allowed[0].1, "`#effects` contract declared here"))
                }
            }
        }
    }

    fn check_callee_effects(
        &self,
        target_name: &str,
        callee_effects: Option<&crate::type_system::contracts::ContractEffectsInfo>,
        span: Span,
        ctx: Option<&CallableContext>,
    ) -> Result<(), TypeError> {
        use crate::type_system::contracts::ContractEffectsInfo;
        let Some(c) = ctx else {
            return Ok(());
        };
        let Some(ref caller_eff) = c.effects_contract else {
            return Ok(());
        };
        match callee_effects {
            Some(ContractEffectsInfo::Pure(_)) => Ok(()),
            Some(ContractEffectsInfo::Effects(effs)) => {
                for (eff, _) in effs {
                    self.check_effect_allowed(eff, target_name, span, ctx)?;
                }
                Ok(())
            }
            None => match caller_eff {
                ContractEffectsInfo::Pure(contract_span) => Err(TypeError::new(
                    TypeErrorKind::PureFunctionCallsImpure {
                        caller_kind: c.callable_kind.clone(),
                        caller_name: c.callable_name.clone(),
                        target: target_name.to_string(),
                    },
                    span,
                )
                .with_secondary_label(*contract_span, "`#pure` contract declared here")),
                ContractEffectsInfo::Effects(_) => Ok(()),
            },
        }
    }

    fn check_closure_call_effects(
        &self,
        closure_effects: &Option<Vec<String>>,
        span: Span,
        ctx: Option<&CallableContext>,
    ) -> Result<(), TypeError> {
        use crate::type_system::contracts::ContractEffectsInfo;
        let Some(c) = ctx else {
            return Ok(());
        };
        let Some(ref caller_eff) = c.effects_contract else {
            return Ok(());
        };
        match closure_effects {
            Some(effs) if effs.is_empty() => Ok(()),
            Some(effs) => {
                if let ContractEffectsInfo::Pure(contract_span) = caller_eff {
                    return Err(TypeError::new(
                        TypeErrorKind::ImpureClosureInPureContext {
                            caller_kind: c.callable_kind.clone(),
                            caller_name: c.callable_name.clone(),
                            closure_effects: effs.join(", "),
                        },
                        span,
                    )
                    .with_secondary_label(*contract_span, "`#pure` contract declared here"));
                }
                for eff in effs {
                    self.check_effect_allowed(eff, "closure(...)", span, ctx)?;
                }
                Ok(())
            }
            None => {
                if let ContractEffectsInfo::Pure(contract_span) = caller_eff {
                    return Err(TypeError::new(
                        TypeErrorKind::PureFunctionCallsImpure {
                            caller_kind: c.callable_kind.clone(),
                            caller_name: c.callable_name.clone(),
                            target: "unannotated callable".to_string(),
                        },
                        span,
                    )
                    .with_secondary_label(*contract_span, "`#pure` contract declared here"));
                }
                Ok(())
            }
        }
    }

    /// Collect detected effects for a closure/arrow-function body so the compiler
    /// distinguishes pure closures (`Some([])`) from impure closures (`Some([...])`).
    fn collect_stmts_effects(
        &self,
        stmts: &[Stmt<'_>],
        env: &TypeEnvironment,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        for stmt in stmts {
            self.collect_stmt_effects(stmt, env, out);
        }
    }

    fn collect_stmt_effects(
        &self,
        stmt: &Stmt<'_>,
        env: &TypeEnvironment,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        match &stmt.kind {
            StmtKind::Echo(exprs) => {
                out.insert("io".to_string());
                for e in exprs {
                    self.collect_expr_effects(e, env, out);
                }
            }
            StmtKind::Global(_) => {
                out.insert("state".to_string());
            }
            StmtKind::Expr(expr) | StmtKind::Throw(expr) => {
                self.collect_expr_effects(expr, env, out);
            }
            StmtKind::VarDecl { init: Some(e), .. } | StmtKind::Return(Some(e)) => {
                self.collect_expr_effects(e, env, out);
            }
            StmtKind::If {
                condition,
                then_branch,
                elseif_branches,
                else_branch,
            } => {
                self.collect_expr_effects(condition, env, out);
                self.collect_stmt_effects(then_branch, env, out);
                for eb in elseif_branches {
                    self.collect_expr_effects(&eb.condition, env, out);
                    self.collect_stmt_effects(&eb.body, env, out);
                }
                if let Some(eb) = else_branch {
                    self.collect_stmt_effects(eb, env, out);
                }
            }
            StmtKind::While { condition, body } | StmtKind::DoWhile { body, condition } => {
                self.collect_expr_effects(condition, env, out);
                self.collect_stmt_effects(body, env, out);
            }
            StmtKind::For {
                init,
                condition,
                update,
                body,
            } => {
                for e in init {
                    self.collect_expr_effects(e, env, out);
                }
                for e in condition {
                    self.collect_expr_effects(e, env, out);
                }
                for e in update {
                    self.collect_expr_effects(e, env, out);
                }
                self.collect_stmt_effects(body, env, out);
            }
            StmtKind::Foreach { expr, body, .. } | StmtKind::ForIn { expr, body, .. } => {
                self.collect_expr_effects(expr, env, out);
                self.collect_stmt_effects(body, env, out);
            }
            StmtKind::Loop { body } => self.collect_stmt_effects(body, env, out),
            StmtKind::TryCatch {
                try_block,
                catches,
                finally_block,
            } => {
                self.collect_stmts_effects(try_block, env, out);
                for c in catches {
                    self.collect_stmts_effects(&c.body, env, out);
                }
                if let Some(f) = finally_block {
                    self.collect_stmts_effects(f, env, out);
                }
            }
            StmtKind::Block(stmts) => self.collect_stmts_effects(stmts, env, out),
            StmtKind::Switch { condition, cases } => {
                self.collect_expr_effects(condition, env, out);
                for c in cases {
                    if let Some(ref val) = c.value {
                        self.collect_expr_effects(val, env, out);
                    }
                    self.collect_stmts_effects(&c.body, env, out);
                }
            }
            _ => {}
        }
    }

    fn collect_expr_effects(
        &self,
        expr: &Expr<'_>,
        env: &TypeEnvironment,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        use crate::type_system::contracts::{
            builtin_function_effects, builtin_method_effects, ContractEffectsInfo,
        };
        match &expr.kind {
            ExprKind::Variable(v) => {
                if matches!(
                    v.name,
                    "$GLOBALS" | "$_GET" | "$_POST" | "$_SESSION" | "$_COOKIE" | "$_REQUEST"
                ) {
                    out.insert("state".to_string());
                } else if matches!(v.name, "$_SERVER" | "$_ENV") {
                    out.insert("env".to_string());
                }
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(ref fn_ident) = callee.kind {
                    for eff in builtin_function_effects(fn_ident.name) {
                        out.insert((*eff).to_string());
                    }
                    let resolved = self
                        .use_aliases
                        .get(fn_ident.name)
                        .cloned()
                        .unwrap_or_else(|| fn_ident.name.to_string());
                    if let Some(sig) = self
                        .result
                        .functions
                        .get(&resolved)
                        .or_else(|| self.result.functions.get(fn_ident.name))
                    {
                        match sig.contract.as_ref().and_then(|c| c.effects.as_ref()) {
                            Some(ContractEffectsInfo::Pure(_)) => {}
                            Some(ContractEffectsInfo::Effects(effs)) => {
                                for (e, _) in effs {
                                    out.insert(e.clone());
                                }
                            }
                            None => {
                                out.insert("impure".to_string());
                            }
                        }
                    }
                } else if let ExprKind::Variable(ref var) = callee.kind {
                    if let Some(RhpType::Callable {
                        effects: Some(effs),
                        ..
                    }) = env.get_type(var.name)
                    {
                        for e in effs {
                            out.insert(e);
                        }
                    } else if let Some(RhpType::Callable { effects: None, .. }) =
                        env.get_type(var.name)
                    {
                        out.insert("impure".to_string());
                    }
                }
                self.collect_expr_effects(callee, env, out);
                for a in args {
                    self.collect_expr_effects(&a.value, env, out);
                }
            }
            ExprKind::StaticCall {
                target,
                method,
                args,
            } => {
                if let ExprKind::Ident(ref tid) = target.kind {
                    let resolved = self.resolve_class_name(tid.name, None);
                    for eff in builtin_method_effects(&resolved, method.name) {
                        out.insert((*eff).to_string());
                    }
                    if let Some(sig) = self.result.hierarchy.lookup_method(&resolved, method.name) {
                        match sig.contract.as_ref().and_then(|c| c.effects.as_ref()) {
                            Some(ContractEffectsInfo::Pure(_)) => {}
                            Some(ContractEffectsInfo::Effects(effs)) => {
                                for (e, _) in effs {
                                    out.insert(e.clone());
                                }
                            }
                            None => {
                                out.insert("impure".to_string());
                            }
                        }
                    }
                }
                for a in args {
                    self.collect_expr_effects(&a.value, env, out);
                }
            }
            ExprKind::MethodCall { object, method, args, .. } => {
                self.collect_expr_effects(object, env, out);
                if let ExprKind::Variable(ref v) = object.kind {
                    if let Some(RhpType::Class(cls)) = env.get_type(v.name) {
                        for eff in builtin_method_effects(&cls, method.name) {
                            out.insert((*eff).to_string());
                        }
                        if let Some(sig) = self.result.hierarchy.lookup_method(&cls, method.name) {
                            match sig.contract.as_ref().and_then(|c| c.effects.as_ref()) {
                                Some(ContractEffectsInfo::Pure(_)) => {}
                                Some(ContractEffectsInfo::Effects(effs)) => {
                                    for (e, _) in effs {
                                        out.insert(e.clone());
                                    }
                                }
                                None => {
                                    out.insert("impure".to_string());
                                }
                            }
                        }
                    }
                }
                for a in args {
                    self.collect_expr_effects(&a.value, env, out);
                }
            }
            ExprKind::Binary { left, right, .. } | ExprKind::Assign { target: left, value: right, .. } => {
                self.collect_expr_effects(left, env, out);
                self.collect_expr_effects(right, env, out);
            }
            ExprKind::Unary { expr, .. } => self.collect_expr_effects(expr, env, out),
            ExprKind::Ternary {
                condition,
                if_true,
                if_false,
            } => {
                self.collect_expr_effects(condition, env, out);
                if let Some(t) = if_true {
                    self.collect_expr_effects(t, env, out);
                }
                self.collect_expr_effects(if_false, env, out);
            }
            ExprKind::Array(elements) => {
                for el in elements {
                    if let Some(ref k) = el.key {
                        self.collect_expr_effects(k, env, out);
                    }
                    self.collect_expr_effects(&el.value, env, out);
                }
            }
            ExprKind::Match { condition, arms } => {
                self.collect_expr_effects(condition, env, out);
                for arm in arms {
                    for c in &arm.patterns {
                        self.collect_expr_effects(c, env, out);
                    }
                    self.collect_expr_effects(&arm.body, env, out);
                }
            }
            _ => {}
        }
    }

    // =========================================================================
    // PASS 2: Dynamic Type Inference Within Function Bodies & Boundary Checks
    // =========================================================================

    fn check_statements(
        &mut self,
        stmts: &[Stmt<'_>],
        env: &mut TypeEnvironment,
        ctx: Option<&CallableContext>,
    ) -> Result<bool, TypeError> {
        let mut definitely_returns = false;

        for stmt in stmts {
            if self.check_stmt(stmt, env, ctx)? {
                definitely_returns = true;
            }
        }

        Ok(definitely_returns)
    }

    fn check_stmt(
        &mut self,
        stmt: &Stmt<'_>,
        env: &mut TypeEnvironment,
        ctx: Option<&CallableContext>,
    ) -> Result<bool, TypeError> {
        match &stmt.kind {
            StmtKind::Empty
            | StmtKind::PackageImport { .. }
            | StmtKind::InterfaceDecl(_)
            | StmtKind::StructDecl(_)
            | StmtKind::Const(_) => Ok(false),

            StmtKind::Test { body, .. } => {
                let mut test_env = env.clone();
                self.check_statements(body, &mut test_env, ctx)?;
                Ok(false)
            }

            StmtKind::Namespace { name, body } => {
                let prev_ns = self.current_namespace.clone();
                let prev_aliases = self.use_aliases.clone();
                if body.is_none() && prev_ns.is_some() {
                    self.use_aliases.clear();
                }
                self.current_namespace = name.as_ref().map(|id| {
                    let n = id.name.strip_prefix('\\').unwrap_or(id.name);
                    n.to_string()
                });
                let res = if let Some(inner) = body {
                    let r = self.check_statements(inner, env, ctx)?;
                    self.current_namespace = prev_ns;
                    self.use_aliases = prev_aliases;
                    r
                } else {
                    false
                };
                Ok(res)
            }

            StmtKind::Use(imports) => {
                for imp in imports {
                    let target = imp.name.name.strip_prefix('\\').unwrap_or(imp.name.name);
                    let alias = imp
                        .alias
                        .as_ref()
                        .map(|a| a.name.to_string())
                        .unwrap_or_else(|| {
                            target
                                .rsplit('\\')
                                .next()
                                .unwrap_or(target)
                                .to_string()
                        });
                    self.use_aliases.insert(alias, target.to_string());
                }
                Ok(false)
            }

            StmtKind::Global(vars) => {
                self.check_effect_allowed("state", "global", stmt.span, ctx)?;
                for v in vars {
                    if env.get_type(v.name).is_none() {
                        let ty = self
                            .result
                            .top_level_inferences
                            .get(v.name)
                            .cloned()
                            .unwrap_or(RhpType::Dynamic);
                        let _ = env.assign_inferred(v.name, ty, v.span, Some(&self.result.hierarchy));
                    }
                }
                Ok(false)
            }

            StmtKind::Block(stmts) => {
                env.enter_block();
                let res = self.check_statements(stmts, env, ctx);
                env.exit_block();
                res
            }

            StmtKind::Expr(expr) => {
                let ty = self.infer_expr(expr, env, ctx, None)?;
                if let ExprKind::StaticCall { target, method, args } = &expr.kind {
                    if let ExprKind::Ident(cls_ident) = &target.kind {
                        let cls_clean = cls_ident.name.strip_prefix('\\').unwrap_or(cls_ident.name);
                        if cls_clean == "Debug" && method.name == "expect" && !args.is_empty() {
                            let facts = extract_narrowing_facts(&args[0].value, true);
                            self.apply_narrowing_facts(env, ctx, &facts);
                        }
                    }
                }
                if matches!(ty, RhpType::Future(_)) {
                    self.result.warnings.push(TypeWarning {
                        code: "unawaited-future",
                        message: "Statement creates a Future that is immediately discarded without being awaited or joined. Cooperative tasks will not advance as fire-and-forget; use 'await', '->wait()', 'Future::join()', or 'Task::dispatch()' instead.".to_string(),
                        span: expr.span,
                    });
                }
                Ok(matches!(ty, RhpType::Never))
            }

            StmtKind::VarDecl {
                var,
                type_hint,
                init,
                contract,
            } => {
                let current_class = ctx.and_then(|c| c.enclosing_class.as_deref());
                let declared_ty = if let Some(hint) = type_hint {
                    Some(self.resolve_type_hint(hint, current_class)?)
                } else {
                    None
                };
                let init_ty = if let Some(init_expr) = init {
                    let inferred = self.infer_expr_with_expected(
                        init_expr,
                        env,
                        ctx,
                        None,
                        declared_ty.as_ref(),
                    )?;
                    self.reject_void_assignment(&inferred, init_expr, init_expr.span)?;
                    Some(inferred)
                } else {
                    None
                };

                let mut var_kind: Option<crate::ast::contract::LocalVarKind> = None;
                if let Some(c) = contract {
                    use crate::ast::contract::LocalVarKind;
                    use crate::type_system::contracts::{
                        is_contract_type_refinement, sized_int_bounds, ContractAtomInfo,
                        ContractTypeInfo,
                    };
                    if let Some((c_var, c_ty, kind, dir_span)) = c.local_var_directive() {
                        var_kind = Some(kind);
                        let directive_name = kind.directive_name();
                        let rule_name = match kind {
                            LocalVarKind::Const => "Rule 6: Local #const",
                            LocalVarKind::Let => "Rule 7: Local #let",
                            LocalVarKind::Var => "Rule 5: Local #var",
                        };
                        let c_bare = c_var.bare_name();
                        let v_bare = var.bare_name();
                        if c_bare != v_bare {
                            return Err(TypeError::new(
                                TypeErrorKind::ContractViolation {
                                    rule: rule_name.to_string(),
                                    message: format!(
                                        "`{}` variable '${}' does not match declared variable '${}'",
                                        directive_name, c_bare, v_bare
                                    ),
                                },
                                dir_span,
                            )
                            .with_secondary_label(var.span, "Target variable declared here"));
                        }
                        if kind.is_const() && init.is_none() {
                            return Err(TypeError::new(
                                TypeErrorKind::ContractViolation {
                                    rule: rule_name.to_string(),
                                    message: format!(
                                        "`#const` variable '${}' must be initialized at declaration",
                                        v_bare
                                    ),
                                },
                                stmt.span,
                            )
                            .with_secondary_label(dir_span, "`#const` contract declared here"));
                        }
                        let c_ty_info = ContractTypeInfo::from_ast(c_ty, &|name| {
                            self.resolve_class_name(name, current_class)
                        });
                        let base_ty = declared_ty.as_ref().unwrap_or(&RhpType::Mixed);
                        if !is_contract_type_refinement(&c_ty_info, base_ty, &self.result.hierarchy) {
                            return Err(TypeError::new(
                                TypeErrorKind::ContractViolation {
                                    rule: "Rule 1: Refinement".to_string(),
                                    message: format!(
                                        "`{} ${}` contract type '{}' is not a refinement of declared type '{}'",
                                        directive_name, v_bare, c_ty_info, base_ty
                                    ),
                                },
                                dir_span,
                            )
                            .with_secondary_label(stmt.span, "Target variable declared here"));
                        }
                        if c_ty_info.members.len() == 1 {
                            match c_ty_info.members[0] {
                                ContractAtomInfo::SizedScalar(s) => {
                                    if let Some(init_expr) = init {
                                        if let Some((min, max)) = sized_int_bounds(s) {
                                            if let Some(val) = extract_const_int(init_expr) {
                                                if val < min || val > max {
                                                    return Err(TypeError::new(
                                                        TypeErrorKind::ContractViolation {
                                                            rule: rule_name.to_string(),
                                                            message: format!(
                                                                "Initial value {} for '${}' is out of range for `{}` ({}..={})",
                                                                val, v_bare, s, min, max
                                                            ),
                                                        },
                                                        init_expr.span,
                                                    )
                                                    .with_secondary_label(dir_span, format!("`{}` contract `{}` declared here", directive_name, s)));
                                                }
                                            }
                                        }
                                    }
                                }
                                ContractAtomInfo::String(Some(spec)) => {
                                    if let Some(init_expr) = init {
                                        if let Some((actual_spec, is_lit)) = infer_string_spec_from_expr(
                                            init_expr,
                                            env,
                                            &self.result.functions,
                                        ) {
                                            check_string_spec_compatibility(
                                                actual_spec,
                                                is_lit,
                                                spec,
                                                init_expr.span,
                                                rule_name,
                                                &format!("Initial value for `{} ${}`", directive_name, v_bare),
                                            )?;
                                        }
                                    }
                                    env.set_string_spec(v_bare, spec);
                                }
                                _ => {}
                            }
                        }
                    }
                }

                if let Some(declared_ty) = declared_ty {
                    match var_kind {
                        Some(crate::ast::contract::LocalVarKind::Const) => {
                            env.declare_const(
                                var.name,
                                declared_ty,
                                init_ty.as_ref(),
                                stmt.span,
                                Some(&self.result.hierarchy),
                            )?;
                        }
                        Some(crate::ast::contract::LocalVarKind::Let) => {
                            env.declare_let(
                                var.name,
                                declared_ty,
                                init_ty.as_ref(),
                                stmt.span,
                                Some(&self.result.hierarchy),
                            )?;
                        }
                        _ => {
                            env.declare_typed(
                                var.name,
                                declared_ty,
                                init_ty.as_ref(),
                                stmt.span,
                                Some(&self.result.hierarchy),
                            )?;
                        }
                    }
                } else if let Some(inferred) = init_ty {
                    env.assign_inferred(
                        var.name,
                        inferred,
                        stmt.span,
                        Some(&self.result.hierarchy),
                    )?;
                }
                Ok(false)
            }

            StmtKind::If {
                condition,
                then_branch,
                elseif_branches,
                else_branch,
            } => {
                self.infer_expr(condition, env, ctx, None)?;
                let ascii_narrow = extract_str_is_ascii_var(condition);
                let then_facts = extract_narrowing_facts(condition, true);
                let else_facts = extract_narrowing_facts(condition, false);

                let mut then_env = env.clone();
                if let Some((ref var_name, true)) = ascii_narrow {
                    let mut spec = then_env.get_string_spec(var_name).unwrap_or_default();
                    spec.encoding = crate::ast::contract::StringEncoding::Ascii;
                    spec.has_explicit_encoding = true;
                    then_env.set_string_spec(var_name, spec);
                }
                self.apply_narrowing_facts(&mut then_env, ctx, &then_facts);
                let then_returns = self.check_stmt(then_branch, &mut then_env, ctx)?;

                let mut fallthrough_env = env.clone();
                if let Some((ref var_name, false)) = ascii_narrow {
                    let mut spec = fallthrough_env.get_string_spec(var_name).unwrap_or_default();
                    spec.encoding = crate::ast::contract::StringEncoding::Ascii;
                    spec.has_explicit_encoding = true;
                    fallthrough_env.set_string_spec(var_name, spec);
                }
                self.apply_narrowing_facts(&mut fallthrough_env, ctx, &else_facts);

                let mut merged_env = if then_returns {
                    None
                } else {
                    Some(then_env)
                };

                let mut all_elseif_return = true;
                for elif in elseif_branches {
                    self.infer_expr(&elif.condition, &mut fallthrough_env, ctx, None)?;
                    let mut elif_env = fallthrough_env.clone();
                    if let Some((ref var_name, true)) = extract_str_is_ascii_var(&elif.condition) {
                        let mut spec = elif_env.get_string_spec(var_name).unwrap_or_default();
                        spec.encoding = crate::ast::contract::StringEncoding::Ascii;
                        spec.has_explicit_encoding = true;
                        elif_env.set_string_spec(var_name, spec);
                    }
                    let elif_then_facts = extract_narrowing_facts(&elif.condition, true);
                    let elif_else_facts = extract_narrowing_facts(&elif.condition, false);
                    self.apply_narrowing_facts(&mut elif_env, ctx, &elif_then_facts);

                    let elif_ret = self.check_stmt(&elif.body, &mut elif_env, ctx)?;
                    if !elif_ret {
                        all_elseif_return = false;
                        match merged_env {
                            Some(ref mut m) => m.merge_branch(&elif_env),
                            None => merged_env = Some(elif_env),
                        }
                    }

                    if let Some((ref var_name, false)) = extract_str_is_ascii_var(&elif.condition) {
                        let mut spec = fallthrough_env.get_string_spec(var_name).unwrap_or_default();
                        spec.encoding = crate::ast::contract::StringEncoding::Ascii;
                        spec.has_explicit_encoding = true;
                        fallthrough_env.set_string_spec(var_name, spec);
                    }
                    self.apply_narrowing_facts(&mut fallthrough_env, ctx, &elif_else_facts);
                }

                if let Some(else_stmt) = else_branch {
                    let mut else_env = fallthrough_env;
                    let else_returns = self.check_stmt(else_stmt, &mut else_env, ctx)?;
                    if !else_returns {
                        match merged_env {
                            Some(ref mut m) => m.merge_branch(&else_env),
                            None => merged_env = Some(else_env),
                        }
                    }
                    if let Some(m) = merged_env {
                        *env = m;
                    }
                    Ok(then_returns && all_elseif_return && else_returns)
                } else {
                    if let Some(mut m) = merged_env {
                        m.merge_branch(&fallthrough_env);
                        *env = m;
                    } else {
                        // All taken branches (`then` and every `elseif`) returned/threw.
                        *env = fallthrough_env;
                    }
                    Ok(false)
                }
            }

            StmtKind::While { condition, body } => {
                self.infer_expr(condition, env, ctx, None)?;
                let mut loop_env = env.clone();
                let then_facts = extract_narrowing_facts(condition, true);
                self.apply_narrowing_facts(&mut loop_env, ctx, &then_facts);
                self.check_stmt(body, &mut loop_env, ctx)?;
                env.merge_branch(&loop_env);
                Ok(false)
            }

            StmtKind::DoWhile { body, condition } => {
                let mut loop_env = env.clone();
                self.check_stmt(body, &mut loop_env, ctx)?;
                self.infer_expr(condition, &mut loop_env, ctx, None)?;
                env.merge_branch(&loop_env);
                Ok(false)
            }

            StmtKind::For {
                init,
                condition,
                update,
                body,
            } => {
                self.result.warnings.push(TypeWarning {
                    code: "deprecated-c-style-for",
                    message: C_STYLE_FOR_DEPRECATION.to_string(),
                    span: stmt.span,
                });
                for e in init {
                    self.infer_expr(e, env, ctx, None)?;
                }
                for e in condition {
                    self.infer_expr(e, env, ctx, None)?;
                }
                let mut loop_env = env.clone();
                self.check_stmt(body, &mut loop_env, ctx)?;
                for e in update {
                    self.infer_expr(e, &mut loop_env, ctx, None)?;
                }
                env.merge_branch(&loop_env);
                Ok(false)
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
                let iterable_ty = self.infer_expr(expr, env, ctx, None)?;
                let (key_ty, val_ty) = match &iterable_ty {
                    RhpType::Collection(sub) => (sub.key_type(), sub.element_type().clone()),
                    RhpType::Array(inner) | RhpType::Iterable(inner) => (
                        RhpType::Union(vec![RhpType::Int, RhpType::String]),
                        (**inner).clone(),
                    ),
                    RhpType::Tuple(items) => {
                        let mut acc: Option<RhpType> = None;
                        for item in items {
                            acc = Some(match acc {
                                None => item.clone(),
                                Some(prev) => RhpType::unify(&prev, item),
                            });
                        }
                        (RhpType::Int, acc.unwrap_or(RhpType::Mixed))
                    }
                    RhpType::Class(_) | RhpType::Object => (
                        RhpType::Union(vec![RhpType::Int, RhpType::String]),
                        RhpType::Dynamic,
                    ),
                    _ => (RhpType::Dynamic, RhpType::Dynamic),
                };

                let mut loop_env = env.clone();
                if let Some(kv) = key_var {
                    loop_env.assign_inferred(
                        kv.name,
                        key_ty,
                        kv.span,
                        Some(&self.result.hierarchy),
                    )?;
                }
                if let ExprKind::Variable(vv) = &value_var.kind {
                    loop_env.assign_inferred(
                        vv.name,
                        val_ty,
                        vv.span,
                        Some(&self.result.hierarchy),
                    )?;
                }
                self.check_stmt(body, &mut loop_env, ctx)?;
                env.merge_branch(&loop_env);
                Ok(false)
            }

            StmtKind::Loop { body } => {
                let mut loop_env = env.clone();
                self.check_stmt(body, &mut loop_env, ctx)?;
                env.merge_branch(&loop_env);
                Ok(false)
            }

            StmtKind::Switch { condition, cases } => {
                self.infer_expr(condition, env, ctx, None)?;
                let mut has_default = false;
                let mut all_return = !cases.is_empty();
                let mut merged_env = env.clone();

                for case in cases {
                    if let Some(ref val) = case.value {
                        self.infer_expr(val, env, ctx, None)?;
                    } else {
                        has_default = true;
                    }
                    let mut case_env = env.clone();
                    let case_returns = self.check_statements(&case.body, &mut case_env, ctx)?;
                    if !case_returns {
                        all_return = false;
                    }
                    merged_env.merge_branch(&case_env);
                }
                *env = merged_env;
                Ok(has_default && all_return)
            }

            StmtKind::Break(opt) | StmtKind::Continue(opt) => {
                if let Some(e) = opt {
                    self.infer_expr(e, env, ctx, None)?;
                }
                Ok(false)
            }

            StmtKind::Echo(exprs) => {
                self.check_effect_allowed("io", "echo", stmt.span, ctx)?;
                for e in exprs {
                    self.infer_expr(e, env, ctx, None)?;
                }
                Ok(false)
            }

            StmtKind::Defer(inner) => {
                let mut defer_env = env.clone();
                self.check_stmt(inner, &mut defer_env, ctx)?;
                Ok(false)
            }

            StmtKind::Throw(expr) => {
                let thrown_ty = self.infer_expr(expr, env, ctx, None)?;
                if let RhpType::Class(ref exc_name) = thrown_ty {
                    self.check_thrown_exception(exc_name, stmt.span, ctx)?;
                } else {
                    self.check_thrown_exception("Throwable", stmt.span, ctx)?;
                }
                Ok(true)
            }

            StmtKind::TryCatch {
                try_block,
                catches,
                finally_block,
            } => {
                let current_class = ctx.and_then(|c| c.enclosing_class.as_deref());
                let caught_names: Vec<String> = catches
                    .iter()
                    .flat_map(|c| c.types.iter())
                    .map(|id| self.resolve_class_name(id.name, current_class))
                    .collect();
                let try_ctx = ctx.map(|c| {
                    let mut cloned = c.clone();
                    cloned.catch_stack.push(caught_names);
                    cloned
                });
                let mut try_env = env.clone();
                let try_returns = self.check_statements(try_block, &mut try_env, try_ctx.as_ref())?;
                let mut all_catches_return = true;

                for catch in catches {
                    let mut catch_env = env.clone();
                    let current_class = ctx.and_then(|c| c.enclosing_class.as_deref());
                    let catch_ty = if catch.types.len() == 1 {
                        let name = catch.types[0].name;
                        if matches!(name, "self" | "static") {
                            current_class
                                .map(|c| RhpType::Class(c.to_string()))
                                .unwrap_or(RhpType::Object)
                        } else {
                            let resolved = self.resolve_class_name(name, current_class);
                            RhpType::Class(resolved)
                        }
                    } else {
                        RhpType::Union(
                            catch
                                .types
                                .iter()
                                .map(|id| {
                                    let resolved = self.resolve_class_name(id.name, current_class);
                                    RhpType::Class(resolved)
                                })
                                .collect(),
                        )
                    };
                    catch_env.declare_typed(
                        catch.var.name,
                        catch_ty,
                        None,
                        catch.var.span,
                        Some(&self.result.hierarchy),
                    )?;
                    let catch_ret = self.check_statements(&catch.body, &mut catch_env, ctx)?;
                    if !catch_ret {
                        all_catches_return = false;
                    }
                    try_env.merge_branch(&catch_env);
                }

                if let Some(fin) = finally_block {
                    self.check_statements(fin, &mut try_env, ctx)?;
                }

                *env = try_env;
                Ok(try_returns && all_catches_return)
            }

            StmtKind::Return(opt_expr) => {
                let expected_ret = ctx.map(|c| &c.return_type);
                let expr_ty = if let Some(e) = opt_expr {
                    Some(self.infer_expr_with_expected(e, env, ctx, None, expected_ret)?)
                } else {
                    None
                };

                if let Some(callable) = ctx {
                    match (&callable.return_type, expr_ty) {
                        (RhpType::Never, _) => {
                            return Err(TypeError::new(
                                TypeErrorKind::NeverFunctionReturns {
                                    callable_kind: callable.callable_kind.clone(),
                                    callable_name: callable.callable_name.clone(),
                                },
                                stmt.span,
                            ));
                        }
                        (RhpType::Void, Some(found_ty)) => {
                            return Err(TypeError::new(
                                TypeErrorKind::VoidReturnWithValue {
                                    callable_kind: callable.callable_kind.clone(),
                                    callable_name: callable.callable_name.clone(),
                                    found: found_ty.to_string(),
                                },
                                stmt.span,
                            ));
                        }
                        (RhpType::Void, None) => {}
                        (expected, None) => {
                            if !matches!(expected, RhpType::Mixed | RhpType::Dynamic) {
                                return Err(TypeError::new(
                                    TypeErrorKind::ReturnTypeMismatch {
                                        callable_kind: callable.callable_kind.clone(),
                                        callable_name: callable.callable_name.clone(),
                                        expected: expected.to_string(),
                                        found: "void".to_string(),
                                    },
                                    stmt.span,
                                ));
                            }
                        }
                        (expected, Some(found_ty)) => {
                            if !found_ty.is_assignable_to(expected, Some(&self.result.hierarchy)) {
                                return Err(TypeError::new(
                                    TypeErrorKind::ReturnTypeMismatch {
                                        callable_kind: callable.callable_kind.clone(),
                                        callable_name: callable.callable_name.clone(),
                                        expected: expected.to_string(),
                                        found: found_ty.to_string(),
                                    },
                                    stmt.span,
                                ));
                            }
                            if let (Some(ret_expr), Some(ret_contract)) =
                                (opt_expr, &callable.return_contract)
                            {
                                if ret_contract.members.len() == 1 {
                                    if let crate::type_system::contracts::ContractAtomInfo::String(
                                        Some(ret_spec),
                                    ) = ret_contract.members[0]
                                    {
                                        if let Some((actual_spec, is_lit)) =
                                            infer_string_spec_from_expr(
                                                ret_expr,
                                                env,
                                                &self.result.functions,
                                            )
                                        {
                                            check_string_spec_compatibility(
                                                actual_spec,
                                                is_lit,
                                                ret_spec,
                                                ret_expr.span,
                                                "Rule 3: Returns",
                                                &format!(
                                                    "Return value of '{}'",
                                                    callable.callable_name
                                                ),
                                            )?;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(true)
            }

            StmtKind::FunctionDecl(func) => {
                let func_name = self.qualify_decl_name(func.name.name);
                let sig = match self
                    .result
                    .functions
                    .get(&func_name)
                    .or_else(|| self.result.functions.get(func.name.name))
                    .cloned()
                {
                    Some(sig) => sig,
                    None => self.build_function_signature(
                        func,
                        "function",
                        &func_name,
                        None,
                        Visibility::Public,
                        false,
                        false,
                        false,
                        false,
                    )?,
                };
                self.check_callable_decl(
                    func,
                    &sig,
                    "function",
                    &func_name,
                    &func_name,
                    None,
                )?;
                Ok(false)
            }

            StmtKind::ClassDecl(cls) => {
                self.check_class_bodies(cls)?;
                Ok(false)
            }

            StmtKind::TraitDecl(tr) => {
                self.check_trait_bodies(tr)?;
                Ok(false)
            }

            StmtKind::EnumDecl(enm) => {
                self.check_enum_bodies(enm)?;
                Ok(false)
            }

            StmtKind::Unset(exprs) => {
                for expr in exprs {
                    match &expr.kind {
                        ExprKind::Variable(var) => {
                            if env.is_const(var.name) {
                                return Err(TypeError::new(
                                    TypeErrorKind::ContractViolation {
                                        rule: "Rule 6: Local #const".to_string(),
                                        message: format!("Cannot unset `#const` variable '{}'", var.name),
                                    },
                                    expr.span,
                                ));
                            }
                            let var_ty = env.get_type(var.name).unwrap_or(RhpType::Dynamic);
                            if var_ty.is_object_type() {
                                return Err(TypeError::new(
                                    TypeErrorKind::CannotUnsetObject {
                                        var_name: var.name.to_string(),
                                    },
                                    expr.span,
                                ));
                            }
                            env.unset(var.name);
                        }
                        ExprKind::ArrayIndex { array, index } => {
                            let _ = self.infer_expr(array, env, ctx, None)?;
                            if let Some(idx) = index {
                                let _ = self.infer_expr(idx, env, ctx, None)?;
                            }
                            return Err(TypeError::new(
                                TypeErrorKind::Custom {
                                    message: "unset() cannot remove an element. Use ->remove()."
                                        .to_string(),
                                },
                                expr.span,
                            ));
                        }
                        _ => {
                            let ty = self.infer_expr(expr, env, ctx, None)?;
                            if ty.is_object_type() {
                                return Err(TypeError::new(
                                    TypeErrorKind::CannotUnsetObject {
                                        var_name: "object".to_string(),
                                    },
                                    expr.span,
                                ));
                            }
                        }
                    }
                }
                Ok(false)
            }
        }
    }

    fn check_callable_decl(
        &mut self,
        func: &FunctionDecl<'_>,
        sig: &FunctionSignature,
        callable_kind: &str,
        display_name: &str,
        inference_key: &str,
        enclosing_class: Option<&str>,
    ) -> Result<(), TypeError> {
        let mut body_env = TypeEnvironment::new();

        // Bind `$this` inside instance methods
        if let Some(cls_name) = enclosing_class {
            if !sig.is_static {
                body_env.declare_typed(
                    "$this",
                    RhpType::Class(cls_name.to_string()),
                    None,
                    func.span,
                    Some(&self.result.hierarchy),
                )?;
            }
        }

        // Validate parameter default values and seed parameters in local `TypeEnvironment`
        for (idx, param) in func.params.iter().enumerate() {
            let param_sig = &sig.params[idx];
            if let Some(ref def_expr) = param.default_value {
                let def_ty = self.infer_expr_with_expected(def_expr, &mut body_env, None, None, Some(&param_sig.rhp_type))?;
                if !def_ty.is_assignable_to(&param_sig.rhp_type, Some(&self.result.hierarchy)) {
                    return Err(TypeError::new(
                        TypeErrorKind::ParameterDefaultTypeMismatch {
                            callable_name: display_name.to_string(),
                            param_name: param.name.name.to_string(),
                            expected: param_sig.rhp_type.to_string(),
                            found: def_ty.to_string(),
                        },
                        def_expr.span,
                    ));
                }
            }

            let mut effective_param_ty = if param.is_variadic {
                RhpType::Array(Box::new(param_sig.rhp_type.clone()))
            } else {
                param_sig.rhp_type.clone()
            };

            let mut string_spec_to_set = None;
            if let Some(ref contract) = sig.contract {
                let p_bare = param.name.name.strip_prefix('$').unwrap_or(param.name.name);
                if let Some(cp) = contract.params.iter().find(|cp| {
                    cp.name.strip_prefix('$').unwrap_or(&cp.name) == p_bare
                }) {
                    if cp.ty.members.len() == 1 {
                        match &cp.ty.members[0] {
                            crate::type_system::contracts::ContractAtomInfo::String(Some(spec)) => {
                                string_spec_to_set = Some(*spec);
                            }
                            crate::type_system::contracts::ContractAtomInfo::List(inner_ct) => {
                                let refined_inner = contract_type_to_rhp_type(inner_ct);
                                match &effective_param_ty {
                                    RhpType::Collection(CollectionSubtype::List(cur))
                                        if **cur == RhpType::Mixed =>
                                    {
                                        effective_param_ty = RhpType::Collection(
                                            CollectionSubtype::List(Box::new(refined_inner)),
                                        );
                                    }
                                    RhpType::Collection(CollectionSubtype::Set(cur))
                                        if **cur == RhpType::Mixed =>
                                    {
                                        effective_param_ty = RhpType::Collection(
                                            CollectionSubtype::Set(Box::new(refined_inner)),
                                        );
                                    }
                                    _ => {}
                                }
                            }
                            crate::type_system::contracts::ContractAtomInfo::Map(k_ct, v_ct) => {
                                let refined_k = contract_type_to_rhp_type(k_ct);
                                let refined_v = contract_type_to_rhp_type(v_ct);
                                match &effective_param_ty {
                                    RhpType::Collection(CollectionSubtype::Dict(cur))
                                        if **cur == RhpType::Mixed =>
                                    {
                                        effective_param_ty = RhpType::Collection(
                                            CollectionSubtype::Dict(Box::new(refined_v)),
                                        );
                                    }
                                    RhpType::Collection(CollectionSubtype::HashMap(ck, cv))
                                        if **ck == RhpType::Mixed && **cv == RhpType::Mixed =>
                                    {
                                        effective_param_ty = RhpType::Collection(
                                            CollectionSubtype::HashMap(
                                                Box::new(refined_k),
                                                Box::new(refined_v),
                                            ),
                                        );
                                    }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }

            body_env.declare_typed(
                param.name.name,
                effective_param_ty,
                None,
                param.span,
                Some(&self.result.hierarchy),
            )?;

            if let Some(spec) = string_spec_to_set {
                body_env.set_string_spec(param.name.name, spec);
            }
        }

        if let Some(ref body_stmts) = func.body {
            let ctx = CallableContext {
                callable_kind: callable_kind.to_string(),
                callable_name: display_name.to_string(),
                return_type: sig.return_type.clone(),
                enclosing_class: enclosing_class.map(|s| s.to_string()),
                is_constructor: enclosing_class.is_some() && func.name.name == "__construct",
                throws_contract: sig.contract.as_ref().and_then(|c| c.throws.clone()),
                return_contract: sig.contract.as_ref().and_then(|c| c.returns.as_ref().map(|(t, _)| t.clone())),
                effects_contract: sig.contract.as_ref().and_then(|c| c.effects.clone()),
                catch_stack: Vec::new(),
            };

            let all_paths_return = self.check_statements(body_stmts, &mut body_env, Some(&ctx))?;

            // If body is non-empty (not an empty `{}` signature stub) and declares a concrete non-void return type,
            // verify that execution paths return a value.
            if !body_stmts.is_empty()
                && !all_paths_return
                && !matches!(
                    sig.return_type,
                    RhpType::Void | RhpType::Mixed | RhpType::Dynamic
                )
            {
                return Err(TypeError::new(
                    TypeErrorKind::MissingReturnStatement {
                        callable_kind: callable_kind.to_string(),
                        callable_name: display_name.to_string(),
                        expected: sig.return_type.to_string(),
                    },
                    func.span,
                ));
            }
        }

        self.result
            .function_body_inferences
            .insert(inference_key.to_string(), body_env.snapshot_types());

        Ok(())
    }

    fn qualify_decl_name(&self, name: &str) -> String {
        if let Some(ref ns) = self.current_namespace {
            format!("{}\\{}", ns, name)
        } else {
            name.to_string()
        }
    }

    fn check_class_bodies(&mut self, cls: &ClassDecl<'_>) -> Result<(), TypeError> {
        let class_name = self.qualify_decl_name(cls.name.name);
        let class_info = self
            .result
            .hierarchy
            .classes
            .get(&class_name)
            .or_else(|| self.result.hierarchy.classes.get(cls.name.name))
            .cloned();

        let mut init_env = TypeEnvironment::new();
        for member in &cls.members {
            match &member.kind {
                ClassMemberKind::Property(prop) => {
                    if let Some(ref def_expr) = prop.default {
                        let expected_prop_ty = class_info
                            .as_ref()
                            .and_then(|ci| ci.properties.get(prop.name.name))
                            .map(|p| &p.rhp_type);
                        let def_ty = self.infer_expr_with_expected(def_expr, &mut init_env, None, None, expected_prop_ty)?;
                        if let Some(prop_info) = class_info
                            .as_ref()
                            .and_then(|ci| ci.properties.get(prop.name.name))
                        {
                            if !def_ty
                                .is_assignable_to(&prop_info.rhp_type, Some(&self.result.hierarchy))
                            {
                                return Err(TypeError::new(
                                    TypeErrorKind::PropertyDefaultTypeMismatch {
                                        class_name: class_name.clone(),
                                        property_name: prop.name.name.to_string(),
                                        expected: prop_info.rhp_type.to_string(),
                                        found: def_ty.to_string(),
                                    },
                                    def_expr.span,
                                ));
                            }
                        }
                    }
                }
                ClassMemberKind::Method(MethodDecl {
                    function,
                    is_abstract,
                    visibility,
                    is_static,
                    is_final,
                    is_override,
                    ..
                }) => {
                    if *is_abstract && *visibility == Visibility::Private {
                        return Err(TypeError::new(
                            TypeErrorKind::AbstractMethodCannotBePrivate {
                                class_name: class_name.clone(),
                                method_name: function.name.name.to_string(),
                            },
                            function.span,
                        ));
                    }
                    let key = format!("{}::{}", class_name, function.name.name);
                    let sig = match class_info
                        .as_ref()
                        .and_then(|ci| ci.methods.get(function.name.name))
                        .cloned()
                    {
                        Some(sig) => sig,
                        None => self.build_function_signature(
                            function,
                            "method",
                            &key,
                            Some(&class_name),
                            *visibility,
                            *is_static,
                            *is_abstract,
                            *is_final,
                            *is_override,
                        )?,
                    };
                    self.check_callable_decl(
                        function,
                        &sig,
                        "method",
                        &key,
                        &key,
                        Some(&class_name),
                    )?;
                }
                ClassMemberKind::Constant(c) => {
                    let const_ty = self.infer_expr(&c.value, &mut init_env, None, None)?;
                    let target_key = if self.result.hierarchy.classes.contains_key(&class_name) {
                        class_name.as_str()
                    } else {
                        cls.name.name
                    };
                    if let Some(ci) = self.result.hierarchy.classes.get_mut(target_key) {
                        ci.constants.insert(c.name.name.to_string(), const_ty);
                    }
                }
                ClassMemberKind::TraitUse(_) => {}
            }
        }

        // Phase 4: No uninitialized state — every non-nullable property without a default
        // must be definitely assigned in `__construct` (or have a default value).
        if let Some(ref class_info) = class_info {
            if !class_info.is_abstract {
                let ctor_body: Option<&[Stmt<'_>]> = cls.members.iter().find_map(|m| {
                    if let ClassMemberKind::Method(MethodDecl { function, .. }) = &m.kind {
                        if function.name.name == "__construct" {
                            return function.body.as_deref();
                        }
                    }
                    None
                });
                let initialized_in_ctor = ctor_body
                    .map(collect_definitely_initialized_props)
                    .unwrap_or_default();

                for member in &cls.members {
                    if let ClassMemberKind::Property(prop) = &member.kind {
                        let Some(prop_info) = class_info.properties.get(prop.name.name) else {
                            continue;
                        };
                        if prop.default.is_some()
                            || prop_info.rhp_type.is_explicitly_nullable()
                            || matches!(prop_info.rhp_type, RhpType::Mixed | RhpType::Dynamic)
                        {
                            continue;
                        }
                        let bare_prop = prop.name.name.trim_start_matches('$');
                        if prop.is_static || !initialized_in_ctor.contains(bare_prop) {
                            return Err(TypeError::new(
                                TypeErrorKind::UninitializedProperty {
                                    class_name: class_name.clone(),
                                    property_name: prop.name.name.to_string(),
                                    property_type: prop_info.rhp_type.to_string(),
                                },
                                member.span,
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn check_trait_bodies(&mut self, tr: &TraitDecl<'_>) -> Result<(), TypeError> {
        let trait_name = self.qualify_decl_name(tr.name.name);
        let trait_info = self
            .result
            .hierarchy
            .traits
            .get(&trait_name)
            .or_else(|| self.result.hierarchy.traits.get(tr.name.name))
            .cloned();

        for member in &tr.members {
            if let ClassMemberKind::Method(MethodDecl {
                function,
                is_abstract,
                visibility,
                is_static,
                is_final,
                is_override,
                ..
            }) = &member.kind
            {
                if *is_abstract && *visibility == Visibility::Private {
                    return Err(TypeError::new(
                        TypeErrorKind::AbstractMethodCannotBePrivate {
                            class_name: trait_name.clone(),
                            method_name: function.name.name.to_string(),
                        },
                        function.span,
                    ));
                }
                let key = format!("{}::{}", trait_name, function.name.name);
                let sig = match trait_info
                    .as_ref()
                    .and_then(|ti| ti.methods.get(function.name.name))
                    .cloned()
                {
                    Some(sig) => sig,
                    None => self.build_function_signature(
                        function,
                        "trait method",
                        &key,
                        Some(&trait_name),
                        *visibility,
                        *is_static,
                        *is_abstract,
                        *is_final,
                        *is_override,
                    )?,
                };
                self.check_callable_decl(
                    function,
                    &sig,
                    "trait method",
                    &key,
                    &key,
                    Some(&trait_name),
                )?;
            }
        }
        Ok(())
    }

    fn check_enum_bodies(&mut self, enm: &EnumDecl<'_>) -> Result<(), TypeError> {
        let enum_name = self.qualify_decl_name(enm.name.name);
        let enum_info = self
            .result
            .hierarchy
            .enums
            .get(&enum_name)
            .or_else(|| self.result.hierarchy.enums.get(enm.name.name))
            .cloned();

        let mut case_env = TypeEnvironment::new();
        for case in &enm.cases {
            if let Some(ref val_expr) = case.value {
                let val_ty = self.infer_expr(val_expr, &mut case_env, None, None)?;
                if let Some(ref backing) = enum_info.as_ref().and_then(|ei| ei.backing_type.clone()) {
                    if !val_ty.is_assignable_to(backing, Some(&self.result.hierarchy)) {
                        return Err(TypeError::new(
                            TypeErrorKind::PropertyDefaultTypeMismatch {
                                class_name: enum_name.clone(),
                                property_name: case.name.name.to_string(),
                                expected: backing.to_string(),
                                found: val_ty.to_string(),
                            },
                            val_expr.span,
                        ));
                    }
                }
            }
        }

        for m in &enm.methods {
            let key = format!("{}::{}", enum_name, m.function.name.name);
            let sig = match enum_info
                .as_ref()
                .and_then(|ei| ei.methods.get(m.function.name.name))
                .cloned()
            {
                Some(sig) => sig,
                None => self.build_function_signature(
                    &m.function,
                    "enum method",
                    &key,
                    Some(&enum_name),
                    m.visibility,
                    m.is_static,
                    m.is_abstract,
                    m.is_final,
                    m.is_override,
                )?,
            };
            self.check_callable_decl(
                &m.function,
                &sig,
                "enum method",
                &key,
                &key,
                Some(&enum_name),
            )?;
        }

        Ok(())
    }

    // =========================================================================
    // Expression Dynamic Type Inference Engine
    // =========================================================================

    fn infer_expr(
        &mut self,
        expr: &Expr<'_>,
        env: &mut TypeEnvironment,
        ctx: Option<&CallableContext>,
        contextual_param_hints: Option<&[RhpType]>,
    ) -> Result<RhpType, TypeError> {
        self.infer_expr_with_expected(expr, env, ctx, contextual_param_hints, None)
    }

    fn infer_expr_with_expected(
        &mut self,
        expr: &Expr<'_>,
        env: &mut TypeEnvironment,
        ctx: Option<&CallableContext>,
        contextual_param_hints: Option<&[RhpType]>,
        expected_type: Option<&RhpType>,
    ) -> Result<RhpType, TypeError> {
        let inferred = match &expr.kind {
            ExprKind::StructLiteral { name, fields } => {
                let resolved_name =
                    self.resolve_class_name(name.name, ctx.and_then(|c| c.enclosing_class.as_deref()));
                let struct_info = self
                    .result
                    .hierarchy
                    .get_struct(&resolved_name)
                    .or_else(|| self.result.hierarchy.get_struct(name.name))
                    .cloned()
                    .ok_or_else(|| {
                        TypeError::new(
                            TypeErrorKind::Custom {
                                message: format!("Unknown struct '{}'.", name.name),
                            },
                            name.span,
                        )
                    })?;
                let provided: Vec<(&str, Span, &Expr<'_>)> = fields
                    .iter()
                    .map(|(fname, val)| (fname.name, fname.span, val))
                    .collect();
                self.check_struct_fields_init(&struct_info, provided, env, ctx, expr.span)?
            }
            ExprKind::Literal(lit) => match lit {
                Literal::Int { .. } => RhpType::Int,
                Literal::Float { .. } => RhpType::Float,
                Literal::String { raw, .. } => {
                    let is_bytes_expected = match expected_type {
                        Some(RhpType::Bytes) => true,
                        Some(RhpType::Nullable(inner)) => matches!(**inner, RhpType::Bytes),
                        Some(RhpType::Union(variants)) => {
                            variants.contains(&RhpType::Bytes) && !variants.contains(&RhpType::String)
                        }
                        _ => false,
                    };
                    if is_bytes_expected {
                        RhpType::Bytes
                    } else if let Some(hex) = crate::lexer::token::find_invalid_utf8_escape(raw) {
                        return Err(TypeError::new(
                            TypeErrorKind::Custom {
                                message: format!(
                                    "Invalid UTF-8 escape '\\x{}' in string literal. Use byte(\"...\") instead.",
                                    hex
                                ),
                            },
                            expr.span,
                        ));
                    } else {
                        RhpType::String
                    }
                }
                Literal::Bytes { .. } => RhpType::Bytes,
                Literal::InterpolatedString { parts, .. } => {
                    for part in parts {
                        if let crate::ast::expr::StringPart::Expr(inner_expr) = part {
                            let part_ty = self.infer_expr(inner_expr, env, ctx, None)?;
                            let is_bytes = match &part_ty {
                                RhpType::Bytes => true,
                                RhpType::Nullable(inner) => matches!(inner.as_ref(), RhpType::Bytes),
                                _ => false,
                            };
                            if is_bytes {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: "Cannot interpolate a bytes value into a string. Decode it to a string first.".to_string(),
                                    },
                                    inner_expr.span,
                                ));
                            }
                            if part_ty.is_explicitly_nullable() {
                                return Err(TypeError::new(
                                    TypeErrorKind::NullCoercionForbidden {
                                        type_name: part_ty.to_string(),
                                        context: "string interpolation".to_string(),
                                    },
                                    inner_expr.span,
                                ));
                            }
                        }
                    }
                    RhpType::String
                }
                Literal::Bool(_) => RhpType::Bool,
                Literal::Null => RhpType::Null,
            },

            ExprKind::Variable(var) => {
                if let Some(ty) = env.get_type(var.name) {
                    ty
                } else if let Some((is_const, decl_span)) = env.get_out_of_scope_block_var(var.name) {
                    let directive = if is_const { "#const" } else { "#let" };
                    let rule = if is_const {
                        "Rule 6: Local #const"
                    } else {
                        "Rule 7: Local #let"
                    };
                    let var_name = if var.name.starts_with('$') {
                        var.name.to_string()
                    } else {
                        format!("${}", var.name)
                    };
                    return Err(TypeError::new(
                        TypeErrorKind::ContractViolation {
                            rule: rule.to_string(),
                            message: format!(
                                "`{}` variable '{}' cannot be accessed outside its declaring block",
                                directive, var_name
                            ),
                        },
                        expr.span,
                    )
                    .with_secondary_label(
                        decl_span,
                        format!("`{}` variable declared here", directive),
                    ));
                } else {
                    RhpType::Dynamic
                }
            }

            ExprKind::Ident(ident) => match ident.name {
                "self" | "static" => ctx
                    .and_then(|c| c.enclosing_class.as_ref())
                    .map(|cls| RhpType::Class(cls.clone()))
                    .unwrap_or(RhpType::Object),
                "E_ERROR" | "E_WARNING" | "E_PARSE" | "E_NOTICE" | "E_CORE_ERROR"
                | "E_CORE_WARNING" | "E_COMPILE_ERROR" | "E_COMPILE_WARNING" | "E_USER_ERROR"
                | "E_USER_WARNING" | "E_USER_NOTICE" | "E_STRICT" | "E_RECOVERABLE_ERROR"
                | "E_DEPRECATED" | "E_USER_DEPRECATED" | "E_ALL" => RhpType::Int,
                name => RhpType::Class(name.to_string()),
            },

            ExprKind::Grouping(inner) => self.infer_expr_with_expected(inner, env, ctx, contextual_param_hints, expected_type)?,

            ExprKind::Unary { op, expr: inner, .. } => {
                let operand_ty = self.infer_expr(inner, env, ctx, None)?;
                match op {
                    UnaryOp::Not => RhpType::Bool,
                    UnaryOp::Plus | UnaryOp::Neg => {
                        if matches!(
                            operand_ty,
                            RhpType::String | RhpType::Array(_) | RhpType::Collection(_)
                        ) {
                            return Err(TypeError::new(
                                TypeErrorKind::InvalidUnaryOperation {
                                    op: op.to_string(),
                                    operand_type: operand_ty.to_string(),
                                },
                                expr.span,
                            ));
                        }
                        if operand_ty.is_float() {
                            RhpType::Float
                        } else {
                            RhpType::Int
                        }
                    }
                    UnaryOp::PreInc | UnaryOp::PostInc | UnaryOp::PreDec | UnaryOp::PostDec => {
                        if let ExprKind::Variable(var) = &inner.kind {
                            if env.is_const(var.name) {
                                return Err(TypeError::new(
                                    TypeErrorKind::ContractViolation {
                                        rule: "Rule 6: Local #const".to_string(),
                                        message: format!("Cannot reassign `#const` variable '{}'", var.name),
                                    },
                                    expr.span,
                                ));
                            }
                        }
                        if matches!(
                            operand_ty,
                            RhpType::Bool | RhpType::Array(_) | RhpType::Collection(_)
                        ) {
                            return Err(TypeError::new(
                                TypeErrorKind::InvalidUnaryOperation {
                                    op: op.to_string(),
                                    operand_type: operand_ty.to_string(),
                                },
                                expr.span,
                            ));
                        }
                        RhpType::Int
                    }
                    UnaryOp::BitNot => {
                        if operand_ty.is_integer() {
                            operand_ty
                        } else {
                            RhpType::Int
                        }
                    }
                    UnaryOp::Silence => {
                        let res_ty = if operand_ty == RhpType::Void || operand_ty == RhpType::Never {
                            RhpType::Null
                        } else {
                            operand_ty.into_nullable()
                        };
                        let err_ty = RhpType::Class("Throwable".to_string()).into_nullable();
                        RhpType::Tuple(vec![res_ty, err_ty])
                    }
                }
            }

            ExprKind::Binary { op, left, right } => {
                let left_ty = self.infer_expr(left, env, ctx, None)?;
                let right_ty = if matches!(
                    op,
                    BinaryOp::LogicalAnd
                        | BinaryOp::WordAnd
                        | BinaryOp::LogicalOr
                        | BinaryOp::WordOr
                ) {
                    let positive = matches!(op, BinaryOp::LogicalAnd | BinaryOp::WordAnd);
                    let facts = extract_narrowing_facts(left, positive);
                    if facts.is_empty() {
                        self.infer_expr(right, env, ctx, None)?
                    } else {
                        let mut right_env = env.clone();
                        self.apply_narrowing_facts(&mut right_env, ctx, &facts);
                        self.infer_expr(right, &mut right_env, ctx, None)?
                    }
                } else {
                    self.infer_expr(right, env, ctx, None)?
                };
                let res_ty = self.infer_binary_op(*op, &left_ty, &right_ty, expr.span)?;
                if *op == BinaryOp::Concat
                    || (*op == BinaryOp::Add && res_ty == RhpType::String)
                {
                    let l_spec = infer_string_spec_from_expr(left, env, &self.result.functions);
                    let r_spec = infer_string_spec_from_expr(right, env, &self.result.functions);
                    match (l_spec, r_spec) {
                        (Some((l, _)), Some((r, _))) => {
                            if let Err(msg) = l.concat_with(r) {
                                return Err(TypeError::new(
                                    TypeErrorKind::ContractViolation {
                                        rule: "String Encoding Lattice".to_string(),
                                        message: msg,
                                    },
                                    expr.span,
                                ));
                            }
                        }
                        (Some((l, _)), None)
                            if matches!(
                                l.encoding,
                                crate::ast::contract::StringEncoding::Sjis
                                    | crate::ast::contract::StringEncoding::EucJp
                            ) && right_ty == RhpType::String =>
                        {
                            return Err(TypeError::new(
                                TypeErrorKind::ContractViolation {
                                    rule: "String Encoding Lattice".to_string(),
                                    message: format!(
                                        "Cannot concatenate string<{}> and string<utf8>. Convert explicitly.",
                                        l.encoding
                                    ),
                                },
                                expr.span,
                            ));
                        }
                        (None, Some((r, _)))
                            if matches!(
                                r.encoding,
                                crate::ast::contract::StringEncoding::Sjis
                                    | crate::ast::contract::StringEncoding::EucJp
                            ) && left_ty == RhpType::String =>
                        {
                            return Err(TypeError::new(
                                TypeErrorKind::ContractViolation {
                                    rule: "String Encoding Lattice".to_string(),
                                    message: format!(
                                        "Cannot concatenate string<utf8> and string<{}>. Convert explicitly.",
                                        r.encoding
                                    ),
                                },
                                expr.span,
                            ));
                        }
                        _ => {}
                    }
                }
                res_ty
            }

            ExprKind::Assign { op, target, value } => {
                self.check_cyclic_reference_assignment(target, value, expr.span)?;
                let expected_lhs = match &target.kind {
                    ExprKind::Variable(var) => env.get_type(var.name),
                    _ => None,
                };
                let rhs_ty = self.infer_expr_with_expected(value, env, ctx, None, expected_lhs.as_ref())?;
                self.check_assignment(*op, target, rhs_ty, Some(value), expr.span, env, ctx)?
            }

            ExprKind::Ternary {
                condition,
                if_true,
                if_false,
            } => {
                let cond_ty = self.infer_expr(condition, env, ctx, None)?;
                if let Some(true_expr) = if_true {
                    let then_facts = extract_narrowing_facts(condition, true);
                    let else_facts = extract_narrowing_facts(condition, false);
                    let true_ty = if then_facts.is_empty() {
                        self.infer_expr_with_expected(true_expr, env, ctx, None, expected_type)?
                    } else {
                        let mut then_env = env.clone();
                        self.apply_narrowing_facts(&mut then_env, ctx, &then_facts);
                        self.infer_expr_with_expected(true_expr, &mut then_env, ctx, None, expected_type)?
                    };
                    let false_ty = if else_facts.is_empty() {
                        self.infer_expr_with_expected(if_false, env, ctx, None, expected_type)?
                    } else {
                        let mut else_env = env.clone();
                        self.apply_narrowing_facts(&mut else_env, ctx, &else_facts);
                        self.infer_expr_with_expected(if_false, &mut else_env, ctx, None, expected_type)?
                    };
                    RhpType::unify(&true_ty, &false_ty)
                } else {
                    // Elvis `$cond ?: $false_branch`
                    let false_ty = self.infer_expr_with_expected(if_false, env, ctx, None, expected_type)?;
                    RhpType::unify(&cond_ty.non_null_type(), &false_ty)
                }
            }

            ExprKind::Array(elements) => {
                if let Some(RhpType::Class(expected_name)) = expected_type {
                    if let Some(struct_info) = self.result.hierarchy.get_struct(expected_name).cloned() {
                        let mut provided = Vec::with_capacity(elements.len());
                        for el in elements {
                            if el.is_unpack {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "Cannot unpack '...' into struct '{}' literal.",
                                            struct_info.name
                                        ),
                                    },
                                    el.span,
                                ));
                            }
                            let Some(ref k) = el.key else {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "Struct '{}' array literal requires string keys for every field.",
                                            struct_info.name
                                        ),
                                    },
                                    el.span,
                                ));
                            };
                            let ExprKind::Literal(Literal::String { value: key_str, .. }) = &k.kind else {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "Struct '{}' array literal requires static string literal keys.",
                                            struct_info.name
                                        ),
                                    },
                                    k.span,
                                ));
                            };
                            provided.push((key_str.as_str(), k.span, &el.value));
                        }
                        return self.check_struct_fields_init(&struct_info, provided, env, ctx, expr.span);
                    }
                }
                let mut is_keyed = false;
                let mut elem_types = Vec::with_capacity(elements.len());
                for el in elements {
                    if let Some(ref k) = el.key {
                        is_keyed = true;
                        self.infer_expr(k, env, ctx, None)?;
                    }
                    elem_types.push(self.infer_expr(&el.value, env, ctx, None)?);
                }

                if elements.is_empty() {
                    RhpType::Array(Box::new(RhpType::Mixed))
                } else if !is_keyed {
                    let first = &elem_types[0];
                    let all_same = elem_types.iter().all(|t| t == first);
                    if all_same && !matches!(first, RhpType::Callable { .. } | RhpType::Future(_))
                    {
                        RhpType::Collection(CollectionSubtype::List(Box::new(first.clone())))
                    } else {
                        RhpType::Tuple(elem_types)
                    }
                } else {
                    let mut unified_val: Option<RhpType> = None;
                    for t in &elem_types {
                        unified_val = Some(match unified_val {
                            None => t.clone(),
                            Some(prev) => RhpType::unify(&prev, t),
                        });
                    }
                    let value_ty = unified_val.unwrap_or(RhpType::Mixed);
                    match keyed_literal_kind(elements) {
                        KeyedLiteral::Dict => {
                            RhpType::Collection(CollectionSubtype::Dict(Box::new(value_ty)))
                        }
                        KeyedLiteral::List => {
                            RhpType::Collection(CollectionSubtype::List(Box::new(value_ty)))
                        }
                        KeyedLiteral::HashMap => RhpType::Collection(CollectionSubtype::HashMap(
                            Box::new(RhpType::Mixed),
                            Box::new(value_ty),
                        )),
                    }
                }
            }

            ExprKind::ArrayIndex { array, index } => {
                let arr_ty = self.infer_expr(array, env, ctx, None)?;
                let idx_ty = if let Some(idx_expr) = index {
                    Some(self.infer_expr(idx_expr, env, ctx, None)?)
                } else {
                    None
                };

                match &arr_ty {
                    RhpType::Collection(CollectionSubtype::Dict(v))
                    | RhpType::Collection(CollectionSubtype::HashMap(_, v)) => {
                        v.as_ref().clone().into_nullable()
                    }
                    RhpType::Class(cls_name) if self.result.hierarchy.get_struct(cls_name).is_some() => {
                        return Err(TypeError::new(
                            TypeErrorKind::Custom {
                                message: format!(
                                    "Cannot index struct '{}' with '[]'; use '->field' instead.",
                                    cls_name
                                ),
                            },
                            expr.span,
                        ));
                    }
                    RhpType::Collection(sub) => sub.element_type().clone(),
                    RhpType::Array(inner) | RhpType::Iterable(inner) => (**inner).clone(),
                    RhpType::Tuple(items) => {
                        if let Some(idx_expr) = index {
                            if let ExprKind::Literal(Literal::Int { value, .. }) = idx_expr.kind {
                                if value >= 0 && (value as usize) < items.len() {
                                    items[value as usize].clone()
                                } else {
                                    RhpType::Mixed
                                }
                            } else {
                                let _ = idx_ty;
                                RhpType::Mixed
                            }
                        } else {
                            RhpType::Mixed
                        }
                    }
                    RhpType::String => RhpType::String,
                    RhpType::Bytes => RhpType::Int,
                    _ => RhpType::Dynamic,
                }
            }

            ExprKind::List(elements) => {
                let mut types = Vec::new();
                for el in elements.iter().flatten() {
                    types.push(self.infer_expr(&el.value, env, ctx, None)?);
                }
                RhpType::Tuple(types)
            }

            ExprKind::ArrowFunction {
                params,
                return_type,
                body,
            } => {
                let current_class = ctx.and_then(|c| c.enclosing_class.as_deref());
                let mut fn_env = env.clone();
                let param_types =
                    self.bind_closure_params(params, &mut fn_env, current_class, contextual_param_hints)?;

                let inferred_body_ty = self.infer_expr(body, &mut fn_env, ctx, None)?;
                let final_ret_ty = if let Some(ret_hint) = return_type {
                    let declared_ret = self.resolve_type_hint(ret_hint, current_class)?;
                    if !inferred_body_ty
                        .is_assignable_to(&declared_ret, Some(&self.result.hierarchy))
                    {
                        return Err(TypeError::new(
                            TypeErrorKind::ReturnTypeMismatch {
                                callable_kind: "arrow function".to_string(),
                                callable_name: "fn(...)".to_string(),
                                expected: declared_ret.to_string(),
                                found: inferred_body_ty.to_string(),
                            },
                            body.span,
                        ));
                    }
                    declared_ret
                } else {
                    inferred_body_ty
                };

                let mut detected_effects = std::collections::BTreeSet::new();
                self.collect_expr_effects(body, &fn_env, &mut detected_effects);

                RhpType::Callable {
                    params: Some(param_types),
                    return_type: Some(Box::new(final_ret_ty)),
                    effects: Some(detected_effects.into_iter().collect()),
                }
            }

            ExprKind::Closure {
                is_static,
                params,
                uses,
                return_type,
                body,
                ..
            } => {
                let current_class = ctx.and_then(|c| c.enclosing_class.as_deref());
                let mut closure_env = if uses.is_empty() {
                    let mut cloned = env.clone();
                    if *is_static {
                        cloned.unset("$this");
                    }
                    cloned
                } else {
                    TypeEnvironment::new()
                };
                if !*is_static && !uses.is_empty() {
                    let this_ty = if let Some(t) = env.get_type("$this") {
                        Some(t)
                    } else if current_class.is_none() {
                        Some(RhpType::Dynamic)
                    } else {
                        None
                    };
                    if let Some(this_ty) = this_ty {
                        let _ = closure_env.declare_typed(
                            "$this",
                            this_ty,
                            None,
                            expr.span,
                            Some(&self.result.hierarchy),
                        );
                    }
                }

                // Validate `use ($x)` captures (reject `&$x` reference capture!)
                for u in uses {
                    if u.by_ref {
                        return Err(TypeError::new(
                            TypeErrorKind::ClosureReferenceCaptureForbidden {
                                var_name: u.var.name.to_string(),
                            },
                            u.span,
                        ));
                    }
                    if u.var.name == "$this" || u.var.name == "this" {
                        return Err(TypeError::new(
                            TypeErrorKind::CyclicClosureCaptureForbidden {
                                target: "$this".to_string(),
                            },
                            u.span,
                        ));
                    }
                    let captured_ty = env.get_type(u.var.name).unwrap_or(RhpType::Dynamic);
                    closure_env.assign_inferred(
                        u.var.name,
                        captured_ty,
                        u.span,
                        Some(&self.result.hierarchy),
                    )?;
                }

                let param_types = self.bind_closure_params(
                    params,
                    &mut closure_env,
                    current_class,
                    contextual_param_hints,
                )?;

                let declared_ret = if let Some(ret_hint) = return_type {
                    Some(self.resolve_type_hint(ret_hint, current_class)?)
                } else {
                    None
                };

                let closure_ctx = CallableContext {
                    callable_kind: "closure".to_string(),
                    callable_name: "function(...)".to_string(),
                    return_type: declared_ret.clone().unwrap_or(RhpType::Dynamic),
                    enclosing_class: current_class.map(|s| s.to_string()),
                    is_constructor: false,
                    throws_contract: None,
                    return_contract: None,
                    effects_contract: ctx.and_then(|c| c.effects_contract.clone()),
                    catch_stack: Vec::new(),
                };

                self.check_statements(body, &mut closure_env, Some(&closure_ctx))?;

                let inferred_ret = declared_ret.unwrap_or_else(|| {
                    self.infer_closure_return_type(body, &closure_env)
                });

                let mut detected_effects = std::collections::BTreeSet::new();
                self.collect_stmts_effects(body, &closure_env, &mut detected_effects);

                RhpType::Callable {
                    params: Some(param_types),
                    return_type: Some(Box::new(inferred_ret)),
                    effects: Some(detected_effects.into_iter().collect()),
                }
            }

            ExprKind::Match { condition, arms } => {
                self.infer_expr(condition, env, ctx, None)?;
                let mut unified_arm_ty: Option<RhpType> = None;
                for arm in arms {
                    for pat in &arm.patterns {
                        self.infer_expr(pat, env, ctx, None)?;
                    }
                    let arm_ty = self.infer_expr(&arm.body, env, ctx, None)?;
                    unified_arm_ty = Some(match unified_arm_ty {
                        None => arm_ty,
                        Some(prev) => RhpType::unify(&prev, &arm_ty),
                    });
                }
                unified_arm_ty.unwrap_or(RhpType::Mixed)
            }

            ExprKind::New { class, args } => {
                let raw_name = match &class.kind {
                    ExprKind::Ident(id) => id.name,
                    _ => "object",
                };
                let class_name =
                    self.resolve_class_name(raw_name, ctx.and_then(|c| c.enclosing_class.as_deref()));

                if is_static_facade(&class_name) || is_static_only(&class_name) {
                    return Err(TypeError::new(
                        TypeErrorKind::StaticFacadeInstantiationForbidden {
                            class_name: class_name.clone(),
                        },
                        expr.span,
                    ));
                }

                if let Some(ci) = self.result.hierarchy.classes.get(&class_name) {
                    if ci.is_abstract {
                        return Err(TypeError::new(
                            TypeErrorKind::CannotInstantiateAbstractClass {
                                class_name: class_name.clone(),
                            },
                            expr.span,
                        ));
                    }

                    if ci.is_static_only {
                        return Err(TypeError::new(
                            TypeErrorKind::StaticFacadeInstantiationForbidden {
                                class_name: class_name.clone(),
                            },
                            expr.span,
                        ));
                    }

                    if ci.is_shared {
                        return Err(TypeError::new(
                            TypeErrorKind::SharedInstantiationForbidden {
                                shared_class: class_name.clone(),
                            },
                            expr.span,
                        ));
                    }
                }

                if self.result.hierarchy.interfaces.contains_key(&class_name) {
                    return Err(TypeError::new(
                        TypeErrorKind::CannotInstantiateInterface {
                            interface_name: class_name.clone(),
                        },
                        expr.span,
                    ));
                }

                if self.result.hierarchy.traits.contains_key(&class_name) {
                    return Err(TypeError::new(
                        TypeErrorKind::CannotInstantiateTrait {
                            trait_name: class_name.clone(),
                        },
                        expr.span,
                    ));
                }

                let arg_types = self.infer_arguments(args, env, ctx, None)?;

                if let Some(ctor_sig) = self
                    .result
                    .hierarchy
                    .lookup_method(&class_name, "__construct")
                    .cloned()
                {
                    let display = format!("{}::__construct", class_name);
                    self.verify_call_arguments(&display, &ctor_sig, args, &arg_types, expr.span)?;
                    self.check_callee_throws(&ctor_sig, expr.span, ctx)?;
                }

                RhpType::Class(class_name)
            }

            ExprKind::AnonymousClass { class_decl, args } => {
                let class_name = class_decl.name.name.to_string();

                self.check_class_bodies(class_decl)?;

                let arg_types = self.infer_arguments(args, env, ctx, None)?;

                if let Some(ctor_sig) = self
                    .result
                    .hierarchy
                    .lookup_method(&class_name, "__construct")
                    .cloned()
                {
                    let display = format!("{}::__construct", class_name);
                    self.verify_call_arguments(&display, &ctor_sig, args, &arg_types, expr.span)?;
                    self.check_callee_throws(&ctor_sig, expr.span, ctx)?;
                }

                RhpType::Class(class_name)
            }

            ExprKind::Clone(inner) => self.infer_expr(inner, env, ctx, None)?,

            ExprKind::Instanceof {
                expr: left,
                class: right,
            } => {
                self.infer_expr(left, env, ctx, None)?;
                self.infer_expr(right, env, ctx, None)?;
                RhpType::Bool
            }

            ExprKind::Cast { kind, expr: inner } => {
                let target_expected = match kind {
                    CastType::Bytes => Some(RhpType::Bytes),
                    CastType::String => Some(RhpType::String),
                    _ => None,
                };
                let inner_ty = self.infer_expr_with_expected(inner, env, ctx, None, target_expected.as_ref())?;
                if inner_ty.is_explicitly_nullable()
                    && matches!(
                        kind,
                        CastType::Int
                            | CastType::Float
                            | CastType::Bytes
                            | CastType::Rune
                    )
                {
                    return Err(TypeError::new(
                        TypeErrorKind::NullCoercionForbidden {
                            type_name: inner_ty.to_string(),
                            context: format!("cast to '{:?}'", kind).to_lowercase(),
                        },
                        expr.span,
                    ));
                }
                match kind {
                    CastType::Int => RhpType::Int,
                    CastType::Float => RhpType::Float,
                    CastType::String => RhpType::String,
                    CastType::Bytes => RhpType::Bytes,
                    CastType::Rune => RhpType::Rune,
                    CastType::Bool => RhpType::Bool,
                    CastType::Array => RhpType::Array(Box::new(RhpType::Mixed)),
                    CastType::Object => RhpType::Object,
                }
            }

            ExprKind::Yield { key, value, .. } => {
                if let Some(k) = key {
                    self.infer_expr(k, env, ctx, None)?;
                }
                if let Some(v) = value {
                    self.infer_expr(v, env, ctx, None)?;
                }
                RhpType::Dynamic
            }

            ExprKind::Await(inner) => {
                let inner_ty = self.infer_expr(inner, env, ctx, None)?;
                match inner_ty {
                    RhpType::Future(resolved) => *resolved,
                    other => other,
                }
            }

            ExprKind::PropertyFetch {
                object,
                property,
                is_nullsafe,
            } => {
                let obj_ty = self.infer_expr(object, env, ctx, None)?;
                if matches!(obj_ty, RhpType::Mixed) {
                    return Err(TypeError::new(
                        TypeErrorKind::MixedRequiresNarrowing {
                            op: format!("->{}", property.name),
                        },
                        expr.span,
                    ));
                }
                if obj_ty.is_explicitly_nullable() && !*is_nullsafe {
                    return Err(TypeError::new(
                        TypeErrorKind::NullableMemberAccess {
                            type_name: obj_ty.to_string(),
                            member: format!("->{}", property.name),
                        },
                        expr.span,
                    ));
                }
                let base_obj_ty = obj_ty.non_null_type();
                if matches!(base_obj_ty, RhpType::Collection(CollectionSubtype::Dict(_))) {
                    return Err(TypeError::new(
                        TypeErrorKind::DictPropertyAccessForbidden {
                            property_name: property.name.to_string(),
                        },
                        expr.span,
                    ));
                }
                if !*is_nullsafe
                    && matches!(&object.kind, ExprKind::Variable(v) if v.bare_name() == "this")
                {
                    if let Some(narrowed) = env.get_readonly_prop_override(property.name) {
                        return Ok(self.record_expr_type(expr.span, narrowed.clone()));
                    }
                }
                let prop_ty = if let RhpType::Class(ref cls_name) = base_obj_ty {
                    if let Some(struct_info) = self.result.hierarchy.get_struct(cls_name) {
                        let Some(&slot) = struct_info.field_indices.get(property.name) else {
                            return Err(TypeError::new(
                                TypeErrorKind::Custom {
                                    message: format!(
                                        "Unknown field '{}' on struct '{}'.",
                                        property.name, struct_info.name
                                    ),
                                },
                                property.span,
                            ));
                        };
                        struct_info.fields[slot].ty.clone()
                    } else {
                        self.result
                            .hierarchy
                            .lookup_property(cls_name, property.name)
                            .map(|p| p.rhp_type.clone())
                            .unwrap_or(RhpType::Dynamic)
                    }
                } else {
                    RhpType::Dynamic
                };

                if *is_nullsafe {
                    prop_ty.into_nullable()
                } else {
                    prop_ty
                }
            }

            ExprKind::DynamicPropertyFetch {
                object,
                property,
                is_nullsafe,
            } => {
                let obj_ty = self.infer_expr(object, env, ctx, None)?;
                let _ = self.infer_expr(property, env, ctx, None)?;
                if obj_ty.is_explicitly_nullable() && !*is_nullsafe {
                    return Err(TypeError::new(
                        TypeErrorKind::NullableMemberAccess {
                            type_name: obj_ty.to_string(),
                            member: "->$...".to_string(),
                        },
                        expr.span,
                    ));
                }
                let base_obj_ty = obj_ty.non_null_type();
                if matches!(base_obj_ty, RhpType::Collection(CollectionSubtype::Dict(_))) {
                    return Err(TypeError::new(
                        TypeErrorKind::DictPropertyAccessForbidden {
                            property_name: "dynamic".to_string(),
                        },
                        expr.span,
                    ));
                }
                if *is_nullsafe {
                    RhpType::Dynamic.into_nullable()
                } else {
                    RhpType::Dynamic
                }
            }

            ExprKind::StaticPropertyFetch { class, property } => {
                let resolved_cls =
                    self.resolve_class_name(class.name, ctx.and_then(|c| c.enclosing_class.as_deref()));
                self.result
                    .hierarchy
                    .lookup_property(&resolved_cls, property.name)
                    .map(|p| p.rhp_type.clone())
                    .unwrap_or(RhpType::Dynamic)
            }

            ExprKind::ClassConstFetch { class, const_name } => {
                if const_name.name == "class" {
                    RhpType::String
                } else {
                    let resolved_cls =
                        self.resolve_class_name(class.name, ctx.and_then(|c| c.enclosing_class.as_deref()));
                    if self.result.hierarchy.enums.contains_key(&resolved_cls) {
                        RhpType::Class(resolved_cls)
                    } else if let Some(cls_info) = self.result.hierarchy.classes.get(&resolved_cls) {
                        cls_info
                            .constants
                            .get(const_name.name)
                            .cloned()
                            .unwrap_or(RhpType::Mixed)
                    } else {
                        RhpType::Mixed
                    }
                }
            }

            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(ref fn_ident) = callee.kind {
                    if matches!(fn_ident.name, "concurrent" | "defer" | "task" | "join" | "select") {
                        let arg_types = self.infer_arguments(args, env, ctx, None)?;
                        let ty = if fn_ident.name == "task" {
                            RhpType::Void
                        } else {
                            resolve_facade_static_call(
                                "Future",
                                fn_ident.name,
                                &arg_types,
                                expr.span,
                                Some(&self.result.hierarchy),
                            )?
                        };
                        return Ok(self.record_expr_type(expr.span, ty));
                    }

                    if fn_ident.name == "async" {
                        let arg_types = self.infer_arguments(args, env, ctx, None)?;
                        let inner = arg_types.into_iter().next().unwrap_or(RhpType::Mixed);
                        return Ok(self.record_expr_type(expr.span, RhpType::Future(Box::new(inner))));
                    }

                    let resolved_fn_name = self.use_aliases.get(fn_ident.name).cloned().unwrap_or_else(|| fn_ident.name.to_string());
                    if let Some(sig) = self.result.functions.get(&resolved_fn_name).or_else(|| self.result.functions.get(fn_ident.name)).cloned() {
                        let param_hints: Vec<RhpType> =
                            sig.params.iter().map(|p| p.rhp_type.clone()).collect();
                        let arg_types =
                            self.infer_arguments(args, env, ctx, Some(&param_hints))?;
                        self.verify_call_arguments(
                            &resolved_fn_name,
                            &sig,
                            args,
                            &arg_types,
                            expr.span,
                        )?;
                        self.check_callee_throws(&sig, expr.span, ctx)?;
                        self.check_callee_effects(
                            &resolved_fn_name,
                            sig.contract.as_ref().and_then(|c| c.effects.as_ref()),
                            expr.span,
                            ctx,
                        )?;
                        self.check_call_string_contracts(&resolved_fn_name, &sig, args, env)?;
                        return Ok(self.record_expr_type(expr.span, sig.return_type));
                    } else {
                        for eff in crate::type_system::contracts::builtin_function_effects(fn_ident.name) {
                            self.check_effect_allowed(eff, fn_ident.name, expr.span, ctx)?;
                        }
                    }
                }

                let callee_ty = self.infer_expr(callee, env, ctx, None)?;
                let ret_ty = match callee_ty {
                    RhpType::String => {
                        return Err(TypeError::new(
                            TypeErrorKind::DynamicCallForbidden,
                            expr.span,
                        ));
                    }
                    RhpType::Callable {
                        return_type: Some(r),
                        effects: closure_effects,
                        ..
                    } => {
                        self.check_closure_call_effects(&closure_effects, expr.span, ctx)?;
                        let _ = self.infer_arguments(args, env, ctx, None)?;
                        *r
                    }
                    RhpType::Callable {
                        return_type: None,
                        effects: closure_effects,
                        ..
                    } => {
                        self.check_closure_call_effects(&closure_effects, expr.span, ctx)?;
                        let _ = self.infer_arguments(args, env, ctx, None)?;
                        RhpType::Dynamic
                    }
                    RhpType::Class(ref cls_name) => {
                        if let Some(sig) = self
                            .result
                            .hierarchy
                            .lookup_method(cls_name, "__invoke")
                            .cloned()
                        {
                            let param_hints: Vec<RhpType> =
                                sig.params.iter().map(|p| p.rhp_type.clone()).collect();
                            let arg_types =
                                self.infer_arguments(args, env, ctx, Some(&param_hints))?;
                            let display = format!("{}::__invoke", cls_name);
                            self.verify_call_arguments(&display, &sig, args, &arg_types, expr.span)?;
                            self.check_callee_throws(&sig, expr.span, ctx)?;
                            self.check_callee_effects(
                                &display,
                                sig.contract.as_ref().and_then(|c| c.effects.as_ref()),
                                expr.span,
                                ctx,
                            )?;
                            sig.return_type
                        } else {
                            let _ = self.infer_arguments(args, env, ctx, None)?;
                            RhpType::Dynamic
                        }
                    }
                    _ => {
                        let _ = self.infer_arguments(args, env, ctx, None)?;
                        RhpType::Dynamic
                    }
                };
                if let ExprKind::Ident(ref fn_ident) = callee.kind {
                    if matches!(fn_ident.name, "call_user_func" | "call_user_func_array") {
                        if let Some(first_arg) = args.first() {
                            let arg0_ty = self.infer_expr(&first_arg.value, env, ctx, None)?;
                            if matches!(arg0_ty, RhpType::String) {
                                return Err(TypeError::new(
                                    TypeErrorKind::StringCallbackForbidden {
                                        function_name: fn_ident.name.to_string(),
                                        callback_name: extract_string_literal_preview(&first_arg.value),
                                    },
                                    first_arg.span,
                                ));
                            }
                        }
                    }
                }
                ret_ty
            }

            ExprKind::StaticCall {
                target,
                method,
                args,
            } => {
                let target_name = match &target.kind {
                    ExprKind::Ident(id) => id.name,
                    _ => "",
                };

                let resolved_target: String =
                    self.resolve_class_name(target_name, ctx.and_then(|c| c.enclosing_class.as_deref()));

                // 1. Check if calling a built-in Static Facade (`Arr`, `Str`, `Int`, `Float`, `Future`, `Sys`, `phpFun`, etc.)
                if is_static_facade(&resolved_target) {
                    let arg_types = self.infer_arguments(args, env, ctx, None)?;
                    if matches!(resolved_target.as_str(), "phpFun" | "Arr") {
                        check_facade_string_callback(method.name, args, &arg_types)?;
                    }
                    for eff in crate::type_system::contracts::builtin_method_effects(&resolved_target, method.name) {
                        let target_disp = format!("{}::{}", resolved_target, method.name);
                        self.check_effect_allowed(eff, &target_disp, expr.span, ctx)?;
                    }
                    resolve_facade_static_call(
                        &resolved_target,
                        method.name,
                        &arg_types,
                        expr.span,
                        Some(&self.result.hierarchy),
                    )?
                } else if let Some(struct_info) = self
                    .result
                    .hierarchy
                    .get_struct(&resolved_target)
                    .or_else(|| self.result.hierarchy.get_struct(target_name))
                    .cloned()
                {
                    let arg_types = self.infer_arguments(args, env, ctx, None)?;
                    match method.name {
                        "fromDict" => {
                            if args.is_empty() || args.len() > 2 {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "{}::fromDict() expects 1 or 2 arguments ($dict, strict?: bool).",
                                            struct_info.name
                                        ),
                                    },
                                    expr.span,
                                ));
                            }
                            let first_ty = &arg_types[0];
                            if !matches!(
                                first_ty,
                                RhpType::Collection(CollectionSubtype::Dict(_))
                                    | RhpType::Array(_)
                                    | RhpType::Dynamic
                                    | RhpType::Mixed
                            ) {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "{}::fromDict() argument 1 expects dict, got {}.",
                                            struct_info.name, first_ty
                                        ),
                                    },
                                    args[0].value.span,
                                ));
                            }
                            if args.len() == 2 && !arg_types[1].is_assignable_to(&RhpType::Bool, Some(&self.result.hierarchy)) {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "{}::fromDict() strict argument expects bool, got {}.",
                                            struct_info.name, arg_types[1]
                                        ),
                                    },
                                    args[1].value.span,
                                ));
                            }
                            RhpType::Class(struct_info.name)
                        }
                        "fromJson" => {
                            if args.is_empty() || args.len() > 2 {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "{}::fromJson() expects 1 or 2 arguments ($json, strict?: bool).",
                                            struct_info.name
                                        ),
                                    },
                                    expr.span,
                                ));
                            }
                            if !arg_types[0].is_assignable_to(&RhpType::String, Some(&self.result.hierarchy)) {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "{}::fromJson() argument 1 expects string, got {}.",
                                            struct_info.name, arg_types[0]
                                        ),
                                    },
                                    args[0].value.span,
                                ));
                            }
                            if args.len() == 2 && !arg_types[1].is_assignable_to(&RhpType::Bool, Some(&self.result.hierarchy)) {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "{}::fromJson() strict argument expects bool, got {}.",
                                            struct_info.name, arg_types[1]
                                        ),
                                    },
                                    args[1].value.span,
                                ));
                            }
                            RhpType::Class(struct_info.name)
                        }
                        other => {
                            return Err(TypeError::new(
                                TypeErrorKind::Custom {
                                    message: format!(
                                        "struct '{}' cannot have behavior, use class (unknown static method '{}').",
                                        struct_info.name, other
                                    ),
                                },
                                method.span,
                            ));
                        }
                    }
                } else if let Some(sig) = self
                    .result
                    .hierarchy
                    .lookup_method(&resolved_target, method.name)
                    .cloned()
                {
                    // 2. Declared user class/enum/trait static method call
                    let param_hints: Vec<RhpType> =
                        sig.params.iter().map(|p| p.rhp_type.clone()).collect();
                    let arg_types = self.infer_arguments(args, env, ctx, Some(&param_hints))?;
                    let display = format!("{}::{}", resolved_target, method.name);
                    self.verify_call_arguments(&display, &sig, args, &arg_types, expr.span)?;
                    self.check_callee_throws(&sig, expr.span, ctx)?;
                    self.check_callee_effects(
                        &display,
                        sig.contract.as_ref().and_then(|c| c.effects.as_ref()),
                        expr.span,
                        ctx,
                    )?;
                    sig.return_type
                } else if !matches!(target.kind, ExprKind::Ident(_)) {
                    let _ = self.infer_expr(target, env, ctx, None)?;
                    let _ = self.infer_arguments(args, env, ctx, None)?;
                    RhpType::Dynamic
                } else if crate::lexer::facade::is_native_or_plugin_facade(&resolved_target)
                    || self
                        .result
                        .hierarchy
                        .lookup_method(&resolved_target, "__forwardTo")
                        .is_some()
                {
                    let _ = self.infer_arguments(args, env, ctx, None)?;
                    RhpType::Dynamic
                } else {
                    return Err(TypeError::new(
                        TypeErrorKind::UndefinedStaticMethod {
                            class_name: resolved_target,
                            method_name: method.name.to_string(),
                        },
                        expr.span,
                    ));
                }
            }

            ExprKind::MethodCall {
                object,
                method,
                args,
                is_nullsafe,
            } => {
                let obj_ty = self.infer_expr(object, env, ctx, None)?;
                if matches!(obj_ty, RhpType::Mixed) {
                    return Err(TypeError::new(
                        TypeErrorKind::MixedRequiresNarrowing {
                            op: format!("->{}()", method.name),
                        },
                        expr.span,
                    ));
                }
                if obj_ty.is_explicitly_nullable() && !*is_nullsafe {
                    return Err(TypeError::new(
                        TypeErrorKind::NullableMemberAccess {
                            type_name: obj_ty.to_string(),
                            member: format!("->{}()", method.name),
                        },
                        expr.span,
                    ));
                }
                let base_obj_ty = obj_ty.non_null_type();
                if let RhpType::Class(ref cls_name) = base_obj_ty {
                    if let Some(struct_info) = self.result.hierarchy.get_struct(cls_name).cloned() {
                        let out_ty = match method.name {
                            "with" => {
                                for arg in args {
                                    let Some(ref arg_name) = arg.name else {
                                        return Err(TypeError::new(
                                            TypeErrorKind::Custom {
                                                message: format!(
                                                    "{}->with(...) requires named arguments (e.g. ->with('field' => value)).",
                                                    struct_info.name
                                                ),
                                            },
                                            arg.span,
                                        ));
                                    };
                                    let Some(&slot) = struct_info.field_indices.get(arg_name.name) else {
                                        return Err(TypeError::new(
                                            TypeErrorKind::Custom {
                                                message: format!(
                                                    "Unknown field '{}' in {}->with(...).",
                                                    arg_name.name, struct_info.name
                                                ),
                                            },
                                            arg_name.span,
                                        ));
                                    };
                                    let expected_field_ty = struct_info.fields[slot].ty.clone();
                                    let actual_ty = self.infer_expr_with_expected(
                                        &arg.value,
                                        env,
                                        ctx,
                                        None,
                                        Some(&expected_field_ty),
                                    )?;
                                    if !actual_ty.is_assignable_to(&expected_field_ty, Some(&self.result.hierarchy)) {
                                        return Err(TypeError::new(
                                            TypeErrorKind::Custom {
                                                message: format!(
                                                    "Type mismatch for field '{}' in {}->with(...): expected {}, got {}.",
                                                    arg_name.name, struct_info.name, expected_field_ty, actual_ty
                                                ),
                                            },
                                            arg.value.span,
                                        ));
                                    }
                                }
                                RhpType::Class(struct_info.name)
                            }
                            "toDict" => {
                                if !args.is_empty() {
                                    return Err(TypeError::new(
                                        TypeErrorKind::Custom {
                                            message: format!("{}->toDict() takes 0 arguments.", struct_info.name),
                                        },
                                        expr.span,
                                    ));
                                }
                                RhpType::Collection(CollectionSubtype::Dict(Box::new(RhpType::Mixed)))
                            }
                            "toJson" => {
                                if !args.is_empty() {
                                    return Err(TypeError::new(
                                        TypeErrorKind::Custom {
                                            message: format!("{}->toJson() takes 0 arguments.", struct_info.name),
                                        },
                                        expr.span,
                                    ));
                                }
                                RhpType::String
                            }
                            other => {
                                return Err(TypeError::new(
                                    TypeErrorKind::Custom {
                                        message: format!(
                                            "struct '{}' cannot have behavior, use class (unknown method '{}').",
                                            struct_info.name, other
                                        ),
                                    },
                                    method.span,
                                ));
                            }
                        };
                        return Ok(if *is_nullsafe || obj_ty.accepts_null() {
                            out_ty.into_nullable()
                        } else {
                            out_ty
                        });
                    }
                }
                if matches!(method.name, "remove" | "forget" | "delete") {
                    if matches!(base_obj_ty, RhpType::Tuple(_)) {
                        return Err(TypeError::new(
                            TypeErrorKind::Custom {
                                message: "A tuple has a fixed length, so it has no remove(). Use a list and call list->remove(int).".to_string(),
                            },
                            expr.span,
                        ));
                    }
                    if slow_element_removal(&base_obj_ty) {
                        self.result.warnings.push(TypeWarning {
                            code: "slow-collection-remove",
                            message: SLOW_REMOVE_WARNING.to_string(),
                            span: expr.span,
                        });
                    }
                }

                // Provide contextual element type hints for collection functional methods (`map`, `filter`, `reject`, `find`, `reduce`)
                let collection_cb_hints: Option<Vec<RhpType>> =
                    if let RhpType::Collection(ref sub) = base_obj_ty {
                        let elem = sub.element_type().clone();
                        match method.name {
                            "map" | "filter" | "reject" | "find" => Some(vec![elem]),
                            "reduce" => Some(vec![elem.clone(), elem]),
                            _ => None,
                        }
                    } else {
                        None
                    };

                // 1. Built-in fluent methods (`Arr::list()->map()`, `Int::i64()->add()`, `Future->wait()`, `HTTP`, `Image`, `DB`)
                if let Some(ref cb_hints) = collection_cb_hints {
                    let mut arg_types = Vec::with_capacity(args.len());
                    for (i, arg) in args.iter().enumerate() {
                        let hints = if i == 0 {
                            Some(cb_hints.as_slice())
                        } else {
                            None
                        };
                        arg_types.push(self.infer_expr(&arg.value, env, ctx, hints)?);
                    }
                    if let (Some(first_arg), Some(RhpType::String)) = (args.first(), arg_types.first()) {
                        return Err(TypeError::new(
                            TypeErrorKind::StringCallbackForbidden {
                                function_name: method.name.to_string(),
                                callback_name: extract_string_literal_preview(&first_arg.value),
                            },
                            first_arg.span,
                        ));
                    }
                    if let Some(fluent_ret) =
                        resolve_builtin_fluent_method(&base_obj_ty, method.name, &arg_types)
                    {
                        let final_ty = if *is_nullsafe {
                            fluent_ret.into_nullable()
                        } else {
                            fluent_ret
                        };
                        return Ok(self.record_expr_type(expr.span, final_ty));
                    }
                }

                // 2. User-defined class/interface/trait/enum method calls
                if let RhpType::Class(ref cls_name) = base_obj_ty {
                    if let Some(sig) = self
                        .result
                        .hierarchy
                        .lookup_method(cls_name, method.name)
                        .cloned()
                    {
                        let param_hints: Vec<RhpType> =
                            sig.params.iter().map(|p| p.rhp_type.clone()).collect();
                        let arg_types =
                            self.infer_arguments(args, env, ctx, Some(&param_hints))?;
                        let display = format!("{}::{}", cls_name, method.name);
                        self.verify_call_arguments(&display, &sig, args, &arg_types, expr.span)?;
                        self.check_callee_throws(&sig, expr.span, ctx)?;
                        self.check_callee_effects(
                            &display,
                            sig.contract.as_ref().and_then(|c| c.effects.as_ref()),
                            expr.span,
                            ctx,
                        )?;
                        let final_ty = if *is_nullsafe {
                            sig.return_type.into_nullable()
                        } else {
                            sig.return_type
                        };
                        return Ok(self.record_expr_type(expr.span, final_ty));
                    }
                }

                // 3. Built-in fluent methods without collection callback hints
                let arg_types = self.infer_arguments(args, env, ctx, None)?;
                if matches!(method.name, "remove" | "forget" | "delete") {
                    check_remove_argument(&base_obj_ty, &arg_types, expr.span)?;
                }
                if let Some(fluent_ret) =
                    resolve_builtin_fluent_method(&base_obj_ty, method.name, &arg_types)
                {
                    let final_ty = if *is_nullsafe {
                        fluent_ret.into_nullable()
                    } else {
                        fluent_ret
                    };
                    return Ok(self.record_expr_type(expr.span, final_ty));
                }

                if base_obj_ty == RhpType::Bytes {
                    return Err(TypeError::new(
                        TypeErrorKind::Custom {
                            message: format!(
                                "Method {}() is not supported on bytes. Call ->decode() first to get a string.",
                                method.name
                            ),
                        },
                        expr.span,
                    ));
                }

                if matches!(base_obj_ty, RhpType::Dynamic | RhpType::Object) {
                    return Ok(self.record_expr_type(
                        expr.span,
                        if *is_nullsafe {
                            RhpType::Dynamic.into_nullable()
                        } else {
                            RhpType::Dynamic
                        },
                    ));
                }

                if let RhpType::Class(ref cls_name) = base_obj_ty {
                    if method.name == "toJson" {
                        let ret = if *is_nullsafe {
                            RhpType::String.into_nullable()
                        } else {
                            RhpType::String
                        };
                        return Ok(self.record_expr_type(expr.span, ret));
                    }

                    let is_throwable = crate::type_system::contracts::is_builtin_throwable(cls_name)
                        || self.result.hierarchy.is_subtype_of(cls_name, "Throwable");
                    if is_throwable
                        && matches!(
                            method.name,
                            "getFile"
                                | "getLine"
                                | "getTrace"
                                | "getPrevious"
                                | "source"
                                | "rootCause"
                                | "getRootCause"
                                | "chain"
                                | "getChain"
                                | "getMessage"
                                | "getCode"
                                | "getTraceAsString"
                                | "getSeverity"
                        )
                    {
                        let ret = match method.name {
                            "getLine" | "getCode" | "getSeverity" => RhpType::Int,
                            "getFile" | "getMessage" | "getTraceAsString" | "source" => {
                                RhpType::String
                            }
                            _ => RhpType::Dynamic,
                        };
                        let final_ty = if *is_nullsafe {
                            ret.into_nullable()
                        } else {
                            ret
                        };
                        return Ok(self.record_expr_type(expr.span, final_ty));
                    }

                    if matches!(
                        cls_name.as_str(),
                        "Semaphore"
                            | "Application"
                            | "Container"
                            | "Illuminate\\Foundation\\Application"
                            | "Illuminate\\Container\\Container"
                    ) || self
                        .result
                        .hierarchy
                        .lookup_method(cls_name, "__call")
                        .is_some()
                    {
                        let final_ty = if *is_nullsafe {
                            RhpType::Dynamic.into_nullable()
                        } else {
                            RhpType::Dynamic
                        };
                        return Ok(self.record_expr_type(expr.span, final_ty));
                    }
                }

                return Err(TypeError::new(
                    TypeErrorKind::UndefinedMethod {
                        class_name: base_obj_ty.to_string(),
                        method_name: method.name.to_string(),
                    },
                    expr.span,
                ));
            }

            ExprKind::DynamicMethodCall {
                object,
                method,
                args,
                is_nullsafe,
            } => {
                let obj_ty = self.infer_expr(object, env, ctx, None)?;
                let _ = self.infer_expr(method, env, ctx, None)?;
                let _ = self.infer_arguments(args, env, ctx, None)?;
                if obj_ty.is_explicitly_nullable() && !*is_nullsafe {
                    return Err(TypeError::new(
                        TypeErrorKind::NullableMemberAccess {
                            type_name: obj_ty.to_string(),
                            member: "->$...()".to_string(),
                        },
                        expr.span,
                    ));
                }
                if *is_nullsafe {
                    RhpType::Dynamic.into_nullable()
                } else {
                    RhpType::Dynamic
                }
            }

            ExprKind::Isset { operand, lowered } => {
                if let ExprKind::Variable(var) = &operand.kind {
                    return Err(TypeError::new(
                        TypeErrorKind::BareVariableIssetForbidden {
                            var_name: var.name.to_string(),
                        },
                        operand.span,
                    ));
                }

                if let ExprKind::PropertyFetch { object, property, .. } = &operand.kind {
                    let obj_ty = self.infer_expr(object, env, ctx, None)?;
                    let base_obj = obj_ty.non_null_type();
                    if let RhpType::Class(ref cls_name) = base_obj {
                        let has_isset_hook = self
                            .result
                            .hierarchy
                            .lookup_method(cls_name, "__isset")
                            .is_some();
                        if !has_isset_hook {
                            if let Some(prop) = self.result.hierarchy.lookup_property(cls_name, property.name) {
                                if !obj_ty.accepts_null() && !prop.rhp_type.accepts_null() {
                                    return Err(TypeError::new(
                                        TypeErrorKind::RedundantIssetCheck {
                                            operand_type: prop.rhp_type.to_string(),
                                        },
                                        operand.span,
                                    ));
                                }
                            }
                        }
                    }
                } else if !matches!(operand.kind, ExprKind::ArrayIndex { .. }) {
                    let op_ty = self.infer_expr(operand, env, ctx, None)?;
                    if !op_ty.accepts_null() {
                        return Err(TypeError::new(
                            TypeErrorKind::RedundantIssetCheck {
                                operand_type: op_ty.to_string(),
                            },
                            operand.span,
                        ));
                    }
                } else {
                    let _ = self.infer_expr(operand, env, ctx, None)?;
                }

                let _ = self.infer_expr(lowered, env, ctx, None)?;
                RhpType::Bool
            }
        };

        Ok(self.record_expr_type(expr.span, inferred))
    }

    #[inline]
    fn record_expr_type(&mut self, span: Span, ty: RhpType) -> RhpType {
        self.result.expr_types.insert(span, ty.clone());
        ty
    }

    fn infer_arguments(
        &mut self,
        args: &[Argument<'_>],
        env: &mut TypeEnvironment,
        ctx: Option<&CallableContext>,
        param_hints: Option<&[RhpType]>,
    ) -> Result<Vec<RhpType>, TypeError> {
        let mut types = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let expected_type = param_hints.and_then(|hints| hints.get(i));
            let contextual = expected_type.and_then(|hint| {
                if let RhpType::Callable {
                    params: Some(cb_params),
                    ..
                } = hint
                {
                    Some(cb_params.as_slice())
                } else {
                    None
                }
            });
            types.push(self.infer_expr_with_expected(&arg.value, env, ctx, contextual, expected_type)?);
        }
        Ok(types)
    }

    fn bind_closure_params(
        &mut self,
        params: &[Param<'_>],
        fn_env: &mut TypeEnvironment,
        current_class: Option<&str>,
        contextual_param_hints: Option<&[RhpType]>,
    ) -> Result<Vec<RhpType>, TypeError> {
        let mut param_types = Vec::with_capacity(params.len());
        let mut has_seen_optional = false;
        let mut first_opt_name = String::new();

        for (idx, param) in params.iter().enumerate() {
            if param.default_value.is_some() {
                has_seen_optional = true;
                if first_opt_name.is_empty() {
                    first_opt_name = param.name.name.to_string();
                }
            } else if !param.is_variadic && has_seen_optional {
                return Err(TypeError::new(
                    TypeErrorKind::RequiredParameterAfterOptional {
                        callable_name: "closure".to_string(),
                        param_name: param.name.name.to_string(),
                        optional_param_name: first_opt_name.clone(),
                    },
                    param.span,
                ));
            }

            let declared = if let Some(ref hint) = param.type_hint {
                Some(self.resolve_type_hint(hint, current_class)?)
            } else {
                None
            };

            let default_ty = if let Some(ref def_expr) = param.default_value {
                Some(self.infer_expr_with_expected(def_expr, fn_env, None, None, declared.as_ref())?)
            } else {
                None
            };

            if let Some(declared) = declared {
                if let Some(ref def_t) = default_ty {
                    if !def_t.is_assignable_to(&declared, Some(&self.result.hierarchy)) {
                        return Err(TypeError::new(
                            TypeErrorKind::ParameterDefaultTypeMismatch {
                                callable_name: "closure".to_string(),
                                param_name: param.name.name.to_string(),
                                expected: declared.to_string(),
                                found: def_t.to_string(),
                            },
                            param.span,
                        ));
                    }
                }
                fn_env.declare_typed(
                    param.name.name,
                    declared.clone(),
                    default_ty.as_ref(),
                    param.span,
                    Some(&self.result.hierarchy),
                )?;
                param_types.push(declared);
            } else {
                // Dynamically infer closure parameter type from contextual hints (e.g. `Arr::list([1, 2])->map(fn($n) => $n * 2)`)
                // or default parameter value, falling back to `Dynamic`.
                let inferred = contextual_param_hints
                    .and_then(|hints| hints.get(idx).cloned())
                    .filter(|t| !matches!(t, RhpType::Mixed))
                    .or(default_ty)
                    .unwrap_or(RhpType::Dynamic);
                fn_env.assign_inferred(
                    param.name.name,
                    inferred.clone(),
                    param.span,
                    Some(&self.result.hierarchy),
                )?;
                param_types.push(inferred);
            }
        }

        Ok(param_types)
    }

    fn infer_closure_return_type(&self, stmts: &[Stmt<'_>], env: &TypeEnvironment) -> RhpType {
        let mut ret_ty: Option<RhpType> = None;
        for stmt in stmts {
            if let StmtKind::Return(Some(ref expr)) = stmt.kind {
                if let Some(ty) = self.result.expr_types.get(&expr.span) {
                    ret_ty = Some(match ret_ty {
                        None => ty.clone(),
                        Some(prev) => RhpType::unify(&prev, ty),
                    });
                } else if let ExprKind::Variable(ref v) = expr.kind {
                    if let Some(ty) = env.get_type(v.name) {
                        ret_ty = Some(match ret_ty {
                            None => ty,
                            Some(prev) => RhpType::unify(&prev, &ty),
                        });
                    }
                }
            }
        }
        ret_ty.unwrap_or(RhpType::Dynamic)
    }

    fn infer_binary_op(
        &self,
        op: BinaryOp,
        left_ty: &RhpType,
        right_ty: &RhpType,
        span: Span,
    ) -> Result<RhpType, TypeError> {
        match op {
            // Addition (+) supports numeric addition AND string concatenation
            BinaryOp::Add => {
                if left_ty == &RhpType::Bytes && right_ty == &RhpType::Bytes {
                    return Err(TypeError::new(
                        TypeErrorKind::Custom {
                            message: "Cannot concatenate bytes using the '+' operator. Use BytesBuffer or decode to string first.".to_string(),
                        },
                        span,
                    ));
                }
                if left_ty == &RhpType::Bytes || right_ty == &RhpType::Bytes {
                    return Err(TypeError::new(
                        TypeErrorKind::Custom {
                            message: "Cannot concatenate string and bytes. Decode the bytes or convert the string explicitly.".to_string(),
                        },
                        span,
                    ));
                }
                if left_ty == &RhpType::Rune || right_ty == &RhpType::Rune {
                    return Err(TypeError::new(
                        TypeErrorKind::Custom {
                            message: "Cannot concatenate or add rune using '+' operator. Call ->toString() or ->toInt() explicitly.".to_string(),
                        },
                        span,
                    ));
                }

                let left_is_string = left_ty == &RhpType::String
                    || matches!(left_ty, RhpType::Union(u) if u.iter().all(|m| m == &RhpType::String));
                let right_is_string = right_ty == &RhpType::String
                    || matches!(right_ty, RhpType::Union(u) if u.iter().all(|m| m == &RhpType::String));

                if left_is_string && right_is_string {
                    return Ok(RhpType::String);
                }

                // If one side is string, the other MUST be string (or Dynamic)
                if left_is_string {
                    if matches!(right_ty, RhpType::Dynamic) {
                        return Ok(RhpType::String);
                    }
                    if right_ty.is_explicitly_nullable() {
                        return Err(TypeError::new(
                            TypeErrorKind::NullCoercionForbidden {
                                type_name: right_ty.to_string(),
                                context: "string concatenation '+'".to_string(),
                            },
                            span,
                        ));
                    }
                    return Err(TypeError::new(
                        TypeErrorKind::InvalidBinaryOperation {
                            op: "+".to_string(),
                            left_type: left_ty.to_string(),
                            right_type: right_ty.to_string(),
                        },
                        span,
                    ));
                }
                if right_is_string {
                    if matches!(left_ty, RhpType::Dynamic) {
                        return Ok(RhpType::String);
                    }
                    if left_ty.is_explicitly_nullable() {
                        return Err(TypeError::new(
                            TypeErrorKind::NullCoercionForbidden {
                                type_name: left_ty.to_string(),
                                context: "string concatenation '+'".to_string(),
                            },
                            span,
                        ));
                    }
                    return Err(TypeError::new(
                        TypeErrorKind::InvalidBinaryOperation {
                            op: "+".to_string(),
                            left_type: left_ty.to_string(),
                            right_type: right_ty.to_string(),
                        },
                        span,
                    ));
                }

                let is_valid_operand = |t: &RhpType| -> bool {
                    t.is_numeric()
                        || matches!(t, RhpType::Dynamic)
                        || matches!(t, RhpType::Union(u) if u.iter().any(|m| m.is_numeric()))
                };

                if !is_valid_operand(left_ty) || !is_valid_operand(right_ty) {
                    if matches!(left_ty, RhpType::Mixed) || matches!(right_ty, RhpType::Mixed) {
                        return Err(TypeError::new(
                            TypeErrorKind::MixedRequiresNarrowing {
                                op: "+".to_string(),
                            },
                            span,
                        ));
                    }
                    return Err(TypeError::new(
                        TypeErrorKind::InvalidBinaryOperation {
                            op: "+".to_string(),
                            left_type: left_ty.to_string(),
                            right_type: right_ty.to_string(),
                        },
                        span,
                    ));
                }

                if left_ty.is_float() || right_ty.is_float() {
                    return Ok(RhpType::Float);
                }
                Ok(RhpType::Int)
            }

            // Arithmetic: -, *, /, %, **
            BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Mod
            | BinaryOp::Pow => {
                // Reject non-numeric static primitives like string, bool, array in arithmetic
                let is_valid_operand = |t: &RhpType| -> bool {
                    t.is_numeric()
                        || matches!(t, RhpType::Dynamic)
                        || matches!(t, RhpType::Union(u) if u.iter().any(|m| m.is_numeric()))
                };

                if !is_valid_operand(left_ty) || !is_valid_operand(right_ty) {
                    if matches!(left_ty, RhpType::Mixed) || matches!(right_ty, RhpType::Mixed) {
                        return Err(TypeError::new(
                            TypeErrorKind::MixedRequiresNarrowing {
                                op: op.to_string(),
                            },
                            span,
                        ));
                    }
                    return Err(TypeError::new(
                        TypeErrorKind::InvalidBinaryOperation {
                            op: op.to_string(),
                            left_type: left_ty.to_string(),
                            right_type: right_ty.to_string(),
                        },
                        span,
                    ));
                }

                if left_ty.is_float() || right_ty.is_float() {
                    return Ok(RhpType::Float);
                }
                Ok(RhpType::Int)
            }

            // Legacy String concatenation `.` fallback
            BinaryOp::Concat => {
                if matches!(left_ty, RhpType::Mixed) || matches!(right_ty, RhpType::Mixed) {
                    return Err(TypeError::new(
                        TypeErrorKind::MixedRequiresNarrowing {
                            op: ".".to_string(),
                        },
                        span,
                    ));
                }
                if left_ty.is_explicitly_nullable() {
                    return Err(TypeError::new(
                        TypeErrorKind::NullCoercionForbidden {
                            type_name: left_ty.to_string(),
                            context: "string concatenation '.'".to_string(),
                        },
                        span,
                    ));
                }
                if right_ty.is_explicitly_nullable() {
                    return Err(TypeError::new(
                        TypeErrorKind::NullCoercionForbidden {
                            type_name: right_ty.to_string(),
                            context: "string concatenation '.'".to_string(),
                        },
                        span,
                    ));
                }
                if left_ty == &RhpType::Bytes && right_ty == &RhpType::Bytes {
                    return Err(TypeError::new(
                        TypeErrorKind::Custom {
                            message: "Cannot concatenate bytes using the '+' operator. Use BytesBuffer or decode to string first.".to_string(),
                        },
                        span,
                    ));
                }
                if left_ty == &RhpType::Bytes || right_ty == &RhpType::Bytes {
                    return Err(TypeError::new(
                        TypeErrorKind::Custom {
                            message: "Cannot concatenate string and bytes. Decode the bytes or convert the string explicitly.".to_string(),
                        },
                        span,
                    ));
                }
                if left_ty == &RhpType::Rune || right_ty == &RhpType::Rune {
                    return Err(TypeError::new(
                        TypeErrorKind::Custom {
                            message: "Cannot concatenate rune using '.' operator. Call ->toString() explicitly.".to_string(),
                        },
                        span,
                    ));
                }
                Ok(RhpType::String)
            }

            // Bitwise operations
            BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::Shl
            | BinaryOp::Shr => {
                Ok(RhpType::Int)
            }

            // Strict equality & non-equality comparisons
            BinaryOp::Eq | BinaryOp::NotEq | BinaryOp::Identical | BinaryOp::NotIdentical => {
                if !left_ty.is_strictly_comparable_to(right_ty, Some(&self.result.hierarchy)) {
                    return Err(TypeError::new(
                        TypeErrorKind::InvalidBinaryOperation {
                            op: match op {
                                BinaryOp::Eq => "==".to_string(),
                                BinaryOp::NotEq => "!=".to_string(),
                                BinaryOp::Identical => "===".to_string(),
                                BinaryOp::NotIdentical => "!==".to_string(),
                                _ => op.to_string(),
                            },
                            left_type: left_ty.to_string(),
                            right_type: right_ty.to_string(),
                        },
                        span,
                    ));
                }
                Ok(RhpType::Bool)
            }

            // Relational comparisons & Spaceship `<=>`
            BinaryOp::Lt
            | BinaryOp::Gt
            | BinaryOp::LtEq
            | BinaryOp::GtEq
            | BinaryOp::Spaceship => {
                if !left_ty.is_relationally_comparable_to(right_ty) {
                    if matches!(left_ty, RhpType::Mixed) || matches!(right_ty, RhpType::Mixed) {
                        return Err(TypeError::new(
                            TypeErrorKind::MixedRequiresNarrowing {
                                op: op.to_string(),
                            },
                            span,
                        ));
                    }
                    if left_ty.is_explicitly_nullable() || right_ty.is_explicitly_nullable() {
                        let nullable_ty = if left_ty.is_explicitly_nullable() {
                            left_ty
                        } else {
                            right_ty
                        };
                        return Err(TypeError::new(
                            TypeErrorKind::NullCoercionForbidden {
                                type_name: nullable_ty.to_string(),
                                context: format!("relational comparison '{}'", op),
                            },
                            span,
                        ));
                    }
                    return Err(TypeError::new(
                        TypeErrorKind::InvalidBinaryOperation {
                            op: op.to_string(),
                            left_type: left_ty.to_string(),
                            right_type: right_ty.to_string(),
                        },
                        span,
                    ));
                }
                if matches!(op, BinaryOp::Spaceship) {
                    Ok(RhpType::Int)
                } else {
                    Ok(RhpType::Bool)
                }
            }

            // Logical operations
            BinaryOp::LogicalAnd
            | BinaryOp::LogicalOr
            | BinaryOp::WordAnd
            | BinaryOp::WordOr
            | BinaryOp::WordXor => Ok(RhpType::Bool),

            // Null coalescing `$left ?? $right`
            BinaryOp::Coalesce => {
                if matches!(left_ty, RhpType::Null) {
                    Ok(right_ty.clone())
                } else if left_ty.accepts_null() {
                    Ok(RhpType::unify(&left_ty.non_null_type(), right_ty))
                } else {
                    Ok(left_ty.clone())
                }
            }

            // Range operator `..` produces a List collection
            BinaryOp::Range => {
                let elem_ty = if left_ty.is_numeric() && right_ty.is_numeric() {
                    RhpType::Int
                } else if matches!(left_ty, RhpType::String) && matches!(right_ty, RhpType::String) {
                    RhpType::String
                } else {
                    RhpType::Dynamic
                };
                Ok(RhpType::Collection(CollectionSubtype::List(Box::new(elem_ty))))
            }
        }
    }

    fn reject_void_assignment(
        &self,
        rhs_ty: &RhpType,
        rhs_expr: &Expr<'_>,
        span: Span,
    ) -> Result<(), TypeError> {
        if !matches!(rhs_ty, RhpType::Void) {
            return Ok(());
        }
        Err(TypeError::new(
            TypeErrorKind::VoidAssignment {
                function_name: void_function_name(rhs_expr),
            },
            span,
        ))
    }

    fn check_assignment(
        &mut self,
        op: AssignOp,
        target: &Expr<'_>,
        rhs_ty: RhpType,
        rhs_expr: Option<&Expr<'_>>,
        span: Span,
        env: &mut TypeEnvironment,
        ctx: Option<&CallableContext>,
    ) -> Result<RhpType, TypeError> {
        if let Some(rhs) = rhs_expr {
            self.reject_void_assignment(&rhs_ty, rhs, span)?;
        } else if matches!(rhs_ty, RhpType::Void) {
            return Err(TypeError::new(
                TypeErrorKind::VoidAssignment {
                    function_name: "void".to_string(),
                },
                span,
            ));
        }

        // Compute effective assigned type for compound assignments (`+=`, `.=`, `??=`, etc.)
        let effective_rhs_ty = match op {
            AssignOp::Assign => rhs_ty,
            AssignOp::ConcatAssign => RhpType::String,
            AssignOp::AddAssign => {
                let lhs_ty = self.infer_expr(target, env, ctx, None)?;
                self.infer_binary_op(BinaryOp::Add, &lhs_ty, &rhs_ty, span)?
            }
            AssignOp::SubAssign => {
                let lhs_ty = self.infer_expr(target, env, ctx, None)?;
                self.infer_binary_op(BinaryOp::Sub, &lhs_ty, &rhs_ty, span)?
            }
            AssignOp::MulAssign => {
                let lhs_ty = self.infer_expr(target, env, ctx, None)?;
                self.infer_binary_op(BinaryOp::Mul, &lhs_ty, &rhs_ty, span)?
            }
            AssignOp::DivAssign => {
                let lhs_ty = self.infer_expr(target, env, ctx, None)?;
                self.infer_binary_op(BinaryOp::Div, &lhs_ty, &rhs_ty, span)?
            }
            AssignOp::ModAssign => {
                let lhs_ty = self.infer_expr(target, env, ctx, None)?;
                self.infer_binary_op(BinaryOp::Mod, &lhs_ty, &rhs_ty, span)?
            }
            AssignOp::PowAssign => {
                let lhs_ty = self.infer_expr(target, env, ctx, None)?;
                self.infer_binary_op(BinaryOp::Pow, &lhs_ty, &rhs_ty, span)?
            }
            AssignOp::CoalesceAssign => {
                let lhs_ty = self.infer_expr(target, env, ctx, None)?;
                self.infer_binary_op(BinaryOp::Coalesce, &lhs_ty, &rhs_ty, span)?
            }
            AssignOp::BitAndAssign
            | AssignOp::BitOrAssign
            | AssignOp::BitXorAssign
            | AssignOp::ShlAssign
            | AssignOp::ShrAssign => RhpType::Int,
        };

        match &target.kind {
            // 1. Variable assignment `$x = ...`
            ExprKind::Variable(var) => {
                let assigned = if matches!(rhs_expr.map(|e| &e.kind), Some(ExprKind::Array(_))) {
                    match env.get_binding(var.name).and_then(|b| b.locked_type.clone()) {
                        Some(locked @ RhpType::Collection(_)) => locked,
                        _ => effective_rhs_ty,
                    }
                } else {
                    effective_rhs_ty
                };
                env.assign_inferred(
                    var.name,
                    assigned,
                    span,
                    Some(&self.result.hierarchy),
                )
            },

            // 2. Array / Tuple destructuring `[$user, $posts] = Future::all([...])`
            ExprKind::Array(elements) => {
                for (idx, el) in elements.iter().enumerate() {
                    let elem_ty = match &effective_rhs_ty {
                        RhpType::Tuple(items) => items.get(idx).cloned().unwrap_or(RhpType::Mixed),
                        RhpType::Collection(sub) => sub.element_type().clone(),
                        RhpType::Array(inner) | RhpType::Iterable(inner) => (**inner).clone(),
                        _ => RhpType::Dynamic,
                    };
                    if let ExprKind::Variable(ref v) = el.value.kind {
                        env.assign_inferred(
                            v.name,
                            elem_ty,
                            el.span,
                            Some(&self.result.hierarchy),
                        )?;
                    }
                }
                Ok(effective_rhs_ty)
            }

            ExprKind::List(elements) => {
                for (idx, opt_el) in elements.iter().enumerate() {
                    if let Some(el) = opt_el {
                        let elem_ty = match &effective_rhs_ty {
                            RhpType::Tuple(items) => {
                                items.get(idx).cloned().unwrap_or(RhpType::Mixed)
                            }
                            RhpType::Collection(sub) => sub.element_type().clone(),
                            RhpType::Array(inner) | RhpType::Iterable(inner) => (**inner).clone(),
                            _ => RhpType::Dynamic,
                        };
                        if let ExprKind::Variable(ref v) = el.value.kind {
                            env.assign_inferred(
                                v.name,
                                elem_ty,
                                el.span,
                                Some(&self.result.hierarchy),
                            )?;
                        }
                    }
                }
                Ok(effective_rhs_ty)
            }

            // 3. Instance property assignment `$this->prop = ...` or `$obj->prop = ...`
            ExprKind::PropertyFetch {
                object, property, ..
            } => {
                let obj_ty = self.infer_expr(object, env, ctx, None)?.non_null_type();
                if matches!(obj_ty, RhpType::Collection(CollectionSubtype::Dict(_))) {
                    return Err(TypeError::new(
                        TypeErrorKind::DictPropertyAccessForbidden {
                            property_name: property.name.to_string(),
                        },
                        span,
                    ));
                }
                if let RhpType::Class(ref cls_name) = obj_ty {
                    if let Some(struct_info) = self.result.hierarchy.get_struct(cls_name) {
                        return Err(TypeError::new(
                            TypeErrorKind::Custom {
                                message: format!(
                                    "Cannot mutate field '{}' on immutable struct '{}'; use '->with({}: ...)' instead.",
                                    property.name, struct_info.name, property.name
                                ),
                            },
                            span,
                        ));
                    }
                    if let Some(target_ci) = self.result.hierarchy.classes.get(cls_name) {
                        if target_ci.is_shared {
                            if let Some(rhs) = rhs_expr {
                                let is_non_static_closure = match &rhs.kind {
                                    ExprKind::Closure { is_static, .. } => !*is_static,
                                    ExprKind::ArrowFunction { .. } => true,
                                    _ => false,
                                };
                                if is_non_static_closure {
                                    return Err(TypeError::new(
                                        TypeErrorKind::SharedFieldClosureCaptureForbidden {
                                            shared_class: cls_name.clone(),
                                            property: property.name.to_string(),
                                        },
                                        rhs.span,
                                    ));
                                }
                            }
                        }
                    }
                    if let Some(prop_info) = self
                        .result
                        .hierarchy
                        .lookup_property(cls_name, property.name)
                        .cloned()
                    {
                        // Enforce readonly property immutability outside `__construct`
                        let is_in_own_constructor = ctx
                            .map(|c| {
                                c.is_constructor
                                    && c.enclosing_class.as_deref() == Some(cls_name.as_str())
                            })
                            .unwrap_or(false);
                        if prop_info.is_readonly && !is_in_own_constructor {
                            return Err(TypeError::new(
                                TypeErrorKind::ReadonlyPropertyMutation {
                                    class_name: cls_name.clone(),
                                    property_name: prop_info.name.clone(),
                                },
                                span,
                            ));
                        }

                        if !effective_rhs_ty
                            .is_assignable_to(&prop_info.rhp_type, Some(&self.result.hierarchy))
                        {
                            return Err(TypeError::new(
                                TypeErrorKind::PropertyAssignmentTypeMismatch {
                                    class_name: cls_name.clone(),
                                    property_name: prop_info.name.clone(),
                                    expected: prop_info.rhp_type.to_string(),
                                    found: effective_rhs_ty.to_string(),
                                },
                                span,
                            ));
                        }
                    }
                }
                Ok(effective_rhs_ty)
            }

            ExprKind::DynamicPropertyFetch { object, property, .. } => {
                let obj_ty = self.infer_expr(object, env, ctx, None)?.non_null_type();
                let _ = self.infer_expr(property, env, ctx, None)?;
                if matches!(obj_ty, RhpType::Collection(CollectionSubtype::Dict(_))) {
                    return Err(TypeError::new(
                        TypeErrorKind::DictPropertyAccessForbidden {
                            property_name: "dynamic".to_string(),
                        },
                        span,
                    ));
                }
                Ok(effective_rhs_ty)
            }

            // 4. Static property assignment `self::$instances = ...`
            ExprKind::StaticPropertyFetch { class, property } => {
                let resolved_cls = if matches!(class.name, "self" | "static") {
                    ctx.and_then(|c| c.enclosing_class.as_deref())
                        .unwrap_or(class.name)
                } else {
                    class.name
                };

                if let Some(target_ci) = self.result.hierarchy.classes.get(resolved_cls) {
                    if target_ci.is_shared {
                        if let Some(rhs) = rhs_expr {
                            let is_non_static_closure = match &rhs.kind {
                                ExprKind::Closure { is_static, .. } => !*is_static,
                                ExprKind::ArrowFunction { .. } => true,
                                _ => false,
                            };
                            if is_non_static_closure {
                                return Err(TypeError::new(
                                    TypeErrorKind::SharedFieldClosureCaptureForbidden {
                                        shared_class: resolved_cls.to_string(),
                                        property: property.name.to_string(),
                                    },
                                    rhs.span,
                                ));
                            }
                        }
                    }
                }

                if let Some(prop_info) = self
                    .result
                    .hierarchy
                    .lookup_property(resolved_cls, property.name)
                    .cloned()
                {
                    if !effective_rhs_ty
                        .is_assignable_to(&prop_info.rhp_type, Some(&self.result.hierarchy))
                    {
                        return Err(TypeError::new(
                            TypeErrorKind::PropertyAssignmentTypeMismatch {
                                class_name: resolved_cls.to_string(),
                                property_name: prop_info.name.clone(),
                                expected: prop_info.rhp_type.to_string(),
                                found: effective_rhs_ty.to_string(),
                            },
                            span,
                        ));
                    }
                }
                Ok(effective_rhs_ty)
            }

            // 5. Array index assignment `$arr[$i] = $val`
            ExprKind::ArrayIndex { array, index } => {
                self.infer_expr(array, env, ctx, None)?;
                if let Some(idx) = index {
                    self.infer_expr(idx, env, ctx, None)?;
                }
                Ok(effective_rhs_ty)
            }

            _ => Ok(effective_rhs_ty),
        }
    }

    fn check_call_string_contracts(
        &self,
        callable_name: &str,
        sig: &FunctionSignature,
        args: &[Argument<'_>],
        env: &TypeEnvironment,
    ) -> Result<(), TypeError> {
        use crate::type_system::contracts::ContractAtomInfo;
        let Some(ref contract) = sig.contract else {
            return Ok(());
        };
        for (idx, arg) in args.iter().enumerate() {
            if arg.is_unpack {
                continue;
            }
            let cp = if let Some(ref label) = arg.name {
                contract
                    .params
                    .iter()
                    .find(|p| p.name.strip_prefix('$').unwrap_or(&p.name) == label.name)
            } else {
                contract.params.get(idx)
            };
            let Some(cp) = cp else { continue };
            if cp.ty.members.len() == 1 {
                if let ContractAtomInfo::String(Some(expected_spec)) = cp.ty.members[0] {
                    if let Some((actual_spec, is_lit)) =
                        infer_string_spec_from_expr(&arg.value, env, &self.result.functions)
                    {
                        check_string_spec_compatibility(
                            actual_spec,
                            is_lit,
                            expected_spec,
                            arg.span,
                            "Rule 2: Params",
                            &format!("Argument #{} to '{}()'", idx + 1, callable_name),
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Verify call-site arguments against a declared function or method `FunctionSignature`.
    fn verify_call_arguments(
        &self,
        callable_name: &str,
        sig: &FunctionSignature,
        args: &[Argument<'_>],
        arg_types: &[RhpType],
        call_span: Span,
    ) -> Result<(), TypeError> {
        if args.iter().any(|a| a.name.is_some()) {
            return self.verify_named_call_arguments(callable_name, sig, args, arg_types, call_span);
        }
        let has_unpack = args.iter().any(|a| a.is_unpack);
        let min_args = sig.min_arity();
        let max_args = sig.max_arity();

        if !has_unpack {
            if args.len() < min_args {
                return Err(TypeError::new(
                    TypeErrorKind::ArityMismatch {
                        callable_name: callable_name.to_string(),
                        min_args,
                        max_args: max_args.unwrap_or(usize::MAX),
                        found_args: args.len(),
                    },
                    call_span,
                ));
            }
            if let Some(max) = max_args {
                if args.len() > max {
                    return Err(TypeError::new(
                        TypeErrorKind::ArityMismatch {
                            callable_name: callable_name.to_string(),
                            min_args,
                            max_args: max,
                            found_args: args.len(),
                        },
                        call_span,
                    ));
                }
            }
        }

        let hierarchy = Some(&self.result.hierarchy);

        for (idx, (arg, arg_ty)) in args.iter().zip(arg_types.iter()).enumerate() {
            if arg.is_unpack {
                continue;
            }

            if arg.is_skipped {
                return Err(TypeError::new(
                    TypeErrorKind::Custom {
                        message: "Empty argument slots are not supported. Name every argument to skip an optional parameter.".to_string(),
                    },
                    arg.span,
                ));
            }

            // Resolve target parameter by position
            let target_param = if let Some(p) = sig.params.get(idx) {
                p
            } else if let Some(last_variadic) = sig.params.last().filter(|p| p.is_variadic) {
                last_variadic
            } else {
                continue;
            };

            // Two-way pass-by-reference enforcement:
            // Both function declaration and function call must declare/pass the variable as &$var
            if target_param.is_reference {
                if !arg.is_reference {
                    let var_name = match &arg.value.kind {
                        ExprKind::Variable(v) => v.name.to_string(),
                        _ => target_param.name.clone(),
                    };
                    return Err(TypeError::new(
                        TypeErrorKind::MissingReferenceArgument {
                            callable_name: callable_name.to_string(),
                            param_name: target_param.name.clone(),
                            arg_index: idx + 1,
                            var_name,
                        },
                        arg.span,
                    ));
                }
                if !matches!(arg.value.kind, ExprKind::Variable(_)) {
                    return Err(TypeError::new(
                        TypeErrorKind::ReferenceArgumentMustBeVariable {
                            callable_name: callable_name.to_string(),
                            arg_index: idx + 1,
                        },
                        arg.span,
                    ));
                }
            } else if arg.is_reference {
                return Err(TypeError::new(
                    TypeErrorKind::UnexpectedReferenceArgument {
                        callable_name: callable_name.to_string(),
                        param_name: target_param.name.clone(),
                        arg_index: idx + 1,
                    },
                    arg.span,
                ));
            }

            if !arg_ty.is_assignable_to(&target_param.rhp_type, hierarchy) {
                return Err(TypeError::new(
                    TypeErrorKind::ArgumentTypeMismatch {
                        callable_name: callable_name.to_string(),
                        param_name: target_param.name.clone(),
                        arg_index: idx + 1,
                        expected: target_param.rhp_type.to_string(),
                        found: arg_ty.to_string(),
                    },
                    arg.span,
                ));
            }
        }

        Ok(())
    }

    /// Bind an all-named call. Every argument must have a string label that matches a parameter's bare name.
    fn verify_named_call_arguments(
        &self,
        callable_name: &str,
        sig: &FunctionSignature,
        args: &[Argument<'_>],
        arg_types: &[RhpType],
        call_span: Span,
    ) -> Result<(), TypeError> {
        if let Some(positional) = args.iter().find(|a| a.name.is_none()) {
            return Err(TypeError::new(
                TypeErrorKind::Custom {
                    message: format!(
                        "A call to {callable_name} must be entirely positional or entirely named."
                    ),
                },
                positional.span,
            ));
        }

        let hierarchy = Some(&self.result.hierarchy);
        let mut filled = vec![false; sig.params.len()];

        for (arg, arg_ty) in args.iter().zip(arg_types.iter()) {
            let label = arg.name.as_ref().map(|id| id.name).unwrap_or("");
            let Some(idx) = sig.params.iter().position(|p| bare_param_name(&p.name) == label) else {
                return Err(TypeError::new(
                    TypeErrorKind::UnknownNamedArgument {
                        callable_name: callable_name.to_string(),
                        arg_name: label.to_string(),
                    },
                    arg.span,
                ));
            };
            let target_param = &sig.params[idx];
            if target_param.is_variadic {
                return Err(TypeError::new(
                    TypeErrorKind::Custom {
                        message: format!(
                            "Variadic parameter '{}' cannot be passed by name in call to {callable_name}.",
                            target_param.name
                        ),
                    },
                    arg.span,
                ));
            }
            if filled[idx] {
                return Err(TypeError::new(
                    TypeErrorKind::Custom {
                        message: format!(
                            "Parameter '{}' is already specified in call to {callable_name}.",
                            target_param.name
                        ),
                    },
                    arg.span,
                ));
            }
            filled[idx] = true;

            if target_param.is_reference {
                if !arg.is_reference {
                    let var_name = match &arg.value.kind {
                        ExprKind::Variable(v) => v.name.to_string(),
                        _ => target_param.name.clone(),
                    };
                    return Err(TypeError::new(
                        TypeErrorKind::MissingReferenceArgument {
                            callable_name: callable_name.to_string(),
                            param_name: target_param.name.clone(),
                            arg_index: idx + 1,
                            var_name,
                        },
                        arg.span,
                    ));
                }
                if !matches!(arg.value.kind, ExprKind::Variable(_)) {
                    return Err(TypeError::new(
                        TypeErrorKind::ReferenceArgumentMustBeVariable {
                            callable_name: callable_name.to_string(),
                            arg_index: idx + 1,
                        },
                        arg.span,
                    ));
                }
            } else if arg.is_reference {
                return Err(TypeError::new(
                    TypeErrorKind::UnexpectedReferenceArgument {
                        callable_name: callable_name.to_string(),
                        param_name: target_param.name.clone(),
                        arg_index: idx + 1,
                    },
                    arg.span,
                ));
            }

            if !arg_ty.is_assignable_to(&target_param.rhp_type, hierarchy) {
                return Err(TypeError::new(
                    TypeErrorKind::ArgumentTypeMismatch {
                        callable_name: callable_name.to_string(),
                        param_name: target_param.name.clone(),
                        arg_index: idx + 1,
                        expected: target_param.rhp_type.to_string(),
                        found: arg_ty.to_string(),
                    },
                    arg.span,
                ));
            }
        }

        for (idx, param) in sig.params.iter().enumerate() {
            if !filled[idx] && !param.has_default && !param.is_variadic {
                return Err(TypeError::new(
                    TypeErrorKind::CannotSkipRequiredParameter {
                        callable_name: callable_name.to_string(),
                        param_name: param.name.clone(),
                    },
                    call_span,
                ));
            }
        }
        Ok(())
    }

    fn stmts_have_value_return(stmts: &[crate::ast::stmt::Stmt<'_>]) -> bool {
        stmts.iter().any(Self::stmt_has_value_return)
    }

    fn stmt_has_value_return(stmt: &crate::ast::stmt::Stmt<'_>) -> bool {
        use crate::ast::stmt::StmtKind;
        match &stmt.kind {
            StmtKind::Return(Some(_)) => true,
            StmtKind::Block(inner) => Self::stmts_have_value_return(inner),
            StmtKind::If {
                then_branch,
                elseif_branches,
                else_branch,
                ..
            } => {
                Self::stmt_has_value_return(then_branch)
                    || elseif_branches.iter().any(|eb| Self::stmt_has_value_return(&eb.body))
                    || else_branch.as_ref().map(|b| Self::stmt_has_value_return(b)).unwrap_or(false)
            }
            StmtKind::While { body, .. }
            | StmtKind::DoWhile { body, .. }
            | StmtKind::For { body, .. }
            | StmtKind::Foreach { body, .. }
            | StmtKind::ForIn { body, .. }
            | StmtKind::Loop { body } => Self::stmt_has_value_return(body),
            StmtKind::Switch { cases, .. } => {
                cases.iter().any(|c| Self::stmts_have_value_return(&c.body))
            }
            StmtKind::TryCatch {
                try_block,
                catches,
                finally_block,
            } => {
                Self::stmts_have_value_return(try_block)
                    || catches.iter().any(|c| Self::stmts_have_value_return(&c.body))
                    || finally_block.as_ref().map(|b| Self::stmts_have_value_return(b)).unwrap_or(false)
            }
            _ => false,
        }
    }

    /// Static AST pass preventing circular references at compile time.
    ///
    /// 1. Closure Capture Inspection: Detect closures or arrow functions capturing `$this`
    ///    that are assigned into `$this->property`, forming direct strong cycles.
    /// 2. Bidirectional Object Links: Require explicit `Weak::to($parent)` wrappers
    ///    on parent/owner object links to break circular reference graphs.
    fn check_cyclic_reference_assignment(
        &self,
        target: &Expr<'_>,
        value: &Expr<'_>,
        span: Span,
    ) -> Result<(), TypeError> {
        if let ExprKind::PropertyFetch { object, property, .. } = &target.kind {
            let is_target_this = matches!(&object.kind, ExprKind::Variable(v) if v.name == "$this" || v.name == "this");

            // 1. Inspect closures assigned to $this->prop
            if is_target_this {
                let captures_this = match &value.kind {
                    ExprKind::Closure { is_static, body, .. } => {
                        !*is_static && stmts_contain_this(body)
                    }
                    ExprKind::ArrowFunction { body, .. } => {
                        expr_contains_this(body)
                    }
                    _ => false,
                };

                if captures_this {
                    return Err(TypeError::new(
                        TypeErrorKind::CyclicClosureCaptureForbidden {
                            target: format!("$this.{}", property.name),
                        },
                        span,
                    ));
                }
            }

            // 2. Bidirectional parent-child relationship check
            if matches!(property.name, "parent" | "owner" | "container") {
                let is_weak = is_weak_reference_expression(value);
                if !is_weak {
                    let obj_name = match &object.kind {
                        ExprKind::Variable(v) => v.name,
                        _ => "child",
                    };
                    return Err(TypeError::new(
                        TypeErrorKind::CyclicReferenceRisk {
                            target: format!("${}->{}", obj_name.trim_start_matches('$'), property.name),
                        },
                        span,
                    ));
                }
            }
        }
        Ok(())
    }

    fn resolve_class_name(&self, raw_name: &str, enclosing_class: Option<&str>) -> String {
        match raw_name {
            "self" | "static" => enclosing_class.unwrap_or(raw_name).to_string(),
            "parent" => {
                if let Some(cls) = enclosing_class {
                    if let Some(info) = self.result.hierarchy.classes.get(cls) {
                        if let Some(ref p) = info.extends {
                            return p.clone();
                        }
                    }
                }
                "parent".to_string()
            }
            other => {
                // 1. Fully qualified name (starts with leading `\`)
                if let Some(stripped) = other.strip_prefix('\\') {
                    return stripped.to_string();
                }

                // 2. Direct match in use aliases (`use App\Models\User;` or `use App\Models\User as ModelUser;`)
                if let Some(aliased) = self.use_aliases.get(other) {
                    let clean = aliased.strip_prefix('\\').unwrap_or(aliased);
                    return clean.to_string();
                }

                // 3. Sub-namespace qualified name (e.g. `Models\User` where `use App\Models;`)
                if let Some((first_seg, rest)) = other.split_once('\\') {
                    if let Some(aliased_prefix) = self.use_aliases.get(first_seg) {
                        let clean_prefix = aliased_prefix.strip_prefix('\\').unwrap_or(aliased_prefix);
                        return format!("{}\\{}", clean_prefix, rest);
                    }
                    if let Some(ref ns) = self.current_namespace {
                        return format!("{}\\{}", ns, other);
                    }
                    return other.to_string();
                }

                // 4. Built-in facades
                if is_static_facade(other) || is_static_only(other) {
                    return other.to_string();
                }

                // 5. Unqualified name: if inside a namespace, qualify with current namespace
                if let Some(ref ns) = self.current_namespace {
                    return format!("{}\\{}", ns, other);
                }

                other.to_string()
            }
        }
    }

    pub fn resolve_type_hint(
        &self,
        hint: &TypeHint<'_>,
        current_class: Option<&str>,
    ) -> Result<RhpType, TypeError> {
        RhpType::from_type_hint_with_resolver(hint, current_class, &|raw| {
            self.resolve_class_name(raw, current_class)
        })
    }
}

impl Default for TypeChecker {
    fn default() -> Self {
        Self::new()
    }
}

enum KeyedLiteral {
    List,
    Dict,
    HashMap,
}

fn bare_param_name(name: &str) -> &str {
    name.strip_prefix('$').unwrap_or(name)
}

fn void_function_name(expr: &Expr<'_>) -> String {
    match &expr.kind {
        ExprKind::Grouping(inner) => void_function_name(inner),
        ExprKind::Call { callee, .. } => call_target_name(callee),
        ExprKind::MethodCall { method, .. }
        | ExprKind::StaticCall { method, .. } => method.name.to_string(),
        _ => "void".to_string(),
    }
}

fn call_target_name(expr: &Expr<'_>) -> String {
    match &expr.kind {
        ExprKind::Ident(ident) => ident.name.to_string(),
        ExprKind::Grouping(inner) => call_target_name(inner),
        _ => "void".to_string(),
    }
}

fn extract_string_literal_preview(expr: &Expr<'_>) -> String {
    match &expr.kind {
        ExprKind::Literal(crate::ast::expr::Literal::String { value, .. }) => value.to_string(),
        _ => "<string>".to_string(),
    }
}

fn check_facade_string_callback(
    method_name: &str,
    args: &[crate::ast::expr::Argument<'_>],
    arg_types: &[RhpType],
) -> Result<(), TypeError> {
    let cb_indices: &[usize] = match method_name {
        "array_map" | "map" => &[0, 1],
        "array_filter" | "filter" => &[0, 1],
        "usort" | "uasort" | "uksort" | "sortBy" | "array_walk" | "array_walk_recursive"
        | "each" | "array_reduce" | "reduce" => &[1],
        "call_user_func" | "call_user_func_array" => &[0],
        _ => &[],
    };
    for &idx in cb_indices {
        if let (Some(arg), Some(RhpType::String)) = (args.get(idx), arg_types.get(idx)) {
            return Err(TypeError::new(
                TypeErrorKind::StringCallbackForbidden {
                    function_name: method_name.to_string(),
                    callback_name: extract_string_literal_preview(&arg.value),
                },
                arg.span,
            ));
        }
    }
    Ok(())
}

fn keyed_literal_kind(elements: &[crate::ast::expr::ArrayElement<'_>]) -> KeyedLiteral {
    let mut all_string_keys = true;
    let mut is_sequential_int = true;
    let mut expected = 0i64;
    for el in elements {
        let Some(key) = &el.key else {
            all_string_keys = false;
            expected += 1;
            continue;
        };
        match &key.kind {
            ExprKind::Literal(Literal::String { .. })
            | ExprKind::Literal(Literal::InterpolatedString { .. }) => {
                is_sequential_int = false;
            }
            ExprKind::Literal(Literal::Int { value, .. }) => {
                all_string_keys = false;
                if *value != expected {
                    is_sequential_int = false;
                }
            }
            _ => {
                all_string_keys = false;
                is_sequential_int = false;
            }
        }
        expected += 1;
    }
    if is_sequential_int {
        KeyedLiteral::List
    } else if all_string_keys {
        KeyedLiteral::Dict
    } else {
        KeyedLiteral::HashMap
    }
}

const SLOW_REMOVE_WARNING: &str =
    "Removing an element from list and dict is generally slower than set and hashMap";

fn slow_element_removal(ty: &RhpType) -> bool {
    matches!(
        ty,
        RhpType::Collection(CollectionSubtype::List(_))
            | RhpType::Collection(CollectionSubtype::Dict(_))
    )
}

fn check_remove_argument(receiver: &RhpType, args: &[RhpType], span: Span) -> Result<(), TypeError> {
    let (callable, param, expected) = match receiver {
        RhpType::Collection(CollectionSubtype::List(_)) => {
            ("list->remove", "index", RhpType::Int)
        }
        RhpType::Collection(CollectionSubtype::Dict(_)) => {
            ("dict->remove", "key", RhpType::String)
        }
        RhpType::Collection(CollectionSubtype::Set(elem)) => {
            ("set->remove", "value", (**elem).clone())
        }
        RhpType::Collection(CollectionSubtype::HashMap(key, _)) => {
            ("hashMap->remove", "key", (**key).clone())
        }
        _ => return Ok(()),
    };
    let Some(actual) = args.first() else {
        return Err(TypeError::new(
            TypeErrorKind::ArityMismatch {
                callable_name: callable.to_string(),
                min_args: 1,
                max_args: 1,
                found_args: 0,
            },
            span,
        ));
    };
    if !actual.is_assignable_to(&expected, None) {
        return Err(TypeError::new(
            TypeErrorKind::ArgumentTypeMismatch {
                callable_name: callable.to_string(),
                param_name: param.to_string(),
                arg_index: 1,
                expected: expected.to_string(),
                found: actual.to_string(),
            },
            span,
        ));
    }
    Ok(())
}

struct ThisFinder {
    found: bool,
}

impl<'s> crate::ast::visitor::AstVisitor<'s> for ThisFinder {
    fn visit_expr(&mut self, expr: &Expr<'s>) {
        if self.found {
            return;
        }
        if let ExprKind::Variable(v) = &expr.kind {
            if v.name == "$this" || v.name == "this" {
                self.found = true;
                return;
            }
        }
        crate::ast::visitor::walk_expr(self, expr);
    }
}

fn expr_contains_this(expr: &Expr<'_>) -> bool {
    let mut finder = ThisFinder { found: false };
    finder.visit_expr(expr);
    finder.found
}

fn stmts_contain_this(stmts: &[crate::ast::stmt::Stmt<'_>]) -> bool {
    let mut finder = ThisFinder { found: false };
    for stmt in stmts {
        finder.visit_stmt(stmt);
        if finder.found {
            return true;
        }
    }
    finder.found
}

fn is_weak_reference_expression(expr: &Expr<'_>) -> bool {
    match &expr.kind {
        ExprKind::StaticCall { target, method, .. } => {
            if method.name == "to" {
                if let ExprKind::Ident(id) = &target.kind {
                    return id.name == "Weak";
                }
            }
            false
        }
        ExprKind::Call { callee, .. } => match &callee.kind {
            ExprKind::StaticPropertyFetch { class, property } => {
                class.name == "Weak" && property.name == "to"
            }
            ExprKind::StaticCall { target, method, .. } => {
                if method.name == "to" {
                    if let ExprKind::Ident(id) = &target.kind {
                        return id.name == "Weak";
                    }
                }
                false
            }
            _ => false,
        },
        _ => false,
    }
}

fn extract_const_int(expr: &crate::ast::expr::Expr<'_>) -> Option<i128> {
    use crate::ast::expr::{ExprKind, Literal, UnaryOp};
    match &expr.kind {
        ExprKind::Literal(Literal::Int { value, .. }) => Some(*value as i128),
        ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
            ..
        } => extract_const_int(inner).map(|v| -v),
        ExprKind::Unary {
            op: UnaryOp::Plus,
            expr: inner,
            ..
        } => extract_const_int(inner),
        _ => None,
    }
}

fn infer_string_spec_from_expr(
    expr: &crate::ast::expr::Expr<'_>,
    env: &TypeEnvironment,
    functions: &HashMap<String, FunctionSignature>,
) -> Option<(crate::ast::contract::StringContractSpec, bool)> {
    use crate::ast::contract::{StringContractSpec, StringEncoding};
    use crate::ast::expr::{BinaryOp, ExprKind, Literal};
    use crate::type_system::contracts::ContractAtomInfo;

    match &expr.kind {
        ExprKind::Literal(Literal::String { value, .. }) => {
            let encoding = if value.is_ascii() {
                StringEncoding::Ascii
            } else {
                StringEncoding::Utf8
            };
            let len = if encoding == StringEncoding::Ascii {
                value.len()
            } else {
                value.chars().count()
            };
            Some((
                StringContractSpec {
                    encoding,
                    has_explicit_encoding: true,
                    min_len: Some(len),
                    max_len: Some(len),
                },
                true,
            ))
        }
        ExprKind::Variable(v) => env.get_string_spec(v.name).map(|s| (s, false)),
        ExprKind::Grouping(inner) => infer_string_spec_from_expr(inner, env, functions),
        ExprKind::Binary {
            op: BinaryOp::Concat | BinaryOp::Add,
            left,
            right,
        } => {
            let (l_spec, l_lit) = infer_string_spec_from_expr(left, env, functions)?;
            let (r_spec, r_lit) = infer_string_spec_from_expr(right, env, functions)?;
            l_spec
                .concat_with(r_spec)
                .ok()
                .map(|combined| (combined, l_lit && r_lit))
        }
        ExprKind::Call { callee, .. } => {
            if let ExprKind::Ident(fn_ident) = &callee.kind {
                let clean = fn_ident.name.strip_prefix('\\').unwrap_or(fn_ident.name);
                let sig = functions.get(clean)?;
                let ret = sig.contract.as_ref()?.returns.as_ref()?;
                if ret.0.members.len() == 1 {
                    if let ContractAtomInfo::String(Some(spec)) = ret.0.members[0] {
                        return Some((spec, false));
                    }
                }
            }
            None
        }
        _ => None,
    }
}

#[derive(Debug, Clone)]
enum NarrowingTarget {
    Local(String),
    ReadonlyThisProp(String),
}

#[derive(Debug, Clone)]
enum NarrowingAction {
    ExcludeNull,
    OnlyNull,
    IsClass(String),
    ExcludeClass(String),
    IsType(RhpType),
}

impl TypeChecker {
    fn apply_narrowing_facts(
        &self,
        env: &mut TypeEnvironment,
        ctx: Option<&CallableContext>,
        facts: &[(NarrowingTarget, NarrowingAction)],
    ) {
        let enclosing_class = ctx.and_then(|c| c.enclosing_class.as_deref());
        for (target, action) in facts {
            match target {
                NarrowingTarget::Local(var_name) => {
                    let Some(current_ty) = env.get_type(var_name) else {
                        continue;
                    };
                    let new_ty = match action {
                        NarrowingAction::ExcludeNull => current_ty.non_null_type(),
                        NarrowingAction::OnlyNull => RhpType::Null,
                        NarrowingAction::IsClass(cls) => {
                            let resolved = self.resolve_class_name(cls, enclosing_class);
                            current_ty.narrow_to_class(&resolved, Some(&self.result.hierarchy))
                        }
                        NarrowingAction::ExcludeClass(cls) => {
                            let resolved = self.resolve_class_name(cls, enclosing_class);
                            current_ty.exclude_class(&resolved, Some(&self.result.hierarchy))
                        }
                        NarrowingAction::IsType(ty) => ty.clone(),
                    };
                    env.narrow_var(var_name, new_ty);
                }
                NarrowingTarget::ReadonlyThisProp(prop_name) => {
                    let Some(cls_name) = enclosing_class else {
                        continue;
                    };
                    let Some(prop_info) = self.result.hierarchy.lookup_property(cls_name, prop_name) else {
                        continue;
                    };
                    if !prop_info.is_readonly {
                        continue;
                    }
                    let current_ty = env
                        .get_readonly_prop_override(prop_name)
                        .cloned()
                        .unwrap_or_else(|| prop_info.rhp_type.clone());
                    let new_ty = match action {
                        NarrowingAction::ExcludeNull => current_ty.non_null_type(),
                        NarrowingAction::OnlyNull => RhpType::Null,
                        NarrowingAction::IsClass(cls) => {
                            let resolved = self.resolve_class_name(cls, enclosing_class);
                            current_ty.narrow_to_class(&resolved, Some(&self.result.hierarchy))
                        }
                        NarrowingAction::ExcludeClass(cls) => {
                            let resolved = self.resolve_class_name(cls, enclosing_class);
                            current_ty.exclude_class(&resolved, Some(&self.result.hierarchy))
                        }
                        NarrowingAction::IsType(ty) => ty.clone(),
                    };
                    env.set_readonly_prop_override(prop_name.clone(), new_ty);
                }
            }
        }
    }
}

fn extract_narrowing_target(expr: &crate::ast::expr::Expr<'_>) -> Option<NarrowingTarget> {
    use crate::ast::expr::ExprKind;
    match &expr.kind {
        ExprKind::Grouping(inner) => extract_narrowing_target(inner),
        ExprKind::Variable(v) => Some(NarrowingTarget::Local(v.name.to_string())),
        ExprKind::PropertyFetch {
            object,
            property,
            is_nullsafe: false,
        } => {
            if let ExprKind::Variable(v) = &object.kind {
                if v.bare_name() == "this" {
                    return Some(NarrowingTarget::ReadonlyThisProp(property.name.to_string()));
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_narrowing_facts(
    expr: &crate::ast::expr::Expr<'_>,
    positive: bool,
) -> Vec<(NarrowingTarget, NarrowingAction)> {
    use crate::ast::expr::{BinaryOp, ExprKind, Literal, UnaryOp};
    match &expr.kind {
        ExprKind::Grouping(inner) => extract_narrowing_facts(inner, positive),
        ExprKind::Unary {
            op: UnaryOp::Not,
            expr: inner,
            ..
        } => extract_narrowing_facts(inner, !positive),
        ExprKind::Binary { op, left, right } => match op {
            BinaryOp::Eq | BinaryOp::Identical | BinaryOp::NotEq | BinaryOp::NotIdentical => {
                let is_eq = matches!(op, BinaryOp::Eq | BinaryOp::Identical);
                let target = if matches!(left.kind, ExprKind::Literal(Literal::Null)) {
                    extract_narrowing_target(right)
                } else if matches!(right.kind, ExprKind::Literal(Literal::Null)) {
                    extract_narrowing_target(left)
                } else {
                    None
                };
                if let Some(t) = target {
                    let action = if (is_eq && positive) || (!is_eq && !positive) {
                        NarrowingAction::OnlyNull
                    } else {
                        NarrowingAction::ExcludeNull
                    };
                    vec![(t, action)]
                } else {
                    Vec::new()
                }
            }
            BinaryOp::LogicalAnd | BinaryOp::WordAnd if positive => {
                let mut facts = extract_narrowing_facts(left, true);
                facts.extend(extract_narrowing_facts(right, true));
                facts
            }
            BinaryOp::LogicalOr | BinaryOp::WordOr if !positive => {
                let mut facts = extract_narrowing_facts(left, false);
                facts.extend(extract_narrowing_facts(right, false));
                facts
            }
            _ => Vec::new(),
        },
        ExprKind::Instanceof { expr: inner, class } => {
            let Some(target) = extract_narrowing_target(inner) else {
                return Vec::new();
            };
            let cls_name = match &class.kind {
                ExprKind::Ident(ident) => ident.name.to_string(),
                _ => return Vec::new(),
            };
            let action = if positive {
                NarrowingAction::IsClass(cls_name)
            } else {
                NarrowingAction::ExcludeClass(cls_name)
            };
            vec![(target, action)]
        }
        ExprKind::StaticCall { target, method, args } => {
            if let ExprKind::Ident(cls_ident) = &target.kind {
                let cls_clean = cls_ident.name.strip_prefix('\\').unwrap_or(cls_ident.name);
                if (cls_clean == "Validate" || cls_clean == "phpFun") && args.len() == 1 {
                    if let Some(t) = extract_narrowing_target(&args[0].value) {
                        if method.name == "null" || method.name == "is_null" {
                            let action = if positive {
                                NarrowingAction::OnlyNull
                            } else {
                                NarrowingAction::ExcludeNull
                            };
                            return vec![(t, action)];
                        }
                        if positive {
                            let narrowed_ty = match method.name {
                                "string" | "is_string" => Some(RhpType::String),
                                "int" | "is_int" | "is_integer" => Some(RhpType::Int),
                                "float" | "is_float" | "is_double" => Some(RhpType::Float),
                                "bool" | "is_bool" => Some(RhpType::Bool),
                                "array" | "is_array" => Some(RhpType::Array(Box::new(RhpType::Mixed))),
                                "object" | "is_object" => Some(RhpType::Object),
                                _ => None,
                            };
                            if let Some(ty) = narrowed_ty {
                                return vec![(t, NarrowingAction::IsType(ty))];
                            }
                        }
                    }
                }
            }
            Vec::new()
        }
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(ident) = &callee.kind {
                if args.len() == 1 {
                    if let Some(target) = extract_narrowing_target(&args[0].value) {
                        if ident.name == "is_null" {
                            let action = if positive {
                                NarrowingAction::OnlyNull
                            } else {
                                NarrowingAction::ExcludeNull
                            };
                            return vec![(target, action)];
                        }
                        if positive {
                            let narrowed_ty = match ident.name {
                                "is_string" => Some(RhpType::String),
                                "is_int" | "is_integer" => Some(RhpType::Int),
                                "is_float" | "is_double" => Some(RhpType::Float),
                                "is_bool" => Some(RhpType::Bool),
                                "is_array" => Some(RhpType::Array(Box::new(RhpType::Mixed))),
                                "is_object" => Some(RhpType::Object),
                                _ => None,
                            };
                            if let Some(ty) = narrowed_ty {
                                return vec![(target, NarrowingAction::IsType(ty))];
                            }
                        }
                    }
                }
            }
            Vec::new()
        }
        _ => {
            if positive {
                if let Some(target) = extract_narrowing_target(expr) {
                    return vec![(target, NarrowingAction::ExcludeNull)];
                }
            }
            Vec::new()
        }
    }
}

fn collect_definitely_initialized_props(stmts: &[Stmt<'_>]) -> std::collections::HashSet<String> {
    use crate::ast::expr::{AssignOp, ExprKind};
    use std::collections::HashSet;

    fn stmt_terminates(stmt: &Stmt<'_>) -> bool {
        match &stmt.kind {
            StmtKind::Return(_) | StmtKind::Throw(_) => true,
            StmtKind::Block(inner) => inner.iter().any(stmt_terminates),
            StmtKind::If {
                then_branch,
                elseif_branches,
                else_branch: Some(else_b),
                ..
            } => {
                stmt_terminates(then_branch)
                    && elseif_branches.iter().all(|e| stmt_terminates(&e.body))
                    && stmt_terminates(else_b)
            }
            _ => false,
        }
    }

    fn collect_stmt(stmt: &Stmt<'_>, out: &mut HashSet<String>) {
        match &stmt.kind {
            StmtKind::Expr(expr) => {
                if let ExprKind::Assign {
                    op: AssignOp::Assign,
                    target,
                    ..
                } = &expr.kind
                {
                    if let ExprKind::PropertyFetch {
                        object,
                        property,
                        is_nullsafe: false,
                    } = &target.kind
                    {
                        if let ExprKind::Variable(v) = &object.kind {
                            if v.bare_name() == "this" {
                                out.insert(property.name.to_string());
                            }
                        }
                    }
                }
            }
            StmtKind::Block(inner) => {
                for s in inner {
                    collect_stmt(s, out);
                }
            }
            StmtKind::If {
                then_branch,
                elseif_branches,
                else_branch: Some(else_b),
                ..
            } => {
                let mut branch_sets: Vec<HashSet<String>> = Vec::new();
                if !stmt_terminates(then_branch) {
                    let mut s = HashSet::default();
                    collect_stmt(then_branch, &mut s);
                    branch_sets.push(s);
                }
                for elif in elseif_branches {
                    if !stmt_terminates(&elif.body) {
                        let mut s = HashSet::default();
                        collect_stmt(&elif.body, &mut s);
                        branch_sets.push(s);
                    }
                }
                if !stmt_terminates(else_b) {
                    let mut s = HashSet::default();
                    collect_stmt(else_b, &mut s);
                    branch_sets.push(s);
                }
                if let Some((first, rest)) = branch_sets.split_first() {
                    for prop in first {
                        if rest.iter().all(|b| b.contains(prop)) {
                            out.insert(prop.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut set = HashSet::default();
    for s in stmts {
        collect_stmt(s, &mut set);
    }
    set
}

fn extract_str_is_ascii_var(expr: &crate::ast::expr::Expr<'_>) -> Option<(String, bool)> {
    use crate::ast::expr::{ExprKind, UnaryOp};
    match &expr.kind {
        ExprKind::Grouping(inner) => extract_str_is_ascii_var(inner),
        ExprKind::Unary {
            op: UnaryOp::Not,
            expr: inner,
            ..
        } => extract_str_is_ascii_var(inner).map(|(v, pos)| (v, !pos)),
        ExprKind::StaticCall {
            target,
            method,
            args,
        } => {
            let ExprKind::Ident(cls_ident) = &target.kind else {
                return None;
            };
            let cls_clean = cls_ident.name.strip_prefix('\\').unwrap_or(cls_ident.name);
            if cls_clean == "Str"
                && matches!(method.name, "isAscii" | "is_ascii")
                && args.len() == 1
            {
                if let ExprKind::Variable(v) = &args[0].value.kind {
                    return Some((v.name.to_string(), true));
                }
            }
            None
        }
        _ => None,
    }
}

fn check_string_spec_compatibility(
    actual: crate::ast::contract::StringContractSpec,
    is_exact_literal: bool,
    expected: crate::ast::contract::StringContractSpec,
    span: Span,
    rule: &str,
    context_label: &str,
) -> Result<(), TypeError> {
    use crate::ast::contract::StringEncoding;
    use crate::type_system::contracts::string_spec_is_subtype;

    if is_exact_literal {
        if !string_spec_is_subtype(actual, expected) {
            return Err(TypeError::new(
                TypeErrorKind::ContractViolation {
                    rule: rule.to_string(),
                    message: format!(
                        "{}: value ({}) does not satisfy `{}`",
                        context_label, actual, expected
                    ),
                },
                span,
            ));
        }
        return Ok(());
    }

    let encodings_disjoint = matches!(
        (actual.encoding, expected.encoding),
        (StringEncoding::Sjis, e) if e != StringEncoding::Sjis
    ) || matches!(
        (actual.encoding, expected.encoding),
        (StringEncoding::EucJp, e) if e != StringEncoding::EucJp
    ) || matches!(
        (actual.encoding, expected.encoding),
        (e, StringEncoding::Sjis) if e != StringEncoding::Sjis
    ) || matches!(
        (actual.encoding, expected.encoding),
        (e, StringEncoding::EucJp) if e != StringEncoding::EucJp
    );

    if encodings_disjoint {
        return Err(TypeError::new(
            TypeErrorKind::ContractViolation {
                rule: rule.to_string(),
                message: format!(
                    "{}: incompatible string encodings `{}` and `{}` (explicit conversion required)",
                    context_label, actual, expected
                ),
            },
            span,
        ));
    }

    Ok(())
}

fn contract_atom_to_rhp_type(atom: &crate::type_system::contracts::ContractAtomInfo) -> RhpType {
    use crate::ast::contract::SizedScalar;
    use crate::type_system::contracts::ContractAtomInfo;
    match atom {
        ContractAtomInfo::SizedScalar(s) => match s {
            SizedScalar::F32 | SizedScalar::F64 => RhpType::Float,
            _ => RhpType::Int,
        },
        ContractAtomInfo::Int => RhpType::Int,
        ContractAtomInfo::Float => RhpType::Float,
        ContractAtomInfo::String(_) => RhpType::String,
        ContractAtomInfo::Bytes => RhpType::Bytes,
        ContractAtomInfo::Rune => RhpType::Rune,
        ContractAtomInfo::Bool => RhpType::Bool,
        ContractAtomInfo::Null => RhpType::Null,
        ContractAtomInfo::Void => RhpType::Void,
        ContractAtomInfo::Array => RhpType::Array(Box::new(RhpType::Mixed)),
        ContractAtomInfo::Class(name) => RhpType::Class(name.clone()),
        ContractAtomInfo::List(inner) => {
            RhpType::Collection(CollectionSubtype::List(Box::new(contract_type_to_rhp_type(inner))))
        }
        ContractAtomInfo::Map(_, v) => RhpType::Collection(CollectionSubtype::Dict(Box::new(
            contract_type_to_rhp_type(v),
        ))),
    }
}

fn contract_type_to_rhp_type(ct: &crate::type_system::contracts::ContractTypeInfo) -> RhpType {
    if ct.members.len() == 1 {
        contract_atom_to_rhp_type(&ct.members[0])
    } else if ct.members.is_empty() {
        RhpType::Mixed
    } else {
        RhpType::Union(ct.members.iter().map(contract_atom_to_rhp_type).collect())
    }
}

#[cfg(test)]
mod struct_tests {
    use super::*;
    use crate::parser::parse;

    fn check_src(src: &str) -> Result<TypeCheckResult, TypeError> {
        let prog = parse(src).expect("source should parse");
        TypeChecker::new().check_program(&prog)
    }

    #[test]
    fn valid_struct_usage_with_prop_contract_and_methods() {
        let src = r#"
        #prop age: u8
        #prop tags: list<string>
        struct UserRow {
            id: int,
            name: string,
            email: ?string,
            note: any,
            age: int,
            tags: list,
        }

        #param $rows: list<UserRow>
        #returns int
        fun countRows($rows: list) -> int {
            return count($rows);
        }

        $u = UserRow {
            id: 1,
            name: "Alice",
            age: 30,
            tags: ["admin"],
        };
        $u2: UserRow = [
            'id' => 2,
            'name' => 'Bob',
            'email' => null,
            'age' => 25,
            'tags' => [],
        ];
        $name = $u.name;
        $u3 = $u.with('age' => 31);
        $same = ($u == $u3);
        $d = $u.toDict();
        $j = $u.toJson();
        $from_d = UserRow::fromDict($d);
        $from_j = UserRow::fromJson($j);
        $n = countRows([$u, $u2]);
        "#;
        check_src(src).expect("valid struct usage should type check");
    }

    #[test]
    fn rejects_missing_and_extra_fields_and_type_mismatch() {
        let base = "struct Point { x: int, y: int }\n";

        let err_missing = check_src(&format!("{base}$p = Point {{ x: 1 }};"))
            .expect_err("should reject missing field");
        assert!(err_missing.to_string().contains("Missing required field(s) [y]"));

        let err_extra = check_src(&format!("{base}$p = Point {{ x: 1, y: 2, z: 3 }};"))
            .expect_err("should reject extra field");
        assert!(err_extra.to_string().contains("Unknown field 'z'"));

        let err_mismatch = check_src(&format!("{base}$p = Point {{ x: \"bad\", y: 2 }};"))
            .expect_err("should reject field type mismatch");
        assert!(err_mismatch.to_string().contains("Type mismatch for field 'x'"));

        let err_arr_missing = check_src(&format!("{base}$p: Point = ['x' => 1];"))
            .expect_err("should reject missing field in typed array literal");
        assert!(err_arr_missing.to_string().contains("Missing required field(s) [y]"));
    }

    #[test]
    fn rejects_unknown_field_indexing_mutation_dict_coercion_and_methods() {
        let base = "struct User { id: int, name: string }\n$u = User { id: 1, name: 'A' };\n";

        let err_field = check_src(&format!("{base}$x = $u.foo;"))
            .expect_err("should reject unknown field access");
        assert!(err_field.to_string().contains("Unknown field 'foo'"));

        let err_index = check_src(&format!("{base}$x = $u['name'];"))
            .expect_err("should reject [] indexing on struct");
        assert!(err_index.to_string().contains("Cannot index struct 'User' with '[]'"));

        let err_mut = check_src(&format!("{base}$u.id = 2;"))
            .expect_err("should reject direct mutation");
        assert!(err_mut.to_string().contains("Cannot mutate field 'id' on immutable struct 'User'"));

        let err_method = check_src(&format!("{base}$u.save();"))
            .expect_err("should reject arbitrary method call");
        assert!(err_method.to_string().contains("struct 'User' cannot have behavior, use class"));

        let err_dict = check_src(&format!(
            "{base}fun takeDict($d: dict) -> void {{}}\ntakeDict($u);"
        ))
        .expect_err("should reject passing struct where dict expected");
        assert!(err_dict.to_string().contains("User"));
    }

    #[test]
    fn rejects_invalid_prop_contract() {
        let err_unknown = check_src("#prop nope: u8\nstruct S { id: int }")
            .expect_err("should reject #prop for unknown field");
        assert!(err_unknown.to_string().contains("does not match any field"));

        let err_bad_ref = check_src("#prop id: string\nstruct S { id: int }")
            .expect_err("should reject incompatible #prop refinement");
        assert!(err_bad_ref.to_string().contains("is not a valid refinement"));
    }
}

#[cfg(test)]
mod nested_decl_tests {
    use super::*;
    use crate::parser::parse;

    fn check_src(src: &str) -> Result<TypeCheckResult, TypeError> {
        let prog = parse(src).expect("source should parse");
        TypeChecker::new().check_program(&prog)
    }

    #[test]
    fn collects_trait_and_other_declarations_inside_conditionals_and_blocks() {
        let src = r#"
        if (true) {
            trait GreetTrait {
                public fun greet($name: string) -> string {
                    return "hi " + $name;
                }
            }
            interface GreeterInterface {
                public fun greet($name: string) -> string;
            }
            class Greeter implements GreeterInterface {
                use GreetTrait;
            }
            fun makeGreeter() -> Greeter {
                return new Greeter();
            }
        }
        $g = makeGreeter();
        $msg = $g.greet("world");
        "#;
        check_src(src).expect("nested declarations in if block should type check without panic");
    }

    #[test]
    fn duplicate_trait_declarations_across_branches_do_not_panic() {
        let src = r#"
        if (true) {
            trait CondTrait {
                public fun firstMethod() -> string {
                    return "first";
                }
            }
        } else {
            trait CondTrait {
                public fun secondMethod() -> int {
                    return 42;
                }
            }
        }
        "#;
        check_src(src).expect("conditional trait declarations with different methods should not panic");
    }

    #[test]
    fn same_named_traits_in_different_namespaces_do_not_panic() {
        let src = r#"
        namespace Alpha {
            trait SharedTrait {
                public fun alphaOnly() -> string {
                    return "a";
                }
            }
        }
        namespace Beta {
            trait SharedTrait {
                public fun betaOnly() -> int {
                    return 1;
                }
            }
        }
        "#;
        check_src(src).expect("same-named traits in different namespaces should not panic");
    }

    #[test]
    fn duplicate_class_enum_function_across_branches_do_not_panic() {
        let src = r#"
        if (true) {
            class CondClass {
                public fun one() -> int { return 1; }
            }
            enum CondEnum: string {
                case A = "a";
                public fun labelA() -> string { return "A"; }
            }
            fun condFn() -> int { return 1; }
        } else {
            class CondClass {
                public fun two() -> string { return "two"; }
            }
            enum CondEnum: string {
                case B = "b";
                public fun labelB() -> string { return "B"; }
            }
            fun condFn() -> int { return 2; }
        }
        "#;
        check_src(src).expect("conditional class/enum/fun declarations should not panic");
    }
}

#[cfg(test)]
mod relational_comparison_tests {
    use super::*;
    use crate::parser::parse;

    fn check_src(src: &str) -> Result<TypeCheckResult, TypeError> {
        let program = parse(src).expect("parse should succeed");
        TypeChecker::new().check_program(&program)
    }

    #[test]
    fn rejects_mixed_type_relational_and_spaceship_comparisons() {
        for expr in [
            "1 < 1.5;",
            "10 <= \"2\";",
            "\"10\" > 2;",
            "true >= 1;",
            "1 <=> 1.5;",
            "10 <=> \"10\";",
        ] {
            let err = check_src(expr).expect_err(&format!("expected compile error for `{}`", expr));
            assert!(
                matches!(err.kind, TypeErrorKind::InvalidBinaryOperation { .. }),
                "expected InvalidBinaryOperation for `{}`, got {:?}",
                expr,
                err
            );
        }
    }

    #[test]
    fn rejects_nullable_and_mixed_relational_comparisons() {
        let nullable_src = "fun f($x: ?int) -> bool { return $x < 5; }";
        let err = check_src(nullable_src).expect_err("expected compile error for nullable < int");
        assert!(
            matches!(err.kind, TypeErrorKind::NullCoercionForbidden { .. }),
            "expected NullCoercionForbidden, got {:?}",
            err
        );

        let mixed_src = "fun f($x: mixed) -> int { return $x <=> 5; }";
        let err = check_src(mixed_src).expect_err("expected compile error for mixed <=> int");
        assert!(
            matches!(err.kind, TypeErrorKind::MixedRequiresNarrowing { .. }),
            "expected MixedRequiresNarrowing, got {:?}",
            err
        );
    }

    #[test]
    fn allows_same_type_relational_comparisons() {
        let src = r#"
        $a: bool = 1 < 2;
        $b: bool = 1.5 <= 2.5;
        $c: bool = "a" > "b";
        $d: int = 10 <=> 20;
        $e: int = "a" <=> "b";
        "#;
        check_src(src).expect("same-type relational comparisons should succeed");
    }
}


