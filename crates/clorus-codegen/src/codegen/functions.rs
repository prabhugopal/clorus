use super::*;
use clorus_syntax::ast::FunctionArity;

impl<'ctx> CodeGen<'ctx> {
    /// Build the stable runtime entry point for a compiler-generated function.
    ///
    /// The target retains Clorus's direct-call ABI (`arg1, ..., rest?, env`),
    /// which lets static calls stay simple and optimizable. The adapter is the
    /// only pointer placed in a first-class function value, and always has the
    /// uniform ABI `(*mut Value*, i32, env) -> *mut Value`. This means dynamic
    /// calls, `apply`, callbacks, and JIT/AOT all share one arity-independent
    /// boundary instead of a finite runtime transmute table.
    pub(super) fn create_call_frame_adapter(
        &mut self,
        target: FunctionValue<'ctx>,
        fixed_param_count: usize,
        has_rest_param: bool,
    ) -> Result<FunctionValue<'ctx>, String> {
        let saved_block = self.builder.get_insert_block();
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());
        let args_ptr_type = self.context.ptr_type(AddressSpace::default());
        let i32_type = self.context.i32_type();
        let adapter_type = value_ptr_type.fn_type(
            &[args_ptr_type.into(), i32_type.into(), value_ptr_type.into()],
            false,
        );
        let target_name = target
            .get_name()
            .to_str()
            .map_err(|_| "Function name is not valid UTF-8".to_string())?;
        let adapter_name = format!("{target_name}_call_frame");
        let adapter = self.add_defined_function(&adapter_name, adapter_type);
        let entry = self.context.append_basic_block(adapter, "entry");
        self.builder.position_at_end(entry);

        let args = adapter.get_nth_param(0).unwrap().into_pointer_value();
        let arg_count = adapter.get_nth_param(1).unwrap().into_int_value();
        let env = adapter.get_nth_param(2).unwrap().into_pointer_value();
        let mut target_args: Vec<BasicMetadataValueEnum> =
            Vec::with_capacity(fixed_param_count + usize::from(has_rest_param) + 1);

        for index in 0..fixed_param_count {
            let arg_ptr = unsafe {
                self.builder
                    .build_gep(
                        value_ptr_type,
                        args,
                        &[i32_type.const_int(index as u64, false)],
                        &format!("call_frame_arg_{}", index),
                    )
                    .unwrap()
            };
            let arg = self
                .builder
                .build_load(value_ptr_type, arg_ptr, &format!("call_frame_load_{}", index))
                .unwrap()
                .into_pointer_value();
            target_args.push(arg.into());
        }

        if has_rest_param {
            let rest_fn = self
                .module
                .get_function("clorus_call_frame_rest")
                .ok_or("clorus_call_frame_rest not declared")?;
            let rest = self
                .builder
                .build_call(
                    rest_fn,
                    &[
                        args.into(),
                        i32_type.const_int(fixed_param_count as u64, false).into(),
                        arg_count.into(),
                    ],
                    "call_frame_rest",
                )
                .unwrap()
                .try_as_basic_value()
                .left()
                .unwrap()
                .into_pointer_value();
            target_args.push(rest.into());
        }

        target_args.push(env.into());
        let result = self
            .builder
            .build_call(target, &target_args, "call_frame_target")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();
        self.builder.build_return(Some(&result)).unwrap();

        if let Some(block) = saved_block {
            self.builder.position_at_end(block);
        }
        Ok(adapter)
    }

    /// Wrap a function body in an implicit self-loop so that `recur` at the
    /// tail of the body gets guaranteed O(1)-stack tail recursion -- a real
    /// LLVM loop via phi nodes, the same mechanism `loop`/`recur` already
    /// uses -- instead of relying on the optimizer to turn a self-call into
    /// a tail call (which it may not do, silently blowing the stack
    /// instead).
    ///
    /// Must be called right after `entry` is created and positioned, before
    /// any parameter destructuring. Returns one value per fixed parameter
    /// position (read from this iteration's phi node -- destructure
    /// parameter patterns against these instead of the raw
    /// `function.get_nth_param(i)` values), plus, when `has_rest` is true,
    /// the current iteration's rest-vector value.
    ///
    /// For a variadic function, `recur`'s extra args (beyond the fixed
    /// params) get packed into a fresh vector each iteration and fed to the
    /// rest phi -- matching how a normal call to this function packs
    /// trailing args, so recur's arg-count convention is unchanged from
    /// before this loop scheme existed (see Expr::Recur's rest_phi branch).
    pub(super) fn setup_fn_recur_loop(
        &mut self,
        function: FunctionValue<'ctx>,
        entry: BasicBlock<'ctx>,
        param_count: usize,
        has_rest: bool,
    ) -> (Vec<PointerValue<'ctx>>, Option<PointerValue<'ctx>>) {
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());

        let mut param_values = Vec::with_capacity(param_count);
        for i in 0..param_count {
            param_values.push(function.get_nth_param(i as u32).unwrap().into_pointer_value());
        }
        let rest_value = if has_rest {
            Some(
                function
                    .get_nth_param(param_count as u32)
                    .unwrap()
                    .into_pointer_value(),
            )
        } else {
            None
        };

        let loop_start = self.context.append_basic_block(function, "fn_recur_start");
        self.builder.build_unconditional_branch(loop_start).unwrap();
        self.builder.position_at_end(loop_start);

        let mut phi_nodes = Vec::with_capacity(param_count);
        let mut phi_values = Vec::with_capacity(param_count);
        for (i, pv) in param_values.iter().enumerate() {
            let phi = self
                .builder
                .build_phi(value_ptr_type, &format!("fn_recur_param_{}", i))
                .unwrap();
            phi.add_incoming(&[(pv, entry)]);
            phi_values.push(phi.as_basic_value().into_pointer_value());
            phi_nodes.push(phi);
        }

        let (rest_phi, rest_phi_value) = if let Some(rv) = rest_value {
            let phi = self
                .builder
                .build_phi(value_ptr_type, "fn_recur_rest")
                .unwrap();
            phi.add_incoming(&[(&rv, entry)]);
            (Some(phi), Some(phi.as_basic_value().into_pointer_value()))
        } else {
            (None, None)
        };

        let binding_names = (0..param_count).map(|i| format!("__fn_recur_{}", i)).collect();
        self.loop_context = Some(LoopContext {
            loop_start,
            binding_names,
            phi_nodes,
            rest_phi,
        });

        (phi_values, rest_phi_value)
    }

    pub(super) fn compile_defn_expr(
        &mut self,
        name: &str,
        params: &[Pattern],
        rest_param: &Option<String>,
        body: &Expr,
        metadata: &Option<Vec<(Expr, Expr)>>,
    ) -> Result<PointerValue<'ctx>, String> {
        // Generate mangled name based on current namespace
        // math/add -> clorus_math_add
        let mangled_name = Self::mangle_symbol(&self.namespace.current, &name);

        // Create function type: all parameters are Value*, return is Value*
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());

        // Fixed parameters
        let mut param_types: Vec<_> =
            params.iter().map(|_| value_ptr_type.into()).collect();

        // Variadic functions receive collected rest args as a vector
        if rest_param.is_some() {
            param_types.push(value_ptr_type.into());
        }

        // Add environment parameter as the LAST parameter (for consistency with runtime)
        // Even top-level defn functions need this to match the calling convention
        param_types.push(value_ptr_type.into());

        let fn_type = value_ptr_type.fn_type(&param_types, false);
        let function = self.add_defined_function(&Self::symbol_name(&mangled_name), fn_type);

        // Add function to table BEFORE compiling body (for recursion)
        self.functions.insert(mangled_name.clone(), function);
        self.function_signatures
            .insert(mangled_name.clone(), (params.len(), rest_param.is_some()));
        let call_frame = self.create_call_frame_adapter(function, params.len(), rest_param.is_some())?;
        self.function_call_frames
            .insert(mangled_name.clone(), call_frame);

        // Save current state
        let saved_vars = self.variables.clone();
        let saved_block = self.builder.get_insert_block();

        // Create entry block for the function
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);

        // Clear variables for function scope
        let saved_loop_context = self.loop_context.clone();
        self.loop_context = None;
        self.variables.clear();

        // Bind fixed parameters to allocas (parameters are now Value*)
        // Support destructuring in function parameters
        // Track parameter bindings for nested closures to capture.
        //
        // Guaranteed-TCO path: wrap the body in an implicit self-loop so
        // recur at the tail is a real loop back-edge, not a self-call.
        let (phi_values, rest_phi_value) =
            self.setup_fn_recur_loop(function, entry, params.len(), rest_param.is_some());
        let mut param_bindings = Vec::new();
        for (param_pattern, phi_val) in params.iter().zip(phi_values.iter()) {
            let bindings = self.destructure_pattern(param_pattern, *phi_val)?;
            param_bindings.extend(bindings);
        }

        // Populate parameter_context so nested closures can capture these parameters
        // This is critical for transducers which use nested multi-arity closures
        self.parameter_context.clear();
        for (name, alloca) in &param_bindings {
            self.parameter_context.insert(name.clone(), *alloca);
        }

        // Handle rest parameter if present
        if let Some(rest_name) = rest_param {
            let rest_vec = rest_phi_value.expect("rest_phi_value set when rest_param is Some");
            let rest_alloca = self.create_entry_block_alloca(rest_name);
            self.builder.build_store(rest_alloca, rest_vec).unwrap();
            self.variables.insert(rest_name.clone(), rest_alloca);
        }

        // Compile function body (returns Value*)
        let saved_recur_ctx = self.current_recur_fn.clone();
        self.current_recur_fn = Some(RecurFnContext {
            name: name.to_string(),
            fixed_param_count: params.len(),
            has_rest_param: rest_param.is_some(),
        });
        let result = self.compile_expr(body)?;
        self.current_recur_fn = saved_recur_ctx;
        self.loop_context = saved_loop_context;
        // See retain_if_bare_symbol_alias's doc comment: returning a
        // parameter or other local directly (`(defn f [x] x)`) hands the
        // caller a borrowed alias it will treat as an owned return value.
        self.retain_if_bare_symbol_alias(body, result)?;
        self.builder.build_return(Some(&result)).unwrap();

        // Clear parameter context before restoring variables
        self.parameter_context.clear();

        // Restore previous state
        self.variables = saved_vars;
        if let Some(block) = saved_block {
            self.builder.position_at_end(block);
        }

        // Create a function Value and store it in a Var-backed global so
        // #'name and (meta #'name) work for defn as well.
        let fn_value = {
            let function_ptr = call_frame.as_global_value().as_pointer_value();
            let function_ptr_as_i8 = self
                .builder
                .build_pointer_cast(function_ptr, value_ptr_type, "defn_func_ptr_cast")
                .unwrap();
            let function_new_fn = self
                .module
                .get_function("clorus_function_new_call_frame")
                .ok_or("clorus_function_new_call_frame not declared")?;
            let runtime_arity = Self::runtime_arity(params.len(), rest_param.is_some());
            let arity_val = self
                .context
                .i32_type()
                .const_int(runtime_arity as u64, true);
            let null_env = self.context.ptr_type(AddressSpace::default())
                .const_null();
            let env_size = self.context.i32_type().const_zero();
            self.builder
                .build_call(
                    function_new_fn,
                    &[
                        function_ptr_as_i8.into(),
                        arity_val.into(),
                        null_env.into(),
                        env_size.into(),
                    ],
                    "defn_value",
                )
                .unwrap()
                .try_as_basic_value()
                .left()
                .unwrap()
                .into_pointer_value()
        };

        // defn is def of a function: the var, which it evaluates to.
        let var = self.define_var(name, fn_value, metadata)?;
        self.release_value(fn_value)?;
        Ok(var)
    }

    pub(super) fn compile_defn_multi_expr(
        &mut self,
        name: &str,
        arities: &[FunctionArity],
        metadata: &Option<Vec<(Expr, Expr)>>,
    ) -> Result<PointerValue<'ctx>, String> {
        // Multi-arity functions: generate one function per arity
        // Each arity gets a mangled name: foo_arity_0, foo_arity_1, foo_arity_2

        let base_name = Self::mangle_symbol(&self.namespace.current, &name);

        let value_ptr_type = self.context.ptr_type(AddressSpace::default());

        // STEP 1: Create all LLVM function declarations first (for mutual/self recursion)
        let mut arity_functions = Vec::new();
        for arity in arities.iter() {
            let arity_name =
                Self::arity_variant_name(&base_name, arity.params.len(), arity.rest_param.is_some());

            // Create parameter types for this arity
            let mut param_types: Vec<_> =
                arity.params.iter().map(|_| value_ptr_type.into()).collect();

            if arity.rest_param.is_some() {
                param_types.push(value_ptr_type.into());
            }

            // Add environment parameter as the LAST parameter (for consistency with runtime)
            param_types.push(value_ptr_type.into());

            let fn_type = value_ptr_type.fn_type(&param_types, false);
            let function = self.add_defined_function(&Self::symbol_name(&arity_name), fn_type);

            arity_functions.push((arity_name.clone(), function));

            // Register this arity function immediately so bodies can reference it
            self.functions.insert(arity_name.clone(), function);
            self.function_signatures.insert(
                arity_name,
                (arity.params.len(), arity.rest_param.is_some()),
            );
        }

        // The global holding the function value exists before the bodies are
        // compiled, so the name used as a value inside a body (`(reduce f
        // ...)`) is the whole multi-arity function, not one arity of it.
        self.global_slot(&base_name);

        let mut arity_call_frames = Vec::with_capacity(arity_functions.len());
        for ((arity_name, function), arity) in arity_functions.iter().zip(arities.iter()) {
            let call_frame = self.create_call_frame_adapter(
                *function,
                arity.params.len(),
                arity.rest_param.is_some(),
            )?;
            self.function_call_frames.insert(arity_name.clone(), call_frame);
            arity_call_frames.push(call_frame);
        }

        // STEP 2: Now compile all function bodies (they can call any arity including themselves)
        for (arity_index, arity) in arities.iter().enumerate() {
            let function = arity_functions[arity_index].1;

            // Save current state
            let saved_vars = self.variables.clone();
            let saved_block = self.builder.get_insert_block();

            // Create entry block
            let entry = self.context.append_basic_block(function, "entry");
            self.builder.position_at_end(entry);

            // Clear variables
            let saved_loop_context = self.loop_context.clone();
            self.loop_context = None;
            self.variables.clear();

            // Bind parameters with destructuring support.
            // Guaranteed-TCO path: see setup_fn_recur_loop's doc comment.
            let (phi_values, rest_phi_value) = self.setup_fn_recur_loop(
                function,
                entry,
                arity.params.len(),
                arity.rest_param.is_some(),
            );
            for (param_pattern, phi_val) in arity.params.iter().zip(phi_values.iter()) {
                self.destructure_pattern(param_pattern, *phi_val)?;
            }

            // Handle rest parameter if present
            if let Some(rest_name) = &arity.rest_param {
                let rest_vec = rest_phi_value.expect("rest_phi_value set when rest_param is Some");
                let rest_alloca = self.create_entry_block_alloca(rest_name);
                self.builder.build_store(rest_alloca, rest_vec).unwrap();
                self.variables.insert(rest_name.clone(), rest_alloca);
            }

            // Compile body
            let saved_recur_ctx = self.current_recur_fn.clone();
            self.current_recur_fn = Some(RecurFnContext {
                name: name.to_string(),
                fixed_param_count: arity.params.len(),
                has_rest_param: arity.rest_param.is_some(),
            });
            let result = self.compile_expr(&arity.body)?;
            self.current_recur_fn = saved_recur_ctx;
            self.loop_context = saved_loop_context;
            self.retain_if_bare_symbol_alias(&arity.body, result)?;
            self.builder.build_return(Some(&result)).unwrap();

            // Restore state
            self.variables = saved_vars.clone();
            if let Some(block) = saved_block {
                self.builder.position_at_end(block);
            }
        }

        // Build a multi-arity function value and store it in Var-backed global.
        let multi_fn_value = {
            let i32_type = self.context.i32_type();
            let arity_variant_type = self
                .context
                .struct_type(&[i32_type.into(), value_ptr_type.into()], false);
            let arity_variants_array_type =
                arity_variant_type.array_type(arity_functions.len() as u32);
            let arity_variants_array = self
                .builder
                .build_alloca(arity_variants_array_type, "defn_multi_arity_variants")
                .unwrap();

            for (i, function) in arity_call_frames.iter().enumerate() {
                let variant_ptr = unsafe {
                    self.builder
                        .build_gep(
                            arity_variants_array_type,
                            arity_variants_array,
                            &[i32_type.const_zero(), i32_type.const_int(i as u64, false)],
                            &format!("defn_multi_variant_{}", i),
                        )
                        .unwrap()
                };

                let arity_field_ptr = unsafe {
                    self.builder
                        .build_gep(
                            arity_variant_type,
                            variant_ptr,
                            &[i32_type.const_zero(), i32_type.const_zero()],
                            "defn_multi_arity_field",
                        )
                        .unwrap()
                };
                let runtime_arity = Self::runtime_arity(
                    arities[i].params.len(),
                    arities[i].rest_param.is_some(),
                );
                let arity_val = i32_type.const_int(runtime_arity as u64, true);
                self.builder
                    .build_store(arity_field_ptr, arity_val)
                    .unwrap();

                let func_ptr_field_ptr = unsafe {
                    self.builder
                        .build_gep(
                            arity_variant_type,
                            variant_ptr,
                            &[i32_type.const_zero(), i32_type.const_int(1, false)],
                            "defn_multi_func_ptr_field",
                        )
                        .unwrap()
                };
                let fn_ptr = function.as_global_value().as_pointer_value();
                self.builder
                    .build_store(func_ptr_field_ptr, fn_ptr)
                    .unwrap();
            }

            let arities_ptr = self
                .builder
                .build_pointer_cast(
                    arity_variants_array,
                    value_ptr_type,
                    "defn_multi_arities_ptr",
                )
                .unwrap();
            let multi_arity_function_new_fn = self
                .module
                .get_function("clorus_multi_arity_function_new_call_frame")
                .ok_or("clorus_multi_arity_function_new_call_frame not declared")?;
            let arity_count = i32_type.const_int(arity_functions.len() as u64, false);
            let env_ptr = self.context.ptr_type(AddressSpace::default())
                .const_null();
            let env_size = i32_type.const_zero();
            self.builder
                .build_call(
                    multi_arity_function_new_fn,
                    &[
                        arities_ptr.into(),
                        arity_count.into(),
                        env_ptr.into(),
                        env_size.into(),
                    ],
                    "defn_multi_value",
                )
                .unwrap()
                .try_as_basic_value()
                .left()
                .unwrap()
                .into_pointer_value()
        };

        // defn is def of a function: the var, which it evaluates to.
        let var = self.define_var(name, multi_fn_value, metadata)?;
        self.release_value(multi_fn_value)?;
        Ok(var)
    }
}
