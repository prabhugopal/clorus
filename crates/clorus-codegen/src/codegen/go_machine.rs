//! LLVM emission for the shared go control-flow plan.
//!
//! One native function contains the graph. A heap snapshot stores the resume
//! state followed by slots; only suspension returns to the scheduler. Loop
//! back-edges are LLVM branches, never recursive continuation calls.

use super::go_plan::{GoPlan, Node, Scope};
use super::*;

impl<'ctx> CodeGen<'ctx> {
    fn go_value_call(
        &self,
        name: &str,
        arguments: &[BasicMetadataValueEnum<'ctx>],
    ) -> Result<PointerValue<'ctx>, String> {
        let function = self
            .module
            .get_function(name)
            .ok_or_else(|| format!("{name} not declared"))?;
        Ok(self
            .builder
            .build_call(function, arguments, "go_value")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value())
    }

    fn go_rc(&self, name: &str, value: PointerValue<'ctx>) {
        self.builder
            .build_call(self.module.get_function(name).unwrap(), &[value.into()], "")
            .unwrap();
    }

    fn go_load(&self, slot: PointerValue<'ctx>) -> PointerValue<'ctx> {
        self.builder
            .build_load(
                self.context.ptr_type(AddressSpace::default()),
                slot,
                "go_slot_value",
            )
            .unwrap()
            .into_pointer_value()
    }

    /// Store a borrowed `value` in `slot`: the slot takes a reference of
    /// its own.
    fn go_store(&self, slot: PointerValue<'ctx>, value: PointerValue<'ctx>) {
        self.go_rc("clorus_retain", value);
        self.go_take(slot, value);
    }

    /// Store an owned `value` in `slot`, which takes that reference.
    fn go_take(&self, slot: PointerValue<'ctx>, value: PointerValue<'ctx>) {
        self.go_rc("clorus_release", self.go_load(slot));
        self.builder.build_store(slot, value).unwrap();
    }

    fn go_scope(&mut self, scope: &Scope, slots: &[PointerValue<'ctx>]) {
        self.variables = scope
            .iter()
            .map(|(name, index)| (name.clone(), Local::object(slots[*index])))
            .collect();
    }

    fn go_snapshot(
        &self,
        state: usize,
        values: &[PointerValue<'ctx>],
    ) -> Result<PointerValue<'ctx>, String> {
        let mut snapshot = self.go_value_call("clorus_vector_empty", &[])?;
        let pc = self.go_value_call(
            "clorus_value_long",
            &[self
                .context
                .i64_type()
                .const_int(state as u64, false)
                .into()],
        )?;
        for value in std::iter::once(pc).chain(values.iter().copied()) {
            let next =
                self.go_value_call("clorus_vector_conj", &[snapshot.into(), value.into()])?;
            self.go_rc("clorus_release", snapshot);
            snapshot = next;
        }
        self.go_rc("clorus_release", pc);
        Ok(snapshot)
    }

    fn go_check_error(
        &self,
        value: PointerValue<'ctx>,
        completion: PointerValue<'ctx>,
        finish: BasicBlock<'ctx>,
    ) {
        let function = self
            .builder
            .get_insert_block()
            .unwrap()
            .get_parent()
            .unwrap();
        let is_exception = self.module.get_function("clorus_is_exception_i32").unwrap();
        let flag = self
            .builder
            .build_call(is_exception, &[value.into()], "go_is_exception")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_int_value();
        let flag = self
            .builder
            .build_int_compare(
                IntPredicate::NE,
                flag,
                self.context.i32_type().const_zero(),
                "go_failed",
            )
            .unwrap();
        let failed = self.context.append_basic_block(function, "go_error");
        let success = self.context.append_basic_block(function, "go_success");
        self.builder
            .build_conditional_branch(flag, failed, success)
            .unwrap();
        self.builder.position_at_end(failed);
        self.builder.build_store(completion, value).unwrap();
        self.builder.build_unconditional_branch(finish).unwrap();
        self.builder.position_at_end(success);
    }

    pub(super) fn compile_go_state_machine(
        &mut self,
        forms: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        let body = Expr::Do {
            exprs: forms.to_vec(),
        };
        let plan = GoPlan::build(forms, self.find_free_variables(&body))?;
        let ptr = self.context.ptr_type(AddressSpace::default());
        let name = self.next_generated_name("go_machine");
        let function =
            self.add_defined_function(&name, ptr.fn_type(&[ptr.into(), ptr.into(), ptr.into()], false));
        let caller = self.enter_function_scope();

        // Restore compilation context even if a nested expression is rejected.
        let emitted = (|| -> Result<(), String> {
            let entry = self.context.append_basic_block(function, "entry");
            let finish = self.context.append_basic_block(function, "go_finish");
            let cleanup = self.context.append_basic_block(function, "go_cleanup");
            let invalid = self
                .context
                .append_basic_block(function, "go_invalid_state");
            let blocks: Vec<_> = (0..plan.nodes.len())
                .map(|i| {
                    self.context
                        .append_basic_block(function, &format!("go_state_{i}"))
                })
                .collect();
            self.builder.position_at_end(entry);
            let captures = function.get_nth_param(0).unwrap().into_pointer_value();
            let resumed = function.get_nth_param(1).unwrap().into_pointer_value();
            let result = function.get_nth_param(2).unwrap().into_pointer_value();
            let completion = self.create_entry_block_alloca("go_completion");
            self.builder
                .build_store(completion, ptr.const_null())
                .unwrap();
            let mut slots = Vec::new();
            for i in 0..plan.slots {
                // vector_nth returns an owned reference. Every exit goes
                // through cleanup, including errors and suspension.
                let value = self.go_value_call(
                    "clorus_vector_nth",
                    &[
                        captures.into(),
                        self.context
                            .i64_type()
                            .const_int((i + 1) as u64, false)
                            .into(),
                    ],
                )?;
                let slot = self.create_entry_block_alloca(&format!("go_slot_{i}"));
                self.builder.build_store(slot, value).unwrap();
                slots.push(slot);
            }
            let pc_value = self.go_value_call(
                "clorus_vector_nth",
                &[captures.into(), self.context.i64_type().const_zero().into()],
            )?;
            let as_long = self.module.get_function("clorus_value_as_long").unwrap();
            let pc = self
                .builder
                .build_call(as_long, &[pc_value.into()], "go_pc")
                .unwrap()
                .try_as_basic_value()
                .left()
                .unwrap()
                .into_int_value();
            self.go_rc("clorus_release", pc_value);
            let cases: Vec<_> = blocks
                .iter()
                .enumerate()
                .map(|(i, block)| (self.context.i64_type().const_int(i as u64, false), *block))
                .collect();
            self.builder.build_switch(pc, invalid, &cases).unwrap();

            // A raise anywhere in the go body completes the go block with
            // that exception, exactly like a failed parked operation.
            self.exception_handlers.push(ExceptionTarget { function, slot: completion, block: finish, temporaries: 0 });
            let compiled = (|| -> Result<(), String> {
            for (index, node) in plan.nodes.iter().enumerate() {
                self.builder.position_at_end(blocks[index]);
                match node {
                    Node::Eval {
                        expression,
                        scope,
                        destination,
                        next,
                    } => {
                        self.go_scope(scope, &slots);
                        // compile_expr routes a raise to `finish`. Its value
                        // is owned unless the expression borrows it.
                        let value = self.compile_expr(expression)?;
                        self.retain_if_bare_symbol_alias(expression, value)?;
                        self.go_take(slots[*destination], value);
                        self.builder
                            .build_unconditional_branch(blocks[*next])
                            .unwrap();
                    }
                    Node::Bind {
                        pattern,
                        source,
                        bindings,
                        scope,
                        next,
                    } => {
                        self.go_scope(scope, &slots);
                        let bound =
                            self.destructure_pattern(pattern, self.go_load(slots[*source]))?;
                        for (name, alloca) in bound {
                            self.go_store(slots[bindings[&name]], self.go_load(alloca));
                        }
                        self.builder
                            .build_unconditional_branch(blocks[*next])
                            .unwrap();
                    }
                    Node::Branch { condition, yes, no } => {
                        let truthy = self.module.get_function("clorus_is_truthy").unwrap();
                        let flag = self
                            .builder
                            .build_call(
                                truthy,
                                &[self.go_load(slots[*condition]).into()],
                                "go_truthy",
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_int_value();
                        let flag = self
                            .builder
                            .build_int_compare(
                                IntPredicate::NE,
                                flag,
                                self.context.i32_type().const_zero(),
                                "go_condition",
                            )
                            .unwrap();
                        self.builder
                            .build_conditional_branch(flag, blocks[*yes], blocks[*no])
                            .unwrap();
                    }
                    Node::Copy { assignments, next } => {
                        // Take all new references before releasing any old
                        // parameter; aliasing and swaps must remain valid.
                        let values: Vec<_> = assignments
                            .iter()
                            .map(|(_, source)| self.go_load(slots[*source]))
                            .collect();
                        for value in &values {
                            self.go_rc("clorus_retain", *value);
                        }
                        for ((destination, _), value) in assignments.iter().zip(values) {
                            self.go_rc("clorus_release", self.go_load(slots[*destination]));
                            self.builder
                                .build_store(slots[*destination], value)
                                .unwrap();
                        }
                        self.builder
                            .build_unconditional_branch(blocks[*next])
                            .unwrap();
                    }
                    Node::Jump(next) => {
                        self.builder
                            .build_unconditional_branch(blocks[*next])
                            .unwrap();
                    }
                    Node::Park {
                        operation,
                        arguments,
                        resume,
                    } => {
                        let values: Vec<_> = slots.iter().map(|slot| self.go_load(*slot)).collect();
                        let snapshot = self.go_snapshot(*resume, &values)?;
                        let mut args: Vec<BasicMetadataValueEnum<'ctx>> =
                            arguments.iter().map(|slot| values[*slot].into()).collect();
                        args.push(function.as_global_value().as_pointer_value().into());
                        args.push(snapshot.into());
                        args.push(result.into());
                        let registration = self.go_value_call(operation.runtime_name(), &args)?;
                        self.go_rc("clorus_release", registration);
                        self.go_rc("clorus_release", snapshot);
                        self.builder.build_unconditional_branch(cleanup).unwrap();
                    }
                    Node::Resume { destination, next } => {
                        self.go_check_error(resumed, completion, finish);
                        self.go_store(slots[*destination], resumed);
                        self.builder
                            .build_unconditional_branch(blocks[*next])
                            .unwrap();
                    }
                    Node::Return(slot) => {
                        self.builder
                            .build_store(completion, self.go_load(slots[*slot]))
                            .unwrap();
                        self.builder.build_unconditional_branch(finish).unwrap();
                    }
                }
            }
            Ok(())
            })();
            self.exception_handlers.pop();
            compiled?;

            self.builder.position_at_end(invalid);
            let message = self
                .builder
                .build_global_string_ptr("invalid go resume state", "go_invalid_message")
                .unwrap();
            let payload =
                self.go_value_call("clorus_value_string", &[message.as_pointer_value().into()])?;
            let error = self.go_value_call("clorus_value_exception", &[payload.into()])?;
            self.go_rc("clorus_release", payload);
            self.builder.build_store(completion, error).unwrap();
            // This error is already owned, unlike normal slot-backed results.
            self.builder.build_unconditional_branch(cleanup).unwrap();

            self.builder.position_at_end(finish);
            // Return an owned completion value. The native scheduler, not
            // this generated function, publishes it after we have returned.
            self.go_rc("clorus_retain", self.go_load(completion));
            self.builder.build_unconditional_branch(cleanup).unwrap();
            self.builder.position_at_end(cleanup);
            for slot in &slots {
                self.go_rc("clorus_release", self.go_load(*slot));
            }
            self.builder
                .build_return(Some(&self.go_load(completion)))
                .unwrap();
            Ok(())
        })();

        self.leave_function_scope(caller);
        emitted?;
        self.functions.insert(name, function);

        let nil = self.go_value_call("clorus_value_nil", &[])?;
        let mut initial = Vec::new();
        // A captured primitive local is boxed for the block, which copies it.
        let mut boxed = Vec::new();
        for name in &plan.captures {
            let local = *self
                .variables
                .get(name)
                .ok_or_else(|| format!("go capture not found: {name}"))?;
            match local.prim {
                Some(prim) => {
                    let raw = self.compile_prim(&Expr::Symbol(name.clone()), prim)?;
                    let value = self.box_prim(raw, prim)?;
                    boxed.push(value);
                    initial.push(value);
                }
                None => {
                    self.materialize(name)?;
                    initial.push(self.go_load(local.slot));
                }
            }
        }
        initial.resize(plan.slots, nil);
        let snapshot = self.go_snapshot(plan.entry, &initial)?;
        self.go_rc("clorus_release", nil);
        for value in boxed {
            self.go_rc("clorus_release", value);
        }
        let result = self.go_value_call(
            "clorus_go_start",
            &[
                function.as_global_value().as_pointer_value().into(),
                snapshot.into(),
            ],
        )?;
        self.go_rc("clorus_release", snapshot);
        Ok(result)
    }
}
