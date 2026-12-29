//! # Cranelift JIT Code Generator
//!
//! Lowers RHP bytecode chunks and hot loops into Cranelift intermediate representation (IR)
//! and compiles them into native executable machine code.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlagsData};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use crate::ast::expr::BinaryOp;
use crate::ast::types::CastType;
use crate::ir::opcode::{BytecodeChunk, Constant, IrUnaryOp, OpCode};
use crate::jit::config::JitConfig;
use crate::jit::runtime::{NativeSlot, TAG_INT};

/// Error types emitted during JIT compilation.
#[derive(Debug, thiserror::Error)]
pub enum JitError {
    #[error("Cranelift codegen error: {0}")]
    Codegen(String),
    #[error("Cranelift module error: {0}")]
    Module(String),
    #[error("Unsupported opcode for JIT: {0:?}")]
    UnsupportedOpcode(OpCode),
    #[error("JIT target configuration error: {0}")]
    Target(String),
    #[error("Loop too small or invalid: header {header}, backedge {backedge}")]
    InvalidLoop { header: u32, backedge: u32 },
}

/// Function pointer type for compiled hot loops:
/// `unsafe extern "C" fn(slots: *mut NativeSlot) -> u32`
/// Returns the instruction pointer `target_ip` where VM execution resumes.
pub type CompiledLoopFn = unsafe extern "C" fn(*mut NativeSlot) -> u32;

/// Function pointer type for compiled functions:
/// `unsafe extern "C" fn(slots: *mut NativeSlot) -> u32`
/// Sets return value in `slots[0]` and returns `0xFFFFFFFF` on successful return.
pub type CompiledFunctionFn = unsafe extern "C" fn(*mut NativeSlot) -> u32;

/// Cranelift-backed JIT compiler capable of compiling bytecode chunks and hot loops.
pub struct JitCompiler {
    module: JITModule,
    builder_context: FunctionBuilderContext,
}

impl JitCompiler {
    /// Initialize a new [`JitCompiler`] with host ISA settings and optimization flags.
    pub fn new(config: &JitConfig) -> Result<Self, JitError> {
        let mut flag_builder = settings::builder();
        flag_builder
            .set("use_colocated_libcalls", "false")
            .map_err(|e| JitError::Target(e.to_string()))?;
        flag_builder
            .set("is_pic", "false")
            .map_err(|e| JitError::Target(e.to_string()))?;

        let opt_str = match config.opt_level {
            0 => "none",
            1 => "speed",
            _ => "speed_and_size",
        };
        flag_builder
            .set("opt_level", opt_str)
            .map_err(|e| JitError::Target(e.to_string()))?;

        let isa_builder = cranelift_native::builder()
            .map_err(|e| JitError::Target(format!("Host ISA detection failed: {}", e)))?;
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .map_err(|e| JitError::Target(e.to_string()))?;

        let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        builder.symbol(
            "rhp_jit_array_push_int",
            crate::jit::runtime::rhp_jit_array_push_int as *const u8,
        );
        builder.symbol(
            "rhp_jit_array_len",
            crate::jit::runtime::rhp_jit_array_len as *const u8,
        );
        builder.symbol(
            "rhp_jit_array_get_int",
            crate::jit::runtime::rhp_jit_array_get_int as *const u8,
        );
        builder.symbol(
            "rhp_jit_array_set_int",
            crate::jit::runtime::rhp_jit_array_set_int as *const u8,
        );
        let module = JITModule::new(builder);

        Ok(Self {
            module,
            builder_context: FunctionBuilderContext::new(),
        })
    }

    /// Check whether a bytecode range contains only JIT-compilable instructions.
    pub fn can_compile_range(chunk: &BytecodeChunk, start: usize, end: usize) -> bool {
        let instrs = &chunk.instructions[start..=end.min(chunk.instructions.len().saturating_sub(1))];
        for op in instrs {
            match op {
                OpCode::LoadNull { .. }
                | OpCode::LoadBool { .. }
                | OpCode::LoadInt { .. }
                | OpCode::LoadFloat { .. }
                | OpCode::Move { .. }
                | OpCode::Unary { .. }
                | OpCode::Binary { .. }
                | OpCode::IntAdd { .. }
                | OpCode::IntSub { .. }
                | OpCode::IntMul { .. }
                | OpCode::IntMod { .. }
                | OpCode::IntLt { .. }
                | OpCode::IntLe { .. }
                | OpCode::IntGt { .. }
                | OpCode::IntGe { .. }
                | OpCode::IntEq { .. }
                | OpCode::IntNe { .. }
                | OpCode::IncDec { .. }
                | OpCode::Cast { .. }
                | OpCode::AssertType { .. }
                | OpCode::AssertContract { .. }
                | OpCode::ArrayPush { .. }
                | OpCode::ArrayGet { .. }
                | OpCode::ArraySet { .. }
                | OpCode::Jump { .. }
                | OpCode::JumpIfTrue { .. }
                | OpCode::JumpIfFalse { .. }
                | OpCode::Return { .. } => {}
                OpCode::LoadConst { const_id, .. } => {
                    if let Some(c) = chunk.get_constant(*const_id) {
                        match c {
                            Constant::Int(_) | Constant::Bool(_) | Constant::Null => {}
                            _ => return false,
                        }
                    } else {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        true
    }

    /// Helper to store modified scalar variables back into NativeSlot array and return the exit instruction pointer.
    fn emit_exit(
        builder: &mut FunctionBuilder,
        slots_ptr: cranelift_codegen::ir::Value,
        vars: &[Variable],
        written_regs: &[bool],
        exit_ip: u32,
    ) {
        let slot_size = std::mem::size_of::<NativeSlot>() as i32;
        let tag_offset = 16i32;
        let int_tag = builder.ins().iconst(types::I64, TAG_INT);

        let flags = MemFlagsData::trusted();
        for (i, &var) in vars.iter().enumerate() {
            if !written_regs.get(i).copied().unwrap_or(false) {
                continue;
            }
            let val = builder.use_var(var);
            let offset = (i as i32) * slot_size;
            builder.ins().store(flags, val, slots_ptr, offset);
            builder
                .ins()
                .store(flags, int_tag, slots_ptr, offset + tag_offset);
        }
        let ret_code = builder.ins().iconst(types::I32, exit_ip as i64);
        builder.ins().return_(&[ret_code]);
    }

    /// Compile a hot execution loop bounded between `header_ip` and `backedge_ip`.
    pub fn compile_loop(
        &mut self,
        name: &str,
        chunk: &BytecodeChunk,
        header_ip: u32,
        backedge_ip: u32,
    ) -> Result<CompiledLoopFn, JitError> {
        let header = header_ip as usize;
        let backedge = backedge_ip as usize;
        if header > backedge || backedge >= chunk.instructions.len() {
            return Err(JitError::InvalidLoop {
                header: header_ip,
                backedge: backedge_ip,
            });
        }

        if !Self::can_compile_range(chunk, header, backedge) {
            return Err(JitError::UnsupportedOpcode(chunk.instructions[header]));
        }

        let mut ctx = self.module.make_context();
        let ptr_type = self.module.target_config().pointer_type();

        // Signature: (slots: *mut NativeSlot) -> u32
        ctx.func.signature.params.push(AbiParam::new(ptr_type));
        ctx.func.signature.returns.push(AbiParam::new(types::I32));

        let func_id = self
            .module
            .declare_function(name, Linkage::Export, &ctx.func.signature)
            .map_err(|e| JitError::Module(e.to_string()))?;

        let num_regs = chunk.num_registers as usize;
        let mut written_regs = vec![false; num_regs];
        for ip in header..=backedge {
            match chunk.instructions[ip] {
                OpCode::LoadNull { dst }
                | OpCode::LoadBool { dst, .. }
                | OpCode::LoadInt { dst, .. }
                | OpCode::LoadFloat { dst, .. }
                | OpCode::LoadConst { dst, .. }
                | OpCode::Move { dst, .. }
                | OpCode::Unary { dst, .. }
                | OpCode::Binary { dst, .. }
                | OpCode::IntAdd { dst, .. }
                | OpCode::IntSub { dst, .. }
                | OpCode::IntMul { dst, .. }
                | OpCode::IntMod { dst, .. }
                | OpCode::IntLt { dst, .. }
                | OpCode::IntLe { dst, .. }
                | OpCode::IntGt { dst, .. }
                | OpCode::IntGe { dst, .. }
                | OpCode::IntEq { dst, .. }
                | OpCode::IntNe { dst, .. }
                | OpCode::IncDec { dst, .. }
                | OpCode::Cast { dst, .. }
                | OpCode::ArrayGet { dst, .. } => {
                    if dst.index() < num_regs {
                        written_regs[dst.index()] = true;
                    }
                }
                OpCode::Return { .. } => {
                    if !written_regs.is_empty() {
                        written_regs[0] = true;
                    }
                }
                _ => {}
            }
        }

        let mut push_sig = self.module.make_signature();
        push_sig.params.push(AbiParam::new(types::I32));
        push_sig.params.push(AbiParam::new(types::I64));
        let push_ext_id = self
            .module
            .declare_function("rhp_jit_array_push_int", Linkage::Import, &push_sig)
            .map_err(|e| JitError::Module(e.to_string()))?;

        let ptr_type = self.module.target_config().pointer_type();
        let mut get_sig = self.module.make_signature();
        get_sig.params.push(AbiParam::new(types::I32));
        get_sig.params.push(AbiParam::new(types::I64));
        get_sig.params.push(AbiParam::new(ptr_type));
        get_sig.returns.push(AbiParam::new(types::I64));
        let get_ext_id = self
            .module
            .declare_function("rhp_jit_array_get_int", Linkage::Import, &get_sig)
            .map_err(|e| JitError::Module(e.to_string()))?;

        let mut set_sig = self.module.make_signature();
        set_sig.params.push(AbiParam::new(types::I32));
        set_sig.params.push(AbiParam::new(types::I64));
        set_sig.params.push(AbiParam::new(types::I64));
        set_sig.returns.push(AbiParam::new(types::I64));
        let set_ext_id = self
            .module
            .declare_function("rhp_jit_array_set_int", Linkage::Import, &set_sig)
            .map_err(|e| JitError::Module(e.to_string()))?;

        let mut builder = FunctionBuilder::new(&mut ctx.func, &mut self.builder_context);
        let push_fn_ref = self.module.declare_func_in_func(push_ext_id, &mut builder.func);
        let get_fn_ref = self.module.declare_func_in_func(get_ext_id, &mut builder.func);
        let set_fn_ref = self.module.declare_func_in_func(set_ext_id, &mut builder.func);
        let ok_stack_slot = builder.create_sized_stack_slot(
            cranelift_codegen::ir::StackSlotData::new(
                cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
                8,
                3,
            ),
        );

        let mut vars = Vec::with_capacity(num_regs);
        for _ in 0..num_regs {
            let var = builder.declare_var(types::I64);
            vars.push(var);
        }

        let entry_block = builder.create_block();
        builder.append_block_params_for_function_params(entry_block);

        // Blocks for instructions in the loop
        let mut inst_blocks = Vec::with_capacity(backedge - header + 1);
        for _ in header..=backedge {
            inst_blocks.push(builder.create_block());
        }

        let tick_counter_var = builder.declare_var(types::I64);

        // Build Entry Block: Load registers from slots into Cranelift variables
        builder.switch_to_block(entry_block);
        let slots_ptr = builder.block_params(entry_block)[0];
        let slot_size = std::mem::size_of::<NativeSlot>() as i32;
        let flags = MemFlagsData::trusted();
        for i in 0..num_regs {
            let offset = (i as i32) * slot_size;
            let val = builder
                .ins()
                .load(types::I64, flags, slots_ptr, offset);
            builder.def_var(vars[i], val);
        }
        let init_ticks = builder.ins().iconst(types::I64, 10_000);
        builder.def_var(tick_counter_var, init_ticks);
        builder.ins().jump(inst_blocks[0], &[]);

        // Build each instruction in the loop
        for (idx, ip) in (header..=backedge).enumerate() {
            let curr_block = inst_blocks[idx];
            let next_block = if idx + 1 < inst_blocks.len() {
                Some(inst_blocks[idx + 1])
            } else {
                None
            };

            builder.switch_to_block(curr_block);
            let op = match chunk.instructions[ip] {
                OpCode::IntAdd { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::Add, lhs, rhs },
                OpCode::IntSub { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::Sub, lhs, rhs },
                OpCode::IntMul { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::Mul, lhs, rhs },
                OpCode::IntMod { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::Mod, lhs, rhs },
                OpCode::IntLt { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::Lt, lhs, rhs },
                OpCode::IntLe { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::LtEq, lhs, rhs },
                OpCode::IntGt { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::Gt, lhs, rhs },
                OpCode::IntGe { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::GtEq, lhs, rhs },
                OpCode::IntEq { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::Eq, lhs, rhs },
                OpCode::IntNe { dst, lhs, rhs } => OpCode::Binary { dst, op: BinaryOp::NotEq, lhs, rhs },
                other => other,
            };

            match op {
                OpCode::LoadNull { dst } => {
                    let zero = builder.ins().iconst(types::I64, 0);
                    builder.def_var(vars[dst.index()], zero);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::LoadBool { dst, value } => {
                    let v = builder.ins().iconst(types::I64, if value { 1 } else { 0 });
                    builder.def_var(vars[dst.index()], v);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::LoadInt { dst, value } => {
                    let v = builder.ins().iconst(types::I64, value as i64);
                    builder.def_var(vars[dst.index()], v);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::LoadFloat { dst, bits } => {
                    let v = builder.ins().iconst(types::I64, bits as i64);
                    builder.def_var(vars[dst.index()], v);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::LoadConst { dst, const_id } => {
                    let raw_val = match chunk.get_constant(const_id) {
                        Some(Constant::Int(n)) => *n,
                        Some(Constant::Bool(b)) => if *b { 1 } else { 0 },
                        _ => 0,
                    };
                    let v = builder.ins().iconst(types::I64, raw_val);
                    builder.def_var(vars[dst.index()], v);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::Move { dst, src } => {
                    let v = builder.use_var(vars[src.index()]);
                    builder.def_var(vars[dst.index()], v);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::IncDec { dst, src, is_inc } => {
                    let v = builder.use_var(vars[src.index()]);
                    let delta = if is_inc { 1 } else { -1 };
                    let updated = builder.ins().iadd_imm_s(v, delta);
                    builder.def_var(vars[dst.index()], updated);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::Unary { dst, op: uop, src } => {
                    let operand = builder.use_var(vars[src.index()]);
                    let res = match uop {
                        IrUnaryOp::Neg => builder.ins().ineg(operand),
                        IrUnaryOp::BitNot => builder.ins().bnot(operand),
                        IrUnaryOp::Not => {
                            let is_zero = builder.ins().icmp_imm_s(IntCC::Equal, operand, 0);
                            builder.ins().uextend(types::I64, is_zero)
                        }
                        IrUnaryOp::Plus | IrUnaryOp::Silence => operand,
                    };
                    builder.def_var(vars[dst.index()], res);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::Binary {
                    dst,
                    op: bop,
                    lhs,
                    rhs,
                } => {
                    let left = builder.use_var(vars[lhs.index()]);
                    let right = builder.use_var(vars[rhs.index()]);
                    let res = match bop {
                        BinaryOp::Add => builder.ins().iadd(left, right),
                        BinaryOp::Sub => builder.ins().isub(left, right),
                        BinaryOp::Mul => builder.ins().imul(left, right),
                        BinaryOp::Div => builder.ins().sdiv(left, right),
                        BinaryOp::Mod => builder.ins().srem(left, right),
                        BinaryOp::BitAnd => builder.ins().band(left, right),
                        BinaryOp::BitOr => builder.ins().bor(left, right),
                        BinaryOp::BitXor => builder.ins().bxor(left, right),
                        BinaryOp::Shl => builder.ins().ishl(left, right),
                        BinaryOp::Shr => builder.ins().sshr(left, right),
                        BinaryOp::Lt => {
                            let cmp = builder.ins().icmp(IntCC::SignedLessThan, left, right);
                            builder.ins().uextend(types::I64, cmp)
                        }
                        BinaryOp::LtEq => {
                            let cmp =
                                builder.ins().icmp(IntCC::SignedLessThanOrEqual, left, right);
                            builder.ins().uextend(types::I64, cmp)
                        }
                        BinaryOp::Gt => {
                            let cmp =
                                builder.ins().icmp(IntCC::SignedGreaterThan, left, right);
                            builder.ins().uextend(types::I64, cmp)
                        }
                        BinaryOp::GtEq => {
                            let cmp = builder
                                .ins()
                                .icmp(IntCC::SignedGreaterThanOrEqual, left, right);
                            builder.ins().uextend(types::I64, cmp)
                        }
                        BinaryOp::Eq | BinaryOp::Identical => {
                            let cmp = builder.ins().icmp(IntCC::Equal, left, right);
                            builder.ins().uextend(types::I64, cmp)
                        }
                        BinaryOp::NotEq | BinaryOp::NotIdentical => {
                            let cmp = builder.ins().icmp(IntCC::NotEqual, left, right);
                            builder.ins().uextend(types::I64, cmp)
                        }
                        _ => left,
                    };
                    builder.def_var(vars[dst.index()], res);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::Jump { target } => {
                    let t = target as usize;
                    if t >= header && t <= backedge {
                        if t <= ip {
                            let curr_ticks = builder.use_var(tick_counter_var);
                            let next_ticks = builder.ins().iadd_imm_s(curr_ticks, -1);
                            builder.def_var(tick_counter_var, next_ticks);
                            let is_zero = builder.ins().icmp_imm_s(IntCC::Equal, next_ticks, 0);

                            let yield_blk = builder.create_block();
                            let cont_blk = builder.create_block();
                            builder.ins().brif(is_zero, yield_blk, &[], cont_blk, &[]);

                            builder.switch_to_block(yield_blk);
                            Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, target);

                            builder.switch_to_block(cont_blk);
                            builder.ins().jump(inst_blocks[t - header], &[]);
                        } else {
                            builder.ins().jump(inst_blocks[t - header], &[]);
                        }
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, target);
                    }
                }
                OpCode::JumpIfTrue { cond, target } => {
                    let c = builder.use_var(vars[cond.index()]);
                    let is_true = builder.ins().icmp_imm_s(IntCC::NotEqual, c, 0);
                    let t = target as usize;
                    if t >= header && t <= backedge {
                        let target_blk = inst_blocks[t - header];
                        if let Some(next) = next_block {
                            if t <= ip {
                                let check_b = builder.create_block();
                                builder.ins().brif(is_true, check_b, &[], next, &[]);

                                builder.switch_to_block(check_b);
                                let curr_ticks = builder.use_var(tick_counter_var);
                                let next_ticks = builder.ins().iadd_imm_s(curr_ticks, -1);
                                builder.def_var(tick_counter_var, next_ticks);
                                let is_zero = builder.ins().icmp_imm_s(IntCC::Equal, next_ticks, 0);

                                let yield_blk = builder.create_block();
                                builder.ins().brif(is_zero, yield_blk, &[], target_blk, &[]);

                                builder.switch_to_block(yield_blk);
                                Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, target);
                            } else {
                                builder.ins().brif(is_true, target_blk, &[], next, &[]);
                            }
                        } else {
                            let fall_b = builder.create_block();
                            if t <= ip {
                                let check_b = builder.create_block();
                                builder.ins().brif(is_true, check_b, &[], fall_b, &[]);

                                builder.switch_to_block(check_b);
                                let curr_ticks = builder.use_var(tick_counter_var);
                                let next_ticks = builder.ins().iadd_imm_s(curr_ticks, -1);
                                builder.def_var(tick_counter_var, next_ticks);
                                let is_zero = builder.ins().icmp_imm_s(IntCC::Equal, next_ticks, 0);

                                let yield_blk = builder.create_block();
                                builder.ins().brif(is_zero, yield_blk, &[], target_blk, &[]);

                                builder.switch_to_block(yield_blk);
                                Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, target);
                            } else {
                                builder.ins().brif(is_true, target_blk, &[], fall_b, &[]);
                            }
                            builder.switch_to_block(fall_b);
                            Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                        }
                    } else {
                        // Target is outside the loop
                        let out_b = builder.create_block();
                        let fall_b = next_block.unwrap_or_else(|| builder.create_block());
                        builder.ins().brif(is_true, out_b, &[], fall_b, &[]);

                        builder.switch_to_block(out_b);
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, target);

                        if next_block.is_none() {
                            builder.switch_to_block(fall_b);
                            Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                        }
                    }
                }
                OpCode::JumpIfFalse { cond, target } => {
                    let c = builder.use_var(vars[cond.index()]);
                    let is_false = builder.ins().icmp_imm_s(IntCC::Equal, c, 0);
                    let t = target as usize;
                    if t >= header && t <= backedge {
                        let target_blk = inst_blocks[t - header];
                        if let Some(next) = next_block {
                            if t <= ip {
                                let check_b = builder.create_block();
                                builder.ins().brif(is_false, check_b, &[], next, &[]);

                                builder.switch_to_block(check_b);
                                let curr_ticks = builder.use_var(tick_counter_var);
                                let next_ticks = builder.ins().iadd_imm_s(curr_ticks, -1);
                                builder.def_var(tick_counter_var, next_ticks);
                                let is_zero = builder.ins().icmp_imm_s(IntCC::Equal, next_ticks, 0);

                                let yield_blk = builder.create_block();
                                builder.ins().brif(is_zero, yield_blk, &[], target_blk, &[]);

                                builder.switch_to_block(yield_blk);
                                Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, target);
                            } else {
                                builder.ins().brif(is_false, target_blk, &[], next, &[]);
                            }
                        } else {
                            let fall_b = builder.create_block();
                            if t <= ip {
                                let check_b = builder.create_block();
                                builder.ins().brif(is_false, check_b, &[], fall_b, &[]);

                                builder.switch_to_block(check_b);
                                let curr_ticks = builder.use_var(tick_counter_var);
                                let next_ticks = builder.ins().iadd_imm_s(curr_ticks, -1);
                                builder.def_var(tick_counter_var, next_ticks);
                                let is_zero = builder.ins().icmp_imm_s(IntCC::Equal, next_ticks, 0);

                                let yield_blk = builder.create_block();
                                builder.ins().brif(is_zero, yield_blk, &[], target_blk, &[]);

                                builder.switch_to_block(yield_blk);
                                Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, target);
                            } else {
                                builder.ins().brif(is_false, target_blk, &[], fall_b, &[]);
                            }
                            builder.switch_to_block(fall_b);
                            Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                        }
                    } else {
                        // Target is outside the loop (common loop exit condition!)
                        let out_b = builder.create_block();
                        let fall_b = next_block.unwrap_or_else(|| builder.create_block());
                        builder.ins().brif(is_false, out_b, &[], fall_b, &[]);

                        builder.switch_to_block(out_b);
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, target);

                        if next_block.is_none() {
                            builder.switch_to_block(fall_b);
                            Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                        }
                    }
                }
                OpCode::AssertType { .. } | OpCode::AssertContract { .. } => {
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::Cast { dst, kind, src } => {
                    let v = builder.use_var(vars[src.index()]);
                    match kind {
                        CastType::Int => builder.def_var(vars[dst.index()], v),
                        CastType::Bool => {
                            let b = builder.ins().icmp_imm_s(IntCC::NotEqual, v, 0);
                            let ext = builder.ins().uextend(types::I64, b);
                            builder.def_var(vars[dst.index()], ext);
                        }
                        _ => builder.def_var(vars[dst.index()], v),
                    }
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::ArrayPush { array, value } => {
                    let reg_const = builder.ins().iconst(types::I32, array.index() as i64);
                    let val = builder.use_var(vars[value.index()]);
                    builder.ins().call(push_fn_ref, &[reg_const, val]);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }
                }
                OpCode::ArrayGet { dst, array, index } => {
                    let reg_const = builder.ins().iconst(types::I32, array.index() as i64);
                    let idx_val = builder.use_var(vars[index.index()]);
                    let ok_ptr = builder.ins().stack_addr(ptr_type, ok_stack_slot, 0);
                    let call_inst = builder
                        .ins()
                        .call(get_fn_ref, &[reg_const, idx_val, ok_ptr]);
                    let elem_val = builder.inst_results(call_inst)[0];
                    let ok_val = builder.ins().load(types::I64, flags, ok_ptr, 0);
                    let zero = builder.ins().iconst(types::I64, 0);
                    let is_ok = builder.ins().icmp(IntCC::NotEqual, ok_val, zero);

                    let ok_block = builder.create_block();
                    let bail_block = builder.create_block();
                    builder.ins().brif(is_ok, ok_block, &[], bail_block, &[]);

                    builder.switch_to_block(ok_block);
                    builder.def_var(vars[dst.index()], elem_val);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }

                    builder.switch_to_block(bail_block);
                    Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, ip as u32);
                }
                OpCode::ArraySet { array, key, value } => {
                    let reg_const = builder.ins().iconst(types::I32, array.index() as i64);
                    let idx_val = builder.use_var(vars[key.index()]);
                    let elem_val = builder.use_var(vars[value.index()]);
                    let call_inst = builder
                        .ins()
                        .call(set_fn_ref, &[reg_const, idx_val, elem_val]);
                    let ok_val = builder.inst_results(call_inst)[0];
                    let zero = builder.ins().iconst(types::I64, 0);
                    let is_ok = builder.ins().icmp(IntCC::NotEqual, ok_val, zero);

                    let ok_block = builder.create_block();
                    let bail_block = builder.create_block();
                    builder.ins().brif(is_ok, ok_block, &[], bail_block, &[]);

                    builder.switch_to_block(ok_block);
                    if let Some(next) = next_block {
                        builder.ins().jump(next, &[]);
                    } else {
                        Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, (ip + 1) as u32);
                    }

                    builder.switch_to_block(bail_block);
                    Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, ip as u32);
                }
                OpCode::Return { value } => {
                    if let Some(r) = value {
                        let ret_val = builder.use_var(vars[r.index()]);
                        builder.def_var(vars[0], ret_val);
                    }
                    Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, 0xFFFF_FFFFu32);
                }
                _ => {
                    // Bail out to VM interpreter at current IP
                    Self::emit_exit(&mut builder, slots_ptr, &vars, &written_regs, ip as u32);
                }
            }
        }

        builder.seal_all_blocks();
        builder.finalize(self.module.target_config());

        self.module
            .define_function(func_id, &mut ctx)
            .map_err(|e| JitError::Module(e.to_string()))?;
        self.module.clear_context(&mut ctx);
        self.module
            .finalize_definitions()
            .map_err(|e| JitError::Module(e.to_string()))?;

        let code_ptr = self.module.get_finalized_function(func_id);
        let compiled_fn: CompiledLoopFn = unsafe { std::mem::transmute(code_ptr) };
        Ok(compiled_fn)
    }

    /// Compile a whole function into native machine code.
    pub fn compile_function(
        &mut self,
        name: &str,
        chunk: &BytecodeChunk,
    ) -> Result<CompiledFunctionFn, JitError> {
        let len = chunk.instructions.len();
        if len == 0 {
            return Err(JitError::Codegen("Empty bytecode chunk".into()));
        }
        let backedge_ip = (len - 1) as u32;
        self.compile_loop(name, chunk, 0, backedge_ip)
    }

    /// Compile a pure non-capturing closure into a native Cranelift machine-code function pointer.
    /// Pure non-capturing closures require zero environment allocation (`env = null`).
    pub fn compile_pure_closure(
        &mut self,
        name: &str,
        chunk: &BytecodeChunk,
    ) -> Result<CompiledFunctionFn, JitError> {
        self.compile_function(name, chunk)
    }
}

/// Byte-offset layout of a single primitive field inside a JIT-packed struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedFieldLayout {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub align: u32,
    pub ty: crate::type_system::types::RhpType,
}

/// Packed C-ABI-compatible memory layout for structs whose fields are all known primitives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedStructLayout {
    pub size: u32,
    pub align: u32,
    pub fields: Vec<PackedFieldLayout>,
}

/// Compute a packed byte-offset layout for a `CompiledStruct` if all fields are known primitives
/// (`int`, `float`, `bool`, `rune`). Returns `None` if any field requires heap/RC storage.
pub fn compute_packed_struct_layout(s: &crate::ir::CompiledStruct) -> Option<PackedStructLayout> {
    use crate::type_system::types::RhpType;
    let mut offset: u32 = 0;
    let mut max_align: u32 = 1;
    let mut fields = Vec::with_capacity(s.fields.len());

    for f in &s.fields {
        let (size, align) = match &f.ty {
            RhpType::Int | RhpType::Float => (8, 8),
            RhpType::Rune => (4, 4),
            RhpType::Bool => (1, 1),
            _ => return None,
        };
        max_align = max_align.max(align);
        let rem = offset % align;
        if rem != 0 {
            offset += align - rem;
        }
        fields.push(PackedFieldLayout {
            name: f.name.clone(),
            offset,
            size,
            align,
            ty: f.ty.clone(),
        });
        offset += size;
    }

    let rem = offset % max_align;
    if rem != 0 {
        offset += max_align - rem;
    }

    Some(PackedStructLayout {
        size: offset,
        align: max_align,
        fields,
    })
}

#[cfg(test)]
mod struct_layout_tests {
    use super::*;
    use crate::ir::{CompiledStruct, CompiledStructField};
    use crate::lexer::span::Span;
    use crate::type_system::types::RhpType;
    use crate::collections::FxHashMap as HashMap;

    #[test]
    fn packed_layout_computes_offsets_for_primitives_and_rejects_heap_types() {
        let prim = CompiledStruct {
            id: 0,
            name: "Point".to_string(),
            fields: vec![
                CompiledStructField {
                    name: "flag".to_string(),
                    ty: RhpType::Bool,
                    is_optional: false,
                    slot_index: 0,
                },
                CompiledStructField {
                    name: "x".to_string(),
                    ty: RhpType::Int,
                    is_optional: false,
                    slot_index: 1,
                },
                CompiledStructField {
                    name: "y".to_string(),
                    ty: RhpType::Float,
                    is_optional: false,
                    slot_index: 2,
                },
            ],
            field_indices: HashMap::default(),
            span: Span::default(),
        };
        let layout = compute_packed_struct_layout(&prim).expect("primitive struct should pack");
        assert_eq!(layout.align, 8);
        assert_eq!(layout.fields[0].offset, 0);
        assert_eq!(layout.fields[1].offset, 8);
        assert_eq!(layout.fields[2].offset, 16);
        assert_eq!(layout.size, 24);

        let non_prim = CompiledStruct {
            id: 1,
            name: "Named".to_string(),
            fields: vec![CompiledStructField {
                name: "name".to_string(),
                ty: RhpType::String,
                is_optional: false,
                slot_index: 0,
            }],
            field_indices: HashMap::default(),
            span: Span::default(),
        };
        assert!(compute_packed_struct_layout(&non_prim).is_none());
    }
}

#[cfg(test)]
mod array_loop_tests {
    use super::*;
    use crate::ir::opcode::{BytecodeChunk, Reg};
    use crate::jit::runtime::{set_current_jit_regs, NativeFrame};
    use crate::vm::PhpValue;

    #[test]
    fn jit_compiles_array_get_and_set_int_loop_and_bails_on_non_int() {
        let mut chunk = BytecodeChunk::new();
        chunk.num_registers = 5; // r0=arr, r1=idx, r2=len(3), r3=elem, r4=cond/one
        let r_arr = Reg::new(0);
        let r_idx = Reg::new(1);
        let r_len = Reg::new(2);
        let r_elem = Reg::new(3);
        let r_tmp = Reg::new(4);

        // ip 0: cond = idx < len
        chunk.instructions.push(OpCode::Binary {
            dst: r_tmp,
            op: BinaryOp::Lt,
            lhs: r_idx,
            rhs: r_len,
        });
        // ip 1: if !cond jump to exit (ip 8)
        chunk.instructions.push(OpCode::JumpIfFalse {
            cond: r_tmp,
            target: 8,
        });
        // ip 2: elem = arr[idx]
        chunk.instructions.push(OpCode::ArrayGet {
            dst: r_elem,
            array: r_arr,
            index: r_idx,
        });
        // ip 3: tmp = 1
        chunk.instructions.push(OpCode::LoadInt { dst: r_tmp, value: 1 });
        // ip 4: elem = elem + 1
        chunk.instructions.push(OpCode::Binary {
            dst: r_elem,
            op: BinaryOp::Add,
            lhs: r_elem,
            rhs: r_tmp,
        });
        // ip 5: arr[idx] = elem
        chunk.instructions.push(OpCode::ArraySet {
            array: r_arr,
            key: r_idx,
            value: r_elem,
        });
        // ip 6: idx++
        chunk.instructions.push(OpCode::IncDec {
            dst: r_idx,
            src: r_idx,
            is_inc: true,
        });
        // ip 7: jump back to ip 0
        chunk.instructions.push(OpCode::Jump { target: 0 });
        chunk.spans = vec![crate::lexer::span::Span::default(); chunk.instructions.len()];

        assert!(JitCompiler::can_compile_range(&chunk, 0, 7));

        let mut compiler = JitCompiler::new(&JitConfig::default()).expect("JIT init");
        let loop_fn = compiler
            .compile_loop("test_arr_loop", &chunk, 0, 7)
            .expect("JIT compile_loop");

        // 1. Happy path: all ints
        let list_val = PhpValue::list(vec![
            PhpValue::Int(10),
            PhpValue::Int(20),
            PhpValue::Int(30),
        ]);
        let mut regs = vec![
            list_val,
            PhpValue::Int(0),
            PhpValue::Int(3),
            PhpValue::Null,
            PhpValue::Null,
        ];
        let mut frame = NativeFrame::default();
        frame.load_from_registers(&regs);
        set_current_jit_regs(regs.as_mut_ptr());
        // SAFETY: `frame` has 5 slots matching `chunk.register_count` and `CURRENT_JIT_REGS` points to `regs`.
        let exit_ip = unsafe { loop_fn(frame.as_mut_ptr()) };
        set_current_jit_regs(std::ptr::null_mut());
        frame.write_back_to_registers(&mut regs);

        assert_eq!(exit_ip, 8);
        if let PhpValue::List(arr) = &regs[0] {
            let borrowed = arr.borrow();
            assert_eq!(borrowed[0], PhpValue::Int(11));
            assert_eq!(borrowed[1], PhpValue::Int(21));
            assert_eq!(borrowed[2], PhpValue::Int(31));
        } else {
            panic!("expected List");
        }

        // 2. Bailout path: non-int element at index 1 triggers deopt at ip 2
        let mixed_val = PhpValue::list(vec![
            PhpValue::Int(10),
            PhpValue::string("non-int"),
            PhpValue::Int(30),
        ]);
        let mut regs2 = vec![
            mixed_val,
            PhpValue::Int(0),
            PhpValue::Int(3),
            PhpValue::Null,
            PhpValue::Null,
        ];
        frame.load_from_registers(&regs2);
        set_current_jit_regs(regs2.as_mut_ptr());
        // SAFETY: `frame` and `regs2` are valid for the duration of the call.
        let bail_ip = unsafe { loop_fn(frame.as_mut_ptr()) };
        set_current_jit_regs(std::ptr::null_mut());
        assert_eq!(bail_ip, 2);
    }
}

