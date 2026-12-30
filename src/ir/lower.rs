use crate::collections::{FxHashMap as HashMap, FxHashSet as HashSet};

use crate::ast::{
    expr::{Argument, ArrayElement, AssignOp, BinaryOp, Expr, ExprKind, Literal, StringPart, UnaryOp},
    stmt::{
        ClassDecl, ClassMemberKind, EnumDecl, FunctionDecl, InterfaceDecl, Param, Stmt, StmtKind,
        SwitchCase, TraitAdaptation, TraitDecl,
    },
    types::{CastType, Ident, TypeHint, Visibility},
    Program,
};
use crate::ast::visitor::{walk_expr, walk_stmt, AstVisitor};
use crate::ir::{
    error::{IrError, IrErrorKind},
    opcode::{
        BytecodeChunk, CatchTarget, ClassId, Constant, ConstantId, ExceptionHandler, FunctionId,
        IrCollectionKind, IrUnaryOp, OpCode, Reg, RegisterBank, RegisterInfo,
    },
    ClosureCategory, CompiledClass, CompiledClassConst, CompiledEnum, CompiledEnumCase,
    CompiledFunction, CompiledInterface, CompiledParam, CompiledProperty, CompiledTraitAdaptation,
    CompiledTraitUse, IrModule,
};
use crate::lexer::{
    facade::{get_legacy_php_function, is_native_or_plugin_facade},
    span::Span,
};
use crate::type_system::{
    types::{CollectionSubtype, RhpType},
    TypeCheckResult,
};

/// Active loop or `switch` control-flow frame for resolving `break` and `continue` jumps.
#[derive(Debug, Clone)]
struct LoopFrame {
    /// True if this frame is a `switch` block (`continue` inside `switch` acts like `break` in PHP, or targets enclosing loop).
    is_switch: bool,
    /// Instruction pointer target for `continue` (if already known).
    continue_target: Option<u32>,
    /// Instruction indices of forward `continue` jumps that must be patched once the update/condition label is emitted.
    continue_patches: Vec<usize>,
    /// Instruction indices of forward `break` jumps that must be patched once the loop/switch exit is emitted.
    break_patches: Vec<usize>,
}

/// Per-function/script register allocator and linear bytecode emitter.
struct ChunkBuilder {
    scope_name: String,
    chunk: BytecodeChunk,
    /// Deduplication map for string constants (`string -> ConstantId`).
    string_pool: HashMap<String, ConstantId>,
    /// Deduplication map for 64-bit integer constants (`i64 -> ConstantId`).
    int_pool: HashMap<i64, ConstantId>,
    /// Deduplication map for semantic `RhpType` constants (`RhpType -> ConstantId`).
    type_pool: HashMap<RhpType, ConstantId>,
    /// Variables declared `global $var;` in this scope.
    globals: HashSet<String>,
    /// Stack of active loop/switch frames for `break` and `continue`.
    loop_stack: Vec<LoopFrame>,
    /// Expected return type of the enclosing function/method (`None` for top-level script).
    expected_return_type: Option<RhpType>,
    /// Enclosing class name if compiling a method.
    enclosing_class: Option<String>,
    /// Pre-populated variable type inferences from the `TypeChecker` (if available).
    inferred_var_types: HashMap<String, RhpType>,
    /// Optional `#returns` contract type for the enclosing function/method.
    return_contract: Option<crate::type_system::contracts::ContractTypeInfo>,
    /// Active `#var` contracts for local variables in this scope.
    var_contracts: HashMap<String, crate::type_system::contracts::ContractTypeInfo>,
    /// Stack of lexical block scopes for `#let` and `#const` register bindings.
    block_locals: Vec<HashMap<String, Reg>>,
}

impl ChunkBuilder {
    fn new(
        scope_name: impl Into<String>,
        expected_return_type: Option<RhpType>,
        enclosing_class: Option<String>,
        inferred_var_types: HashMap<String, RhpType>,
    ) -> Self {
        Self {
            scope_name: scope_name.into(),
            chunk: BytecodeChunk::new(),
            string_pool: HashMap::default(),
            int_pool: HashMap::default(),
            type_pool: HashMap::default(),
            globals: HashSet::default(),
            loop_stack: Vec::new(),
            expected_return_type,
            enclosing_class,
            inferred_var_types,
            return_contract: None,
            var_contracts: HashMap::default(),
            block_locals: Vec::new(),
        }
    }

    /// Current instruction pointer (index of next instruction to be emitted).
    #[inline]
    fn current_ip(&self) -> u32 {
        self.chunk.instructions.len() as u32
    }

    /// Emit a single flat `OpCode` with its corresponding source `Span`, returning its instruction index.
    #[inline]
    fn emit(&mut self, op: OpCode, span: Span) -> usize {
        let op = match op {
            OpCode::Binary { dst, op: bop, lhs, rhs } => self.specialize_binary(dst, bop, lhs, rhs),
            other => other,
        };
        let idx = self.chunk.instructions.len();
        self.chunk.instructions.push(op);
        self.chunk.spans.push(span);
        idx
    }

    #[inline]
    fn specialize_binary(&self, dst: Reg, op: BinaryOp, lhs: Reg, rhs: Reg) -> OpCode {
        let lhs_ty = self.chunk.register_info.get(lhs.index()).map(|r| &r.rhp_type);
        let rhs_ty = self.chunk.register_info.get(rhs.index()).map(|r| &r.rhp_type);
        match (lhs_ty, rhs_ty) {
            (Some(RhpType::Int), Some(RhpType::Int)) => match op {
                BinaryOp::Add => OpCode::IntAdd { dst, lhs, rhs },
                BinaryOp::Sub => OpCode::IntSub { dst, lhs, rhs },
                BinaryOp::Mul => OpCode::IntMul { dst, lhs, rhs },
                BinaryOp::Mod => OpCode::IntMod { dst, lhs, rhs },
                BinaryOp::Lt => OpCode::IntLt { dst, lhs, rhs },
                BinaryOp::LtEq => OpCode::IntLe { dst, lhs, rhs },
                BinaryOp::Gt => OpCode::IntGt { dst, lhs, rhs },
                BinaryOp::GtEq => OpCode::IntGe { dst, lhs, rhs },
                BinaryOp::Eq | BinaryOp::Identical => OpCode::IntEq { dst, lhs, rhs },
                BinaryOp::NotEq | BinaryOp::NotIdentical => OpCode::IntNe { dst, lhs, rhs },
                _ => OpCode::Binary { dst, op, lhs, rhs },
            },
            (Some(RhpType::Float), Some(RhpType::Float)) => match op {
                BinaryOp::Add => OpCode::FloatAdd { dst, lhs, rhs },
                BinaryOp::Sub => OpCode::FloatSub { dst, lhs, rhs },
                BinaryOp::Mul => OpCode::FloatMul { dst, lhs, rhs },
                BinaryOp::Div => OpCode::FloatDiv { dst, lhs, rhs },
                BinaryOp::Lt => OpCode::FloatLt { dst, lhs, rhs },
                BinaryOp::LtEq => OpCode::FloatLe { dst, lhs, rhs },
                BinaryOp::Gt => OpCode::FloatGt { dst, lhs, rhs },
                BinaryOp::GtEq => OpCode::FloatGe { dst, lhs, rhs },
                _ => OpCode::Binary { dst, op, lhs, rhs },
            },
            (Some(RhpType::String), Some(RhpType::String)) => match op {
                BinaryOp::Add | BinaryOp::Concat => OpCode::StrConcat { dst, lhs, rhs },
                _ => OpCode::Binary { dst, op, lhs, rhs },
            },
            _ => OpCode::Binary { dst, op, lhs, rhs },
        }
    }

    /// Patch the jump target of a previously emitted jump/branch/iterator instruction at `instr_idx`.
    fn patch_jump(&mut self, instr_idx: usize, target_ip: u32) {
        match &mut self.chunk.instructions[instr_idx] {
            OpCode::Jump { target }
            | OpCode::JumpIfTrue { target, .. }
            | OpCode::JumpIfFalse { target, .. }
            | OpCode::JumpIfNull { target, .. }
            | OpCode::JumpIfNotNull { target, .. } => {
                *target = target_ip;
            }
            OpCode::IterNext { jump_end, .. } => {
                *jump_end = target_ip;
            }
            other => {
                debug_assert!(false, "Attempted to patch non-jump instruction: {:?}", other);
            }
        }
    }

    /// Allocate a fresh temporary virtual register.
    fn alloc_temp(&mut self, rhp_type: RhpType, span: Span) -> Result<Reg, IrError> {
        if self.chunk.num_registers == u16::MAX {
            return Err(IrError::new(
                IrErrorKind::RegisterOverflow {
                    scope_name: self.scope_name.clone(),
                },
                span,
            ));
        }
        let reg = Reg(self.chunk.num_registers);
        self.chunk.num_registers += 1;
        let bank = RegisterBank::from_type(&rhp_type, true);
        let bank_index = self.alloc_bank_slot(bank, reg);
        self.chunk.register_info.push(RegisterInfo {
            reg,
            name: None,
            rhp_type,
            is_param: false,
            is_locked_type: false,
            bank,
            bank_index,
        });
        Ok(reg)
    }

    #[inline]
    fn alloc_bank_slot(&mut self, bank: RegisterBank, reg: Reg) -> u16 {
        match bank {
            RegisterBank::Int => {
                let idx = self.chunk.num_int_regs as u16;
                self.chunk.num_int_regs += 1;
                idx
            }
            RegisterBank::Float => {
                let idx = self.chunk.num_float_regs as u16;
                self.chunk.num_float_regs += 1;
                idx
            }
            RegisterBank::Bool => {
                let idx = self.chunk.num_bool_regs as u16;
                self.chunk.num_bool_regs += 1;
                idx
            }
            RegisterBank::Rune => {
                let idx = self.chunk.num_rune_regs as u16;
                self.chunk.num_rune_regs += 1;
                idx
            }
            RegisterBank::Str => {
                let idx = self.chunk.num_str_regs as u16;
                self.chunk.num_str_regs += 1;
                idx
            }
            RegisterBank::Bytes => {
                let idx = self.chunk.num_bytes_regs as u16;
                self.chunk.num_bytes_regs += 1;
                idx
            }
            RegisterBank::Dyn => reg.0,
        }
    }

    fn enter_block(&mut self) {
        self.block_locals.push(HashMap::default());
    }

    fn exit_block(&mut self) {
        self.block_locals.pop();
    }

    fn has_local(&self, raw_name: &str) -> bool {
        let name = normalize_var_name(raw_name);
        for scope in self.block_locals.iter().rev() {
            if scope.contains_key(&name) {
                return true;
            }
        }
        self.chunk.local_map.contains_key(&name)
    }

    /// Allocate a fresh register in the innermost block scope for `#let` / `#const`.
    fn alloc_block_local(
        &mut self,
        raw_name: &str,
        default_type: Option<RhpType>,
        is_locked_type: bool,
        span: Span,
    ) -> Result<Reg, IrError> {
        let name = normalize_var_name(raw_name);
        if self.block_locals.is_empty() {
            return self.get_or_alloc_local(raw_name, default_type, false, is_locked_type, span);
        }
        if self.chunk.num_registers == u16::MAX {
            return Err(IrError::new(
                IrErrorKind::RegisterOverflow {
                    scope_name: self.scope_name.clone(),
                },
                span,
            ));
        }

        let reg = Reg(self.chunk.num_registers);
        self.chunk.num_registers += 1;
        let rhp_type = default_type
            .or_else(|| self.inferred_var_types.get(&name).cloned())
            .unwrap_or(RhpType::Dynamic);

        let bank = RegisterBank::from_type(&rhp_type, is_locked_type);
        let bank_index = self.alloc_bank_slot(bank, reg);

        self.block_locals.last_mut().unwrap().insert(name.clone(), reg);
        self.chunk.register_info.push(RegisterInfo {
            reg,
            name: Some(name),
            rhp_type,
            is_param: false,
            is_locked_type,
            bank,
            bank_index,
        });
        Ok(reg)
    }

    /// Get or allocate a dedicated virtual register for a named local variable (`$var`).
    fn get_or_alloc_local(
        &mut self,
        raw_name: &str,
        default_type: Option<RhpType>,
        is_param: bool,
        is_locked_type: bool,
        span: Span,
    ) -> Result<Reg, IrError> {
        let name = normalize_var_name(raw_name);
        for scope in self.block_locals.iter().rev() {
            if let Some(&existing) = scope.get(&name) {
                return Ok(existing);
            }
        }
        if let Some(&existing) = self.chunk.local_map.get(&name) {
            if let Some(ty) = default_type {
                if let Some(info) = self.chunk.register_info.get_mut(existing.index()) {
                    if is_locked_type {
                        info.rhp_type = ty;
                        info.is_locked_type = true;
                    } else if matches!(info.rhp_type, RhpType::Dynamic | RhpType::Mixed) {
                        info.rhp_type = ty;
                    }
                }
            }
            return Ok(existing);
        }

        if self.chunk.num_registers == u16::MAX {
            return Err(IrError::new(
                IrErrorKind::RegisterOverflow {
                    scope_name: self.scope_name.clone(),
                },
                span,
            ));
        }

        let reg = Reg(self.chunk.num_registers);
        self.chunk.num_registers += 1;
        let rhp_type = default_type
            .or_else(|| self.inferred_var_types.get(&name).cloned())
            .unwrap_or(RhpType::Dynamic);

        let bank = RegisterBank::from_type(&rhp_type, is_locked_type);
        let bank_index = self.alloc_bank_slot(bank, reg);

        self.chunk.local_map.insert(name.clone(), reg);
        self.chunk.register_info.push(RegisterInfo {
            reg,
            name: Some(name),
            rhp_type,
            is_param,
            is_locked_type,
            bank,
            bank_index,
        });
        Ok(reg)
    }

    /// Intern a UTF-8 string into the chunk's constant pool.
    fn intern_string(&mut self, value: &str) -> ConstantId {
        if let Some(&id) = self.string_pool.get(value) {
            return id;
        }
        let id = ConstantId(self.chunk.constants.len() as u32);
        self.chunk.constants.push(Constant::String(value.to_string()));
        self.string_pool.insert(value.to_string(), id);
        id
    }

    /// Intern a raw byte array into the chunk's constant pool.
    fn intern_bytes(&mut self, value: &[u8]) -> ConstantId {
        let id = ConstantId(self.chunk.constants.len() as u32);
        self.chunk.constants.push(Constant::Bytes(value.to_vec()));
        id
    }

    /// Intern a 64-bit integer into the chunk's constant pool.
    fn intern_int(&mut self, value: i64) -> ConstantId {
        if let Some(&id) = self.int_pool.get(&value) {
            return id;
        }
        let id = ConstantId(self.chunk.constants.len() as u32);
        self.chunk.constants.push(Constant::Int(value));
        self.int_pool.insert(value, id);
        id
    }



    /// Intern a semantic `RhpType` into the chunk's constant pool for runtime boundary checks.
    fn intern_type(&mut self, rhp_type: RhpType) -> ConstantId {
        if let Some(&id) = self.type_pool.get(&rhp_type) {
            return id;
        }
        let id = ConstantId(self.chunk.constants.len() as u32);
        self.chunk.constants.push(Constant::Type(rhp_type.clone()));
        self.type_pool.insert(rhp_type, id);
        id
    }

    fn intern_contract(
        &mut self,
        contract_type: crate::type_system::contracts::ContractTypeInfo,
    ) -> ConstantId {
        let id = ConstantId(self.chunk.constants.len() as u32);
        self.chunk.constants.push(Constant::Contract(contract_type));
        id
    }
}

/// AST-to-Bytecode Intermediate Representation (IR) Lowering Compiler.
///
/// Translates a parsed (and optionally type-checked) RHP AST into an [`IrModule`]
/// containing flat, linear register-based bytecode instructions.
pub struct IrLowerer<'a> {
    type_info: Option<&'a TypeCheckResult>,
    module: IrModule,
    current_namespace: Option<String>,
    use_aliases: HashMap<String, String>,
    synthetic_counter: u32,
    escaped_classes: HashSet<String>,
    /// Empty array literals whose later local writes resolve to a list or dict.
    empty_promotions: HashMap<(usize, usize, usize), IrCollectionKind>,
    /// Whether to emit runtime `AssertContract` guards (always true in debug builds; configurable in release).
    pub emit_contract_guards: bool,
}

impl<'a> IrLowerer<'a> {
    pub fn new(type_info: Option<&'a TypeCheckResult>) -> Self {
        Self {
            type_info,
            module: IrModule::new(),
            current_namespace: None,
            use_aliases: HashMap::default(),
            synthetic_counter: 0,
            escaped_classes: HashSet::default(),
            empty_promotions: HashMap::default(),
            emit_contract_guards: cfg!(debug_assertions),
        }
    }

    /// Configure whether runtime `AssertContract` boundary guards are emitted.
    pub fn with_contract_guards(mut self, enabled: bool) -> Self {
        self.emit_contract_guards = enabled;
        self
    }

    /// Construct a new [`IrLowerer`] seeded with an existing parent [`IrModule`].
    pub fn with_base_module(type_info: Option<&'a TypeCheckResult>, base_module: IrModule) -> Self {
        Self {
            type_info,
            module: base_module,
            current_namespace: None,
            use_aliases: HashMap::default(),
            synthetic_counter: 0,
            escaped_classes: HashSet::default(),
            empty_promotions: HashMap::default(),
            emit_contract_guards: cfg!(debug_assertions),
        }
    }

    fn record_empty_promotions(&mut self, stmts: &[Stmt<'_>]) {
        self.empty_promotions.extend(collect_empty_promotions(stmts));
    }

    /// Lower a complete AST [`Program`] into a compiled [`IrModule`].
    pub fn lower_program(mut self, program: &Program<'_>) -> Result<IrModule, IrError> {
        let top_inferences = self
            .type_info
            .map(|ti| ti.top_level_inferences.clone())
            .unwrap_or_default();

        let mut main_builder = ChunkBuilder::new("<main>", None, None, top_inferences);

        // Hoist declarations ahead of script statements so class hierarchy and static forwarders are known
        self.hoist_declarations(&program.statements)?;
        self.compose_traits();
        self.module.build_and_link_class_table()?;

        // Reset namespace and use aliases for top-level statement pass
        self.current_namespace = None;
        self.use_aliases.clear();
        self.record_empty_promotions(&program.statements);

        for stmt in &program.statements {
            self.lower_stmt(&mut main_builder, stmt)?;
        }

        // Compose traits into module classes and traits
        self.compose_traits();

        // Build and link runtime class table (flat vtables, prop layouts, ancestors)
        self.module.build_and_link_class_table()?;

        // Mark escaped classes in class_table (escaped via Foo::class, DI, etc.)
        for esc in &self.escaped_classes {
            self.module.class_table.mark_escaped(esc);
        }

        // Ensure the top-level script chunk ends with an explicit Return instruction
        let needs_terminal_return = main_builder
            .chunk
            .instructions
            .last()
            .map(|op| !matches!(op, OpCode::Return { .. } | OpCode::Throw { .. }))
            .unwrap_or(true);

        if needs_terminal_return {
            main_builder.emit(OpCode::Return { value: None }, program.span);
        }

        // Extract compile-time metadata table (reflection alternative)
        let hierarchy = self.type_info.map(|ti| &ti.hierarchy);
        let mut extracted_metadata = crate::metadata::extract_metadata(program, hierarchy);
        if !self.module.metadata.classes.is_empty() {
            for (k, v) in self.module.metadata.classes.drain() {
                extracted_metadata.classes.entry(k).or_insert(v);
            }
            for (k, v) in self.module.metadata.functions.drain() {
                extracted_metadata.functions.entry(k).or_insert(v);
            }
        }
        self.module.metadata = extracted_metadata;
        self.module.file_path = program.file_path.clone();
        if let Some(ref path) = program.file_path {
            self.module.source_files.insert(program.span.file_id, path.clone());
        }

        self.module.main_chunk = main_builder.chunk;
        Ok(self.module)
    }

    /// Lower a single standalone [`Expr`] (`ASTNode`) into a [`BytecodeChunk`] that evaluates
    /// the expression and returns its resulting register value.
    pub fn lower_expr_standalone(mut self, expr: &Expr<'_>) -> Result<BytecodeChunk, IrError> {
        let mut builder = ChunkBuilder::new("<expr>", None, None, HashMap::default());
        let result_reg = self.lower_expr(&mut builder, expr, None)?;
        builder.emit(
            OpCode::Return {
                value: Some(result_reg),
            },
            expr.span,
        );
        Ok(builder.chunk)
    }

    // =========================================================================
    // Statement Lowering & Declaration Hoisting
    // =========================================================================

    fn hoist_declarations(&mut self, stmts: &[Stmt<'_>]) -> Result<(), IrError> {
        for stmt in stmts {
            match &stmt.kind {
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
                        self.hoist_declarations(inner)?;
                        self.current_namespace = prev_ns;
                        self.use_aliases = prev_aliases;
                    }
                }
                StmtKind::Block(inner) => {
                    self.hoist_declarations(inner)?;
                }
                StmtKind::InterfaceDecl(iface) => {
                    let name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, iface.name.name)
                    } else {
                        iface.name.name.to_string()
                    };
                    if !self.module.class_index.contains_key(&name) {
                        self.compile_interface_decl(iface)?;
                    }
                }
                StmtKind::TraitDecl(tr) => {
                    let name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, tr.name.name)
                    } else {
                        tr.name.name.to_string()
                    };
                    if !self.module.class_index.contains_key(&name) {
                        self.compile_trait_decl(tr)?;
                    }
                }
                StmtKind::ClassDecl(cls) => {
                    let name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, cls.name.name)
                    } else {
                        cls.name.name.to_string()
                    };
                    if !self.module.class_index.contains_key(&name) {
                        self.compile_class_decl(cls)?;
                    }
                }
                StmtKind::EnumDecl(enm) => {
                    let name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, enm.name.name)
                    } else {
                        enm.name.name.to_string()
                    };
                    if !self.module.class_index.contains_key(&name) {
                        self.compile_enum_decl(enm)?;
                    }
                }
                StmtKind::StructDecl(st) => {
                    let name = if let Some(ref ns) = self.current_namespace {
                        format!("{}\\{}", ns, st.name.name)
                    } else {
                        st.name.name.to_string()
                    };
                    if !self.module.struct_index.contains_key(&name) {
                        let id = self.module.structs.len() as u32;
                        let mut fields = Vec::with_capacity(st.fields.len());
                        let mut field_indices = HashMap::with_capacity_and_hasher(st.fields.len(), crate::collections::FxBuildHasher);
                        for (slot_index, f) in st.fields.iter().enumerate() {
                            let mut ty = self
                                .resolve_type_hint(&f.type_hint, None)
                                .unwrap_or(RhpType::Mixed);
                            if let Some(ref contract) = st.contract {
                                for (prop_ident, prop_ty, _) in contract.props() {
                                    if prop_ident.name == f.name.name {
                                        let c_info = crate::type_system::contracts::ContractTypeInfo::from_ast(
                                            prop_ty,
                                            &|n| self.resolve_class_name(n, None),
                                        );
                                        if let Some(refined) = Self::contract_type_to_rhp_type(&c_info) {
                                            ty = refined;
                                        }
                                    }
                                }
                            }
                            let is_optional = matches!(
                                ty,
                                RhpType::Nullable(_) | RhpType::Mixed | RhpType::Null
                            );
                            let fname = f.name.name.to_string();
                            field_indices.insert(fname.clone(), slot_index);
                            fields.push(crate::ir::CompiledStructField {
                                name: fname,
                                ty,
                                is_optional,
                                slot_index,
                            });
                        }
                        self.module.structs.push(crate::ir::CompiledStruct {
                            id,
                            name: name.clone(),
                            fields,
                            field_indices,
                            span: st.span,
                        });
                        self.module.struct_index.insert(name.clone(), id);
                        if name != st.name.name {
                            self.module
                                .struct_index
                                .insert(st.name.name.to_string(), id);
                        }
                    }
                }
                StmtKind::Const(items) => {
                    for c in items {
                        let qualified_name = if let Some(ref ns) = self.current_namespace {
                            format!("{}\\{}", ns, c.name.name)
                        } else {
                            c.name.name.to_string()
                        };
                        let value_chunk = self.compile_initializer_expr(&qualified_name, &c.value)?;
                        let compiled_const = CompiledClassConst {
                            name: c.name.name.to_string(),
                            visibility: c.visibility,
                            is_final: true,
                            value_chunk,
                            span: c.span,
                        };
                        self.module.constants.insert(qualified_name.clone(), compiled_const.clone());
                        if qualified_name != c.name.name {
                            self.module.constants.insert(c.name.name.to_string(), compiled_const);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn lower_stmt(&mut self, b: &mut ChunkBuilder, stmt: &Stmt<'_>) -> Result<(), IrError> {
        match &stmt.kind {
            StmtKind::Empty | StmtKind::StructDecl(_) | StmtKind::Test { .. } => Ok(()),

            StmtKind::Expr(expr) => {
                self.lower_expr(b, expr, None)?;
                Ok(())
            }

            StmtKind::VarDecl {
                var,
                type_hint,
                init,
                contract,
            } => {
                let locked_ty = type_hint
                    .as_ref()
                    .and_then(|th| self.resolve_type_hint(th, b.enclosing_class.as_deref()));

                let is_block_scoped = contract
                    .as_ref()
                    .and_then(|c| c.local_var_directive())
                    .map_or(false, |(_, _, kind, _)| kind.is_block_scoped());

                let reg = if is_block_scoped {
                    b.alloc_block_local(var.name, locked_ty.clone(), locked_ty.is_some(), stmt.span)?
                } else {
                    b.get_or_alloc_local(
                        var.name,
                        locked_ty.clone(),
                        false,
                        locked_ty.is_some(),
                        stmt.span,
                    )?
                };

                if let Some(init_expr) = init {
                    // Implicit Lowering to Factory Calls:
                    // When declared type is a subtyped collection (list, dict, set, hashmap) and init is an Array literal,
                    // compile it directly into OpCode::NewCollection { kind, source: ... }
                    let col_kind = match &locked_ty {
                        Some(RhpType::Collection(CollectionSubtype::List(_))) => {
                            Some(IrCollectionKind::List)
                        }
                        Some(RhpType::Collection(CollectionSubtype::Dict(_))) => {
                            Some(IrCollectionKind::Dict)
                        }
                        Some(RhpType::Collection(CollectionSubtype::Set(_))) => {
                            Some(IrCollectionKind::Set)
                        }
                        Some(RhpType::Collection(CollectionSubtype::HashMap(_, _))) => {
                            Some(IrCollectionKind::HashMap)
                        }
                        _ => None,
                    };

                    if let (Some(kind), ExprKind::Array(_)) = (col_kind, &init_expr.kind) {
                        let arr_reg = self.lower_expr(b, init_expr, None)?;
                        b.emit(
                            OpCode::NewCollection {
                                dst: reg,
                                kind,
                                source: Some(arr_reg),
                            },
                            stmt.span,
                        );
                    } else if let (Some(RhpType::Class(struct_name)), ExprKind::Array(elements)) =
                        (&locked_ty, &init_expr.kind)
                    {
                        if let Some(&struct_id) = self.module.struct_index.get(struct_name) {
                            let mut provided = Vec::with_capacity(elements.len());
                            for el in elements {
                                if let Some(ref k) = el.key {
                                    if let ExprKind::Literal(Literal::String { value: key_str, .. }) =
                                        &k.kind
                                    {
                                        provided.push((key_str.as_str(), &el.value));
                                    }
                                }
                            }
                            self.lower_struct_slots_and_emit(
                                b,
                                reg,
                                struct_id,
                                &provided,
                                stmt.span,
                            )?;
                        } else {
                            self.lower_expr(b, init_expr, Some(reg))?;
                        }
                    } else {
                        self.lower_expr(b, init_expr, Some(reg))?;
                    }
                } else {
                    b.emit(OpCode::LoadNull { dst: reg }, stmt.span);
                }

                if let Some(ty) = locked_ty {
                    if !matches!(ty, RhpType::Mixed | RhpType::Dynamic) {
                        let type_const = b.intern_type(ty);
                        b.emit(OpCode::AssertType { reg, type_const }, stmt.span);
                    }
                }

                if let Some(c) = contract {
                    if let Some((_, ty, _, dir_span)) = c.local_var_directive() {
                        let c_ty_info = crate::type_system::contracts::ContractTypeInfo::from_ast(
                            ty,
                            &|name| self.resolve_class_name(name, b.enclosing_class.as_deref()),
                        );
                        b.var_contracts.insert(normalize_var_name(var.name), c_ty_info.clone());
                        if self.emit_contract_guards {
                            let contract_const = b.intern_contract(c_ty_info);
                            b.emit(OpCode::AssertContract { reg, contract_const }, dir_span);
                        }
                    }
                }

                if b.globals.contains(&normalize_var_name(var.name)) {
                    let name_const = b.intern_string(var.bare_name());
                    b.emit(
                        OpCode::StoreGlobal {
                            name: name_const,
                            src: reg,
                        },
                        stmt.span,
                    );
                }
                Ok(())
            }

            StmtKind::Block(stmts) => {
                b.enter_block();
                for s in stmts {
                    if let Err(e) = self.lower_stmt(b, s) {
                        b.exit_block();
                        return Err(e);
                    }
                }
                b.exit_block();
                Ok(())
            }

            StmtKind::If {
                condition,
                then_branch,
                elseif_branches,
                else_branch,
            } => {
                let mut end_jumps = Vec::new();

                let cond_reg = self.lower_expr(b, condition, None)?;
                let mut false_jump =
                    b.emit(OpCode::JumpIfFalse { cond: cond_reg, target: 0 }, condition.span);

                self.lower_stmt(b, then_branch)?;

                if !elseif_branches.is_empty() || else_branch.is_some() {
                    end_jumps.push(b.emit(OpCode::Jump { target: 0 }, then_branch.span));
                }

                for elseif in elseif_branches {
                    let branch_ip = b.current_ip();
                    b.patch_jump(false_jump, branch_ip);

                    let elif_cond = self.lower_expr(b, &elseif.condition, None)?;
                    false_jump = b.emit(
                        OpCode::JumpIfFalse {
                            cond: elif_cond,
                            target: 0,
                        },
                        elseif.condition.span,
                    );

                    self.lower_stmt(b, &elseif.body)?;
                    end_jumps.push(b.emit(OpCode::Jump { target: 0 }, elseif.span));
                }

                let else_ip = b.current_ip();
                b.patch_jump(false_jump, else_ip);

                if let Some(else_stmt) = else_branch {
                    self.lower_stmt(b, else_stmt)?;
                }

                let end_ip = b.current_ip();
                for jmp in end_jumps {
                    b.patch_jump(jmp, end_ip);
                }
                Ok(())
            }

            StmtKind::While { condition, body } => {
                let loop_start = b.current_ip();
                let cond_reg = self.lower_expr(b, condition, None)?;
                let exit_jump =
                    b.emit(OpCode::JumpIfFalse { cond: cond_reg, target: 0 }, condition.span);

                b.loop_stack.push(LoopFrame {
                    is_switch: false,
                    continue_target: Some(loop_start),
                    continue_patches: Vec::new(),
                    break_patches: Vec::new(),
                });

                self.lower_stmt(b, body)?;
                b.emit(OpCode::Jump { target: loop_start }, stmt.span);

                let loop_end = b.current_ip();
                b.patch_jump(exit_jump, loop_end);

                let frame = b.loop_stack.pop().unwrap();
                for patch in frame.continue_patches {
                    b.patch_jump(patch, loop_start);
                }
                for patch in frame.break_patches {
                    b.patch_jump(patch, loop_end);
                }
                Ok(())
            }

            StmtKind::DoWhile { body, condition } => {
                let loop_start = b.current_ip();
                b.loop_stack.push(LoopFrame {
                    is_switch: false,
                    continue_target: None,
                    continue_patches: Vec::new(),
                    break_patches: Vec::new(),
                });

                self.lower_stmt(b, body)?;

                let cond_ip = b.current_ip();
                let cond_reg = self.lower_expr(b, condition, None)?;
                b.emit(
                    OpCode::JumpIfTrue {
                        cond: cond_reg,
                        target: loop_start,
                    },
                    condition.span,
                );

                let loop_end = b.current_ip();
                let frame = b.loop_stack.pop().unwrap();
                for patch in frame.continue_patches {
                    b.patch_jump(patch, cond_ip);
                }
                for patch in frame.break_patches {
                    b.patch_jump(patch, loop_end);
                }
                Ok(())
            }

            StmtKind::For {
                init,
                condition,
                update,
                body,
            } => {
                for init_expr in init {
                    self.lower_expr(b, init_expr, None)?;
                }

                let loop_start = b.current_ip();
                let mut exit_jump = None;
                if !condition.is_empty() {
                    let mut last_cond_reg = None;
                    for cond_expr in condition {
                        last_cond_reg = Some(self.lower_expr(b, cond_expr, None)?);
                    }
                    if let Some(cond_reg) = last_cond_reg {
                        exit_jump = Some(b.emit(
                            OpCode::JumpIfFalse {
                                cond: cond_reg,
                                target: 0,
                            },
                            stmt.span,
                        ));
                    }
                }

                b.loop_stack.push(LoopFrame {
                    is_switch: false,
                    continue_target: None,
                    continue_patches: Vec::new(),
                    break_patches: Vec::new(),
                });

                self.lower_stmt(b, body)?;

                let update_ip = b.current_ip();
                for upd_expr in update {
                    self.lower_expr(b, upd_expr, None)?;
                }
                b.emit(OpCode::Jump { target: loop_start }, stmt.span);

                let loop_end = b.current_ip();
                if let Some(ej) = exit_jump {
                    b.patch_jump(ej, loop_end);
                }

                let frame = b.loop_stack.pop().unwrap();
                for patch in frame.continue_patches {
                    b.patch_jump(patch, update_ip);
                }
                for patch in frame.break_patches {
                    b.patch_jump(patch, loop_end);
                }
                Ok(())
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
                let iterable_reg = self.lower_expr(b, expr, None)?;
                let iter_reg = b.alloc_temp(RhpType::Dynamic, expr.span)?;
                b.emit(
                    OpCode::IterInit {
                        iter_reg,
                        iterable: iterable_reg,
                    },
                    expr.span,
                );

                let key_dst = if let Some(kv) = key_var {
                    Some(b.get_or_alloc_local(kv.name, None, false, false, kv.span)?)
                } else {
                    None
                };

                // Value target can be a simple variable (`$item`) or a destructuring list (`[$id, $name]`)
                let (val_dst, needs_destructure) = match &value_var.kind {
                    ExprKind::Variable(v) => (
                        b.get_or_alloc_local(v.name, None, false, false, v.span)?,
                        false,
                    ),
                    _ => (b.alloc_temp(RhpType::Dynamic, value_var.span)?, true),
                };

                let loop_start = b.current_ip();
                let iter_next_idx = b.emit(
                    OpCode::IterNext {
                        iter_reg,
                        key_dst,
                        val_dst,
                        jump_end: 0,
                    },
                    stmt.span,
                );

                if needs_destructure {
                    self.lower_destructuring_assignment(b, value_var, val_dst, value_var.span)?;
                }

                b.loop_stack.push(LoopFrame {
                    is_switch: false,
                    continue_target: Some(loop_start),
                    continue_patches: Vec::new(),
                    break_patches: Vec::new(),
                });

                self.lower_stmt(b, body)?;
                b.emit(OpCode::Jump { target: loop_start }, stmt.span);

                let loop_end = b.current_ip();
                b.patch_jump(iter_next_idx, loop_end);

                let frame = b.loop_stack.pop().unwrap();
                for patch in frame.continue_patches {
                    b.patch_jump(patch, loop_start);
                }
                for patch in frame.break_patches {
                    b.patch_jump(patch, loop_end);
                }
                Ok(())
            }

            StmtKind::Loop { body } => {
                let loop_start = b.current_ip();

                b.loop_stack.push(LoopFrame {
                    is_switch: false,
                    continue_target: Some(loop_start),
                    continue_patches: Vec::new(),
                    break_patches: Vec::new(),
                });

                self.lower_stmt(b, body)?;
                b.emit(OpCode::Jump { target: loop_start }, stmt.span);

                let loop_end = b.current_ip();

                let frame = b.loop_stack.pop().unwrap();
                for patch in frame.continue_patches {
                    b.patch_jump(patch, loop_start);
                }
                for patch in frame.break_patches {
                    b.patch_jump(patch, loop_end);
                }
                Ok(())
            }

            StmtKind::Switch { condition, cases } => {
                self.lower_switch(b, condition, cases, stmt.span)
            }

            StmtKind::Break(level_expr) => {
                let level = self.extract_break_continue_level("break", level_expr.as_ref(), stmt.span)?;
                if b.loop_stack.is_empty() {
                    return Err(IrError::new(
                        IrErrorKind::ControlFlowOutsideLoop {
                            statement: "break".to_string(),
                        },
                        stmt.span,
                    ));
                }
                if level > b.loop_stack.len() {
                    return Err(IrError::new(
                        IrErrorKind::InvalidBreakContinueLevel {
                            statement: "break".to_string(),
                            requested_level: level,
                            available_depth: b.loop_stack.len(),
                        },
                        stmt.span,
                    ));
                }
                let jmp_idx = b.emit(OpCode::Jump { target: 0 }, stmt.span);
                let target_frame_idx = b.loop_stack.len() - level;
                b.loop_stack[target_frame_idx].break_patches.push(jmp_idx);
                Ok(())
            }

            StmtKind::Continue(level_expr) => {
                let level =
                    self.extract_break_continue_level("continue", level_expr.as_ref(), stmt.span)?;
                if b.loop_stack.is_empty() {
                    return Err(IrError::new(
                        IrErrorKind::ControlFlowOutsideLoop {
                            statement: "continue".to_string(),
                        },
                        stmt.span,
                    ));
                }
                if level > b.loop_stack.len() {
                    return Err(IrError::new(
                        IrErrorKind::InvalidBreakContinueLevel {
                            statement: "continue".to_string(),
                            requested_level: level,
                            available_depth: b.loop_stack.len(),
                        },
                        stmt.span,
                    ));
                }
                let target_frame_idx = b.loop_stack.len() - level;
                if b.loop_stack[target_frame_idx].is_switch {
                    // In PHP/RHP, `continue` targeting a `switch` frame acts as `break` out of the switch
                    let jmp_idx = b.emit(OpCode::Jump { target: 0 }, stmt.span);
                    b.loop_stack[target_frame_idx].break_patches.push(jmp_idx);
                } else if let Some(target_ip) = b.loop_stack[target_frame_idx].continue_target {
                    b.emit(OpCode::Jump { target: target_ip }, stmt.span);
                } else {
                    let jmp_idx = b.emit(OpCode::Jump { target: 0 }, stmt.span);
                    b.loop_stack[target_frame_idx]
                        .continue_patches
                        .push(jmp_idx);
                }
                Ok(())
            }

            StmtKind::Return(val_opt) => {
                if let Some(expr) = val_opt {
                    let ret_reg = self.lower_expr(b, expr, None)?;
                    if let Some(ref expected) = b.expected_return_type {
                        if !matches!(
                            expected,
                            RhpType::Void | RhpType::Mixed | RhpType::Dynamic | RhpType::Never
                        ) {
                            let type_const = b.intern_type(expected.clone());
                            b.emit(
                                OpCode::AssertType {
                                    reg: ret_reg,
                                    type_const,
                                },
                                stmt.span,
                            );
                        }
                    }
                    if let Some(ref ret_c) = b.return_contract.clone() {
                        if self.emit_contract_guards {
                            let contract_const = b.intern_contract(ret_c.clone());
                            b.emit(
                                OpCode::AssertContract {
                                    reg: ret_reg,
                                    contract_const,
                                },
                                stmt.span,
                            );
                        }
                    }
                    b.emit(
                        OpCode::Return {
                            value: Some(ret_reg),
                        },
                        stmt.span,
                    );
                } else {
                    b.emit(OpCode::Return { value: None }, stmt.span);
                }
                Ok(())
            }

            StmtKind::Throw(expr) => {
                let exc_reg = self.lower_expr(b, expr, None)?;
                b.emit(OpCode::Throw { exception: exc_reg }, stmt.span);
                Ok(())
            }

            StmtKind::TryCatch {
                try_block,
                catches,
                finally_block,
            } => {
                let handler_id = b.chunk.exception_handlers.len() as u16;
                b.chunk.exception_handlers.push(ExceptionHandler {
                    handler_id,
                    try_start: 0,
                    try_end: 0,
                    catches: Vec::new(),
                    finally_target: None,
                });

                b.emit(OpCode::EnterTry { handler_id }, stmt.span);
                let try_start = b.current_ip();
                for s in try_block {
                    self.lower_stmt(b, s)?;
                }
                let try_end = b.current_ip();
                b.emit(OpCode::LeaveTry { handler_id }, stmt.span);

                let mut end_jumps = Vec::new();
                end_jumps.push(b.emit(OpCode::Jump { target: 0 }, stmt.span));

                let mut compiled_catches = Vec::with_capacity(catches.len());
                for catch in catches {
                    let catch_ip = b.current_ip();
                    let exc_reg = b.get_or_alloc_local(
                        catch.var.name,
                        catch
                            .types
                            .first()
                            .map(|id| RhpType::Class(id.name.to_string())),
                        false,
                        false,
                        catch.span,
                    )?;
                    compiled_catches.push(CatchTarget {
                        catch_types: catch
                            .types
                            .iter()
                            .map(|t| self.resolve_class_name(t.name, b.enclosing_class.as_deref()))
                            .collect(),
                        exception_reg: exc_reg,
                        target_ip: catch_ip,
                    });
                    for s in &catch.body {
                        self.lower_stmt(b, s)?;
                    }
                    end_jumps.push(b.emit(OpCode::Jump { target: 0 }, catch.span));
                }

                let finally_target = if let Some(finally_stmts) = finally_block {
                    let fin_ip = b.current_ip();
                    for jmp in &end_jumps {
                        b.patch_jump(*jmp, fin_ip);
                    }
                    end_jumps.clear();
                    for s in finally_stmts {
                        self.lower_stmt(b, s)?;
                    }
                    Some(fin_ip)
                } else {
                    None
                };

                let after_try_ip = b.current_ip();
                for jmp in end_jumps {
                    b.patch_jump(jmp, after_try_ip);
                }

                let handler = &mut b.chunk.exception_handlers[handler_id as usize];
                handler.try_start = try_start;
                handler.try_end = try_end;
                handler.catches = compiled_catches;
                handler.finally_target = finally_target;
                Ok(())
            }

            StmtKind::FunctionDecl(func) => {
                let func_name = if let Some(ref ns) = self.current_namespace {
                    format!("{}\\{}", ns, func.name.name)
                } else {
                    func.name.name.to_string()
                };
                let is_blocking = func.attributes.iter().any(|a| {
                    let n = a.name.name.strip_prefix('\\').unwrap_or(a.name.name);
                    n.eq_ignore_ascii_case("blocking")
                });
                let func_id = self.compile_function_decl(
                    func,
                    &func_name,
                    None,
                    Visibility::Public,
                    false,
                    false,
                    false,
                    false,
                    is_blocking,
                )?;
                self.module
                    .function_index
                    .insert(func_name.clone(), func_id);
                if func_name != func.name.name {
                    self.module
                        .function_index
                        .insert(func.name.name.to_string(), func_id);
                }
                Ok(())
            }

            StmtKind::ClassDecl(cls) => {
                let class_name = if let Some(ref ns) = self.current_namespace {
                    format!("{}\\{}", ns, cls.name.name)
                } else {
                    cls.name.name.to_string()
                };
                if self.module.class_index.contains_key(&class_name) {
                    return Ok(());
                }
                self.compile_class_decl(cls)?;
                Ok(())
            }

            StmtKind::InterfaceDecl(iface) => {
                let name = if let Some(ref ns) = self.current_namespace {
                    format!("{}\\{}", ns, iface.name.name)
                } else {
                    iface.name.name.to_string()
                };
                if self.module.class_index.contains_key(&name) {
                    return Ok(());
                }
                self.compile_interface_decl(iface)?;
                Ok(())
            }

            StmtKind::TraitDecl(tr) => {
                let name = if let Some(ref ns) = self.current_namespace {
                    format!("{}\\{}", ns, tr.name.name)
                } else {
                    tr.name.name.to_string()
                };
                if self.module.class_index.contains_key(&name) {
                    return Ok(());
                }
                self.compile_trait_decl(tr)?;
                Ok(())
            }

            StmtKind::EnumDecl(enm) => {
                let name = if let Some(ref ns) = self.current_namespace {
                    format!("{}\\{}", ns, enm.name.name)
                } else {
                    enm.name.name.to_string()
                };
                if self.module.class_index.contains_key(&name) {
                    return Ok(());
                }
                self.compile_enum_decl(enm)?;
                Ok(())
            }

            StmtKind::Const(_) => Ok(()),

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
                if let Some(stmts) = body {
                    for s in stmts {
                        self.lower_stmt(b, s)?;
                    }
                    self.current_namespace = prev_ns;
                    self.use_aliases = prev_aliases;
                }
                Ok(())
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
                Ok(())
            }

            StmtKind::PackageImport { package, alias } => {
                let alias_str = alias.as_ref().map(|a| a.name);
                let facade_name = crate::vm::rust_loader::infer_facade_name(package, alias_str);
                let _ = crate::vm::rust_loader::load_and_register_package_plugin(package, alias_str, None);
                let pkg_const = b.intern_string(package);
                let alias_const = alias.as_ref().map(|a| b.intern_string(a.name));
                b.emit(
                    OpCode::ImportPackage {
                        package: pkg_const,
                        alias: alias_const,
                    },
                    stmt.span,
                );
                self.use_aliases.insert(facade_name.clone(), facade_name);
                Ok(())
            }

            StmtKind::Global(vars) => {
                for var in vars {
                    let norm = normalize_var_name(var.name);
                    b.globals.insert(norm);
                    let dst = b.get_or_alloc_local(var.name, None, false, false, var.span)?;
                    let name_const = b.intern_string(var.bare_name());
                    b.emit(
                        OpCode::LoadGlobal {
                            dst,
                            name: name_const,
                        },
                        var.span,
                    );
                }
                Ok(())
            }

            StmtKind::Echo(exprs) => {
                if exprs.len() > 1 && matches!(&exprs[0].kind, ExprKind::Literal(crate::ast::expr::Literal::String { value, .. }) if value.contains('{')) {
                    let mut args = Vec::with_capacity(exprs.len());
                    for expr in exprs {
                        args.push(crate::ast::expr::Argument::new(expr.clone(), expr.span));
                    }
                    let call = Expr::static_call("Debug", "print", args, stmt.span, stmt.span);
                    self.lower_expr(b, &call, None)?;
                } else {
                    for expr in exprs {
                        let reg = self.lower_expr(b, expr, None)?;
                        b.emit(OpCode::Echo { src: reg }, expr.span);
                    }
                }
                Ok(())
            }

            StmtKind::Defer(deferred_stmt) => {
                let defer_name = format!("<defer#{}>", self.synthetic_counter);
                self.synthetic_counter += 1;

                // Capture current local variables so the deferred hook can reference them
                let parent_inferences = b.inferred_var_types.clone();
                let mut defer_builder = ChunkBuilder::new(
                    &defer_name,
                    Some(RhpType::Void),
                    b.enclosing_class.clone(),
                    parent_inferences,
                );
                self.lower_stmt(&mut defer_builder, deferred_stmt)?;
                defer_builder.emit(OpCode::Return { value: None }, stmt.span);

                let func_id = FunctionId(self.module.functions.len() as u32);
                self.module.functions.push(CompiledFunction {
                    id: func_id,
                    name: defer_name,
                    params: Vec::new(),
                    return_type: RhpType::Void,
                    upvalues: Vec::new(),
                    is_async: false,
                    is_blocking: false,
                    is_static: false,
                    is_abstract: false,
                    is_final: false,
                    is_override: false,
                    is_closure: true,
                    closure_category: Some(ClosureCategory::PureNonCapturing),
                    visibility: Visibility::Public,
                    enclosing_class: b.enclosing_class.clone(),
                    declaring_class_id: None,
                    no_unwind: false,
                    contract: None,
                    chunk: defer_builder.chunk,
                    span: stmt.span,
                });

                b.emit(OpCode::Defer { func_id }, stmt.span);
                Ok(())
            }

            StmtKind::Unset(exprs) => {
                for expr in exprs {
                    match &expr.kind {
                        ExprKind::Variable(var) => {
                            let norm = normalize_var_name(var.name);
                            let reg = b.get_or_alloc_local(&norm, None, false, false, stmt.span)?;
                            b.emit(OpCode::LoadNull { dst: reg }, stmt.span);
                            if b.globals.contains(&norm) {
                                let name_const = b.intern_string(&norm);
                                b.emit(OpCode::StoreGlobal { src: reg, name: name_const }, stmt.span);
                            }
                        }
                        ExprKind::ArrayIndex { array, index: Some(idx) } => {
                            let arr_reg = self.lower_expr(b, array, None)?;
                            let key_reg = self.lower_expr(b, idx, None)?;
                            b.emit(
                                OpCode::UnsetIndex {
                                    array: arr_reg,
                                    key: key_reg,
                                },
                                expr.span,
                            );
                        }
                        _ => {
                            self.lower_expr(b, expr, None)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    fn lower_switch(
        &mut self,
        b: &mut ChunkBuilder,
        condition: &Expr<'_>,
        cases: &[SwitchCase<'_>],
        span: Span,
    ) -> Result<(), IrError> {
        let cond_reg = self.lower_expr(b, condition, None)?;

        b.loop_stack.push(LoopFrame {
            is_switch: true,
            continue_target: None,
            continue_patches: Vec::new(),
            break_patches: Vec::new(),
        });

        let mut case_jumps: Vec<usize> = Vec::with_capacity(cases.len());
        let mut default_case_idx: Option<usize> = None;

        // First emit condition dispatch table for all non-default cases
        for (idx, case) in cases.iter().enumerate() {
            if let Some(ref val_expr) = case.value {
                let case_val_reg = self.lower_expr(b, val_expr, None)?;
                let cmp_reg = b.alloc_temp(RhpType::Bool, case.span)?;
                b.emit(
                    OpCode::Binary {
                        dst: cmp_reg,
                        op: BinaryOp::Eq,
                        lhs: cond_reg,
                        rhs: case_val_reg,
                    },
                    case.span,
                );
                let jmp = b.emit(
                    OpCode::JumpIfTrue {
                        cond: cmp_reg,
                        target: 0,
                    },
                    case.span,
                );
                case_jumps.push(jmp);
            } else {
                default_case_idx = Some(idx);
                case_jumps.push(usize::MAX); // sentinel for default
            }
        }

        // If no case matched, jump to default (or end of switch)
        let nomatch_jump = b.emit(OpCode::Jump { target: 0 }, span);

        // Emit case bodies sequentially (preserving fallthrough semantics unless `break` is hit)
        let mut default_ip = None;
        for (idx, case) in cases.iter().enumerate() {
            let body_ip = b.current_ip();
            if case.value.is_some() {
                b.patch_jump(case_jumps[idx], body_ip);
            } else {
                default_ip = Some(body_ip);
            }
            for s in &case.body {
                self.lower_stmt(b, s)?;
            }
        }

        let switch_end = b.current_ip();
        let fallback_ip = if default_case_idx.is_some() {
            default_ip.unwrap_or(switch_end)
        } else {
            switch_end
        };
        b.patch_jump(nomatch_jump, fallback_ip);

        let frame = b.loop_stack.pop().unwrap();
        for patch in frame.break_patches {
            b.patch_jump(patch, switch_end);
        }
        Ok(())
    }

    fn extract_break_continue_level(
        &self,
        keyword: &str,
        level_expr: Option<&Expr<'_>>,
        span: Span,
    ) -> Result<usize, IrError> {
        match level_expr {
            None => Ok(1),
            Some(Expr {
                kind: ExprKind::Literal(Literal::Int { value, .. }),
                ..
            }) => {
                if *value < 1 {
                    Err(IrError::new(
                        IrErrorKind::NonPositiveBreakContinueLevel {
                            statement: keyword.to_string(),
                        },
                        span,
                    ))
                } else {
                    Ok(*value as usize)
                }
            }
            Some(_) => Err(IrError::new(
                IrErrorKind::NonPositiveBreakContinueLevel {
                    statement: keyword.to_string(),
                },
                span,
            )),
        }
    }

    // =========================================================================
    // Expression Lowering
    // =========================================================================

    fn lower_expr(
        &mut self,
        b: &mut ChunkBuilder,
        expr: &Expr<'_>,
        target_reg: Option<Reg>,
    ) -> Result<Reg, IrError> {
        let inferred_ty = self
            .type_info
            .and_then(|ti| ti.expr_type(&expr.span).cloned())
            .unwrap_or(RhpType::Dynamic);

        match &expr.kind {
            ExprKind::Grouping(inner) => self.lower_expr(b, inner, target_reg),
            ExprKind::StructLiteral { name, fields } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let resolved_name = self.resolve_class_name(name.name, b.enclosing_class.as_deref());
                let struct_id = self
                    .module
                    .struct_index
                    .get(&resolved_name)
                    .or_else(|| self.module.struct_index.get(name.name))
                    .copied()
                    .ok_or_else(|| {
                        IrError::new(
                            crate::ir::error::IrErrorKind::UnsupportedFeature(format!(
                                "Unknown struct '{}'",
                                name.name
                            )),
                            name.span,
                        )
                    })?;
                let provided: Vec<(&str, &Expr<'_>)> =
                    fields.iter().map(|(f, v)| (f.name, v)).collect();
                self.lower_struct_slots_and_emit(b, dst, struct_id, &provided, expr.span)?;
                Ok(dst)
            }

            ExprKind::Literal(lit) => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty.clone(), expr.span)?,
                };
                match lit {
                    Literal::Null => {
                        b.emit(OpCode::LoadNull { dst }, expr.span);
                    }
                    Literal::Bool(value) => {
                        b.emit(OpCode::LoadBool { dst, value: *value }, expr.span);
                    }
                    Literal::Int { value, .. } => {
                        if let Ok(narrow) = i32::try_from(*value) {
                            b.emit(OpCode::LoadInt { dst, value: narrow }, expr.span);
                        } else {
                            let const_id = b.intern_int(*value);
                            b.emit(OpCode::LoadConst { dst, const_id }, expr.span);
                        }
                    }
                    Literal::Float { value, .. } => {
                        b.emit(OpCode::LoadFloat { dst, bits: value.to_bits() }, expr.span);
                    }
                    Literal::String { value, raw, .. } => {
                        if inferred_ty == RhpType::Bytes {
                            let bytes = crate::lexer::token::unescape_string_to_bytes(raw);
                            let const_id = b.intern_bytes(&bytes);
                            b.emit(OpCode::LoadConst { dst, const_id }, expr.span);
                        } else {
                            let const_id = b.intern_string(value);
                            b.emit(OpCode::LoadConst { dst, const_id }, expr.span);
                        }
                    }
                    Literal::InterpolatedString { parts, .. } => {
                        let mut part_regs = Vec::with_capacity(parts.len());
                        for part in parts {
                            match part {
                                StringPart::Literal(s) => {
                                    let r = b.alloc_temp(RhpType::String, expr.span)?;
                                    let cid = b.intern_string(s);
                                    b.emit(OpCode::LoadConst { dst: r, const_id: cid }, expr.span);
                                    part_regs.push(r);
                                }
                                StringPart::Expr(sub_expr) => {
                                    let r = self.lower_expr(b, sub_expr, None)?;
                                    part_regs.push(r);
                                }
                            }
                        }
                        for r in &part_regs {
                            b.emit(
                                OpCode::PushArg {
                                    src: *r,
                                    name: None,
                                    is_unpack: false,
                                    is_reference: false,
                                    is_skipped: false,
                                },
                                expr.span,
                            );
                        }
                        b.emit(
                            OpCode::Interpolate {
                                dst,
                                part_count: part_regs.len() as u16,
                            },
                            expr.span,
                        );
                    }
                    Literal::Bytes { value, .. } => {
                        let const_id = b.intern_bytes(value);
                        b.emit(OpCode::LoadConst { dst, const_id }, expr.span);
                    }
                }
                Ok(dst)
            }

            ExprKind::Variable(var) => {
                let norm = normalize_var_name(var.name);
                let var_reg = b.get_or_alloc_local(var.name, None, false, false, expr.span)?;
                if b.globals.contains(&norm) {
                    let name_const = b.intern_string(var.bare_name());
                    b.emit(
                        OpCode::LoadGlobal {
                            dst: var_reg,
                            name: name_const,
                        },
                        expr.span,
                    );
                }
                if let Some(dst) = target_reg {
                    if dst != var_reg {
                        b.emit(OpCode::Move { dst, src: var_reg }, expr.span);
                    }
                    Ok(dst)
                } else {
                    Ok(var_reg)
                }
            }

            ExprKind::Ident(ident) => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };

                let resolved_name = self.use_aliases.get(ident.name).map(|s| s.as_str()).unwrap_or(ident.name);
                let ns_qualified = self.current_namespace.as_ref().map(|ns| format!("{}\\{}", ns, ident.name));
                let constant_target = if self.module.constants.contains_key(resolved_name) {
                    Some(resolved_name.to_string())
                } else if let Some(ref nsq) = ns_qualified {
                    if self.module.constants.contains_key(nsq) {
                        Some(nsq.clone())
                    } else {
                        None
                    }
                } else {
                    None
                };

                if let Some(c_name) = constant_target {
                    let empty_cls = b.intern_string("");
                    let const_id = b.intern_string(&c_name);
                    b.emit(
                        OpCode::GetClassConst {
                            dst,
                            class: empty_cls,
                            const_name: const_id,
                        },
                        expr.span,
                    );
                    return Ok(dst);
                }

                let const_id = match ident.name {
                    "E_ERROR" => b.intern_int(1),
                    "E_WARNING" => b.intern_int(2),
                    "E_PARSE" => b.intern_int(4),
                    "E_NOTICE" => b.intern_int(8),
                    "E_CORE_ERROR" => b.intern_int(16),
                    "E_CORE_WARNING" => b.intern_int(32),
                    "E_COMPILE_ERROR" => b.intern_int(64),
                    "E_COMPILE_WARNING" => b.intern_int(128),
                    "E_USER_ERROR" => b.intern_int(256),
                    "E_USER_WARNING" => b.intern_int(512),
                    "E_USER_NOTICE" => b.intern_int(1024),
                    "E_STRICT" => b.intern_int(2048),
                    "E_RECOVERABLE_ERROR" => b.intern_int(4096),
                    "E_DEPRECATED" => b.intern_int(8192),
                    "E_USER_DEPRECATED" => b.intern_int(16384),
                    "E_ALL" => b.intern_int(32767),
                    other => b.intern_string(other),
                };
                b.emit(OpCode::LoadConst { dst, const_id }, expr.span);
                Ok(dst)
            }

            ExprKind::Unary { op, expr: inner, .. } => {
                match op {
                    UnaryOp::PreInc | UnaryOp::PreDec | UnaryOp::PostInc | UnaryOp::PostDec => {
                        let is_inc = matches!(op, UnaryOp::PreInc | UnaryOp::PostInc);
                        let is_prefix = matches!(op, UnaryOp::PreInc | UnaryOp::PreDec);
                        self.lower_inc_dec(b, inner, is_inc, is_prefix, target_reg, expr.span)
                    }
                    UnaryOp::Silence => {
                        let dst = match target_reg {
                            Some(r) => r,
                            None => b.alloc_temp(inferred_ty, expr.span)?,
                        };

                        let inner_ty = self
                            .type_info
                            .and_then(|ti| ti.expr_type(&inner.span).cloned())
                            .unwrap_or(RhpType::Dynamic);

                        let res_ty = if inner_ty == RhpType::Void || inner_ty == RhpType::Never {
                            RhpType::Null
                        } else {
                            inner_ty.into_nullable()
                        };

                        let res_reg = b.alloc_temp(res_ty, expr.span)?;
                        let err_reg = b.alloc_temp(
                            RhpType::Class("Throwable".to_string()).into_nullable(),
                            expr.span,
                        )?;

                        let handler_id = b.chunk.exception_handlers.len() as u16;
                        b.chunk.exception_handlers.push(ExceptionHandler {
                            handler_id,
                            try_start: 0,
                            try_end: 0,
                            catches: Vec::new(),
                            finally_target: None,
                        });

                        b.emit(OpCode::EnterTry { handler_id }, expr.span);
                        let try_start = b.current_ip();

                        let val_reg = self.lower_expr(b, inner, Some(res_reg))?;
                        if val_reg != res_reg {
                            b.emit(OpCode::Move { dst: res_reg, src: val_reg }, expr.span);
                        }
                        b.emit(OpCode::LoadNull { dst: err_reg }, expr.span);

                        let try_end = b.current_ip();
                        b.emit(OpCode::LeaveTry { handler_id }, expr.span);

                        let jump_to_join = b.emit(OpCode::Jump { target: 0 }, expr.span);

                        let catch_ip = b.current_ip();
                        b.emit(OpCode::LoadNull { dst: res_reg }, expr.span);

                        let join_ip = b.current_ip();
                        b.patch_jump(jump_to_join, join_ip);

                        let handler = &mut b.chunk.exception_handlers[handler_id as usize];
                        handler.try_start = try_start;
                        handler.try_end = try_end;
                        handler.catches = vec![CatchTarget {
                            catch_types: Vec::new(),
                            exception_reg: err_reg,
                            target_ip: catch_ip,
                        }];
                        handler.finally_target = None;

                        b.emit(
                            OpCode::NewArray {
                                dst,
                                capacity: 2,
                            },
                            expr.span,
                        );
                        b.emit(
                            OpCode::ArrayPush {
                                array: dst,
                                value: res_reg,
                            },
                            expr.span,
                        );
                        b.emit(
                            OpCode::ArrayPush {
                                array: dst,
                                value: err_reg,
                            },
                            expr.span,
                        );

                        Ok(dst)
                    }
                    _ => {
                        let src = self.lower_expr(b, inner, None)?;
                        let dst = match target_reg {
                            Some(r) => r,
                            None => b.alloc_temp(inferred_ty, expr.span)?,
                        };
                        let ir_op = match op {
                            UnaryOp::Plus => IrUnaryOp::Plus,
                            UnaryOp::Neg => IrUnaryOp::Neg,
                            UnaryOp::Not => IrUnaryOp::Not,
                            UnaryOp::BitNot => IrUnaryOp::BitNot,
                            _ => unreachable!(),
                        };
                        b.emit(
                            OpCode::Unary {
                                dst,
                                op: ir_op,
                                src,
                            },
                            expr.span,
                        );
                        Ok(dst)
                    }
                }
            }

            ExprKind::Binary { op, left, right } => {
                match op {
                    // Short-circuit logical AND (`&&`, `and`)
                    BinaryOp::LogicalAnd | BinaryOp::WordAnd => {
                        let lhs = self.lower_expr(b, left, None)?;
                        let dst = match target_reg {
                            Some(r) => r,
                            None => b.alloc_temp(inferred_ty, expr.span)?,
                        };
                        b.emit(
                            OpCode::Cast {
                                dst,
                                kind: CastType::Bool,
                                src: lhs,
                            },
                            left.span,
                        );
                        let short_circuit =
                            b.emit(OpCode::JumpIfFalse { cond: dst, target: 0 }, expr.span);
                        let rhs = self.lower_expr(b, right, None)?;
                        b.emit(
                            OpCode::Cast {
                                dst,
                                kind: CastType::Bool,
                                src: rhs,
                            },
                            right.span,
                        );
                        let end_ip = b.current_ip();
                        b.patch_jump(short_circuit, end_ip);
                        Ok(dst)
                    }

                    // Short-circuit logical OR (`||`, `or`)
                    BinaryOp::LogicalOr | BinaryOp::WordOr => {
                        let lhs = self.lower_expr(b, left, None)?;
                        let dst = match target_reg {
                            Some(r) => r,
                            None => b.alloc_temp(inferred_ty, expr.span)?,
                        };
                        b.emit(
                            OpCode::Cast {
                                dst,
                                kind: CastType::Bool,
                                src: lhs,
                            },
                            left.span,
                        );
                        let short_circuit =
                            b.emit(OpCode::JumpIfTrue { cond: dst, target: 0 }, expr.span);
                        let rhs = self.lower_expr(b, right, None)?;
                        b.emit(
                            OpCode::Cast {
                                dst,
                                kind: CastType::Bool,
                                src: rhs,
                            },
                            right.span,
                        );
                        let end_ip = b.current_ip();
                        b.patch_jump(short_circuit, end_ip);
                        Ok(dst)
                    }

                    // Short-circuit Null Coalescing (`??`)
                    BinaryOp::Coalesce => {
                        let dst = match target_reg {
                            Some(r) => r,
                            None => b.alloc_temp(inferred_ty, expr.span)?,
                        };
                        if matches!(&left.kind, ExprKind::ArrayIndex { .. }) {
                            let mut curr_expr = left;
                            let mut indices = Vec::new();
                            while let ExprKind::ArrayIndex { array, index } = &curr_expr.kind {
                                if let Some(idx) = index {
                                    indices.push((**idx).clone());
                                }
                                curr_expr = array;
                            }
                            indices.reverse();
                            let mut curr = (**curr_expr).clone();
                            for (_i, idx) in indices.into_iter().enumerate() {
                                let is_nullsafe = true;
                                let span = curr.span.merge(idx.span);
                                curr = Expr::new(
                                    ExprKind::MethodCall {
                                        object: Box::new(curr),
                                        method: Ident::new("get", span),
                                        args: vec![Argument::new(idx, span)],
                                        is_nullsafe,
                                    },
                                    span,
                                );
                            }
                            self.lower_expr(b, &curr, Some(dst))?;
                        } else {
                            self.lower_expr(b, left, Some(dst))?;
                        }
                        let not_null_jump =
                            b.emit(OpCode::JumpIfNotNull { cond: dst, target: 0 }, expr.span);
                        self.lower_expr(b, right, Some(dst))?;
                        let end_ip = b.current_ip();
                        b.patch_jump(not_null_jump, end_ip);
                        Ok(dst)
                    }

                    // Eager binary operations
                    _ => {
                        let lhs = self.lower_expr(b, left, None)?;
                        let rhs = self.lower_expr(b, right, None)?;
                        let dst = match target_reg {
                            Some(r) => r,
                            None => b.alloc_temp(inferred_ty, expr.span)?,
                        };
                        b.emit(
                            OpCode::Binary {
                                dst,
                                op: *op,
                                lhs,
                                rhs,
                            },
                            expr.span,
                        );
                        Ok(dst)
                    }
                }
            }

            ExprKind::Assign { op, target, value } => {
                self.lower_assignment(b, *op, target, value, target_reg, expr.span)
            }

            ExprKind::Ternary {
                condition,
                if_true,
                if_false,
            } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };

                if let Some(true_expr) = if_true {
                    // Standard ternary: `$cond ? $then : $else`
                    let cond_reg = self.lower_expr(b, condition, None)?;
                    let false_jump = b.emit(
                        OpCode::JumpIfFalse {
                            cond: cond_reg,
                            target: 0,
                        },
                        condition.span,
                    );
                    self.lower_expr(b, true_expr, Some(dst))?;
                    let end_jump = b.emit(OpCode::Jump { target: 0 }, true_expr.span);

                    let else_ip = b.current_ip();
                    b.patch_jump(false_jump, else_ip);
                    self.lower_expr(b, if_false, Some(dst))?;

                    let end_ip = b.current_ip();
                    b.patch_jump(end_jump, end_ip);
                } else {
                    // Elvis operator: `$cond ?: $else`
                    self.lower_expr(b, condition, Some(dst))?;
                    let truthy_jump =
                        b.emit(OpCode::JumpIfTrue { cond: dst, target: 0 }, condition.span);
                    self.lower_expr(b, if_false, Some(dst))?;
                    let end_ip = b.current_ip();
                    b.patch_jump(truthy_jump, end_ip);
                }

                Ok(dst)
            }

            ExprKind::Call { callee, args } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };

                if let ExprKind::Ident(ident) = &callee.kind {
                    let clean_fn = ident.name.strip_prefix('\\').unwrap_or(ident.name);
                    if clean_fn.eq_ignore_ascii_case("now") && !self.module.function_index.contains_key(clean_fn) {
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        let facade_const = b.intern_string("Time");
                        let method_const = b.intern_string("now");
                        b.emit(
                            OpCode::FacadeCall {
                                dst,
                                facade: facade_const,
                                method: method_const,
                                arg_count,
                            },
                            expr.span,
                        );
                        self.sync_ref_globals(b, args, expr.span)?;
                        return Ok(dst);
                    }
                    if clean_fn.eq_ignore_ascii_case("date") && !self.module.function_index.contains_key(clean_fn) {
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        let facade_const = b.intern_string("Time");
                        let method_const = b.intern_string("date");
                        b.emit(
                            OpCode::FacadeCall {
                                dst,
                                facade: facade_const,
                                method: method_const,
                                arg_count,
                            },
                            expr.span,
                        );
                        self.sync_ref_globals(b, args, expr.span)?;
                        return Ok(dst);
                    }
                    if clean_fn.eq_ignore_ascii_case("view") && !self.module.function_index.contains_key(clean_fn) {
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        let facade_const = b.intern_string("View");
                        let method_const = b.intern_string("render");
                        b.emit(
                            OpCode::FacadeCall {
                                dst,
                                facade: facade_const,
                                method: method_const,
                                arg_count,
                            },
                            expr.span,
                        );
                        self.sync_ref_globals(b, args, expr.span)?;
                        return Ok(dst);
                    }
                    if (clean_fn == "concurrent"
                        || clean_fn == "defer"
                        || clean_fn == "join"
                        || clean_fn == "select"
                        || clean_fn == "async")
                        && !self.module.function_index.contains_key(clean_fn)
                    {
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        let facade_const = b.intern_string("Future");
                        let method = if clean_fn == "async" { "run" } else { clean_fn };
                        let method_const = b.intern_string(method);
                        b.emit(
                            OpCode::FacadeCall {
                                dst,
                                facade: facade_const,
                                method: method_const,
                                arg_count,
                            },
                            expr.span,
                        );
                        self.sync_ref_globals(b, args, expr.span)?;
                        return Ok(dst);
                    }
                    if clean_fn == "task" && !self.module.function_index.contains_key(clean_fn) {
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        let facade_const = b.intern_string("Task");
                        let method_const = b.intern_string("dispatch");
                        b.emit(
                            OpCode::FacadeCall {
                                dst,
                                facade: facade_const,
                                method: method_const,
                                arg_count,
                            },
                            expr.span,
                        );
                        self.sync_ref_globals(b, args, expr.span)?;
                        return Ok(dst);
                    }
                    if clean_fn.eq_ignore_ascii_case("render") && !self.module.function_index.contains_key(clean_fn) {
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        let facade_const = b.intern_string("View");
                        let method_const = b.intern_string("renderString");
                        b.emit(
                            OpCode::FacadeCall {
                                dst,
                                facade: facade_const,
                                method: method_const,
                                arg_count,
                            },
                            expr.span,
                        );
                        self.sync_ref_globals(b, args, expr.span)?;
                        return Ok(dst);
                    }

                    let arg_count = self.evaluate_and_push_args(b, args)?;
                    let target_fn = self.use_aliases.get(ident.name).map(|s| s.as_str()).unwrap_or(ident.name);
                    let func_name_const = b.intern_string(target_fn);
                    b.emit(
                        OpCode::CallFunction {
                            dst,
                            name: func_name_const,
                            arg_count,
                        },
                        expr.span,
                    );
                } else {
                    let callee_reg = self.lower_expr(b, callee, None)?;
                    let arg_count = self.evaluate_and_push_args(b, args)?;
                    b.emit(
                        OpCode::CallDynamic {
                            dst,
                            callee: callee_reg,
                            arg_count,
                        },
                        expr.span,
                    );
                }
                self.sync_ref_globals(b, args, expr.span)?;
                Ok(dst)
            }

            ExprKind::StaticCall {
                target,
                method,
                args,
            } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };

                if let ExprKind::Ident(target_ident) = &target.kind {
                    let target_name = target_ident.name;
                    let method_name = method.name;

                    // 1. Subtyped Collection Constructors (`Arr::list`, `Arr::dict`, `Arr::set`, `Arr::hashMap`)
                    if target_name == "Arr" {
                        let col_kind = match method_name {
                            "list" => Some(IrCollectionKind::List),
                            "dict" => Some(IrCollectionKind::Dict),
                            "set" if args.len() <= 1 => Some(IrCollectionKind::Set),
                            "hashMap" | "hashmap" | "map_collection" | "map" => Some(IrCollectionKind::HashMap),
                            _ => None,
                        };
                        if let Some(kind) = col_kind {
                            let source = if let Some(first_arg) = args.first() {
                                Some(self.lower_expr(b, &first_arg.value, None)?)
                            } else {
                                None
                            };
                            b.emit(
                                OpCode::NewCollection { dst, kind, source },
                                expr.span,
                            );
                            return Ok(dst);
                        }
                    }

                    // Lower Str::from, Int::from, Float::from directly to single OpCode::Cast
                    if (target_name == "Str" || target_name == "\\Str") && method_name == "from" && args.len() == 1 {
                        let src = self.lower_expr(b, &args[0].value, None)?;
                        b.emit(OpCode::Cast { dst, kind: CastType::String, src }, expr.span);
                        return Ok(dst);
                    }

                    // Struct static converters: UserRow::fromDict($d, strict?) / UserRow::fromJson($s, strict?)
                    let resolved_target = self.resolve_class_name(target_name, b.enclosing_class.as_deref());
                    if let Some(&struct_id) = self
                        .module
                        .struct_index
                        .get(&resolved_target)
                        .or_else(|| self.module.struct_index.get(target_name))
                    {
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        match method_name {
                            "fromDict" => {
                                b.emit(
                                    OpCode::StructFromDict {
                                        dst,
                                        struct_id,
                                        arg_count,
                                    },
                                    expr.span,
                                );
                                return Ok(dst);
                            }
                            "fromJson" => {
                                b.emit(
                                    OpCode::StructFromJson {
                                        dst,
                                        struct_id,
                                        arg_count,
                                    },
                                    expr.span,
                                );
                                return Ok(dst);
                            }
                            _ => {}
                        }
                    }
                    if (target_name == "Int" || target_name == "\\Int") && method_name == "from" && args.len() == 1 {
                        let src = self.lower_expr(b, &args[0].value, None)?;
                        b.emit(OpCode::Cast { dst, kind: CastType::Int, src }, expr.span);
                        return Ok(dst);
                    }
                    if (target_name == "Float" || target_name == "\\Float") && method_name == "from" && args.len() == 1 {
                        let src = self.lower_expr(b, &args[0].value, None)?;
                        b.emit(OpCode::Cast { dst, kind: CastType::Float, src }, expr.span);
                        return Ok(dst);
                    }

                    // 2. Legacy PHP function bridge (`phpFun::array_merge` -> canonical `Arr::merge`)
                    if target_name == "phpFun" {
                        let (resolved_facade, resolved_method) =
                            if matches!(method_name, "abs" | "min" | "max" | "strpos") {
                                ("phpFun", method_name)
                            } else if method_name == "str_replace" && args.len() >= 4 {
                                ("Str", "replaceWithCount")
                            } else if let Some(mapping) = get_legacy_php_function(method_name) {
                                (mapping.rhp_facade, mapping.rhp_method)
                            } else {
                                ("phpFun", method_name)
                            };
                        let arg_count = if resolved_facade == "Str" && resolved_method == "replaceWithCount" {
                            self.evaluate_and_push_args_with_ref_idx(b, args, Some(3))?
                        } else {
                            self.evaluate_and_push_args(b, args)?
                        };
                        let facade_const = b.intern_string(resolved_facade);
                        let method_const = b.intern_string(resolved_method);
                        b.emit(
                            OpCode::FacadeCall {
                                dst,
                                facade: facade_const,
                                method: method_const,
                                arg_count,
                            },
                            expr.span,
                        );
                        return Ok(dst);
                    }

                    let clean_target = target_name.strip_prefix('\\').unwrap_or(target_name);
                    // 5. Tier 1 Native Facades & Tier 2 Rust Plugins
                    if is_native_or_plugin_facade(clean_target) {
                        if clean_target == "Json"
                            && method_name == "encode"
                            && args.len() == 1
                            && !args[0].is_unpack
                            && !args[0].is_reference
                            && !args[0].is_skipped
                            && args[0].name.is_none()
                        {
                            let arg_reg = self.lower_expr(b, &args[0].value, None)?;
                            let specialized = b.chunk.register_info.get(arg_reg.index()).and_then(|info| {
                                match info.rhp_type {
                                    RhpType::Int => Some(OpCode::JsonEncodeInt { dst, src: arg_reg }),
                                    RhpType::Float => Some(OpCode::JsonEncodeFloat { dst, src: arg_reg }),
                                    RhpType::Bool => Some(OpCode::JsonEncodeBool { dst, src: arg_reg }),
                                    RhpType::Rune => Some(OpCode::JsonEncodeRune { dst, src: arg_reg }),
                                    RhpType::String => Some(OpCode::JsonEncodeStr { dst, src: arg_reg }),
                                    _ => None,
                                }
                            });
                            if let Some(op) = specialized {
                                b.emit(op, expr.span);
                                return Ok(dst);
                            }
                            b.emit(
                                OpCode::PushArg {
                                    src: arg_reg,
                                    name: None,
                                    is_unpack: false,
                                    is_reference: false,
                                    is_skipped: false,
                                },
                                args[0].span,
                            );
                            let facade_const = b.intern_string(clean_target);
                            let method_const = b.intern_string(method_name);
                            b.emit(
                                OpCode::FacadeCall {
                                    dst,
                                    facade: facade_const,
                                    method: method_const,
                                    arg_count: 1,
                                },
                                expr.span,
                            );
                            return Ok(dst);
                        }
                        let arg_count = if clean_target == "Str" && method_name == "replaceWithCount" {
                            self.evaluate_and_push_args_with_ref_idx(b, args, Some(3))?
                        } else {
                            self.evaluate_and_push_args(b, args)?
                        };
                        let facade_const = b.intern_string(clean_target);
                        let method_const = b.intern_string(method_name);
                        b.emit(
                            OpCode::FacadeCall {
                                dst,
                                facade: facade_const,
                                method: method_const,
                                arg_count,
                            },
                            expr.span,
                        );
                        return Ok(dst);
                    }

                    // 6. Standard User Class Static Call (`User::create(...)`, `self::helper(...)`)
                    let resolved_class = self.resolve_class_name(target_name, b.enclosing_class.as_deref());

                    if target_name != "parent"
                        && target_name != "self"
                        && resolved_class != "static"
                        && resolved_class != "parent"
                        && !self.class_has_static_method(&resolved_class, method_name)
                        && self.class_has_forwarder(&resolved_class)
                    {
                        let recv_reg = b.alloc_temp(RhpType::Object, expr.span)?;
                        let class_const = b.intern_string(&resolved_class);
                        let forward_const = b.intern_string("__forwardTo");
                        b.emit(
                            OpCode::StaticCall {
                                dst: recv_reg,
                                class: class_const,
                                method: forward_const,
                                arg_count: 0,
                            },
                            expr.span,
                        );
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        let method_const = b.intern_string(method_name);
                        b.emit(
                            OpCode::MethodCall {
                                dst,
                                object: recv_reg,
                                method: method_const,
                                arg_count,
                                is_nullsafe: false,
                            },
                            expr.span,
                        );
                        return Ok(dst);
                    }

                    let arg_count = self.evaluate_and_push_args(b, args)?;
                    let class_const = b.intern_string(&resolved_class);
                    let method_const = b.intern_string(method_name);
                    b.emit(
                        OpCode::StaticCall {
                            dst,
                            class: class_const,
                            method: method_const,
                            arg_count,
                        },
                        expr.span,
                    );
                    Ok(dst)
                } else {
                    let target_reg_val = self.lower_expr(b, target, None)?;
                    let arg_count = self.evaluate_and_push_args(b, args)?;
                    let method_const = b.intern_string(method.name);
                    b.emit(
                        OpCode::MethodCall {
                            dst,
                            object: target_reg_val,
                            method: method_const,
                            arg_count,
                            is_nullsafe: false,
                        },
                        expr.span,
                    );
                    Ok(dst)
                }
            }

            ExprKind::MethodCall {
                object,
                method,
                args,
                is_nullsafe,
            } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let obj_reg = self.lower_expr(b, object, None)?;

                if let Some(struct_id) = self.resolve_expr_struct_id(b, object) {
                    match method.name {
                        "with" => {
                            let arg_count = self.evaluate_and_push_args(b, args)?;
                            b.emit(
                                OpCode::StructWith {
                                    dst,
                                    object: obj_reg,
                                    struct_id,
                                    arg_count,
                                },
                                expr.span,
                            );
                            return Ok(dst);
                        }
                        "toDict" => {
                            b.emit(OpCode::StructToDict { dst, object: obj_reg }, expr.span);
                            return Ok(dst);
                        }
                        "toJson" => {
                            b.emit(OpCode::StructToJson { dst, object: obj_reg }, expr.span);
                            return Ok(dst);
                        }
                        _ => {}
                    }
                }

                // Devirtualization analysis:
                // If receiver has known static class ($this or inferred concrete class),
                // and target method or class is final (or CHA confirms method is not overridden):
                let devirtualized_target: Option<FunctionId> = (|| {
                    let known_class = if let ExprKind::Variable(ref v) = object.kind {
                        if v.name == "this" || v.name == "$this" {
                            b.enclosing_class.clone()
                        } else {
                            match b.inferred_var_types.get(v.name) {
                                Some(RhpType::Class(name)) => Some(name.clone()),
                                _ => None,
                            }
                        }
                    } else {
                        None
                    };

                    if let Some(ref cls) = known_class {
                        if let Some(ci) = self.module.class_table.get_by_name(cls) {
                            if ci.is_final
                                || ci.final_methods.contains(method.name)
                                || !self.module.class_table.is_method_overridden(cls, method.name)
                            {
                                return ci.vtable.get(method.name).copied();
                            }
                        }
                    }
                    None
                })();

                if *is_nullsafe {
                    b.emit(OpCode::LoadNull { dst }, expr.span);
                    let null_jump =
                        b.emit(OpCode::JumpIfNull { cond: obj_reg, target: 0 }, expr.span);
                    let arg_count = self.evaluate_and_push_args(b, args)?;
                    if let Some(mid) = devirtualized_target {
                        b.emit(
                            OpCode::MethodCallDirect {
                                dst,
                                object: obj_reg,
                                method_id: mid,
                                arg_count,
                                is_nullsafe: true,
                            },
                            expr.span,
                        );
                    } else {
                        let method_const = b.intern_string(method.name);
                        b.emit(
                            OpCode::MethodCall {
                                dst,
                                object: obj_reg,
                                method: method_const,
                                arg_count,
                                is_nullsafe: true,
                            },
                            expr.span,
                        );
                    }
                    let end_ip = b.current_ip();
                    b.patch_jump(null_jump, end_ip);
                } else {
                    let arg_count = self.evaluate_and_push_args(b, args)?;
                    if let Some(mid) = devirtualized_target {
                        b.emit(
                            OpCode::MethodCallDirect {
                                dst,
                                object: obj_reg,
                                method_id: mid,
                                arg_count,
                                is_nullsafe: false,
                            },
                            expr.span,
                        );
                    } else {
                        let method_const = b.intern_string(method.name);
                        b.emit(
                            OpCode::MethodCall {
                                dst,
                                object: obj_reg,
                                method: method_const,
                                arg_count,
                                is_nullsafe: false,
                            },
                            expr.span,
                        );
                    }
                }
                Ok(dst)
            }

            ExprKind::DynamicMethodCall {
                object,
                method,
                args,
                is_nullsafe,
            } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let obj_reg = self.lower_expr(b, object, None)?;
                let method_reg = self.lower_expr(b, method, None)?;

                if *is_nullsafe {
                    b.emit(OpCode::LoadNull { dst }, expr.span);
                    let null_jump =
                        b.emit(OpCode::JumpIfNull { cond: obj_reg, target: 0 }, expr.span);
                    let arg_count = self.evaluate_and_push_args(b, args)?;
                    b.emit(
                        OpCode::MethodCallDynamic {
                            dst,
                            object: obj_reg,
                            method_reg,
                            arg_count,
                            is_nullsafe: true,
                        },
                        expr.span,
                    );
                    let end_ip = b.current_ip();
                    b.patch_jump(null_jump, end_ip);
                } else {
                    let arg_count = self.evaluate_and_push_args(b, args)?;
                    b.emit(
                        OpCode::MethodCallDynamic {
                            dst,
                            object: obj_reg,
                            method_reg,
                            arg_count,
                            is_nullsafe: false,
                        },
                        expr.span,
                    );
                }
                Ok(dst)
            }

            ExprKind::PropertyFetch {
                object,
                property,
                is_nullsafe,
            } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let obj_reg = self.lower_expr(b, object, None)?;
                if let Some(struct_id) = self.resolve_expr_struct_id(b, object) {
                    if let Some(&slot) = self.module.structs[struct_id as usize]
                        .field_indices
                        .get(property.name)
                    {
                        b.emit(
                            OpCode::GetStructSlot {
                                dst,
                                object: obj_reg,
                                slot: slot as u16,
                                is_nullsafe: *is_nullsafe,
                            },
                            expr.span,
                        );
                        return Ok(dst);
                    }
                }
                let prop_const = b.intern_string(property.name);

                if *is_nullsafe {
                    b.emit(OpCode::LoadNull { dst }, expr.span);
                    let null_jump =
                        b.emit(OpCode::JumpIfNull { cond: obj_reg, target: 0 }, expr.span);
                    b.emit(
                        OpCode::GetProp {
                            dst,
                            object: obj_reg,
                            prop: prop_const,
                        },
                        expr.span,
                    );
                    let end_ip = b.current_ip();
                    b.patch_jump(null_jump, end_ip);
                } else {
                    b.emit(
                        OpCode::GetProp {
                            dst,
                            object: obj_reg,
                            prop: prop_const,
                        },
                        expr.span,
                    );
                }
                Ok(dst)
            }

            ExprKind::DynamicPropertyFetch {
                object,
                property,
                is_nullsafe,
            } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let obj_reg = self.lower_expr(b, object, None)?;
                let prop_reg = self.lower_expr(b, property, None)?;

                if *is_nullsafe {
                    b.emit(OpCode::LoadNull { dst }, expr.span);
                    let null_jump =
                        b.emit(OpCode::JumpIfNull { cond: obj_reg, target: 0 }, expr.span);
                    b.emit(
                        OpCode::GetPropDynamic {
                            dst,
                            object: obj_reg,
                            prop_reg,
                        },
                        expr.span,
                    );
                    let end_ip = b.current_ip();
                    b.patch_jump(null_jump, end_ip);
                } else {
                    b.emit(
                        OpCode::GetPropDynamic {
                            dst,
                            object: obj_reg,
                            prop_reg,
                        },
                        expr.span,
                    );
                }
                Ok(dst)
            }

            ExprKind::StaticPropertyFetch { class, property } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let resolved_class =
                    self.resolve_class_name(class.name, b.enclosing_class.as_deref());
                let class_const = b.intern_string(&resolved_class);
                let prop_const = b.intern_string(property.bare_name());
                b.emit(
                    OpCode::GetStaticProp {
                        dst,
                        class: class_const,
                        prop: prop_const,
                    },
                    expr.span,
                );
                Ok(dst)
            }

            ExprKind::ClassConstFetch { class, const_name } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let resolved_class =
                    self.resolve_class_name(class.name, b.enclosing_class.as_deref());

                if const_name.name == "class" {
                    self.escaped_classes.insert(resolved_class.clone());
                    // Fast Tier-2 compile-time constant for known class name:
                    if resolved_class != "static" {
                        let class_const = b.intern_string(&resolved_class);
                        b.emit(OpCode::LoadConst { dst, const_id: class_const }, expr.span);
                        return Ok(dst);
                    }
                }

                let class_const = b.intern_string(&resolved_class);
                let name_const = b.intern_string(const_name.name);
                b.emit(
                    OpCode::GetClassConst {
                        dst,
                        class: class_const,
                        const_name: name_const,
                    },
                    expr.span,
                );
                Ok(dst)
            }

            ExprKind::Array(elements) => {
                if let RhpType::Class(ref cls_name) = inferred_ty {
                    if let Some(&struct_id) = self.module.struct_index.get(cls_name) {
                        let dst = match target_reg {
                            Some(r) => r,
                            None => b.alloc_temp(inferred_ty, expr.span)?,
                        };
                        let mut provided = Vec::with_capacity(elements.len());
                        for el in elements {
                            if let Some(ref k) = el.key {
                                if let ExprKind::Literal(Literal::String { value: key_str, .. }) = &k.kind {
                                    provided.push((key_str.as_str(), &el.value));
                                }
                            }
                        }
                        self.lower_struct_slots_and_emit(b, dst, struct_id, &provided, expr.span)?;
                        return Ok(dst);
                    }
                }
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let kind = if elements.is_empty() {
                    self.empty_promotions.get(&(
                        expr.span.file_id,
                        expr.span.start,
                        expr.span.end,
                    )).copied()
                } else {
                    array_literal_kind(elements)
                };
                if let Some(kind) = kind {
                    b.emit(
                        OpCode::NewCollection {
                            dst,
                            kind,
                            source: None,
                        },
                        expr.span,
                    );
                } else {
                    b.emit(
                        OpCode::NewArray {
                            dst,
                            capacity: elements.len() as u16,
                        },
                        expr.span,
                    );
                }
                for elem in elements {
                    if elem.is_unpack || (elem.key.is_none() && matches!(elem.value.kind, ExprKind::Binary { op: BinaryOp::Range, .. })) {
                        let src_arr = self.lower_expr(b, &elem.value, None)?;
                        b.emit(
                            OpCode::ArrayUnpack {
                                dst_array: dst,
                                src_array: src_arr,
                            },
                            elem.span,
                        );
                    } else if let Some(ref key_expr) = elem.key {
                        let key_reg = self.lower_expr(b, key_expr, None)?;
                        let val_reg = self.lower_expr(b, &elem.value, None)?;
                        b.emit(
                            OpCode::ArraySet {
                                array: dst,
                                key: key_reg,
                                value: val_reg,
                            },
                            elem.span,
                        );
                    } else {
                        let val_reg = self.lower_expr(b, &elem.value, None)?;
                        b.emit(
                            OpCode::ArrayPush {
                                array: dst,
                                value: val_reg,
                            },
                            elem.span,
                        );
                    }
                }
                Ok(dst)
            }

            ExprKind::List(_) => Err(IrError::new(
                IrErrorKind::InvalidAssignmentTarget {
                    reason: "destructuring list cannot be evaluated as a standalone rvalue"
                        .to_string(),
                },
                expr.span,
            )),

            ExprKind::ArrayIndex { array, index } => {
                let idx_expr = index.as_ref().ok_or_else(|| {
                    IrError::new(
                        IrErrorKind::InvalidAssignmentTarget {
                            reason: "empty subscript '[]' is only valid as an assignment target"
                                .to_string(),
                        },
                        expr.span,
                    )
                })?;
                let arr_reg = self.lower_expr(b, array, None)?;
                let idx_reg = self.lower_expr(b, idx_expr, None)?;
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                b.emit(
                    OpCode::ArrayGet {
                        dst,
                        array: arr_reg,
                        index: idx_reg,
                    },
                    expr.span,
                );
                Ok(dst)
            }

            ExprKind::ArrowFunction {
                params,
                return_type,
                body,
            } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let (func_id, upvalues, category) =
                    self.compile_arrow_function(b, params, return_type.as_ref(), body, expr.span)?;
                for upval in &upvalues {
                    let src_reg = b.get_or_alloc_local(upval, None, false, false, expr.span)?;
                    let name_const = b.intern_string(upval);
                    b.emit(
                        OpCode::CaptureUpvalue {
                            src: src_reg,
                            name: name_const,
                            is_by_ref: false,
                        },
                        expr.span,
                    );
                }
                b.emit(
                    OpCode::MakeClosure {
                        dst,
                        func_id,
                        upvalue_count: upvalues.len() as u16,
                        category,
                    },
                    expr.span,
                );
                Ok(dst)
            }

            ExprKind::Closure {
                is_static,
                params,
                uses,
                return_type,
                body,
            } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let uses_this = !*is_static && closure_body_uses_this(body);
                let ref_captures = uses.iter().filter(|u| u.by_ref).count();
                let mut upvalues: Vec<String> = if uses.is_empty() {
                    let param_names: Vec<String> = params
                        .iter()
                        .map(|p| normalize_var_name(p.name.name))
                        .collect();
                    let mut auto = Vec::new();
                    for var_name in collect_closure_body_variables(body) {
                        if var_name != "$this"
                            && var_name != "this"
                            && !param_names.contains(&var_name)
                            && b.has_local(&var_name)
                            && !auto.contains(&var_name)
                        {
                            auto.push(var_name);
                        }
                    }
                    auto
                } else {
                    uses.iter()
                        .map(|u| normalize_var_name(u.var.name))
                        .collect()
                };
                if uses_this
                    && b.has_local("$this")
                    && !upvalues.iter().any(|u| u == "$this")
                {
                    upvalues.push("$this".to_string());
                }

                let has_this = upvalues.iter().any(|u| u == "$this");
                let val_count = upvalues.iter().filter(|u| *u != "$this").count();
                let category = if ref_captures > 0 {
                    ClosureCategory::ImpureReference(ref_captures as u16)
                } else if has_this && val_count == 0 {
                    ClosureCategory::PureThisOnly
                } else if has_this && val_count > 0 {
                    ClosureCategory::PureValueAndThis(val_count as u16)
                } else if val_count == 0 {
                    ClosureCategory::PureNonCapturing
                } else if val_count <= 2 {
                    ClosureCategory::PureValueSmall(val_count as u8)
                } else {
                    ClosureCategory::PureValueLarge(val_count as u16)
                };

                let func_id = self.compile_closure(
                    b,
                    *is_static,
                    params,
                    &upvalues,
                    category,
                    return_type.as_ref(),
                    body,
                    expr.span,
                )?;
                for upval in &upvalues {
                    let src_reg = b.get_or_alloc_local(upval, None, false, false, expr.span)?;
                    let name_const = b.intern_string(upval);
                    let is_by_ref = uses
                        .iter()
                        .find(|u| normalize_var_name(u.var.name) == *upval)
                        .map(|u| u.by_ref)
                        .unwrap_or(false);
                    b.emit(
                        OpCode::CaptureUpvalue {
                            src: src_reg,
                            name: name_const,
                            is_by_ref,
                        },
                        expr.span,
                    );
                }
                b.emit(
                    OpCode::MakeClosure {
                        dst,
                        func_id,
                        upvalue_count: upvalues.len() as u16,
                        category,
                    },
                    expr.span,
                );
                Ok(dst)
            }

            ExprKind::Match { condition, arms } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let subject_reg = self.lower_expr(b, condition, None)?;

                let mut arm_pattern_jumps: Vec<Vec<usize>> = Vec::with_capacity(arms.len());
                let mut default_arm_idx: Option<usize> = None;

                // Emit strict `===` pattern comparisons first
                for (idx, arm) in arms.iter().enumerate() {
                    if arm.is_default {
                        default_arm_idx = Some(idx);
                        arm_pattern_jumps.push(Vec::new());
                    } else {
                        let mut jumps = Vec::with_capacity(arm.patterns.len());
                        for pat in &arm.patterns {
                            let pat_reg = self.lower_expr(b, pat, None)?;
                            let cmp_reg = b.alloc_temp(RhpType::Bool, pat.span)?;
                            b.emit(
                                OpCode::Binary {
                                    dst: cmp_reg,
                                    op: BinaryOp::Identical,
                                    lhs: subject_reg,
                                    rhs: pat_reg,
                                },
                                pat.span,
                            );
                            jumps.push(b.emit(
                                OpCode::JumpIfTrue {
                                    cond: cmp_reg,
                                    target: 0,
                                },
                                pat.span,
                            ));
                        }
                        arm_pattern_jumps.push(jumps);
                    }
                }

                // Fallback when no pattern matched
                let unmatched_jump = b.emit(OpCode::Jump { target: 0 }, expr.span);

                let mut end_jumps = Vec::with_capacity(arms.len());
                let mut default_ip = None;

                for (idx, arm) in arms.iter().enumerate() {
                    let arm_ip = b.current_ip();
                    if arm.is_default {
                        default_ip = Some(arm_ip);
                    } else {
                        for jmp in &arm_pattern_jumps[idx] {
                            b.patch_jump(*jmp, arm_ip);
                        }
                    }
                    self.lower_expr(b, &arm.body, Some(dst))?;
                    end_jumps.push(b.emit(OpCode::Jump { target: 0 }, arm.span));
                }

                if let Some(def_ip) = default_ip {
                    b.patch_jump(unmatched_jump, def_ip);
                } else {
                    let err_ip = b.current_ip();
                    b.patch_jump(unmatched_jump, err_ip);
                    debug_assert!(default_arm_idx.is_none());
                    b.emit(
                        OpCode::ThrowMatchError {
                            subject: subject_reg,
                        },
                        expr.span,
                    );
                }

                let end_ip = b.current_ip();
                for jmp in end_jumps {
                    b.patch_jump(jmp, end_ip);
                }
                Ok(dst)
            }

            ExprKind::New { class, args } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                match &class.kind {
                    ExprKind::Ident(id) => {
                        let class_name =
                            self.resolve_class_name(id.name, b.enclosing_class.as_deref());
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        let class_const = b.intern_string(&class_name);
                        b.emit(
                            OpCode::NewObject {
                                dst,
                                class: class_const,
                                arg_count,
                            },
                            expr.span,
                        );
                    }
                    _ => {
                        let class_reg = self.lower_expr(b, class, None)?;
                        let arg_count = self.evaluate_and_push_args(b, args)?;
                        b.emit(
                            OpCode::NewObjectDynamic {
                                dst,
                                class_reg,
                                arg_count,
                            },
                            expr.span,
                        );
                    }
                }
                Ok(dst)
            }

            ExprKind::AnonymousClass { class_decl, args } => {
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                let class_name = class_decl.name.name.to_string();
                if !self.module.class_index.contains_key(&class_name) {
                    self.compile_class_decl(class_decl)?;
                }
                let arg_count = self.evaluate_and_push_args(b, args)?;
                let class_const = b.intern_string(&class_name);
                b.emit(
                    OpCode::NewObject {
                        dst,
                        class: class_const,
                        arg_count,
                    },
                    expr.span,
                );
                Ok(dst)
            }

            ExprKind::Clone(inner) => {
                let src = self.lower_expr(b, inner, None)?;
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                b.emit(OpCode::Clone { dst, src }, expr.span);
                Ok(dst)
            }

            ExprKind::Instanceof {
                expr: obj_expr,
                class,
            } => {
                let obj_reg = self.lower_expr(b, obj_expr, None)?;
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(RhpType::Bool, expr.span)?,
                };
                let static_class_name = match &class.kind {
                    ExprKind::Ident(id) => {
                        Some(self.resolve_class_name(id.name, b.enclosing_class.as_deref()))
                    }
                    ExprKind::ClassConstFetch { class: cls, const_name } if const_name.name == "class" => {
                        Some(self.resolve_class_name(cls.name, b.enclosing_class.as_deref()))
                    }
                    ExprKind::Literal(Literal::String { value, .. }) => {
                        Some(self.resolve_class_name(value, b.enclosing_class.as_deref()))
                    }
                    _ => None,
                };

                if let Some(class_name) = static_class_name {
                    let class_const = b.intern_string(&class_name);
                    b.emit(
                        OpCode::Instanceof {
                            dst,
                            object: obj_reg,
                            class: class_const,
                        },
                        expr.span,
                    );
                } else {
                    let class_reg = self.lower_expr(b, class, None)?;
                    b.emit(
                        OpCode::InstanceofDynamic {
                            dst,
                            object: obj_reg,
                            class: class_reg,
                        },
                        expr.span,
                    );
                }
                Ok(dst)
            }

            ExprKind::Cast { kind, expr: inner } => {
                let src = self.lower_expr(b, inner, None)?;
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                b.emit(
                    OpCode::Cast {
                        dst,
                        kind: *kind,
                        src,
                    },
                    expr.span,
                );
                Ok(dst)
            }

            ExprKind::Yield {
                key,
                value,
                is_from,
            } => {
                let key_reg = match key {
                    Some(k) => Some(self.lower_expr(b, k, None)?),
                    None => None,
                };
                let val_reg = match value {
                    Some(v) => Some(self.lower_expr(b, v, None)?),
                    None => None,
                };
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                b.emit(
                    OpCode::Yield {
                        dst,
                        key: key_reg,
                        value: val_reg,
                        is_from: *is_from,
                    },
                    expr.span,
                );
                Ok(dst)
            }

            ExprKind::Await(inner) => {
                let fut_reg = self.lower_expr(b, inner, None)?;
                let dst = match target_reg {
                    Some(r) => r,
                    None => b.alloc_temp(inferred_ty, expr.span)?,
                };
                b.emit(
                    OpCode::Await {
                        dst,
                        future: fut_reg,
                    },
                    expr.span,
                );
                Ok(dst)
            }

            ExprKind::Isset { lowered, .. } => {
                self.lower_expr(b, lowered, target_reg)
            }
        }
    }

    /// Evaluate call arguments into registers first, then emit a contiguous block of `PushArg`
    /// instructions immediately before the corresponding `Call*` / `NewObject` instruction.
    fn evaluate_and_push_args(
        &mut self,
        b: &mut ChunkBuilder,
        args: &[Argument<'_>],
    ) -> Result<u16, IrError> {
        self.evaluate_and_push_args_with_ref_idx(b, args, None)
    }

    fn evaluate_and_push_args_with_ref_idx(
        &mut self,
        b: &mut ChunkBuilder,
        args: &[Argument<'_>],
        force_ref_idx: Option<usize>,
    ) -> Result<u16, IrError> {
        let mut staged = Vec::with_capacity(args.len());
        for (idx, arg) in args.iter().enumerate() {
            let val_reg = self.lower_expr(b, &arg.value, None)?;
            let name_const = arg.name.as_ref().map(|id| b.intern_string(id.name));
            let is_ref = arg.is_reference || (force_ref_idx == Some(idx) && matches!(arg.value.kind, ExprKind::Variable(_)));
            staged.push((val_reg, name_const, arg.is_unpack, is_ref, arg.is_skipped, arg.span));
        }

        for (src, name, is_unpack, is_reference, is_skipped, span) in staged {
            b.emit(
                OpCode::PushArg {
                    src,
                    name,
                    is_unpack,
                    is_reference,
                    is_skipped,
                },
                span,
            );
        }

        Ok(args.len() as u16)
    }

    fn sync_ref_globals(
        &mut self,
        b: &mut ChunkBuilder,
        args: &[Argument<'_>],
        span: Span,
    ) -> Result<(), IrError> {
        for arg in args {
            if arg.is_reference {
                if let ExprKind::Variable(var) = &arg.value.kind {
                    let norm = normalize_var_name(var.name);
                    if b.globals.contains(&norm) {
                        let var_reg = b.get_or_alloc_local(var.name, None, false, false, span)?;
                        let name_const = b.intern_string(var.bare_name());
                        b.emit(
                            OpCode::StoreGlobal {
                                name: name_const,
                                src: var_reg,
                            },
                            span,
                        );
                    }
                }
            }
        }
        Ok(())
    }

    fn lower_inc_dec(
        &mut self,
        b: &mut ChunkBuilder,
        target: &Expr<'_>,
        is_inc: bool,
        is_prefix: bool,
        target_reg: Option<Reg>,
        span: Span,
    ) -> Result<Reg, IrError> {
        match &target.kind {
            ExprKind::Variable(var) => {
                let var_reg = b.get_or_alloc_local(var.name, None, false, false, span)?;
                let result_reg = if is_prefix {
                    b.emit(
                        OpCode::IncDec {
                            dst: var_reg,
                            src: var_reg,
                            is_inc,
                        },
                        span,
                    );
                    if let Some(dst) = target_reg {
                        if dst != var_reg {
                            b.emit(OpCode::Move { dst, src: var_reg }, span);
                        }
                        dst
                    } else {
                        var_reg
                    }
                } else {
                    let old_reg = match target_reg {
                        Some(r) if r != var_reg => r,
                        _ => b.alloc_temp(RhpType::Int, span)?,
                    };
                    b.emit(
                        OpCode::Move {
                            dst: old_reg,
                            src: var_reg,
                        },
                        span,
                    );
                    b.emit(
                        OpCode::IncDec {
                            dst: var_reg,
                            src: var_reg,
                            is_inc,
                        },
                        span,
                    );
                    old_reg
                };

                if b.globals.contains(&normalize_var_name(var.name)) {
                    let name_const = b.intern_string(var.bare_name());
                    b.emit(
                        OpCode::StoreGlobal {
                            name: name_const,
                            src: var_reg,
                        },
                        span,
                    );
                }

                Ok(result_reg)
            }

            ExprKind::PropertyFetch {
                object, property, ..
            } => {
                let obj_reg = self.lower_expr(b, object, None)?;
                let prop_const = b.intern_string(property.name);
                let old_reg = b.alloc_temp(RhpType::Int, span)?;
                b.emit(
                    OpCode::GetProp {
                        dst: old_reg,
                        object: obj_reg,
                        prop: prop_const,
                    },
                    span,
                );
                let new_reg = b.alloc_temp(RhpType::Int, span)?;
                b.emit(
                    OpCode::IncDec {
                        dst: new_reg,
                        src: old_reg,
                        is_inc,
                    },
                    span,
                );
                b.emit(
                    OpCode::SetProp {
                        object: obj_reg,
                        prop: prop_const,
                        value: new_reg,
                    },
                    span,
                );
                let res = if is_prefix { new_reg } else { old_reg };
                if let Some(dst) = target_reg {
                    if dst != res {
                        b.emit(OpCode::Move { dst, src: res }, span);
                    }
                    Ok(dst)
                } else {
                    Ok(res)
                }
            }

            ExprKind::ArrayIndex {
                array,
                index: Some(idx_expr),
            } => {
                let arr_reg = self.lower_expr(b, array, None)?;
                let idx_reg = self.lower_expr(b, idx_expr, None)?;
                let old_reg = b.alloc_temp(RhpType::Int, span)?;
                b.emit(
                    OpCode::ArrayGet {
                        dst: old_reg,
                        array: arr_reg,
                        index: idx_reg,
                    },
                    span,
                );
                let new_reg = b.alloc_temp(RhpType::Int, span)?;
                b.emit(
                    OpCode::IncDec {
                        dst: new_reg,
                        src: old_reg,
                        is_inc,
                    },
                    span,
                );
                b.emit(
                    OpCode::ArraySet {
                        array: arr_reg,
                        key: idx_reg,
                        value: new_reg,
                    },
                    span,
                );
                let res = if is_prefix { new_reg } else { old_reg };
                if let Some(dst) = target_reg {
                    if dst != res {
                        b.emit(OpCode::Move { dst, src: res }, span);
                    }
                    Ok(dst)
                } else {
                    Ok(res)
                }
            }

            _ => Err(IrError::new(
                IrErrorKind::InvalidAssignmentTarget {
                    reason: "increment/decrement target must be a variable, property, or array element".to_string(),
                },
                span,
            )),
        }
    }

    fn lower_assignment(
        &mut self,
        b: &mut ChunkBuilder,
        op: AssignOp,
        target: &Expr<'_>,
        value: &Expr<'_>,
        target_reg: Option<Reg>,
        span: Span,
    ) -> Result<Reg, IrError> {
        match &target.kind {
            // 1. Variable assignment (`$x = 10`, `$x += 5`, `$x ??= 'default'`)
            ExprKind::Variable(var) => {
                let var_reg = b.get_or_alloc_local(var.name, None, false, false, target.span)?;
                let locked_type = b
                    .chunk
                    .register_info
                    .get(var_reg.index())
                    .filter(|info| info.is_locked_type)
                    .map(|info| info.rhp_type.clone());

                match op {
                    AssignOp::Assign => {
                        let col_kind = match &locked_type {
                            Some(RhpType::Collection(CollectionSubtype::List(_))) => {
                                Some(IrCollectionKind::List)
                            }
                            Some(RhpType::Collection(CollectionSubtype::Dict(_))) => {
                                Some(IrCollectionKind::Dict)
                            }
                            Some(RhpType::Collection(CollectionSubtype::Set(_))) => {
                                Some(IrCollectionKind::Set)
                            }
                            Some(RhpType::Collection(CollectionSubtype::HashMap(_, _))) => {
                                Some(IrCollectionKind::HashMap)
                            }
                            _ => None,
                        };

                        if let (Some(kind), ExprKind::Array(_)) = (col_kind, &value.kind) {
                            let arr_reg = self.lower_expr(b, value, None)?;
                            b.emit(
                                OpCode::NewCollection {
                                    dst: var_reg,
                                    kind,
                                    source: Some(arr_reg),
                                },
                                span,
                            );
                        } else {
                            self.lower_expr(b, value, Some(var_reg))?;
                        }
                    }
                    AssignOp::CoalesceAssign => {
                        let skip_jmp = b.emit(
                            OpCode::JumpIfNotNull {
                                cond: var_reg,
                                target: 0,
                            },
                            span,
                        );
                        self.lower_expr(b, value, Some(var_reg))?;
                        let end_ip = b.current_ip();
                        b.patch_jump(skip_jmp, end_ip);
                    }
                    compound => {
                        let bin_op = assign_op_to_binary_op(compound);
                        let rhs_reg = self.lower_expr(b, value, None)?;
                        b.emit(
                            OpCode::Binary {
                                dst: var_reg,
                                op: bin_op,
                                lhs: var_reg,
                                rhs: rhs_reg,
                            },
                            span,
                        );
                    }
                }

                // If the variable has a locked type annotation, emit AssertType

                if let Some(ty) = locked_type {
                    if !matches!(ty, RhpType::Mixed | RhpType::Dynamic) {
                        let type_const = b.intern_type(ty);
                        b.emit(
                            OpCode::AssertType {
                                reg: var_reg,
                                type_const,
                            },
                            span,
                        );
                    }
                }

                if b.globals.contains(&normalize_var_name(var.name)) {
                    let name_const = b.intern_string(var.bare_name());
                    b.emit(
                        OpCode::StoreGlobal {
                            name: name_const,
                            src: var_reg,
                        },
                        span,
                    );
                }

                if let Some(dst) = target_reg {
                    if dst != var_reg {
                        b.emit(OpCode::Move { dst, src: var_reg }, span);
                    }
                    Ok(dst)
                } else {
                    Ok(var_reg)
                }
            }

            // 2. Destructuring assignment (`[$user, $posts] = Future::all(...)`)
            ExprKind::List(_) | ExprKind::Array(_) => {
                let rhs_reg = self.lower_expr(b, value, None)?;
                self.lower_destructuring_assignment(b, target, rhs_reg, span)?;
                if let Some(dst) = target_reg {
                    if dst != rhs_reg {
                        b.emit(OpCode::Move { dst, src: rhs_reg }, span);
                    }
                    Ok(dst)
                } else {
                    Ok(rhs_reg)
                }
            }

            // 3. Instance property assignment (`$this->name = $name`, `$obj->count += 1`)
            ExprKind::PropertyFetch {
                object, property, ..
            } => {
                let obj_reg = self.lower_expr(b, object, None)?;
                let prop_const = b.intern_string(property.name);

                let final_val_reg = match op {
                    AssignOp::Assign => self.lower_expr(b, value, None)?,
                    AssignOp::CoalesceAssign => {
                        let cur_reg = b.alloc_temp(RhpType::Dynamic, span)?;
                        b.emit(
                            OpCode::GetProp {
                                dst: cur_reg,
                                object: obj_reg,
                                prop: prop_const,
                            },
                            span,
                        );
                        let skip_jmp = b.emit(
                            OpCode::JumpIfNotNull {
                                cond: cur_reg,
                                target: 0,
                            },
                            span,
                        );
                        self.lower_expr(b, value, Some(cur_reg))?;
                        b.emit(
                            OpCode::SetProp {
                                object: obj_reg,
                                prop: prop_const,
                                value: cur_reg,
                            },
                            span,
                        );
                        let end_ip = b.current_ip();
                        b.patch_jump(skip_jmp, end_ip);
                        return Ok(cur_reg);
                    }
                    compound => {
                        let bin_op = assign_op_to_binary_op(compound);
                        let cur_reg = b.alloc_temp(RhpType::Dynamic, span)?;
                        b.emit(
                            OpCode::GetProp {
                                dst: cur_reg,
                                object: obj_reg,
                                prop: prop_const,
                            },
                            span,
                        );
                        let rhs_reg = self.lower_expr(b, value, None)?;
                        b.emit(
                            OpCode::Binary {
                                dst: cur_reg,
                                op: bin_op,
                                lhs: cur_reg,
                                rhs: rhs_reg,
                            },
                            span,
                        );
                        cur_reg
                    }
                };

                b.emit(
                    OpCode::SetProp {
                        object: obj_reg,
                        prop: prop_const,
                        value: final_val_reg,
                    },
                    span,
                );
                if let Some(dst) = target_reg {
                    if dst != final_val_reg {
                        b.emit(
                            OpCode::Move {
                                dst,
                                src: final_val_reg,
                            },
                            span,
                        );
                    }
                    Ok(dst)
                } else {
                    Ok(final_val_reg)
                }
            }

            ExprKind::DynamicPropertyFetch {
                object,
                property,
                ..
            } => {
                let obj_reg = self.lower_expr(b, object, None)?;
                let prop_reg = self.lower_expr(b, property, None)?;

                let final_val_reg = match op {
                    AssignOp::Assign => self.lower_expr(b, value, None)?,
                    AssignOp::CoalesceAssign => {
                        let cur_reg = b.alloc_temp(RhpType::Dynamic, span)?;
                        b.emit(
                            OpCode::GetPropDynamic {
                                dst: cur_reg,
                                object: obj_reg,
                                prop_reg,
                            },
                            span,
                        );
                        let skip_jmp = b.emit(
                            OpCode::JumpIfNotNull {
                                cond: cur_reg,
                                target: 0,
                            },
                            span,
                        );
                        self.lower_expr(b, value, Some(cur_reg))?;
                        b.emit(
                            OpCode::SetPropDynamic {
                                object: obj_reg,
                                prop_reg,
                                value: cur_reg,
                            },
                            span,
                        );
                        let end_ip = b.current_ip();
                        b.patch_jump(skip_jmp, end_ip);
                        return Ok(cur_reg);
                    }
                    compound => {
                        let bin_op = assign_op_to_binary_op(compound);
                        let cur_reg = b.alloc_temp(RhpType::Dynamic, span)?;
                        b.emit(
                            OpCode::GetPropDynamic {
                                dst: cur_reg,
                                object: obj_reg,
                                prop_reg,
                            },
                            span,
                        );
                        let rhs_reg = self.lower_expr(b, value, None)?;
                        b.emit(
                            OpCode::Binary {
                                dst: cur_reg,
                                op: bin_op,
                                lhs: cur_reg,
                                rhs: rhs_reg,
                            },
                            span,
                        );
                        cur_reg
                    }
                };

                b.emit(
                    OpCode::SetPropDynamic {
                        object: obj_reg,
                        prop_reg,
                        value: final_val_reg,
                    },
                    span,
                );
                if let Some(dst) = target_reg {
                    if dst != final_val_reg {
                        b.emit(
                            OpCode::Move {
                                dst,
                                src: final_val_reg,
                            },
                            span,
                        );
                    }
                    Ok(dst)
                } else {
                    Ok(final_val_reg)
                }
            }

            // 4. Static property assignment (`User::$count = 1`, `User::$count += 1`)
            ExprKind::StaticPropertyFetch { class, property } => {
                let resolved_class =
                    self.resolve_class_name(class.name, b.enclosing_class.as_deref());
                let class_const = b.intern_string(&resolved_class);
                let prop_const = b.intern_string(property.bare_name());

                let final_val_reg = match op {
                    AssignOp::Assign => self.lower_expr(b, value, None)?,
                    compound => {
                        let bin_op = assign_op_to_binary_op(compound);
                        let cur_reg = b.alloc_temp(RhpType::Dynamic, span)?;
                        b.emit(
                            OpCode::GetStaticProp {
                                dst: cur_reg,
                                class: class_const,
                                prop: prop_const,
                            },
                            span,
                        );
                        let rhs_reg = self.lower_expr(b, value, None)?;
                        b.emit(
                            OpCode::Binary {
                                dst: cur_reg,
                                op: bin_op,
                                lhs: cur_reg,
                                rhs: rhs_reg,
                            },
                            span,
                        );
                        cur_reg
                    }
                };

                b.emit(
                    OpCode::SetStaticProp {
                        class: class_const,
                        prop: prop_const,
                        value: final_val_reg,
                    },
                    span,
                );
                Ok(final_val_reg)
            }

            // 5. Array subscript assignment (`$arr[$i] = $val` or `$arr[] = $val`)
            ExprKind::ArrayIndex { array, index } => {
                let arr_reg = self.lower_expr(b, array, None)?;

                if let Some(idx_expr) = index {
                    let idx_reg = self.lower_expr(b, idx_expr, None)?;
                    let final_val_reg = match op {
                        AssignOp::Assign => self.lower_expr(b, value, None)?,
                        compound => {
                            let bin_op = assign_op_to_binary_op(compound);
                            let cur_reg = b.alloc_temp(RhpType::Dynamic, span)?;
                            b.emit(
                                OpCode::ArrayGet {
                                    dst: cur_reg,
                                    array: arr_reg,
                                    index: idx_reg,
                                },
                                span,
                            );
                            let rhs_reg = self.lower_expr(b, value, None)?;
                            b.emit(
                                OpCode::Binary {
                                    dst: cur_reg,
                                    op: bin_op,
                                    lhs: cur_reg,
                                    rhs: rhs_reg,
                                },
                                span,
                            );
                            cur_reg
                        }
                    };
                    b.emit(
                        OpCode::ArraySet {
                            array: arr_reg,
                            key: idx_reg,
                            value: final_val_reg,
                        },
                        span,
                    );
                    Ok(final_val_reg)
                } else {
                    // `$arr[] = $val`
                    let val_reg = self.lower_expr(b, value, None)?;
                    b.emit(
                        OpCode::ArrayPush {
                            array: arr_reg,
                            value: val_reg,
                        },
                        span,
                    );
                    Ok(val_reg)
                }
            }

            _ => Err(IrError::new(
                IrErrorKind::InvalidAssignmentTarget {
                    reason: "unsupported left-hand side in assignment".to_string(),
                },
                span,
            )),
        }
    }

    fn lower_destructuring_assignment(
        &mut self,
        b: &mut ChunkBuilder,
        target: &Expr<'_>,
        rhs_reg: Reg,
        span: Span,
    ) -> Result<(), IrError> {
        match &target.kind {
            ExprKind::List(items) => {
                for (idx, item_opt) in items.iter().enumerate() {
                    if let Some(elem) = item_opt {
                        self.lower_destructuring_element(b, elem, idx, rhs_reg, span)?;
                    }
                }
                Ok(())
            }
            ExprKind::Array(items) => {
                for (idx, elem) in items.iter().enumerate() {
                    self.lower_destructuring_element(b, elem, idx, rhs_reg, span)?;
                }
                Ok(())
            }
            _ => Err(IrError::new(
                IrErrorKind::InvalidAssignmentTarget {
                    reason: "invalid destructuring target".to_string(),
                },
                span,
            )),
        }
    }

    fn lower_destructuring_element(
        &mut self,
        b: &mut ChunkBuilder,
        elem: &ArrayElement<'_>,
        positional_index: usize,
        rhs_reg: Reg,
        span: Span,
    ) -> Result<(), IrError> {
        let key_reg = if let Some(ref key_expr) = elem.key {
            self.lower_expr(b, key_expr, None)?
        } else {
            let r = b.alloc_temp(RhpType::Int, elem.span)?;
            b.emit(
                OpCode::LoadInt {
                    dst: r,
                    value: positional_index as i32,
                },
                elem.span,
            );
            r
        };

        match &elem.value.kind {
            ExprKind::Variable(var) => {
                let dst = b.get_or_alloc_local(var.name, None, false, false, elem.span)?;
                b.emit(
                    OpCode::ArrayGet {
                        dst,
                        array: rhs_reg,
                        index: key_reg,
                    },
                    elem.span,
                );
                Ok(())
            }
            ExprKind::List(_) | ExprKind::Array(_) => {
                let sub_rhs = b.alloc_temp(RhpType::Dynamic, elem.span)?;
                b.emit(
                    OpCode::ArrayGet {
                        dst: sub_rhs,
                        array: rhs_reg,
                        index: key_reg,
                    },
                    elem.span,
                );
                self.lower_destructuring_assignment(b, &elem.value, sub_rhs, span)
            }
            _ => Err(IrError::new(
                IrErrorKind::InvalidAssignmentTarget {
                    reason: "destructuring element must be a variable or nested list".to_string(),
                },
                elem.span,
            )),
        }
    }

    // =========================================================================
    // Function, Closure, Arrow Function, & Class Declaration Lowering
    // =========================================================================

    #[allow(clippy::too_many_arguments)]
    fn compile_function_decl(
        &mut self,
        func: &FunctionDecl<'_>,
        callable_key: &str,
        enclosing_class: Option<String>,
        visibility: Visibility,
        is_static: bool,
        is_abstract: bool,
        is_final: bool,
        is_override: bool,
        is_blocking: bool,
    ) -> Result<FunctionId, IrError> {
        let return_type = func
            .return_type
            .as_ref()
            .and_then(|th| self.resolve_type_hint(th, enclosing_class.as_deref()))
            .unwrap_or(RhpType::Void);

        let body_inferences = self
            .type_info
            .and_then(|ti| ti.function_body_inferences.get(callable_key).cloned())
            .unwrap_or_default();

        let mut fb = ChunkBuilder::new(
            callable_key,
            Some(return_type.clone()),
            enclosing_class.clone(),
            body_inferences,
        );

        let contract_info = func.contract.as_ref().map(|c| {
            crate::type_system::contracts::ContractInfo::from_ast(c, &|name| {
                self.resolve_class_name(name, enclosing_class.as_deref())
            })
        });
        let no_unwind = matches!(
            contract_info.as_ref().and_then(|c| c.throws.as_ref()),
            Some(crate::type_system::contracts::ContractThrowsInfo::None(_))
        );
        if let Some(ref c_info) = contract_info {
            fb.return_contract = c_info.returns.as_ref().map(|(ty, _)| ty.clone());
        }

        // For instance methods, reserve register `r0` for `$this`
        let mut this_reg_opt = None;
        if let Some(ref cls_name) = enclosing_class {
            if !is_static {
                let this_reg = fb.get_or_alloc_local(
                    "$this",
                    Some(RhpType::Class(cls_name.clone())),
                    true,
                    true,
                    func.span,
                )?;
                this_reg_opt = Some(this_reg);
            }
        }

        // Allocate parameter registers in declaration order
        let mut compiled_params = Vec::with_capacity(func.params.len());
        for param in &func.params {
            let param_ty = param
                .type_hint
                .as_ref()
                .and_then(|th| self.resolve_type_hint(th, enclosing_class.as_deref()))
                .unwrap_or(RhpType::Dynamic);

            let reg = fb.get_or_alloc_local(
                param.name.name,
                Some(param_ty.clone()),
                true,
                param.type_hint.is_some(),
                param.span,
            )?;

            compiled_params.push(CompiledParam {
                name: normalize_var_name(param.name.name),
                reg,
                rhp_type: param_ty,
                has_default: param.default_value.is_some(),
                is_variadic: param.is_variadic,
                is_readonly: param.is_readonly,
                is_reference: param.is_reference,
                visibility: param.visibility,
                span: param.span,
            });
        }

        if let Some(ref body_stmts) = func.body {
            // 1. Emit default parameter initialization prologue
            for (idx, (param_ast, compiled_param)) in func.params.iter().zip(compiled_params.iter()).enumerate() {
                if let Some(ref def_expr) = param_ast.default_value {
                    let skip_jmp = fb.emit(
                        OpCode::JumpIfNotNull {
                            cond: compiled_param.reg,
                            target: 0,
                        },
                        param_ast.span,
                    );
                    self.lower_expr(&mut fb, def_expr, Some(compiled_param.reg))?;
                    let after_def = fb.current_ip();
                    fb.patch_jump(skip_jmp, after_def);
                }

                // 2. Emit boundary parameter type contract assertion
                if !matches!(compiled_param.rhp_type, RhpType::Mixed | RhpType::Dynamic) {
                    let type_const = fb.intern_type(compiled_param.rhp_type.clone());
                    fb.emit(
                        OpCode::AssertType {
                            reg: compiled_param.reg,
                            type_const,
                        },
                        param_ast.span,
                    );
                }

                // 2b. Emit `#param` contract guard if enabled
                if self.emit_contract_guards {
                    if let Some(ref c_info) = contract_info {
                        if let Some(c_param) = c_info.params.get(idx) {
                            let contract_const = fb.intern_contract(c_param.ty.clone());
                            fb.emit(
                                OpCode::AssertContract {
                                    reg: compiled_param.reg,
                                    contract_const,
                                },
                                c_param.span,
                            );
                        }
                    }
                }

                // 3. Constructor property promotion (`public readonly int $id` in `__construct`)
                if func.name.name == "__construct" && param_ast.visibility.is_some() {
                    if let Some(this_reg) = this_reg_opt {
                        let prop_const = fb.intern_string(param_ast.name.bare_name());
                        fb.emit(
                            OpCode::SetProp {
                                object: this_reg,
                                prop: prop_const,
                                value: compiled_param.reg,
                            },
                            param_ast.span,
                        );
                    }
                }
            }

            // 4. Lower function body statements
            self.record_empty_promotions(body_stmts);
            for s in body_stmts {
                self.lower_stmt(&mut fb, s)?;
            }

            // 5. Ensure trailing implicit `Return` for `void` functions/constructors
            let needs_terminal_return = fb
                .chunk
                .instructions
                .last()
                .map(|op| !matches!(op, OpCode::Return { .. } | OpCode::Throw { .. }))
                .unwrap_or(true);

            if needs_terminal_return {
                fb.emit(OpCode::Return { value: None }, func.span);
            }
        }

        let func_id = FunctionId(self.module.functions.len() as u32);
        self.module.functions.push(CompiledFunction {
            id: func_id,
            name: callable_key.to_string(),
            params: compiled_params,
            return_type,
            upvalues: Vec::new(),
            is_async: func.is_async,
            is_blocking,
            is_static,
            is_abstract,
            is_final,
            is_override,
            is_closure: false,
            closure_category: None,
            visibility,
            enclosing_class,
            declaring_class_id: None,
            no_unwind,
            contract: contract_info,
            chunk: fb.chunk,
            span: func.span,
        });

        Ok(func_id)
    }

    fn compile_arrow_function(
        &mut self,
        parent: &ChunkBuilder,
        params: &[Param<'_>],
        return_type_hint: Option<&TypeHint<'_>>,
        body: &Expr<'_>,
        span: Span,
    ) -> Result<(FunctionId, Vec<String>, ClosureCategory), IrError> {
        let arrow_name = format!("<arrow#{}>", self.synthetic_counter);
        self.synthetic_counter += 1;

        let return_type = return_type_hint
            .and_then(|th| self.resolve_type_hint(th, parent.enclosing_class.as_deref()))
            .unwrap_or(RhpType::Dynamic);

        let mut fb = ChunkBuilder::new(
            &arrow_name,
            Some(return_type.clone()),
            parent.enclosing_class.clone(),
            parent.inferred_var_types.clone(),
        );

        // Reserve r0 for `$this` to support instance method receivers and dynamic macros
        let _ = fb.get_or_alloc_local("$this", None, false, false, span);

        let mut param_names = HashSet::default();
        let mut compiled_params = Vec::with_capacity(params.len());
        for param in params {
            let norm = normalize_var_name(param.name.name);
            param_names.insert(norm.clone());
            let param_ty = param
                .type_hint
                .as_ref()
                .and_then(|th| self.resolve_type_hint(th, parent.enclosing_class.as_deref()))
                .unwrap_or(RhpType::Dynamic);
            let reg = fb.get_or_alloc_local(
                param.name.name,
                Some(param_ty.clone()),
                true,
                param.type_hint.is_some(),
                param.span,
            )?;
            compiled_params.push(CompiledParam {
                name: norm,
                reg,
                rhp_type: param_ty,
                has_default: param.default_value.is_some(),
                is_variadic: param.is_variadic,
                is_readonly: param.is_readonly,
                is_reference: param.is_reference,
                visibility: param.visibility,
                span: param.span,
            });
        }

        // 1. Emit default parameter initialization prologue & type assertions
        for (param_ast, compiled_param) in params.iter().zip(compiled_params.iter()) {
            if let Some(ref def_expr) = param_ast.default_value {
                let skip_jmp = fb.emit(
                    OpCode::JumpIfNotNull {
                        cond: compiled_param.reg,
                        target: 0,
                    },
                    param_ast.span,
                );
                self.lower_expr(&mut fb, def_expr, Some(compiled_param.reg))?;
                let after_def = fb.current_ip();
                fb.patch_jump(skip_jmp, after_def);
            }

            if !matches!(compiled_param.rhp_type, RhpType::Mixed | RhpType::Dynamic) {
                let type_const = fb.intern_type(compiled_param.rhp_type.clone());
                fb.emit(
                    OpCode::AssertType {
                        reg: compiled_param.reg,
                        type_const,
                    },
                    param_ast.span,
                );
            }
        }

        // Automatically detect outer variables referenced in the arrow function body
        let mut referenced_vars = Vec::new();
        collect_expr_variables(body, &mut referenced_vars);

        let mut upvalues = Vec::new();
        let uses_this = expr_uses_this(body);
        if uses_this
            && parent.chunk.local_map.contains_key("$this")
            && !upvalues.contains(&"$this".to_string())
        {
            fb.get_or_alloc_local("$this", None, false, false, span)?;
            upvalues.push("$this".to_string());
        }

        for var_name in referenced_vars {
            if var_name != "$this"
                && var_name != "this"
                && !param_names.contains(&var_name)
                && parent.chunk.local_map.contains_key(&var_name)
                && !upvalues.contains(&var_name)
            {
                fb.get_or_alloc_local(&var_name, None, false, false, span)?;
                upvalues.push(var_name);
            }
        }

        let has_this = upvalues.iter().any(|u| u == "$this");
        let val_count = upvalues.iter().filter(|u| *u != "$this").count();
        let category = if has_this && val_count == 0 {
            ClosureCategory::PureThisOnly
        } else if has_this && val_count > 0 {
            ClosureCategory::PureValueAndThis(val_count as u16)
        } else if val_count == 0 {
            ClosureCategory::PureNonCapturing
        } else if val_count <= 2 {
            ClosureCategory::PureValueSmall(val_count as u8)
        } else {
            ClosureCategory::PureValueLarge(val_count as u16)
        };

        let ret_reg = self.lower_expr(&mut fb, body, None)?;
        if !matches!(
            return_type,
            RhpType::Void | RhpType::Mixed | RhpType::Dynamic | RhpType::Never
        ) {
            let type_const = fb.intern_type(return_type.clone());
            fb.emit(
                OpCode::AssertType {
                    reg: ret_reg,
                    type_const,
                },
                span,
            );
        }
        fb.emit(
            OpCode::Return {
                value: Some(ret_reg),
            },
            span,
        );

        let func_id = FunctionId(self.module.functions.len() as u32);
        self.module.functions.push(CompiledFunction {
            id: func_id,
            name: arrow_name,
            params: compiled_params,
            return_type,
            upvalues: upvalues.clone(),
            is_async: false,
            is_blocking: false,
            is_static: false,
            is_abstract: false,
            is_final: false,
            is_override: false,
            is_closure: true,
            closure_category: Some(category),
            visibility: Visibility::Public,
            enclosing_class: parent.enclosing_class.clone(),
            declaring_class_id: None,
            no_unwind: false,
            contract: None,
            chunk: fb.chunk,
            span,
        });

        Ok((func_id, upvalues, category))
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_closure(
        &mut self,
        parent: &ChunkBuilder,
        is_static: bool,
        params: &[Param<'_>],
        upvalues: &[String],
        category: ClosureCategory,
        return_type_hint: Option<&TypeHint<'_>>,
        body: &[Stmt<'_>],
        span: Span,
    ) -> Result<FunctionId, IrError> {
        let closure_name = format!("<closure#{}>", self.synthetic_counter);
        self.synthetic_counter += 1;

        let return_type = return_type_hint
            .and_then(|th| self.resolve_type_hint(th, parent.enclosing_class.as_deref()))
            .unwrap_or(RhpType::Dynamic);

        let mut fb = ChunkBuilder::new(
            &closure_name,
            Some(return_type.clone()),
            if is_static {
                None
            } else {
                parent.enclosing_class.clone()
            },
            parent.inferred_var_types.clone(),
        );

        // For non-static closures, reserve r0 for `$this` to support instance method receivers and dynamic macros
        if !is_static {
            let _ = fb.get_or_alloc_local("$this", None, false, false, span);
        }

        let mut compiled_params = Vec::with_capacity(params.len());
        for param in params {
            let param_ty = param
                .type_hint
                .as_ref()
                .and_then(|th| self.resolve_type_hint(th, parent.enclosing_class.as_deref()))
                .unwrap_or(RhpType::Dynamic);
            let reg = fb.get_or_alloc_local(
                param.name.name,
                Some(param_ty.clone()),
                true,
                param.type_hint.is_some(),
                param.span,
            )?;
            compiled_params.push(CompiledParam {
                name: normalize_var_name(param.name.name),
                reg,
                rhp_type: param_ty,
                has_default: param.default_value.is_some(),
                is_variadic: param.is_variadic,
                is_readonly: param.is_readonly,
                is_reference: param.is_reference,
                visibility: param.visibility,
                span: param.span,
            });
        }

        // 1. Emit default parameter initialization prologue & type assertions
        for (param_ast, compiled_param) in params.iter().zip(compiled_params.iter()) {
            if let Some(ref def_expr) = param_ast.default_value {
                let skip_jmp = fb.emit(
                    OpCode::JumpIfNotNull {
                        cond: compiled_param.reg,
                        target: 0,
                    },
                    param_ast.span,
                );
                self.lower_expr(&mut fb, def_expr, Some(compiled_param.reg))?;
                let after_def = fb.current_ip();
                fb.patch_jump(skip_jmp, after_def);
            }

            if !matches!(compiled_param.rhp_type, RhpType::Mixed | RhpType::Dynamic) {
                let type_const = fb.intern_type(compiled_param.rhp_type.clone());
                fb.emit(
                    OpCode::AssertType {
                        reg: compiled_param.reg,
                        type_const,
                    },
                    param_ast.span,
                );
            }
        }

        // Pre-allocate registers for captured `use ($var)` bindings
        for upval in upvalues {
            fb.get_or_alloc_local(upval, None, false, false, span)?;
        }

        self.record_empty_promotions(body);
        for s in body {
            self.lower_stmt(&mut fb, s)?;
        }

        let needs_terminal_return = fb
            .chunk
            .instructions
            .last()
            .map(|op| !matches!(op, OpCode::Return { .. } | OpCode::Throw { .. }))
            .unwrap_or(true);
        if needs_terminal_return {
            fb.emit(OpCode::Return { value: None }, span);
        }

        let func_id = FunctionId(self.module.functions.len() as u32);
        self.module.functions.push(CompiledFunction {
            id: func_id,
            name: closure_name,
            params: compiled_params,
            return_type,
            upvalues: upvalues.to_vec(),
            is_async: false,
            is_blocking: false,
            is_static,
            is_abstract: false,
            is_final: false,
            is_override: false,
            is_closure: true,
            closure_category: Some(category),
            visibility: Visibility::Public,
            enclosing_class: if is_static {
                None
            } else {
                parent.enclosing_class.clone()
            },
            declaring_class_id: None,
            no_unwind: false,
            contract: None,
            chunk: fb.chunk,
            span,
        });

        Ok(func_id)
    }

    fn compile_class_decl(&mut self, cls: &ClassDecl<'_>) -> Result<ClassId, IrError> {
        let class_name = if let Some(ref ns) = self.current_namespace {
            format!("{}\\{}", ns, cls.name.name)
        } else {
            cls.name.name.to_string()
        };
        let mut properties = Vec::new();
        let mut constants = Vec::new();
        let mut methods = HashMap::default();
        let mut traits = Vec::new();
        let mut trait_uses = Vec::new();

        for member in &cls.members {
            match &member.kind {
                ClassMemberKind::TraitUse(tu) => {
                    let mut use_traits = Vec::new();
                    for tr in &tu.traits {
                        let tr_name = self.resolve_class_name(tr.name, None);
                        use_traits.push(tr_name.clone());
                        traits.push(tr_name);
                    }
                    let mut adaptations = Vec::new();
                    for adapt in &tu.adaptations {
                        match adapt {
                            TraitAdaptation::InsteadOf(io) => {
                                adaptations.push(CompiledTraitAdaptation::InsteadOf {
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
                                adaptations.push(CompiledTraitAdaptation::Alias {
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
                    trait_uses.push(CompiledTraitUse {
                        traits: use_traits,
                        adaptations,
                        span: member.span,
                    });
                }
                ClassMemberKind::Property(prop) => {
                    let rhp_type = prop
                        .type_hint
                        .as_ref()
                        .and_then(|th| self.resolve_type_hint(th, Some(&class_name)))
                        .unwrap_or(RhpType::Dynamic);
                    let default_chunk = if let Some(ref def_expr) = prop.default {
                        Some(self.compile_initializer_expr(&class_name, def_expr)?)
                    } else {
                        None
                    };
                    properties.push(CompiledProperty {
                        name: prop.name.bare_name().to_string(),
                        rhp_type,
                        visibility: prop.visibility,
                        is_static: prop.is_static,
                        is_readonly: prop.is_readonly || cls.modifiers.is_readonly,
                        default_chunk,
                        span: member.span,
                    });
                }
                ClassMemberKind::Constant(c) => {
                    let value_chunk = self.compile_initializer_expr(&class_name, &c.value)?;
                    constants.push(CompiledClassConst {
                        name: c.name.name.to_string(),
                        visibility: c.visibility,
                        is_final: c.is_final,
                        value_chunk,
                        span: member.span,
                    });
                }
                ClassMemberKind::Method(m) => {
                    // Register promoted constructor properties on the class descriptor
                    if m.function.name.name == "__construct" {
                        for param in &m.function.params {
                            if let Some(vis) = param.visibility {
                                let prop_name = param.name.bare_name().to_string();
                                if !properties.iter().any(|p| p.name == prop_name) {
                                    let rhp_type = param
                                        .type_hint
                                        .as_ref()
                                        .and_then(|th| {
                                            self.resolve_type_hint(th, Some(&class_name))
                                        })
                                        .unwrap_or(RhpType::Dynamic);
                                    properties.push(CompiledProperty {
                                        name: prop_name,
                                        rhp_type,
                                        visibility: vis,
                                        is_static: false,
                                        is_readonly: param.is_readonly || cls.modifiers.is_readonly,
                                        default_chunk: None,
                                        span: param.span,
                                    });
                                }
                            }
                        }
                    }

                    let method_key = format!("{}::{}", class_name, m.function.name.name);
                    let is_blocking = m.attributes.iter().chain(&m.function.attributes).any(|a| {
                        let n = a.name.name.strip_prefix('\\').unwrap_or(a.name.name);
                        n.eq_ignore_ascii_case("blocking")
                    });
                    let func_id = self.compile_function_decl(
                        &m.function,
                        &method_key,
                        Some(class_name.clone()),
                        m.visibility,
                        m.is_static,
                        m.is_abstract,
                        m.is_final,
                        m.is_override,
                        is_blocking,
                    )?;
                    self.module.function_index.insert(method_key, func_id);
                    methods.insert(m.function.name.name.to_string(), func_id);
                }
            }
        }

        let class_id = ClassId(self.module.classes.len() as u32);
        self.module.classes.push(CompiledClass {
            id: class_id,
            name: class_name.clone(),
            is_trait: false,
            modifiers: cls.modifiers,
            extends: cls.extends.as_ref().map(|e| self.resolve_class_name(e.name, None)),
            implements: cls.implements.iter().map(|i| self.resolve_class_name(i.name, None)).collect(),
            traits,
            trait_uses,
            properties,
            constants,
            methods,
            static_forward: None,
            span: cls.span,
        });
        self.module.class_index.insert(class_name.clone(), class_id);
        if class_name != cls.name.name {
            self.module.class_index.insert(cls.name.name.to_string(), class_id);
        }
        Ok(class_id)
    }

    fn compile_trait_decl(&mut self, tr: &TraitDecl<'_>) -> Result<ClassId, IrError> {
        let trait_name = if let Some(ref ns) = self.current_namespace {
            format!("{}\\{}", ns, tr.name.name)
        } else {
            tr.name.name.to_string()
        };
        let mut properties = Vec::new();
        let mut constants = Vec::new();
        let mut methods = HashMap::default();
        let mut traits = Vec::new();
        let mut trait_uses = Vec::new();

        for member in &tr.members {
            match &member.kind {
                ClassMemberKind::TraitUse(tu) => {
                    let mut use_traits = Vec::new();
                    for sub_tr in &tu.traits {
                        let sub_name = self.resolve_class_name(sub_tr.name, None);
                        use_traits.push(sub_name.clone());
                        traits.push(sub_name);
                    }
                    let mut adaptations = Vec::new();
                    for adapt in &tu.adaptations {
                        match adapt {
                            TraitAdaptation::InsteadOf(io) => {
                                adaptations.push(CompiledTraitAdaptation::InsteadOf {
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
                                adaptations.push(CompiledTraitAdaptation::Alias {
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
                    trait_uses.push(CompiledTraitUse {
                        traits: use_traits,
                        adaptations,
                        span: member.span,
                    });
                }
                ClassMemberKind::Property(prop) => {
                    let rhp_type = prop
                        .type_hint
                        .as_ref()
                        .and_then(|th| self.resolve_type_hint(th, Some(&trait_name)))
                        .unwrap_or(RhpType::Dynamic);
                    let default_chunk = if let Some(ref def_expr) = prop.default {
                        Some(self.compile_initializer_expr(&trait_name, def_expr)?)
                    } else {
                        None
                    };
                    properties.push(CompiledProperty {
                        name: prop.name.bare_name().to_string(),
                        rhp_type,
                        visibility: prop.visibility,
                        is_static: prop.is_static,
                        is_readonly: prop.is_readonly,
                        default_chunk,
                        span: member.span,
                    });
                }
                ClassMemberKind::Constant(c) => {
                    let value_chunk = self.compile_initializer_expr(&trait_name, &c.value)?;
                    constants.push(CompiledClassConst {
                        name: c.name.name.to_string(),
                        visibility: c.visibility,
                        is_final: c.is_final,
                        value_chunk,
                        span: member.span,
                    });
                }
                ClassMemberKind::Method(m) => {
                    let method_key = format!("{}::{}", trait_name, m.function.name.name);
                    let is_blocking = m.attributes.iter().chain(&m.function.attributes).any(|a| {
                        let n = a.name.name.strip_prefix('\\').unwrap_or(a.name.name);
                        n.eq_ignore_ascii_case("blocking")
                    });
                    let func_id = self.compile_function_decl(
                        &m.function,
                        &method_key,
                        Some(trait_name.clone()),
                        m.visibility,
                        m.is_static,
                        m.is_abstract,
                        m.is_final,
                        m.is_override,
                        is_blocking,
                    )?;
                    self.module.function_index.insert(method_key, func_id);
                    methods.insert(m.function.name.name.to_string(), func_id);
                }
            }
        }

        let class_id = ClassId(self.module.classes.len() as u32);
        self.module.classes.push(CompiledClass {
            id: class_id,
            name: trait_name.clone(),
            is_trait: true,
            modifiers: Default::default(),
            extends: None,
            implements: Vec::new(),
            traits,
            trait_uses,
            properties,
            constants,
            methods,
            static_forward: None,
            span: tr.span,
        });
        self.module.class_index.insert(trait_name.clone(), class_id);
        if trait_name != tr.name.name {
            self.module.class_index.insert(tr.name.name.to_string(), class_id);
        }
        Ok(class_id)
    }

    fn compose_traits(&mut self) {
        // Pass 1: Compose traits into traits
        let trait_indices: Vec<usize> = self
            .module
            .classes
            .iter()
            .enumerate()
            .filter(|(_, c)| c.is_trait)
            .map(|(i, _)| i)
            .collect();
        for idx in trait_indices {
            self.compose_traits_for_class_at_index(idx);
        }

        // Pass 2: Compose traits into classes
        let class_indices: Vec<usize> = self
            .module
            .classes
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.is_trait)
            .map(|(i, _)| i)
            .collect();
        for idx in class_indices {
            self.compose_traits_for_class_at_index(idx);
        }
    }

    fn compose_traits_for_class_at_index(&mut self, idx: usize) {
        let cls_name = self.module.classes[idx].name.clone();
        let cls_traits = self.module.classes[idx].traits.clone();
        let cls_trait_uses = self.module.classes[idx].trait_uses.clone();

        if cls_traits.is_empty() {
            return;
        }

        let trait_matches = |t1: &str, t2: &str| -> bool {
            let c1 = t1.strip_prefix('\\').unwrap_or(t1);
            let c2 = t2.strip_prefix('\\').unwrap_or(t2);
            c1 == c2 || c1.ends_with(&format!("\\{}", c2)) || c2.ends_with(&format!("\\{}", c1))
        };

        // 1. Collect candidates for each method provided by used traits
        let mut candidates_map: HashMap<String, Vec<(String, FunctionId)>> = HashMap::default();
        for tr_name in &cls_traits {
            let clean = tr_name.strip_prefix('\\').unwrap_or(tr_name);
            let tr_class = self
                .module
                .get_class_by_name(clean)
                .or_else(|| self.module.get_class_by_name(tr_name))
                .cloned();

            if let Some(tr) = tr_class {
                for (m_name, &fn_id) in &tr.methods {
                    candidates_map
                        .entry(m_name.clone())
                        .or_default()
                        .push((tr_name.clone(), fn_id));
                }
            }
        }

        // 2. Resolve collisions and compose methods
        for (m_name, mut candidates) in candidates_map {
            if self.module.classes[idx].methods.contains_key(&m_name) {
                continue;
            }

            if candidates.len() > 1 {
                for tu in &cls_trait_uses {
                    for adapt in &tu.adaptations {
                        if let CompiledTraitAdaptation::InsteadOf { method, instead_of, .. } = adapt {
                            if method == &m_name {
                                for ex in instead_of {
                                    candidates.retain(|(t, _)| !trait_matches(t, ex));
                                }
                            }
                        }
                    }
                }

                if !candidates.is_empty() {
                    let (_, fn_id) = candidates.remove(0);
                    self.module.classes[idx].methods.insert(m_name, fn_id);
                }
            } else if candidates.len() == 1 {
                let (_, fn_id) = candidates.remove(0);
                self.module.classes[idx].methods.insert(m_name, fn_id);
            }
        }

        // 3. Apply alias and visibility adaptations
        for tu in &cls_trait_uses {
            for adapt in &tu.adaptations {
                if let CompiledTraitAdaptation::Alias { trait_name, method, visibility, alias, .. } = adapt {
                    let mut target_fn_id = None;
                    if let Some(tn) = trait_name {
                        let clean = tn.strip_prefix('\\').unwrap_or(tn);
                        if let Some(tr) = self.module.get_class_by_name(clean).or_else(|| self.module.get_class_by_name(tn)) {
                            target_fn_id = tr.methods.get(method).copied();
                        }
                    } else {
                        for tr_name in &cls_traits {
                            let clean = tr_name.strip_prefix('\\').unwrap_or(tr_name);
                            if let Some(tr) = self.module.get_class_by_name(clean).or_else(|| self.module.get_class_by_name(tr_name)) {
                                if let Some(&f) = tr.methods.get(method) {
                                    target_fn_id = Some(f);
                                    break;
                                }
                            }
                        }
                    }

                    if let Some(orig_fn_id) = target_fn_id {
                        if let Some(alias_name) = alias {
                            let orig_func = self.module.get_function(orig_fn_id).cloned().unwrap();
                            let new_func_id = FunctionId(self.module.functions.len() as u32);
                            let mut new_func = orig_func;
                            new_func.id = new_func_id;
                            let method_key = format!("{}::{}", cls_name, alias_name);
                            new_func.name = method_key.clone();
                            new_func.enclosing_class = Some(cls_name.clone());
                            if let Some(vis) = visibility {
                                new_func.visibility = *vis;
                            }
                            self.module.functions.push(new_func);
                            self.module.function_index.insert(method_key, new_func_id);
                            self.module.classes[idx].methods.insert(alias_name.clone(), new_func_id);
                        } else if let Some(vis) = visibility {
                            if let Some(&existing_fn_id) = self.module.classes[idx].methods.get(method) {
                                let orig_func = self.module.get_function(existing_fn_id).cloned().unwrap();
                                let new_func_id = FunctionId(self.module.functions.len() as u32);
                                let mut new_func = orig_func;
                                new_func.id = new_func_id;
                                new_func.enclosing_class = Some(cls_name.clone());
                                new_func.visibility = *vis;
                                self.module.functions.push(new_func);
                                self.module.classes[idx].methods.insert(method.clone(), new_func_id);
                            }
                        }
                    }
                }
            }
        }
    }

    fn compile_interface_decl(&mut self, iface: &InterfaceDecl<'_>) -> Result<(), IrError> {
        let iface_name = if let Some(ref ns) = self.current_namespace {
            format!("{}\\{}", ns, iface.name.name)
        } else {
            iface.name.name.to_string()
        };
        let mut methods = HashMap::default();
        for m in &iface.methods {
            let method_key = format!("{}::{}", iface_name, m.function.name.name);
            let is_blocking = m.attributes.iter().chain(&m.function.attributes).any(|a| {
                let n = a.name.name.strip_prefix('\\').unwrap_or(a.name.name);
                n.eq_ignore_ascii_case("blocking")
            });
            let func_id = self.compile_function_decl(
                &m.function,
                &method_key,
                Some(iface_name.clone()),
                m.visibility,
                m.is_static,
                true,
                m.is_final,
                false,
                is_blocking,
            )?;
            self.module.function_index.insert(method_key, func_id);
            methods.insert(m.function.name.name.to_string(), func_id);
        }

        self.module.interfaces.insert(
            iface_name.clone(),
            CompiledInterface {
                name: iface_name.clone(),
                extends: iface.extends.iter().map(|e| self.resolve_class_name(e.name, None)).collect(),
                methods: methods.clone(),
                span: iface.span,
            },
        );
        if iface_name != iface.name.name {
            self.module.interfaces.insert(
                iface.name.name.to_string(),
                CompiledInterface {
                    name: iface.name.name.to_string(),
                    extends: iface.extends.iter().map(|e| self.resolve_class_name(e.name, None)).collect(),
                    methods,
                    span: iface.span,
                },
            );
        }
        Ok(())
    }

    fn compile_enum_decl(&mut self, enm: &EnumDecl<'_>) -> Result<(), IrError> {
        let enum_name = if let Some(ref ns) = self.current_namespace {
            format!("{}\\{}", ns, enm.name.name)
        } else {
            enm.name.name.to_string()
        };
        let backing_type = enm
            .backing_type
            .as_ref()
            .and_then(|th| self.resolve_type_hint(th, Some(&enum_name)));

        let mut cases = Vec::with_capacity(enm.cases.len());
        for c in &enm.cases {
            let value_chunk = if let Some(ref val_expr) = c.value {
                Some(self.compile_initializer_expr(&enum_name, val_expr)?)
            } else {
                None
            };
            cases.push(CompiledEnumCase {
                name: c.name.name.to_string(),
                value_chunk,
                span: c.span,
            });
        }

        let mut methods = HashMap::default();
        for m in &enm.methods {
            let method_key = format!("{}::{}", enum_name, m.function.name.name);
            let is_blocking = m.attributes.iter().chain(&m.function.attributes).any(|a| {
                let n = a.name.name.strip_prefix('\\').unwrap_or(a.name.name);
                n.eq_ignore_ascii_case("blocking")
            });
            let func_id = self.compile_function_decl(
                &m.function,
                &method_key,
                Some(enum_name.clone()),
                m.visibility,
                m.is_static,
                m.is_abstract,
                m.is_final,
                false,
                is_blocking,
            )?;
            self.module.function_index.insert(method_key, func_id);
            methods.insert(m.function.name.name.to_string(), func_id);
        }

        self.module.enums.insert(
            enum_name.clone(),
            CompiledEnum {
                name: enum_name.clone(),
                backing_type: backing_type.clone(),
                implements: enm.implements.iter().map(|i| self.resolve_class_name(i.name, None)).collect(),
                cases: cases.clone(),
                methods: methods.clone(),
                span: enm.span,
            },
        );
        if enum_name != enm.name.name {
            self.module.enums.insert(
                enm.name.name.to_string(),
                CompiledEnum {
                    name: enm.name.name.to_string(),
                    backing_type,
                    implements: enm.implements.iter().map(|i| self.resolve_class_name(i.name, None)).collect(),
                    cases,
                    methods,
                    span: enm.span,
                },
            );
        }
        Ok(())
    }

    fn compile_initializer_expr(
        &mut self,
        enclosing_class: &str,
        expr: &Expr<'_>,
    ) -> Result<BytecodeChunk, IrError> {
        let mut b = ChunkBuilder::new(
            format!("{}::<init>", enclosing_class),
            None,
            Some(enclosing_class.to_string()),
            HashMap::default(),
        );
        let reg = self.lower_expr(&mut b, expr, None)?;
        b.emit(OpCode::Return { value: Some(reg) }, expr.span);
        Ok(b.chunk)
    }

    fn resolve_class_name(&self, raw_name: &str, enclosing_class: Option<&str>) -> String {
        match raw_name {
            "self" => enclosing_class.unwrap_or(raw_name).to_string(),
            "static" => "static".to_string(),
            "parent" => {
                if let Some(cls) = enclosing_class {
                    if let Some(ti) = self.type_info {
                        if let Some(info) = ti.hierarchy.classes.get(cls) {
                            if let Some(ref p) = info.extends {
                                return p.clone();
                            }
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
                if is_native_or_plugin_facade(other) {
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

    fn contract_type_to_rhp_type(
        c: &crate::type_system::contracts::ContractTypeInfo,
    ) -> Option<RhpType> {
        use crate::type_system::contracts::ContractAtomInfo;
        let convert_atom = |atom: &ContractAtomInfo| -> Option<RhpType> {
            match atom {
                ContractAtomInfo::Int => Some(RhpType::Int),
                ContractAtomInfo::SizedScalar(s) => {
                    if s.is_int() {
                        Some(RhpType::Int)
                    } else {
                        Some(RhpType::Float)
                    }
                }
                ContractAtomInfo::Float => Some(RhpType::Float),
                ContractAtomInfo::String(_) => Some(RhpType::String),
                ContractAtomInfo::Bytes => Some(RhpType::Bytes),
                ContractAtomInfo::Rune => Some(RhpType::Rune),
                ContractAtomInfo::Bool => Some(RhpType::Bool),
                ContractAtomInfo::Null => Some(RhpType::Null),
                ContractAtomInfo::Class(name) => Some(RhpType::Class(name.clone())),
                ContractAtomInfo::List(inner) => {
                    let elem = Self::contract_type_to_rhp_type(inner).unwrap_or(RhpType::Mixed);
                    Some(RhpType::Collection(CollectionSubtype::List(Box::new(elem))))
                }
                ContractAtomInfo::Map(_, v) => {
                    let val = Self::contract_type_to_rhp_type(v).unwrap_or(RhpType::Mixed);
                    Some(RhpType::Collection(CollectionSubtype::Dict(Box::new(val))))
                }
                ContractAtomInfo::Array => Some(RhpType::Array(Box::new(RhpType::Mixed))),
                ContractAtomInfo::Void => Some(RhpType::Void),
            }
        };
        if c.members.len() == 1 {
            convert_atom(&c.members[0])
        } else {
            let mut items = Vec::with_capacity(c.members.len());
            for m in &c.members {
                if let Some(t) = convert_atom(m) {
                    items.push(t);
                }
            }
            if items.is_empty() {
                None
            } else {
                Some(RhpType::Union(items))
            }
        }
    }

    fn resolve_expr_struct_id(&self, b: &ChunkBuilder, expr: &Expr<'_>) -> Option<u32> {
        let ty = self
            .type_info
            .and_then(|ti| ti.expr_type(&expr.span))
            .or_else(|| {
                if let ExprKind::Variable(v) = &expr.kind {
                    b.inferred_var_types.get(v.name)
                } else {
                    None
                }
            })?;
        match ty.non_null_type() {
            RhpType::Class(name) => self.module.struct_index.get(&name).copied(),
            _ => None,
        }
    }

    fn lower_struct_slots_and_emit(
        &mut self,
        b: &mut ChunkBuilder,
        dst: Reg,
        struct_id: u32,
        provided: &[(&str, &Expr<'_>)],
        span: Span,
    ) -> Result<(), IrError> {
        let fields: Vec<String> = self.module.structs[struct_id as usize]
            .fields
            .iter()
            .map(|f| f.name.clone())
            .collect();
        let mut regs = Vec::with_capacity(fields.len());
        for fname in &fields {
            if let Some((_, val_expr)) = provided.iter().find(|(k, _)| *k == fname.as_str()) {
                let r = self.lower_expr(b, val_expr, None)?;
                regs.push(r);
            } else {
                let r = b.alloc_temp(RhpType::Null, span)?;
                b.emit(OpCode::LoadNull { dst: r }, span);
                regs.push(r);
            }
        }
        for r in &regs {
            b.emit(
                OpCode::PushArg {
                    src: *r,
                    name: None,
                    is_unpack: false,
                    is_reference: false,
                    is_skipped: false,
                },
                span,
            );
        }
        b.emit(
            OpCode::NewStruct {
                dst,
                struct_id,
                arg_count: regs.len() as u16,
            },
            span,
        );
        Ok(())
    }

    pub fn resolve_type_hint(
        &self,
        hint: &TypeHint<'_>,
        current_class: Option<&str>,
    ) -> Option<RhpType> {
        RhpType::from_type_hint_with_resolver(hint, current_class, &|raw| {
            self.resolve_class_name(raw, current_class)
        })
        .ok()
    }

    fn class_has_static_method(&self, class_name: &str, method_name: &str) -> bool {
        let clean = class_name.strip_prefix('\\').unwrap_or(class_name);
        if let Some(&cid) = self.module.class_index.get(clean) {
            let ct = &self.module.class_table;
            if cid.index() < ct.classes.len() {
                let ci = &ct.classes[cid.index()];
                if let Some(&mid) = ci.vtable.get(method_name) {
                    if (mid.0 as usize) < self.module.functions.len() {
                        return self.module.functions[mid.0 as usize].is_static;
                    }
                }
            }
            let mut curr = Some(cid);
            while let Some(c) = curr {
                if c.index() < self.module.classes.len() {
                    let cls = &self.module.classes[c.index()];
                    if let Some(&fid) = cls.methods.get(method_name) {
                        if fid.index() < self.module.functions.len() {
                            return self.module.functions[fid.index()].is_static;
                        }
                    }
                    curr = cls.extends.as_ref().and_then(|ext| self.module.class_index.get(ext.as_str()).copied());
                } else {
                    break;
                }
            }
        }
        if let Some(ti) = self.type_info {
            let mut curr_name = Some(clean.to_string());
            while let Some(cname) = curr_name {
                if let Some(cinfo) = ti.hierarchy.classes.get(&cname) {
                    if let Some(sig) = cinfo.methods.get(method_name) {
                        return sig.is_static;
                    }
                    curr_name = cinfo.extends.clone();
                } else {
                    break;
                }
            }
        }
        false
    }

    fn class_has_forwarder(&self, class_name: &str) -> bool {
        let clean = class_name.strip_prefix('\\').unwrap_or(class_name);
        if let Some(&cid) = self.module.class_index.get(clean) {
            let ct = &self.module.class_table;
            if cid.index() < ct.classes.len() {
                if ct.classes[cid.index()].static_forward.is_some() {
                    return true;
                }
            }
            if cid.index() < self.module.classes.len() {
                if self.module.classes[cid.index()].static_forward.is_some() {
                    return true;
                }
            }
            let mut curr = Some(cid);
            while let Some(c) = curr {
                if c.index() < self.module.classes.len() {
                    let cls = &self.module.classes[c.index()];
                    if cls.methods.contains_key("__forwardTo") {
                        return true;
                    }
                    curr = cls.extends.as_ref().and_then(|ext| self.module.class_index.get(ext.as_str()).copied());
                } else {
                    break;
                }
            }
        }
        if let Some(ti) = self.type_info {
            let mut curr_name = Some(clean.to_string());
            while let Some(cname) = curr_name {
                if let Some(cinfo) = ti.hierarchy.classes.get(&cname) {
                    if cinfo.methods.contains_key("__forwardTo") {
                        return true;
                    }
                    curr_name = cinfo.extends.clone();
                } else {
                    break;
                }
            }
        }
        false
    }
}

#[inline]
fn array_literal_kind(elements: &[ArrayElement<'_>]) -> Option<IrCollectionKind> {
    if elements.is_empty() {
        return None;
    }
    let mut has_keys = false;
    let mut all_string_keys = true;
    let mut is_sequential_int = true;
    let mut expected_idx = 0i64;
    for el in elements {
        if let Some(ref key) = el.key {
            has_keys = true;
            match &key.kind {
                ExprKind::Literal(Literal::String { .. })
                | ExprKind::Literal(Literal::InterpolatedString { .. }) => {
                    is_sequential_int = false;
                }
                ExprKind::Literal(Literal::Int { value, .. }) => {
                    all_string_keys = false;
                    if *value != expected_idx {
                        is_sequential_int = false;
                    }
                }
                _ => {
                    all_string_keys = false;
                    is_sequential_int = false;
                }
            }
        } else {
            all_string_keys = false;
        }
        expected_idx += 1;
    }
    if !has_keys || is_sequential_int {
        Some(IrCollectionKind::List)
    } else if all_string_keys {
        Some(IrCollectionKind::Dict)
    } else {
        Some(IrCollectionKind::HashMap)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EmptyShape {
    Unknown,
    List { next: i64 },
    Dict,
    Conflict,
}

enum IndexWrite {
    Append,
    Index(i64),
    StringKey,
    Dynamic,
}

struct OpenEmpty {
    key: (usize, usize, usize),
    shape: EmptyShape,
}

struct EmptyPromo<'s> {
    open: HashMap<String, OpenEmpty>,
    out: HashMap<(usize, usize, usize), IrCollectionKind>,
    _life: std::marker::PhantomData<&'s ()>,
}

impl<'s> EmptyPromo<'s> {
    fn finish(&mut self) {
        let names: Vec<String> = self.open.keys().cloned().collect();
        for name in names {
            self.close(&name);
        }
    }

    fn close(&mut self, name: &str) {
        let Some(open) = self.open.remove(name) else {
            return;
        };
        let kind = match open.shape {
            EmptyShape::List { .. } => Some(IrCollectionKind::List),
            EmptyShape::Dict => Some(IrCollectionKind::Dict),
            EmptyShape::Unknown | EmptyShape::Conflict => None,
        };
        if let Some(kind) = kind {
            self.out.insert(open.key, kind);
        }
    }

    fn assign_var(&mut self, name: &str, rhs: &Expr<'s>) {
        let name = normalize_var_name(name);
        self.close(&name);
        if matches!(&rhs.kind, ExprKind::Array(elements) if elements.is_empty()) {
            self.open.insert(
                name,
                OpenEmpty {
                    key: (rhs.span.file_id, rhs.span.start, rhs.span.end),
                    shape: EmptyShape::Unknown,
                },
            );
        }
    }

    fn note(&mut self, name: &str, index: Option<&Expr<'s>>) {
        let name = normalize_var_name(name);
        let Some(open) = self.open.get_mut(&name) else {
            return;
        };
        open.shape = merge_empty_shape(open.shape, classify_index_write(index));
    }
}

fn classify_index_write(index: Option<&Expr<'_>>) -> IndexWrite {
    let Some(index) = index else {
        return IndexWrite::Append;
    };
    match &index.kind {
        ExprKind::Literal(Literal::Int { value, .. }) => IndexWrite::Index(*value),
        ExprKind::Literal(Literal::String { .. })
        | ExprKind::Literal(Literal::InterpolatedString { .. }) => IndexWrite::StringKey,
        _ => IndexWrite::Dynamic,
    }
}

fn merge_empty_shape(shape: EmptyShape, write: IndexWrite) -> EmptyShape {
    match (shape, write) {
        (EmptyShape::Conflict, _) | (_, IndexWrite::Dynamic) => EmptyShape::Conflict,
        (EmptyShape::Unknown, IndexWrite::Append) => EmptyShape::List { next: 1 },
        (EmptyShape::Unknown, IndexWrite::Index(0)) => EmptyShape::List { next: 1 },
        (EmptyShape::Unknown, IndexWrite::Index(_)) => EmptyShape::Conflict,
        (EmptyShape::Unknown, IndexWrite::StringKey) => EmptyShape::Dict,
        (EmptyShape::List { next }, IndexWrite::Append) => EmptyShape::List { next: next + 1 },
        (EmptyShape::List { next }, IndexWrite::Index(i)) if i < next => EmptyShape::List { next },
        (EmptyShape::List { next }, IndexWrite::Index(i)) if i == next => {
            EmptyShape::List { next: next + 1 }
        }
        (EmptyShape::List { .. }, _) => EmptyShape::Conflict,
        (EmptyShape::Dict, IndexWrite::StringKey) => EmptyShape::Dict,
        (EmptyShape::Dict, _) => EmptyShape::Conflict,
    }
}

impl<'s> AstVisitor<'s> for EmptyPromo<'s> {
    fn visit_stmt(&mut self, stmt: &Stmt<'s>) {
        match &stmt.kind {
            StmtKind::FunctionDecl(_)
            | StmtKind::ClassDecl(_)
            | StmtKind::InterfaceDecl(_)
            | StmtKind::TraitDecl(_)
            | StmtKind::EnumDecl(_) => {}
            StmtKind::VarDecl { var, init, .. } => {
                if let Some(expr) = init {
                    self.visit_expr(expr);
                    self.assign_var(var.name, expr);
                }
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr<'s>) {
        match &expr.kind {
            ExprKind::Closure { .. } | ExprKind::ArrowFunction { .. } => {}
            ExprKind::Assign { target, value, .. } => {
                self.visit_expr(value);
                match &target.kind {
                    ExprKind::Variable(var) => self.assign_var(var.name, value),
                    ExprKind::ArrayIndex { array, index } => {
                        if let Some(idx) = index {
                            self.visit_expr(idx);
                        }
                        if let ExprKind::Variable(var) = &array.kind {
                            self.note(var.name, index.as_deref());
                        } else {
                            self.visit_expr(array);
                        }
                    }
                    _ => self.visit_expr(target),
                }
            }
            ExprKind::Unary { op, expr: inner, .. }
                if matches!(
                    op,
                    UnaryOp::PreInc | UnaryOp::PostInc | UnaryOp::PreDec | UnaryOp::PostDec
                ) =>
            {
                if let ExprKind::ArrayIndex { array, index } = &inner.kind {
                    if let ExprKind::Variable(var) = &array.kind {
                        self.note(var.name, index.as_deref());
                    } else {
                        self.visit_expr(array);
                    }
                    if let Some(idx) = index {
                        self.visit_expr(idx);
                    }
                } else {
                    self.visit_expr(inner);
                }
            }
            _ => walk_expr(self, expr),
        }
    }
}

fn collect_empty_promotions(stmts: &[Stmt<'_>]) -> HashMap<(usize, usize, usize), IrCollectionKind> {
    let mut promo = EmptyPromo {
        open: HashMap::default(),
        out: HashMap::default(),
        _life: std::marker::PhantomData,
    };
    for stmt in stmts {
        promo.visit_stmt(stmt);
    }
    promo.finish();
    promo.out
}

fn normalize_var_name(name: &str) -> String {
    if name.starts_with('$') {
        name.to_string()
    } else {
        format!("${}", name)
    }
}

#[inline]
fn assign_op_to_binary_op(op: AssignOp) -> BinaryOp {
    match op {
        AssignOp::AddAssign => BinaryOp::Add,
        AssignOp::SubAssign => BinaryOp::Sub,
        AssignOp::MulAssign => BinaryOp::Mul,
        AssignOp::DivAssign => BinaryOp::Div,
        AssignOp::ModAssign => BinaryOp::Mod,
        AssignOp::PowAssign => BinaryOp::Pow,
        AssignOp::ConcatAssign => BinaryOp::Concat,
        AssignOp::BitAndAssign => BinaryOp::BitAnd,
        AssignOp::BitOrAssign => BinaryOp::BitOr,
        AssignOp::BitXorAssign => BinaryOp::BitXor,
        AssignOp::ShlAssign => BinaryOp::Shl,
        AssignOp::ShrAssign => BinaryOp::Shr,
        AssignOp::Assign | AssignOp::CoalesceAssign => unreachable!(),
    }
}

/// Recursively collect variable names referenced inside an expression (used for automatic arrow function capture).
fn collect_expr_variables(expr: &Expr<'_>, out: &mut Vec<String>) {
    match &expr.kind {
        ExprKind::Variable(v) => {
            out.push(normalize_var_name(v.name));
        }
        ExprKind::Literal(Literal::InterpolatedString { parts, .. }) => {
            for part in parts {
                if let StringPart::Expr(sub) = part {
                    collect_expr_variables(sub, out);
                }
            }
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Clone(inner)
        | ExprKind::Cast { expr: inner, .. }
        | ExprKind::Await(inner)
        | ExprKind::Grouping(inner) => {
            collect_expr_variables(inner, out);
        }
        ExprKind::StructLiteral { fields, .. } => {
            for (_, v) in fields {
                collect_expr_variables(v, out);
            }
        }
        ExprKind::Binary { left, right, .. }
        | ExprKind::Assign {
            target: left,
            value: right,
            ..
        }
        | ExprKind::Instanceof {
            expr: left,
            class: right,
        } => {
            collect_expr_variables(left, out);
            collect_expr_variables(right, out);
        }
        ExprKind::Ternary {
            condition,
            if_true,
            if_false,
        } => {
            collect_expr_variables(condition, out);
            if let Some(t) = if_true {
                collect_expr_variables(t, out);
            }
            collect_expr_variables(if_false, out);
        }
        ExprKind::Call { callee, args } => {
            collect_expr_variables(callee, out);
            for arg in args {
                collect_expr_variables(&arg.value, out);
            }
        }
        ExprKind::MethodCall { object, args, .. } => {
            collect_expr_variables(object, out);
            for arg in args {
                collect_expr_variables(&arg.value, out);
            }
        }
        ExprKind::DynamicMethodCall { object, method, args, .. } => {
            collect_expr_variables(object, out);
            collect_expr_variables(method, out);
            for arg in args {
                collect_expr_variables(&arg.value, out);
            }
        }
        ExprKind::StaticCall { target, args, .. } => {
            collect_expr_variables(target, out);
            for arg in args {
                collect_expr_variables(&arg.value, out);
            }
        }
        ExprKind::PropertyFetch { object, .. } => {
            collect_expr_variables(object, out);
        }
        ExprKind::DynamicPropertyFetch { object, property, .. } => {
            collect_expr_variables(object, out);
            collect_expr_variables(property, out);
        }
        ExprKind::Array(elems) => {
            for elem in elems {
                if let Some(ref k) = elem.key {
                    collect_expr_variables(k, out);
                }
                collect_expr_variables(&elem.value, out);
            }
        }
        ExprKind::ArrayIndex { array, index } => {
            collect_expr_variables(array, out);
            if let Some(idx) = index {
                collect_expr_variables(idx, out);
            }
        }
        ExprKind::ArrowFunction { params, body, .. } => {
            let mut sub_vars = Vec::new();
            collect_expr_variables(body, &mut sub_vars);
            let local_params: HashSet<String> =
                params.iter().map(|p| normalize_var_name(p.name.name)).collect();
            for v in sub_vars {
                if !local_params.contains(&v) {
                    out.push(v);
                }
            }
        }
        ExprKind::Closure { is_static, uses, .. } => {
            if !*is_static {
                out.push("$this".to_string());
            }
            for u in uses {
                out.push(normalize_var_name(u.var.name));
            }
        }
        ExprKind::Match { condition, arms } => {
            collect_expr_variables(condition, out);
            for arm in arms {
                for pat in &arm.patterns {
                    collect_expr_variables(pat, out);
                }
                collect_expr_variables(&arm.body, out);
            }
        }
        ExprKind::New { class, args } => {
            collect_expr_variables(class, out);
            for arg in args {
                collect_expr_variables(&arg.value, out);
            }
        }
        ExprKind::AnonymousClass { args, .. } => {
            for arg in args {
                collect_expr_variables(&arg.value, out);
            }
        }
        ExprKind::Yield { key, value, .. } => {
            if let Some(k) = key {
                collect_expr_variables(k, out);
            }
            if let Some(v) = value {
                collect_expr_variables(v, out);
            }
        }
        ExprKind::Isset { lowered, .. } => {
            collect_expr_variables(lowered, out);
        }
        ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::StaticPropertyFetch { .. }
        | ExprKind::ClassConstFetch { .. }
        | ExprKind::List(_) => {}
    }
}

/// AST visitor scanner to determine if an expression or closure body references `$this`.
struct ThisUsageScanner {
    found: bool,
}

impl<'s> AstVisitor<'s> for ThisUsageScanner {
    fn visit_expr(&mut self, expr: &Expr<'s>) {
        if self.found {
            return;
        }
        match &expr.kind {
            ExprKind::Variable(v) => {
                if v.name.eq_ignore_ascii_case("this") || v.name.eq_ignore_ascii_case("$this") {
                    self.found = true;
                    return;
                }
            }
            // Static closures and anonymous classes cannot capture or use outer $this
            ExprKind::Closure { is_static: true, .. } | ExprKind::AnonymousClass { .. } => return,
            _ => {}
        }
        walk_expr(self, expr);
    }
}

/// Inspect an anonymous closure body to check if `$this` is actually referenced.
pub fn closure_body_uses_this(body: &[Stmt<'_>]) -> bool {
    let mut scanner = ThisUsageScanner { found: false };
    for s in body {
        scanner.visit_stmt(s);
        if scanner.found {
            return true;
        }
    }
    false
}

/// Inspect an expression (such as an arrow function body) to check if `$this` is referenced.
pub fn expr_uses_this(expr: &Expr<'_>) -> bool {
    let mut scanner = ThisUsageScanner { found: false };
    scanner.visit_expr(expr);
    scanner.found
}

/// AST visitor that collects variable names referenced inside a closure body
/// (excluding nested functions/classes).
struct ClosureVarScanner {
    vars: Vec<String>,
}

impl<'s> AstVisitor<'s> for ClosureVarScanner {
    fn visit_stmt(&mut self, stmt: &Stmt<'s>) {
        match &stmt.kind {
            StmtKind::FunctionDecl(_) | StmtKind::ClassDecl(_) => return,
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr<'s>) {
        match &expr.kind {
            ExprKind::Variable(v) => {
                let norm = normalize_var_name(v.name);
                if !self.vars.contains(&norm) {
                    self.vars.push(norm);
                }
            }
            ExprKind::AnonymousClass { .. } => return,
            _ => walk_expr(self, expr),
        }
    }
}

fn collect_closure_body_variables(body: &[Stmt<'_>]) -> Vec<String> {
    let mut scanner = ClosureVarScanner { vars: Vec::new() };
    for s in body {
        scanner.visit_stmt(s);
    }
    scanner.vars
}

