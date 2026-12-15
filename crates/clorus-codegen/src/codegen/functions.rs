use super::bodies::Arity;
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
        let mut rest_seq = None;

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
            rest_seq = Some(rest);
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
        // The target borrows its parameters, the rest seq among them.
        if let Some(rest) = rest_seq {
            self.release_all(&[rest])?;
        }
        self.builder.build_return(Some(&result)).unwrap();

        if let Some(block) = saved_block {
            self.builder.position_at_end(block);
        }
        Ok(adapter)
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

        self.compile_function_body(
            function,
            Arity { params, rest_param: rest_param.as_ref(), body },
            |_, _| Ok(Vec::new()),
        )?;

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
        self.track_direct_calls(name, var)?;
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

        // Now compile all function bodies (they can call any arity, including themselves)
        for (arity, (_, function)) in arities.iter().zip(&arity_functions) {
            self.compile_function_body(
                *function,
                Arity { params: &arity.params, rest_param: arity.rest_param.as_ref(), body: &arity.body },
                |_, _| Ok(Vec::new()),
            )?;
        }

        // Build a multi-arity function value and store it in Var-backed global.
        let multi_fn_value = {
            let i32_type = self.context.i32_type();
            let arity_variant_type = self
                .context
                .struct_type(&[i32_type.into(), value_ptr_type.into()], false);
            let arity_variants_array_type =
                arity_variant_type.array_type(arity_functions.len() as u32);
            let arity_variants_array = self.entry_alloca(arity_variants_array_type, "defn_multi_arity_variants");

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
        self.track_direct_calls(name, var)?;
        Ok(var)
    }
}
