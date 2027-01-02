//! Function bodies, `loop` and `recur`, and who owns their values.
//!
//! Every function body (defn, its arities, fn, letfn) and every `loop` is a
//! recur target: a block whose phi nodes carry the current values of its
//! bindings. Those values are owned by the target. `recur` computes the new
//! values, releases what the iteration owns (the target's current values and
//! the locals of any `let` between the target and the `recur`), and jumps
//! back. Leaving the target, normally or by an exception, releases the
//! current values once.
//!
//! A function's parameters arrive borrowed from its caller. A function that
//! never recurs leaves them so; one that recurs retains them on entry, so
//! every iteration owns its values in the same way.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use clorus_syntax::ast::FunctionArity;
use clorus_syntax::ast::Hints;
use clorus_syntax::{Expr, Pattern};
use inkwell::basic_block::BasicBlock;
use inkwell::values::{BasicValueEnum, FunctionValue, PhiValue, PointerValue};
use inkwell::AddressSpace;

use super::{CodeGen, Local, LoopContext, Prim, Ty, Want};

/// The compiler state that belongs to the function being compiled. Entering
/// a nested function saves it and starts afresh; leaving restores it.
pub(super) struct FunctionScope<'ctx> {
    variables: HashMap<String, Local<'ctx>>,
    loop_context: Option<LoopContext<'ctx>>,
    owned_locals: Vec<PointerValue<'ctx>>,
    recur_barriers: usize,
    temporaries: Vec<PointerValue<'ctx>>,
    block: Option<BasicBlock<'ctx>>,
}

/// Which entry of a function a body is compiled for.
#[derive(Clone, Copy, PartialEq)]
enum Entry {
    /// The ordinary entry, taking and returning objects.
    Boxed,
    /// A hinted arity's raw entry (see `RawSignature`).
    Raw,
    /// The owned entry (see `last_use`): the first argument's reference is
    /// the function's, released when it returns unless a last read moved it.
    OwnedFirst,
}

/// One arity of a function, as `compile_function_body` compiles it.
#[derive(Clone, Copy)]
pub(super) struct Arity<'e> {
    pub params: &'e [Pattern],
    pub rest_param: Option<&'e String>,
    pub body: &'e Expr,
    pub hints: &'e Hints,
}

impl<'e> Arity<'e> {
    pub(super) fn of(arity: &'e FunctionArity) -> Self {
        Arity { params: &arity.params, rest_param: arity.rest_param.as_ref(), body: &arity.body, hints: &arity.hints }
    }

    /// The locals the arity's parameters bind.
    fn bound_names(&self) -> impl Iterator<Item = String> + 'e {
        self.params
            .iter()
            .flat_map(CodeGen::collect_pattern_names)
            .chain(self.rest_param.cloned())
    }
}

/// An arity as compiled: its function, the call frame its function values
/// use, and its runtime arity.
struct CompiledArity<'ctx> {
    function: FunctionValue<'ctx>,
    call_frame: FunctionValue<'ctx>,
    arity: i32,
}

/// A `letfn` member: its name and its compiled arities.
struct LetfnMember<'ctx> {
    name: String,
    arities: Vec<CompiledArity<'ctx>>,
}

impl<'ctx> CodeGen<'ctx> {
    pub(super) fn enter_function_scope(&mut self) -> FunctionScope<'ctx> {
        FunctionScope {
            variables: std::mem::take(&mut self.variables),
            loop_context: self.loop_context.take(),
            owned_locals: std::mem::take(&mut self.owned_locals),
            recur_barriers: std::mem::take(&mut self.recur_barriers),
            temporaries: std::mem::take(&mut self.temporaries),
            block: self.builder.get_insert_block(),
        }
    }

    pub(super) fn leave_function_scope(&mut self, scope: FunctionScope<'ctx>) {
        self.variables = scope.variables;
        self.loop_context = scope.loop_context;
        self.owned_locals = scope.owned_locals;
        self.recur_barriers = scope.recur_barriers;
        self.temporaries = scope.temporaries;
        if let Some(block) = scope.block {
            self.builder.position_at_end(block);
        }
    }

    /// Compile `arity` as the body of `function`, whose parameters are the
    /// fixed ones, then the rest seq when variadic, then the environment.
    /// `prologue` runs once per call, in the function's own scope, before
    /// the body: given the environment, it binds what the function captures
    /// and returns the values it created, which the function releases when
    /// it returns.
    pub(super) fn compile_function_body(
        &mut self,
        function: FunctionValue<'ctx>,
        arity: Arity<'_>,
        prologue: impl FnOnce(&mut Self, PointerValue<'ctx>) -> Result<Vec<PointerValue<'ctx>>, String>,
    ) -> Result<(), String> {
        let scope = self.enter_function_scope();
        let compiled = self.compile_function_body_in_scope(function, arity, Entry::Boxed, prologue);
        self.leave_function_scope(scope);
        compiled
    }

    /// The owned entry of `arity`, whose ordinary entry is `function`, when
    /// it has one (see `CodeGen::owned_first_param`): the same body, taking
    /// the first argument's reference. `prologue` is as for
    /// `compile_function_body`. Returns the entry's call frame.
    pub(super) fn compile_owned_entry(
        &mut self,
        function: FunctionValue<'ctx>,
        registered: Option<&str>,
        arity: Arity<'_>,
        prologue: impl FnOnce(&mut Self, PointerValue<'ctx>) -> Result<Vec<PointerValue<'ctx>>, String>,
    ) -> Result<Option<FunctionValue<'ctx>>, String> {
        if let Some(name) = registered {
            self.owned_entries.remove(name);
        }
        if !self.owned_first_param(arity) {
            return Ok(None);
        }
        let name = format!("{}__owned", function.get_name().to_str().map_err(|_| "a function name is UTF-8")?);
        let owned = self.add_defined_function(&name, function.get_type());
        // A defined function's owned entry, for direct calls at a last read
        // of the first argument (see `compile_owned_static_call`).
        if let Some(name) = registered {
            self.owned_entries.insert(name.to_string(), owned);
        }
        let scope = self.enter_function_scope();
        let compiled = self.compile_function_body_in_scope(owned, arity, Entry::OwnedFirst, prologue);
        self.leave_function_scope(scope);
        compiled?;
        Ok(Some(self.create_call_frame_adapter(owned, arity.params.len(), arity.rest_param.is_some())?))
    }

    /// Give the function value `function`, just made, the owned entries in
    /// `entries`, by arity index (see `compile_owned_entry`).
    pub(super) fn set_owned_entries(&self, function: PointerValue<'ctx>, entries: &[Option<FunctionValue<'ctx>>]) -> Result<(), String> {
        let set = self.module.get_function("clorus_function_set_owned_entry").ok_or("clorus_function_set_owned_entry not declared")?;
        let i32_type = self.context.i32_type();
        for (index, entry) in entries.iter().enumerate() {
            if let Some(entry) = entry {
                let pointer = entry.as_global_value().as_pointer_value();
                self.builder
                    .build_call(set, &[function.into(), i32_type.const_int(index as u64, false).into(), pointer.into()], "owned_entry")
                    .unwrap();
            }
        }
        Ok(())
    }

    /// Compile `arity` as the body of its raw entry `function` (see
    /// `RawSignature`).
    pub(super) fn compile_raw_function_body(&mut self, function: FunctionValue<'ctx>, arity: Arity<'_>) -> Result<(), String> {
        let scope = self.enter_function_scope();
        let compiled = self.compile_function_body_in_scope(function, arity, Entry::Raw, |_, _| Ok(Vec::new()));
        self.leave_function_scope(scope);
        compiled
    }

    /// Compile `function`, the ordinary entry of an arity whose body is in
    /// its raw entry `raw`: it converts the arguments of primitive
    /// parameters, as `long` and `double` do, calls `raw`, and returns its
    /// value as an object.
    pub(super) fn compile_raw_wrapper(
        &mut self,
        function: FunctionValue<'ctx>,
        raw: FunctionValue<'ctx>,
        signature: &super::primitives::RawSignature,
    ) -> Result<(), String> {
        let scope = self.enter_function_scope();
        let compiled = self.compile_raw_wrapper_in_scope(function, raw, signature);
        self.leave_function_scope(scope);
        compiled
    }

    fn compile_raw_wrapper_in_scope(
        &mut self,
        function: FunctionValue<'ctx>,
        raw: FunctionValue<'ctx>,
        signature: &super::primitives::RawSignature,
    ) -> Result<(), String> {
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);
        let mut call_args: Vec<inkwell::values::BasicMetadataValueEnum<'ctx>> = Vec::new();
        for (i, parameter) in function.get_param_iter().enumerate() {
            let prim = signature.params.get(i).copied().flatten();
            call_args.push(match prim {
                Some(prim) => self.coerce_object(parameter.into_pointer_value(), prim)?.into(),
                None => parameter.into(),
            });
        }
        let returned = self
            .builder
            .build_call(raw, &call_args, "raw")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or("a raw entry returns a value")?;
        let Some(ret) = signature.ret else {
            self.builder.build_return(Some(&returned)).unwrap();
            return Ok(());
        };
        let pair = returned.into_struct_value();
        let exception = self.builder.build_extract_value(pair, 1, "raised").unwrap().into_pointer_value();
        let raised = self.context.append_basic_block(function, "raised");
        let ok = self.context.append_basic_block(function, "returned");
        let none = self.builder.build_is_null(exception, "no_exception").unwrap();
        self.builder.build_conditional_branch(none, ok, raised).unwrap();
        self.builder.position_at_end(raised);
        self.builder.build_return(Some(&exception)).unwrap();
        self.builder.position_at_end(ok);
        let value = self.builder.build_extract_value(pair, 0, "value").unwrap();
        let boxed = self.box_prim(value, ret)?;
        self.builder.build_return(Some(&boxed)).unwrap();
        Ok(())
    }

    /// As the JVM: a call with no stack left for it raises
    /// StackOverflowError (crate `clorus_runtime::stack`), here on entry,
    /// before the function has made or taken anything, so the error
    /// returns to its caller with nothing to release.
    ///
    /// The precise check (a call, reading the thread's limit) runs only
    /// when the stack pointer is in the lowest `STACK_WINDOW` bytes of a
    /// `STACK_BLOCK`-aligned block: a stack that grows by frames smaller
    /// than the window stops in each window it passes, so deep recursion
    /// is checked every block, while a call at a fixed depth pays a mask
    /// and a compare (and the call only when its frame is in a window).
    fn check_stack(&mut self) -> Result<(), String> {
        const STACK_BLOCK: u64 = 64 * 1024;
        const STACK_WINDOW: u64 = 512;
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("stack check outside a function")?;
        let ptr = self.context.ptr_type(AddressSpace::default());
        let i64_type = self.context.i64_type();
        // The frame's address: where on its stack this call is, read with
        // no side effect, so it does not stand in the way of optimizing.
        let frameaddress = inkwell::intrinsics::Intrinsic::find("llvm.frameaddress")
            .and_then(|i| i.get_declaration(&self.module, &[ptr.into()]))
            .ok_or("llvm.frameaddress is unavailable")?;
        let sp = self
            .builder
            .build_call(frameaddress, &[self.context.i32_type().const_zero().into()], "frame")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or("llvm.frameaddress returns a value")?
            .into_pointer_value();
        let sp = self.builder.build_ptr_to_int(sp, i64_type, "sp_int").unwrap();
        let offset = self.builder.build_and(sp, i64_type.const_int(STACK_BLOCK - 1, false), "sp_in_block").unwrap();
        let near = self
            .builder
            .build_int_compare(inkwell::IntPredicate::ULT, offset, i64_type.const_int(STACK_WINDOW, false), "sp_in_window")
            .unwrap();
        let check_bb = self.context.append_basic_block(function, "stack_check");
        let cont_bb = self.context.append_basic_block(function, "stack_ok");
        self.builder.build_conditional_branch(near, check_bb, cont_bb).unwrap();
        self.builder.position_at_end(check_bb);
        let check = self.module.get_function("clorus_stack_check").ok_or("clorus_stack_check not declared")?;
        let raised = self
            .builder
            .build_call(check, &[], "stack_check")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or("clorus_stack_check returns a value")?
            .into_pointer_value();
        self.raise_if_exception(raised);
        self.builder.build_unconditional_branch(cont_bb).unwrap();
        self.builder.position_at_end(cont_bb);
        Ok(())
    }

    fn compile_function_body_in_scope(
        &mut self,
        function: FunctionValue<'ctx>,
        arity: Arity<'_>,
        entry_kind: Entry,
        prologue: impl FnOnce(&mut Self, PointerValue<'ctx>) -> Result<Vec<PointerValue<'ctx>>, String>,
    ) -> Result<(), String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);
        self.check_stack()?;

        let bound = arity.params.len() + usize::from(arity.rest_param.is_some());
        let env = function
            .get_nth_param(bound as u32)
            .ok_or("a compiled function takes its environment last")?
            .into_pointer_value();
        let arguments: Vec<BasicValueEnum<'ctx>> = (0..bound).map(|i| function.get_nth_param(i as u32).unwrap()).collect();
        let patterns: Vec<Pattern> = arity
            .params
            .iter()
            .cloned()
            .chain(arity.rest_param.map(|rest| Pattern::Symbol(rest.clone())))
            .collect();

        // A parameter hinted `^long` or `^double` is a primitive local. The
        // raw entry receives it unboxed; the ordinary entry converts its
        // argument, as `long` or `double` converts it, before anything the
        // function creates.
        let prims: Vec<Option<Prim>> = patterns
            .iter()
            .enumerate()
            .map(|(i, pattern)| match pattern {
                Pattern::Symbol(_) => Self::hinted_prim(arity.hints.param(i)),
                _ => None,
            })
            .collect();
        let mut initial: Vec<BasicValueEnum<'ctx>> = Vec::with_capacity(bound);
        for (argument, prim) in arguments.iter().zip(&prims) {
            initial.push(match (prim, entry_kind) {
                (Some(prim), Entry::Boxed | Entry::OwnedFirst) => self.coerce_object(argument.into_pointer_value(), *prim)?,
                _ => *argument,
            });
        }
        let created = prologue(self, env)?;

        // The recur target: one phi per parameter, the arguments on entry.
        let before_loop = self.builder.get_insert_block().unwrap();
        let loop_start = self.context.append_basic_block(function, "fn_recur_start");
        self.builder.build_unconditional_branch(loop_start).unwrap();
        self.builder.position_at_end(loop_start);
        let mut phi_nodes = Vec::with_capacity(bound);
        for (i, (value, prim)) in initial.iter().zip(&prims).enumerate() {
            let ty = prim.map_or(ptr.into(), |prim| self.prim_type(prim));
            let phi = self.builder.build_phi(ty, &format!("param_{i}")).unwrap();
            phi.add_incoming(&[(value, before_loop)]);
            phi_nodes.push(phi);
        }
        for ((pattern, phi), prim) in patterns.iter().zip(&phi_nodes).zip(&prims) {
            self.bind_loop_local(pattern, phi.as_basic_value(), *prim)?;
        }
        // A parameter hinted `^longs` or `^doubles` is known to be such an
        // array: what it is, checked where it is used, as Clojure casts it.
        for (i, pattern) in patterns.iter().enumerate() {
            if let (Pattern::Symbol(name), Some(element)) = (pattern, Self::array_hint(arity.hints.param(i))) {
                if let Some(local) = self.variables.get_mut(name) {
                    local.array = Some(element);
                }
                self.bind_array_view(name, false);
            }
            // A parameter hinted `^R`, a record or type compiled here, is
            // known to be one: checked where its fields are read.
            let record = arity.hints.param(i).and_then(|tag| self.record_hint(tag));
            if let (Pattern::Symbol(name), Some(record)) = (pattern, record) {
                if let Some(local) = self.variables.get_mut(name) {
                    local.record = Some(record);
                }
            }
        }
        // The owned entry's first parameter is a local the function owns: its
        // last reads move it (see `last_use`), and what is left in its slot
        // is released when the function returns.
        let owned_first = match (entry_kind, patterns.first()) {
            (Entry::OwnedFirst, Some(Pattern::Symbol(name))) => {
                let slot = self.variables.get(name).ok_or("an owned parameter is bound")?.slot;
                Some((slot, self.record_loop_last_uses(name, slot, arity.body)))
            }
            (Entry::OwnedFirst, _) => return Err("an owned entry's first parameter is a symbol".to_string()),
            _ => None,
        };
        let current = Self::object_values(&phi_nodes, &prims);

        // As Clojure: a return hint converts an object body; a primitive
        // body of the other type is an error.
        let ret = Self::hinted_prim(arity.hints.ret.as_deref());
        let body_ty = self.ty(arity.body);
        if let (Some(ret), Ty::Prim(had)) = (ret, body_ty) {
            if had != ret {
                return Err(format!("Mismatched primitive return, expected: {ret}, had: {had}"));
            }
        }

        let unwind = self.push_exception_handler("fn_unwind");
        let recurred = Rc::new(Cell::new(false));
        let function_params = patterns
            .iter()
            .map(|pattern| match pattern {
                Pattern::Symbol(name) => name.clone(),
                _ => String::new(),
            })
            .collect();
        self.loop_context = Some(LoopContext {
            loop_start,
            phi_nodes,
            prims: prims.clone(),
            owned_depth: 0,
            barrier_depth: 0,
            temporaries: 0,
            recurred: recurred.clone(),
            function_params: Some(function_params),
            slots: None,
            virtuals: vec![None; prims.len()],
        });
        let body = match (entry_kind, ret) {
            (Entry::Raw, Some(ret)) => self.compile_raw_return(arity.body, ret, body_ty),
            _ => self.compile_hinted_return(arity.body, ret, body_ty).map(BasicValueEnum::from),
        };
        self.exception_handlers.pop();
        self.loop_context = None;
        if let Some((_, reads)) = &owned_first {
            self.forget_last_uses(reads);
        }
        let result = body?;

        let recurred = recurred.get();
        if recurred && owned_first.is_some() {
            return Err("an owned entry recurs to its function".to_string());
        }
        let owned_slot = owned_first.map(|(slot, _)| slot);
        let owned: Vec<PointerValue<'ctx>> = created
            .iter()
            .copied()
            .chain(if recurred { current.clone() } else { Vec::new() })
            .collect();
        if self.builder.get_insert_block().unwrap().get_terminator().is_none() {
            self.release_all(&owned)?;
            self.release_slot(owned_slot)?;
            self.builder.build_return(Some(&result)).unwrap();
        }

        self.builder.position_at_end(unwind.block);
        let exception = self.builder.build_load(ptr, unwind.slot, "unwinding").unwrap();
        self.release_all(&owned)?;
        self.release_slot(owned_slot)?;
        let exit = self
            .current_exception_target()
            .ok_or("a function returning a value has an exception exit")?;
        self.builder.build_store(exit.slot, exception).unwrap();
        self.builder.build_unconditional_branch(exit.block).unwrap();

        if recurred {
            // The values the function releases on exit are its own then.
            let objects: Vec<PointerValue<'ctx>> = arguments
                .iter()
                .zip(&prims)
                .filter(|(_, prim)| prim.is_none())
                .map(|(argument, _)| argument.into_pointer_value())
                .collect();
            let branch = before_loop.get_terminator().expect("the entry branches to the recur target");
            self.builder.position_before(&branch);
            self.retain_all(&objects)?;
        }
        Ok(())
    }

    /// Compile the body of a raw entry whose return is hinted `ret`, to the
    /// raw value with no exception: `{value, null}`.
    fn compile_raw_return(&mut self, body: &Expr, ret: Prim, body_ty: Ty) -> Result<BasicValueEnum<'ctx>, String> {
        let value = match body_ty {
            Ty::Object => {
                let result = self.compile_expr(body)?;
                self.retain_if_bare_symbol_alias(body, result)?;
                let mark = self.temporaries.len();
                self.hold_temporary(result);
                let raw = self.coerce_object(result, ret)?;
                self.release_arguments(mark)?;
                raw
            }
            _ => self.compile_for_local(body, ret)?,
        };
        let none = self.context.ptr_type(AddressSpace::default()).const_null();
        Ok(self.raw_return(ret, value, none))
    }

    /// Compile a function's `body`, the value it returns, as its return
    /// hint `ret` asks: an object body (of type `body_ty`) is converted to
    /// the hinted number, as Clojure's compiler converts it.
    fn compile_hinted_return(&mut self, body: &Expr, ret: Option<Prim>, body_ty: Ty) -> Result<PointerValue<'ctx>, String> {
        let result = self.compile_expr(body)?;
        self.retain_if_bare_symbol_alias(body, result)?;
        let Some(ret) = ret.filter(|_| body_ty == Ty::Object) else {
            return Ok(result);
        };
        let mark = self.temporaries.len();
        self.hold_temporary(result);
        let raw = self.coerce_object(result, ret)?;
        self.release_arguments(mark)?;
        self.box_prim(raw, ret)
    }

    /// Bind each name in `names` to its value in the closure environment
    /// `env`, an array of captured values in that order, each known to be
    /// what `known` says the local it captures is (see `captured_kinds`).
    pub(super) fn bind_captures(&mut self, env: PointerValue<'ctx>, names: &[String], known: &[Option<super::rust_bridge::Known>]) {
        let ptr = self.context.ptr_type(AddressSpace::default());
        for (i, name) in names.iter().enumerate() {
            let offset = self.context.i64_type().const_int(i as u64, false);
            let element = unsafe { self.builder.build_gep(ptr, env, &[offset], &format!("env_{name}")) }.unwrap();
            let value = self.builder.build_load(ptr, element, &format!("load_{name}")).unwrap();
            let slot = self.create_entry_block_alloca(name);
            self.builder.build_store(slot, value).unwrap();
            self.variables.insert(name.clone(), Local { known: known.get(i).copied().flatten(), ..Local::object(slot) });
        }
    }

    /// What is known of each local in `names` where a closure captures it
    /// (see `Local::known`): a local is never bound again, so the closure's
    /// copy is that kind too; a primitive one is captured boxed, a value of
    /// its kind.
    pub(super) fn captured_kinds(&self, names: &[String]) -> Vec<Option<super::rust_bridge::Known>> {
        names
            .iter()
            .map(|name| {
                let local = self.variables.get(name)?;
                local.known.or_else(|| local.prim.map(|prim| super::rust_bridge::Known::Scalar(prim.into())))
            })
            .collect()
    }

    /// The closure environment of the locals `names`, in that order: an
    /// array of their current values, which the function value constructors
    /// copy and retain. Null when there are none. Primitive locals are boxed
    /// into values pending as temporaries: release them once the function
    /// value is made.
    pub(super) fn capture_environment(&mut self, names: &[String]) -> Result<PointerValue<'ctx>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        if names.is_empty() {
            return Ok(ptr.const_null());
        }
        let array_type = ptr.array_type(names.len() as u32);
        let array = self.entry_alloca(array_type, "env_array");
        let i32_type = self.context.i32_type();
        for (i, name) in names.iter().enumerate() {
            let local = *self
                .variables
                .get(name)
                .ok_or_else(|| format!("Captured variable not found: {name}"))?;
            // A closure captures a primitive local boxed; the box is pending
            // until the function value has copied it.
            let value: inkwell::values::BasicValueEnum<'ctx> = match local.prim {
                Some(prim) => {
                    let raw = self.compile_prim(&Expr::Symbol(name.clone()), prim)?;
                    let boxed = self.box_prim(raw, prim)?;
                    self.hold_temporary(boxed);
                    boxed.into()
                }
                None => {
                    self.materialize(name)?;
                    self.builder.build_load(ptr, local.slot, name).unwrap()
                }
            };
            let indices = [i32_type.const_zero(), i32_type.const_int(i as u64, false)];
            let element = unsafe { self.builder.build_gep(array_type, array, &indices, &format!("env_{name}")) }.unwrap();
            self.builder.build_store(element, value).unwrap();
        }
        Ok(array)
    }

    /// Declare a function, and its call frame, for each of `arities`.
    fn declare_arities(&mut self, name: &str, arities: &[Arity<'_>]) -> Result<Vec<CompiledArity<'ctx>>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        arities
            .iter()
            .map(|arity| {
                let has_rest = arity.rest_param.is_some();
                let parameters = arity.params.len() + usize::from(has_rest) + 1;
                let fn_type = ptr.fn_type(&vec![ptr.into(); parameters], false);
                let symbol = Self::symbol_name(&self.next_generated_name(name));
                let function = self.add_defined_function(&symbol, fn_type);
                Ok(CompiledArity {
                    function,
                    call_frame: self.create_call_frame_adapter(function, arity.params.len(), has_rest)?,
                    arity: Self::runtime_arity(arity.params.len(), has_rest),
                })
            })
            .collect()
    }

    /// The locals of the enclosing scope that `arities` use, in first-use
    /// order: what a closure of them captures. `names` are bound in every
    /// arity besides its own parameters.
    fn closure_captures(&self, arities: &[Arity<'_>], names: &[String]) -> Vec<String> {
        let mut captured = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for arity in arities {
            let bound = names.iter().cloned().chain(arity.bound_names()).collect();
            self.collect_free_vars(arity.body, &mut captured, &mut seen, &bound);
        }
        captured
    }

    /// `(fn [params] body)` or `(fn ([params] body) ...)`: a closure over the
    /// locals its arities use. Owned.
    pub(super) fn compile_closure(&mut self, arities: &[Arity<'_>]) -> Result<PointerValue<'ctx>, String> {
        let compiled = self.declare_arities("lambda", arities)?;
        let captured = self.closure_captures(arities, &[]);
        let known = self.captured_kinds(&captured);
        let mut owned = Vec::with_capacity(arities.len());
        for (arity, compiled) in arities.iter().zip(&compiled) {
            self.compile_function_body(compiled.function, *arity, |this, env| {
                this.bind_captures(env, &captured, &known);
                Ok(Vec::new())
            })?;
            owned.push(self.compile_owned_entry(compiled.function, None, *arity, |this, env| {
                this.bind_captures(env, &captured, &known);
                Ok(Vec::new())
            })?);
        }
        let mark = self.temporaries.len();
        let env = self.capture_environment(&captured)?;
        let function = self.make_function_value(&compiled, env, captured.len(), "fn")?;
        self.set_owned_entries(function, &owned)?;
        self.release_arguments(mark)?;
        Ok(function)
    }

    /// A function value of the compiled `arities` over the closure
    /// environment `env` of `env_size` values (copied and retained). Owned.
    fn make_function_value(
        &mut self,
        arities: &[CompiledArity<'ctx>],
        env: PointerValue<'ctx>,
        env_size: usize,
        name: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let i32_type = self.context.i32_type();
        let env_size = i32_type.const_int(env_size as u64, false);
        let (constructor, first) = match arities {
            [single] => (
                "clorus_function_new_call_frame",
                [single.call_frame.as_global_value().as_pointer_value().into(), i32_type.const_int(single.arity as u64, true).into()],
            ),
            _ => {
                // An array of { arity: i32, function: ptr, owned: ptr }, as
                // the runtime's ArityVariant; owned entries are set after.
                let variant = self.context.struct_type(&[i32_type.into(), ptr.into(), ptr.into()], false);
                let array_type = variant.array_type(arities.len() as u32);
                let array = self.entry_alloca(array_type, "arity_variants");
                for (i, compiled) in arities.iter().enumerate() {
                    let fields = [
                        i32_type.const_int(compiled.arity as u64, true).into(),
                        compiled.call_frame.as_global_value().as_pointer_value().into(),
                        ptr.const_null().into(),
                    ];
                    let element = unsafe {
                        self.builder.build_gep(array_type, array, &[i32_type.const_zero(), i32_type.const_int(i as u64, false)], "variant")
                    }
                    .unwrap();
                    self.builder.build_store(element, variant.const_named_struct(&fields)).unwrap();
                }
                (
                    "clorus_multi_arity_function_new_call_frame",
                    [array.into(), i32_type.const_int(arities.len() as u64, false).into()],
                )
            }
        };
        let make = self.module.get_function(constructor).ok_or_else(|| format!("{constructor} not declared"))?;
        Ok(self
            .builder
            .build_call(make, &[first[0], first[1], env.into(), env_size.into()], &format!("make_{name}"))
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{constructor} returns a value"))?
            .into_pointer_value())
    }

    /// `(letfn [(name [params] body) ...] body)`. Each member is a closure
    /// over the same captured locals, and sees every member by name: it
    /// makes their function values from its own environment when called,
    /// which keeps the members free of reference cycles.
    pub(super) fn compile_letfn(
        &mut self,
        bindings: &[(String, Vec<FunctionArity>)],
        body: &Expr,
    ) -> Result<PointerValue<'ctx>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let member_arities: Vec<Vec<Arity<'_>>> =
            bindings.iter().map(|(_, arities)| arities.iter().map(Arity::of).collect()).collect();

        // Declare every member first, so their bodies can call each other.
        let mut members = Vec::with_capacity(bindings.len());
        for ((name, _), arities) in bindings.iter().zip(&member_arities) {
            members.push(LetfnMember { name: name.clone(), arities: self.declare_arities(&format!("letfn_{name}"), arities)? });
        }

        // One capture layout for the whole group.
        let names: Vec<String> = bindings.iter().map(|(name, _)| name.clone()).collect();
        let all_arities: Vec<Arity<'_>> = member_arities.iter().flatten().copied().collect();
        let captured = self.closure_captures(&all_arities, &names);
        let known = self.captured_kinds(&captured);

        for (arities, member) in member_arities.iter().zip(&members) {
            for (arity, compiled) in arities.iter().zip(&member.arities) {
                self.compile_function_body(compiled.function, *arity, |this, env| {
                    this.bind_captures(env, &captured, &known);
                    this.bind_letfn_members(&members, env, captured.len())
                })?;
            }
        }

        // The letfn's own scope owns the members it makes.
        let saved_variables = self.variables.clone();
        let mark = self.temporaries.len();
        let env = self.capture_environment(&captured)?;
        let values = self.bind_letfn_members(&members, env, captured.len())?;
        self.release_arguments(mark)?;
        let owned_depth = self.owned_locals.len();
        self.owned_locals.extend(members.iter().map(|member| self.variables[&member.name].slot));
        let unwind = self.push_exception_handler("letfn_unwind");
        let compiled = self.compile_expr(body);
        self.exception_handlers.pop();
        self.owned_locals.truncate(owned_depth);

        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("letfn outside a function")?;
        let merge = self.context.append_basic_block(function, "letfn_merge");
        let mut incoming = Vec::new();
        let finished = compiled.and_then(|result| {
            if self.builder.get_insert_block().unwrap().get_terminator().is_none() {
                self.retain_if_bare_symbol_alias(body, result)?;
                self.release_all(&values)?;
                incoming.push((result, self.builder.get_insert_block().unwrap()));
                self.builder.build_unconditional_branch(merge).unwrap();
            }
            Ok(())
        });
        self.variables = saved_variables;
        finished?;
        self.emit_unwind(unwind, merge, &mut incoming, |this| {
            this.release_all(&values).expect("clorus_release is declared");
        });

        self.builder.position_at_end(merge);
        if incoming.is_empty() {
            return self.nil_value();
        }
        let phi = self.builder.build_phi(ptr, "letfn_result").unwrap();
        for (value, block) in &incoming {
            phi.add_incoming(&[(value, *block)]);
        }
        Ok(phi.as_basic_value().into_pointer_value())
    }

    /// Make each `letfn` member's function value over the closure
    /// environment `env` of `env_size` values, and bind it to its name.
    /// Returns the values, which the caller owns.
    fn bind_letfn_members(
        &mut self,
        members: &[LetfnMember<'ctx>],
        env: PointerValue<'ctx>,
        env_size: usize,
    ) -> Result<Vec<PointerValue<'ctx>>, String> {
        let mut values = Vec::with_capacity(members.len());
        for member in members {
            let value = self.make_function_value(&member.arities, env, env_size, &member.name)?;
            let slot = self.create_entry_block_alloca(&member.name);
            self.builder.build_store(slot, value).unwrap();
            self.variables.insert(member.name.clone(), Local::object(slot));
            values.push(value);
        }
        Ok(values)
    }

    /// `(loop [bindings] body)`. Initial values bind in order, each seeing
    /// the ones before it, as in `let`; the loop owns them, and `recur`
    /// replaces them.
    /// `(loop [bindings] body)`, its value as `want` asks: an object, a raw
    /// value of a primitive type, or nothing (run for its effects, so no
    /// value is made where it ends). None when nothing is.
    pub(super) fn compile_loop(
        &mut self,
        bindings: &[(Pattern, Box<Expr>)],
        body: &Expr,
        want: Want,
    ) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        self.check_local_hints(bindings)?;
        // Marked `^{:simd true :reassoc true}`: the loop's floating-point
        // `+ - *` may be regrouped, in both copies of a versioned loop and
        // in loops in its body. `^:simd` alone changes nothing compiled:
        // every loop is vectorized where that keeps its meaning (LLVM's
        // hint to vectorize, `llvm.loop.vectorize.enable`, would also let
        // it reorder a floating-point reduction, so it is not given).
        let reassoc = self.simd_next.take() == Some(true);
        self.reassoc_depth += usize::from(reassoc);
        let compiled = match self.bounds_plan(bindings, body) {
            Some(plan) => self.compile_versioned_loop(plan, bindings, body, want),
            None => self.compile_loop_once(bindings, body, want),
        };
        self.reassoc_depth -= usize::from(reassoc);
        compiled
    }

    /// `(loop [bindings] body)`, compiled once (see `compile_loop`).
    pub(super) fn compile_loop_once(
        &mut self,
        bindings: &[(Pattern, Box<Expr>)],
        body: &Expr,
        want: Want,
    ) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let function = self
            .builder
            .get_insert_block()
            .and_then(|block| block.get_parent())
            .ok_or("loop outside a function")?;
        let saved_variables = self.variables.clone();

        // As Clojure decides it, a local whose initial value is a number holds
        // it unboxed, unless a `recur` passes it something else.
        let prims = if self.prims_enabled() {
            self.loop_prims(bindings, body, &mut Vec::new())
        } else {
            vec![None; bindings.len()]
        };
        // As Clojure types a loop local by its initial value: a record or
        // type, checked where its fields are read.
        let records: Vec<Option<usize>> = if self.prims_enabled() {
            bindings.iter().map(|(_, init)| self.record_of(init, &Vec::new())).collect()
        } else {
            vec![None; bindings.len()]
        };

        // A binding to a record each `recur` passes another of is kept as
        // its fields (see `loop_record`); its slots need distinct names.
        let object_names: Vec<&String> = bindings
            .iter()
            .zip(&prims)
            .filter(|(_, prim)| prim.is_none())
            .filter_map(|((pattern, _), _)| match pattern {
                Pattern::Symbol(name) => Some(name),
                _ => None,
            })
            .collect();
        let named = object_names.len() == prims.iter().filter(|prim| prim.is_none()).count()
            && object_names.iter().collect::<std::collections::HashSet<_>>().len() == object_names.len();
        let kept: Vec<Option<usize>> = (0..bindings.len())
            .map(|k| if named && prims[k].is_none() { self.loop_record(k, bindings, body) } else { None })
            .collect();
        // Each kept one's fields' slots, by its index in `virtual_fields`.
        let mut kept_fields: Vec<Option<usize>> = vec![None; bindings.len()];

        // Each initial value gets an unwind handler once it is computed: a
        // raise in a later one releases the values computed so far.
        let mut inits: Vec<BasicValueEnum<'ctx>> = Vec::with_capacity(bindings.len());
        let mut init_unwinds = Vec::with_capacity(bindings.len());
        for (k, ((pattern, init), prim)) in bindings.iter().zip(&prims).enumerate() {
            let value = match (prim, kept[k]) {
                (Some(prim), _) => self.compile_for_local(init, *prim)?,
                (None, Some(id)) => {
                    // Its fields, and its value: null while it is them.
                    let name = match pattern {
                        Pattern::Symbol(name) => name.clone(),
                        _ => return Err("a kept loop record binds a symbol".into()),
                    };
                    let mut slots = Vec::new();
                    for (field, prim) in self.record_types[id].fields.clone().iter().zip(self.record_types[id].prims.clone()) {
                        slots.push(self.prim_slot(prim.ok_or("a primitive field")?, &format!("{name}.{field}")));
                    }
                    let value = match self.compile_made_into(init, &slots)? {
                        Some(value) => value,
                        None => {
                            let value = self.compile_expr(init)?;
                            self.retain_if_bare_symbol_alias(init, value)?;
                            value
                        }
                    };
                    self.virtual_fields.push(slots);
                    let index = self.virtual_fields.len() - 1;
                    self.checked_virtuals.insert(index);
                    kept_fields[k] = Some(index);
                    value.into()
                }
                (None, None) => {
                    let value = self.compile_expr(init)?;
                    self.retain_if_bare_symbol_alias(init, value)?;
                    value.into()
                }
            };
            self.bind_loop_local(pattern, value, *prim)?;
            self.keep_loop_record(pattern, kept[k], kept_fields[k]);
            inits.push(value);
            init_unwinds.push(self.push_exception_handler("loop_init_unwind"));
        }
        for _ in &init_unwinds {
            self.exception_handlers.pop();
        }

        let before_loop = self.builder.get_insert_block().unwrap();
        let loop_start = self.context.append_basic_block(function, "loop_start");
        let loop_end = self.context.append_basic_block(function, "loop_end");
        self.builder.build_unconditional_branch(loop_start).unwrap();
        self.builder.position_at_end(loop_start);
        let mut phi_nodes = Vec::with_capacity(bindings.len());
        for (i, (init, prim)) in inits.iter().zip(&prims).enumerate() {
            let phi_type: inkwell::types::BasicTypeEnum<'ctx> = match prim {
                Some(prim) => self.prim_type(*prim),
                None => ptr.into(),
            };
            let phi = self.builder.build_phi(phi_type, &format!("loop_binding_{i}")).unwrap();
            phi.add_incoming(&[(init, before_loop)]);
            phi_nodes.push(phi);
        }
        self.variables = saved_variables.clone();
        for (((pattern, _), phi), prim) in bindings.iter().zip(&phi_nodes).zip(&prims) {
            self.bind_loop_local(pattern, phi.as_basic_value(), *prim)?;
        }
        for ((pattern, _), record) in bindings.iter().zip(&records) {
            if let (Pattern::Symbol(name), Some(record)) = (pattern, record) {
                if let Some(local) = self.variables.get_mut(name) {
                    local.record = Some(*record);
                }
            }
        }
        for (k, (pattern, _)) in bindings.iter().enumerate() {
            self.keep_loop_record(pattern, kept[k], kept_fields[k]);
            if let (Pattern::Symbol(name), Some(_)) = (pattern, kept[k]) {
                let slot = self.variables[name].slot;
                self.unbuilt_slots.insert(slot);
            }
        }
        // Where a `recur`'s new fields wait.
        let mut virtuals = Vec::with_capacity(bindings.len());
        for (k, index) in kept_fields.iter().enumerate() {
            virtuals.push(match (index, kept[k]) {
                (Some(index), Some(id)) => {
                    let mut waiting = Vec::new();
                    for prim in self.record_types[id].prims.clone() {
                        waiting.push(self.prim_slot(prim.ok_or("a primitive field")?, "recur_field"));
                    }
                    Some((id, *index, waiting))
                }
                _ => None,
            });
        }
        // Each object binding is released from its slot, which a last read
        // (see `last_use`) clears when it moves the value out. Bindings that
        // share a name keep one slot between them: those release the phis'
        // values, and nothing moves.
        let names: Vec<&String> = bindings
            .iter()
            .zip(&prims)
            .filter(|(_, prim)| prim.is_none())
            .filter_map(|((pattern, _), _)| match pattern {
                Pattern::Symbol(name) => Some(name),
                _ => None,
            })
            .collect();
        let object_count = prims.iter().filter(|prim| prim.is_none()).count();
        let distinct = names.len() == object_count
            && names.iter().collect::<std::collections::HashSet<_>>().len() == names.len();
        let slots: Option<Vec<PointerValue<'ctx>>> = distinct.then(|| names.iter().map(|name| self.variables[*name].slot).collect());
        let mut last_reads = Vec::new();
        if let Some(slots) = &slots {
            for (name, slot) in names.iter().zip(slots) {
                last_reads.extend(self.record_loop_last_uses(name, *slot, body));
            }
        }
        let current = Self::object_values(&phi_nodes, &prims);

        let unwind = self.push_exception_handler("loop_unwind");
        let saved_loop = self.loop_context.replace(LoopContext {
            loop_start,
            phi_nodes,
            prims: prims.clone(),
            owned_depth: self.owned_locals.len(),
            barrier_depth: self.recur_barriers,
            temporaries: self.temporaries.len(),
            recurred: Rc::new(Cell::new(false)),
            function_params: None,
            slots: slots.clone(),
            virtuals,
        });
        let compiled = match want {
            Want::Object => self.compile_expr(body).map(|value| Some(value.into())),
            Want::Prim(prim) => self.compile_prim(body, prim).map(Some),
            Want::Nothing => self.compile_discarded(body).map(|()| None),
        };
        self.forget_last_uses(&last_reads);
        self.exception_handlers.pop();
        self.loop_context = saved_loop;

        // The result is owned before the bindings it may read are released,
        // and whether it borrows is decided in the body's scope.
        let mut exits: Vec<(Option<BasicValueEnum<'ctx>>, BasicBlock<'ctx>)> = Vec::new();
        let exited = compiled.and_then(|result| {
            if self.builder.get_insert_block().unwrap().get_terminator().is_none() {
                if let (Want::Object, Some(result)) = (want, result) {
                    self.retain_if_bare_symbol_alias(body, result.into_pointer_value())?;
                }
                self.release_current(slots.as_deref(), &current)?;
                exits.push((result, self.builder.get_insert_block().unwrap()));
                self.builder.build_unconditional_branch(loop_end).unwrap();
            }
            Ok(())
        });
        let mut incoming = Vec::new();
        self.variables = saved_variables;
        exited?;
        self.emit_unwind(unwind, loop_end, &mut incoming, |this| {
            this.release_current(slots.as_deref(), &current).expect("clorus_release is declared");
        });
        for (count, init_unwind) in init_unwinds.into_iter().enumerate().rev() {
            let computed: Vec<PointerValue<'ctx>> = inits[..=count]
                .iter()
                .zip(&prims)
                .filter(|(_, prim)| prim.is_none())
                .map(|(value, _)| value.into_pointer_value())
                .collect();
            self.emit_unwind(init_unwind, loop_end, &mut incoming, |this| {
                this.release_all(&computed).expect("clorus_release is declared");
            });
        }

        self.builder.position_at_end(loop_end);
        // Only `main`, which has no primitive code, yields an exception
        // as a value.
        if want != Want::Object && !incoming.is_empty() {
            return Err("an exception cannot be the value of a loop compiled unboxed".to_string());
        }
        let ty: inkwell::types::BasicTypeEnum<'ctx> = match want {
            Want::Nothing => return Ok(None),
            Want::Object => ptr.into(),
            Want::Prim(prim) => self.prim_type(prim),
        };
        let mut values: Vec<(BasicValueEnum<'ctx>, BasicBlock<'ctx>)> =
            exits.into_iter().filter_map(|(value, block)| value.map(|value| (value, block))).collect();
        values.extend(incoming.into_iter().map(|(value, block)| (value.into(), block)));
        if values.is_empty() {
            // Every path recurs or raises: the loop has no value.
            return match want {
                Want::Prim(prim) => Ok(Some(self.prim_type(prim).const_zero())),
                _ => self.nil_value().map(|nil| Some(nil.into())),
            };
        }
        let phi = self.builder.build_phi(ty, "loop_result").unwrap();
        for (value, block) in &values {
            phi.add_incoming(&[(value, *block)]);
        }
        Ok(Some(phi.as_basic_value()))
    }

    /// `(recur args)`: jump back to the innermost loop or function with new
    /// values for its bindings.
    pub(super) fn compile_recur(&mut self, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let target = self
            .loop_context
            .clone()
            .ok_or("recur must be inside a loop or a function")?;
        if self.recur_barriers != target.barrier_depth {
            return Err("Cannot recur across try".to_string());
        }
        if self.temporaries.len() != target.temporaries {
            return Err("Can only recur from tail position".to_string());
        }
        if args.len() != target.phi_nodes.len() {
            return Err(format!(
                "Mismatched argument count to recur, expected: {} args, got: {}",
                target.phi_nodes.len(),
                args.len()
            ));
        }

        // As Clojure: a recur to a function's primitive parameter passes a
        // value of its type; a loop's types already agree with every recur.
        if let Some(names) = &target.function_params {
            for ((arg, prim), name) in args.iter().zip(&target.prims).zip(names) {
                let Some(needed) = prim else { continue };
                let had = self.ty(arg);
                if had != Ty::Prim(*needed) && had != Ty::Never {
                    let had = match had {
                        Ty::Prim(prim) => prim.to_string(),
                        _ => "Object".to_string(),
                    };
                    return Err(format!(
                        "recur arg for primitive local: {name} is not matching primitive, had: {had}, needed: {needed}"
                    ));
                }
            }
        }

        // Every new value is computed before any binding changes.
        let mut values: Vec<BasicValueEnum<'ctx>> = Vec::with_capacity(args.len());
        for (k, (arg, prim)) in args.iter().zip(&target.prims).enumerate() {
            // A binding kept as a record's fields: the new record's fields
            // wait until every argument is computed (later ones may read
            // the current fields).
            if let Some((_, _, waiting)) = &target.virtuals[k] {
                if let Some(value) = self.compile_made_into(arg, waiting)? {
                    values.push(value.into());
                    continue;
                }
            }
            let value = match prim {
                Some(prim) => self.compile_for_local(arg, *prim)?,
                None => {
                    let value = self.compile_expr(arg)?;
                    self.retain_if_bare_symbol_alias(arg, value)?;
                    value.into()
                }
            };
            values.push(value);
        }

        // Release what this iteration owns: the locals of the `let`s being
        // left, and the target's current values.
        let ptr = self.context.ptr_type(AddressSpace::default());
        for &slot in &self.owned_locals[target.owned_depth..] {
            let value = self.builder.build_load(ptr, slot, "recur_local").unwrap().into_pointer_value();
            if self.unbuilt_slots.contains(&slot) {
                self.release_if_built(value);
            } else {
                self.release_value(value)?;
            }
        }
        self.release_current(target.slots.as_deref(), &Self::object_values(&target.phi_nodes, &target.prims))?;
        for (id, index, waiting) in target.virtuals.iter().flatten() {
            let prims = self.record_types[*id].prims.clone();
            for ((field, slot), prim) in waiting.iter().zip(self.virtual_fields[*index].clone()).zip(prims) {
                let ty = self.prim_type(prim.ok_or("a primitive field")?);
                let value = self.builder.build_load(ty, *field, "recur_field").unwrap();
                self.builder.build_store(slot, value).unwrap();
            }
        }

        let block = self.builder.get_insert_block().unwrap();
        for (phi, value) in target.phi_nodes.iter().zip(&values) {
            phi.add_incoming(&[(value, block)]);
        }
        self.builder.build_unconditional_branch(target.loop_start).unwrap();
        target.recurred.set(true);

        let function = block.get_parent().expect("recur inside a function");
        let after = self.context.append_basic_block(function, "after_recur");
        self.builder.position_at_end(after);
        self.nil_value()
    }

    /// Compile `expr` as an argument that the call being built borrows. A
    /// value this code owns is pending until `release_arguments` releases
    /// it after the call, or a raise before the call completes does.
    pub(super) fn compile_argument(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
        let value = self.compile_expr(expr)?;
        if !self.borrows(expr) {
            self.temporaries.push(value);
        }
        Ok(value)
    }

    /// Compile each of `exprs` with `compile_argument`.
    pub(super) fn compile_arguments(&mut self, exprs: &[Expr]) -> Result<Vec<PointerValue<'ctx>>, String> {
        exprs.iter().map(|expr| self.compile_argument(expr)).collect()
    }

    /// A collection literal: `constructor` (`clorus_vector_of` and the like)
    /// called with the values of `exprs`, evaluated in order as arguments,
    /// and `count`, the number of elements or entries.
    pub(super) fn compile_collection<'e>(
        &mut self,
        constructor: &str,
        exprs: impl Iterator<Item = &'e Expr>,
        count: usize,
    ) -> Result<PointerValue<'ctx>, String> {
        let mark = self.temporaries.len();
        let values = exprs.map(|expr| self.compile_argument(expr)).collect::<Result<Vec<_>, _>>()?;
        let collection = self.call_with_values(constructor, &values, count)?;
        self.release_arguments(mark)?;
        // A map or set literal with a key twice throws.
        if constructor != "clorus_vector_of" {
            self.raise_if_exception(collection);
        }
        Ok(collection)
    }

    /// Call `runtime_name`, which takes an array of values and a count (and,
    /// in the call-frame convention, an environment), with `values`
    /// (borrowed) and `count`.
    pub(super) fn call_with_values(
        &self,
        runtime_name: &str,
        values: &[PointerValue<'ctx>],
        count: usize,
    ) -> Result<PointerValue<'ctx>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let function = self.module.get_function(runtime_name).ok_or_else(|| format!("{runtime_name} not declared"))?;
        let array = if values.is_empty() {
            ptr.const_null()
        } else {
            let array_type = ptr.array_type(values.len() as u32);
            let array = self.entry_alloca(array_type, "values");
            let i32_type = self.context.i32_type();
            for (i, value) in values.iter().enumerate() {
                let indices = [i32_type.const_zero(), i32_type.const_int(i as u64, false)];
                let element = unsafe { self.builder.build_gep(array_type, array, &indices, "value") }.unwrap();
                self.builder.build_store(element, *value).unwrap();
            }
            array
        };
        let count = self.context.i32_type().const_int(count as u64, false);
        let mut call_args: Vec<inkwell::values::BasicMetadataValueEnum> = vec![array.into(), count.into()];
        if function.count_params() == 3 {
            // A call-frame function: no environment for a direct call.
            call_args.push(ptr.const_null().into());
        }
        Ok(self
            .builder
            .build_call(function, &call_args, runtime_name)
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{runtime_name} returns a value"))?
            .into_pointer_value())
    }

    /// Hold `value`, an owned value the compiler made for the call being
    /// built (such as its rest seq), pending as an argument is.
    pub(super) fn hold_temporary(&mut self, value: PointerValue<'ctx>) {
        self.temporaries.push(value);
    }

    /// Release the arguments pending since `mark`: the call that borrowed
    /// them has returned.
    pub(super) fn release_arguments(&mut self, mark: usize) -> Result<(), String> {
        let done = self.temporaries.split_off(mark);
        self.release_all(&done)
    }

    /// Release the pending arguments `from..to`, for a raise that abandons
    /// their calls. They stay pending for the code that continues normally.
    pub(super) fn release_pending(&self, from: usize, to: usize) {
        self.release_all(&self.temporaries[from..to]).expect("clorus_release is declared");
    }

    /// The values of the bindings carried by `phi_nodes` that are objects
    /// (`prims` None): the ones a scope owns and releases.
    /// A loop's current object values, which it owns: loaded from `slots`
    /// when it has them (a moved value's slot is cleared), else `values`.
    fn current_values(&self, slots: Option<&[PointerValue<'ctx>]>, values: &[PointerValue<'ctx>]) -> Vec<PointerValue<'ctx>> {
        let Some(slots) = slots else { return values.to_vec() };
        let ptr = self.context.ptr_type(AddressSpace::default());
        slots
            .iter()
            .map(|slot| self.builder.build_load(ptr, *slot, "loop_current").unwrap().into_pointer_value())
            .collect()
    }

    /// Release a loop's current object values (see `current_values`): a
    /// kept record's (see `loop_record`) only when it holds one.
    fn release_current(&self, slots: Option<&[PointerValue<'ctx>]>, values: &[PointerValue<'ctx>]) -> Result<(), String> {
        let current = self.current_values(slots, values);
        let Some(slots) = slots else { return self.release_all(&current) };
        for (slot, value) in slots.iter().zip(current) {
            if self.unbuilt_slots.contains(slot) {
                self.release_if_built(value);
            } else {
                self.release_value(value)?;
            }
        }
        Ok(())
    }

    /// Mark the loop local `pattern` binds as the record of the type `id`
    /// kept as the fields `fields` (see `loop_record`), when it is one.
    fn keep_loop_record(&mut self, pattern: &Pattern, id: Option<usize>, fields: Option<usize>) {
        if let (Pattern::Symbol(name), Some(id), Some(fields)) = (pattern, id, fields) {
            if let Some(local) = self.variables.get_mut(name) {
                local.record = Some(id);
                local.fields = Some(fields);
            }
        }
    }

    fn object_values(phi_nodes: &[PhiValue<'ctx>], prims: &[Option<Prim>]) -> Vec<PointerValue<'ctx>> {
        phi_nodes
            .iter()
            .zip(prims)
            .filter(|(_, prim)| prim.is_none())
            .map(|(phi, _)| phi.as_basic_value().into_pointer_value())
            .collect()
    }

    /// Bind the loop local `pattern` to `value`: unboxed when `prim`.
    fn bind_loop_local(&mut self, pattern: &Pattern, value: BasicValueEnum<'ctx>, prim: Option<Prim>) -> Result<(), String> {
        match (prim, pattern) {
            (Some(prim), Pattern::Symbol(name)) => {
                let slot = self.prim_slot(prim, name);
                self.builder.build_store(slot, value).unwrap();
                self.variables.insert(name.clone(), Local::unboxed(slot, prim));
            }
            _ => {
                self.destructure_pattern(pattern, value.into_pointer_value())?;
            }
        }
        Ok(())
    }

    /// Release what is left in `slot`, when there is one: null once a last
    /// read has moved it out.
    fn release_slot(&self, slot: Option<PointerValue<'ctx>>) -> Result<(), String> {
        let Some(slot) = slot else { return Ok(()) };
        let ptr = self.context.ptr_type(AddressSpace::default());
        let value = self.builder.build_load(ptr, slot, "owned_param").unwrap().into_pointer_value();
        self.release_value(value)
    }

    pub(super) fn release_all(&self, values: &[PointerValue<'ctx>]) -> Result<(), String> {
        values.iter().try_for_each(|value| self.release_value(*value))
    }

    pub(super) fn retain_all(&self, values: &[PointerValue<'ctx>]) -> Result<(), String> {
        let retain = self.module.get_function("clorus_retain").ok_or("clorus_retain not declared")?;
        for value in values {
            self.builder.build_call(retain, &[(*value).into()], "retain").unwrap();
        }
        Ok(())
    }
}
