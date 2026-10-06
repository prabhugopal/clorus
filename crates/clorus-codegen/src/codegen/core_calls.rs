use super::*;

impl<'ctx> CodeGen<'ctx> {
    /// Compile one direct `<!` or `>!` parking point and an optional ordinary
    /// suffix. The continuation carries the suffix's lexical captures across
    /// the suspension boundary; later stages extend this to another parking
    /// point in that suffix.
    fn compile_direct_park_go(
        &mut self,
        operation: super::go_lowering::ParkingOperation,
        args: &[Expr],
        completion: Option<&Expr>,
        resumed_binding: Option<&str>,
    ) -> Result<PointerValue<'ctx>, String> {
        let expected_arity = match operation {
            super::go_lowering::ParkingOperation::Take => 1,
            super::go_lowering::ParkingOperation::Put => 2,
            super::go_lowering::ParkingOperation::Alts => {
                return Err("alts! parking lowering is not implemented yet".to_string())
            }
        };
        if args.len() != expected_arity {
            let name = match operation {
                super::go_lowering::ParkingOperation::Take => "<!",
                super::go_lowering::ParkingOperation::Put => ">!",
                super::go_lowering::ParkingOperation::Alts => "alts!",
            };
            return Err(format!("{} requires {} argument{}", name, expected_arity, if expected_arity == 1 { "" } else { "s" }));
        }

        let completion_free_vars = completion
            .map(|expr| self.find_free_variables(expr))
            .unwrap_or_default();

        let value_ptr_type = self
            .context
            .i8_type()
            .ptr_type(inkwell::AddressSpace::default());
        let continuation_name = self.next_generated_name("go_park_continuation");
        let continuation_type = value_ptr_type.fn_type(
            &[
                value_ptr_type.into(), // captures (reserved for later states)
                value_ptr_type.into(), // resumed channel result
                value_ptr_type.into(), // go result channel
            ],
            false,
        );
        let continuation = self.module.add_function(&continuation_name, continuation_type, None);

        let saved_block = self.builder.get_insert_block();
        let saved_vars = self.variables.clone();
        let entry = self.context.append_basic_block(continuation, "entry");
        self.builder.position_at_end(entry);

        // A continuation must never reference caller stack allocas: its
        // original go frame is gone while it is parked. Recreate every free
        // variable from the heap-owned capture vector before compiling the
        // suffix that follows the parking operation.
        self.variables.clear();
        let captures_param = continuation.get_nth_param(0).unwrap().into_pointer_value();
        if !completion_free_vars.is_empty() {
            let nth_fn = self
                .module
                .get_function("clorus_vector_nth")
                .ok_or("clorus_vector_nth not declared")?;
            for (index, var_name) in completion_free_vars.iter().enumerate() {
                let captured = self
                    .builder
                    .build_call(
                        nth_fn,
                        &[
                            captures_param.into(),
                            self.context.i64_type().const_int(index as u64, false).into(),
                        ],
                        &format!("go_park_capture_{}", var_name),
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                let alloca = self.create_entry_block_alloca(var_name);
                self.builder.build_store(alloca, captured).unwrap();
                self.variables.insert(var_name.clone(), alloca);
            }
        }

        let resumed_value = continuation.get_nth_param(1).unwrap().into_pointer_value();
        let result_channel = continuation.get_nth_param(2).unwrap().into_pointer_value();
        if let Some(binding) = resumed_binding {
            // `(let [value (<! ch)] ...)` is the idiomatic shape for a
            // parking take.  The original frame no longer exists when the
            // channel wakes us, so bind the resumed value in the continuation
            // frame before compiling the suffix.
            let alloca = self.create_entry_block_alloca(binding);
            self.builder.build_store(alloca, resumed_value).unwrap();
            self.variables.insert(binding.to_string(), alloca);
        }
        let chan_put_fn = self
            .module
            .get_function("clorus_chan_put")
            .ok_or("clorus_chan_put not declared")?;
        let chained_completion = completion.and_then(|completion| match completion {
            Expr::Do { exprs } => Self::leading_parking_form(exprs),
            _ => None,
        });
        if let Some((next_operation, next_args, next_tail)) = chained_completion {
            // The resumed binding is now present in `self.variables`, so the
            // next state captures it just like any other lexical value.
            self.emit_chained_park_state(
                next_operation,
                next_args,
                next_tail,
                result_channel,
            )?;
        } else {
            let completion_value = if let Some(completion) = completion {
                self.compile_expr(completion)?
            } else {
                resumed_value
            };
            self.builder
                .build_call(
                    chan_put_fn,
                    &[result_channel.into(), completion_value.into()],
                    "go_park_complete",
                )
                .unwrap();
        }
        let nil_fn = self
            .module
            .get_function("clorus_value_nil")
            .ok_or("clorus_value_nil not declared")?;
        let nil = self
            .builder
            .build_call(nil_fn, &[], "go_park_nil")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();
        self.builder.build_return(Some(&nil)).unwrap();

        if let Some(block) = saved_block {
            self.builder.position_at_end(block);
        }
        self.variables = saved_vars;
        self.functions.insert(continuation_name, continuation);

        // Register the operation first. There is no worker waiting at this
        // point: the runtime retains the continuation only if the channel
        // cannot complete immediately.
        let channel = self.compile_expr(&args[0])?;
        let result_chan_fn = self
            .module
            .get_function("clorus_chan")
            .ok_or("clorus_chan not declared")?;
        let result_channel = self
            .builder
            .build_call(
                result_chan_fn,
                &[self.context.i64_type().const_int(1, false).into()],
                "go_park_result_channel",
            )
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();
        let continuation_ptr = self
            .builder
            .build_pointer_cast(
                continuation.as_global_value().as_pointer_value(),
                value_ptr_type,
                "go_park_continuation_ptr",
            )
            .unwrap();
        let vector_empty_fn = self
            .module
            .get_function("clorus_vector_empty")
            .ok_or("clorus_vector_empty not declared")?;
        let mut captures = self
            .builder
            .build_call(vector_empty_fn, &[], "go_park_captures")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();
        if !completion_free_vars.is_empty() {
            let vector_conj_fn = self
                .module
                .get_function("clorus_vector_conj")
                .ok_or("clorus_vector_conj not declared")?;
            for var_name in &completion_free_vars {
                let alloca = self
                    .variables
                    .get(var_name)
                    .ok_or_else(|| format!("Variable not found: {}", var_name))?;
                let value = self
                    .builder
                    .build_load(value_ptr_type, *alloca, &format!("go_park_capture_{}", var_name))
                    .unwrap()
                    .into_pointer_value();
                captures = self
                    .builder
                    .build_call(
                        vector_conj_fn,
                        &[captures.into(), value.into()],
                        "go_park_capture_conj",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
            }
        }

        let (park_fn_name, park_args): (&str, Vec<BasicMetadataValueEnum<'ctx>>) = match operation {
            super::go_lowering::ParkingOperation::Take => (
                "clorus_chan_park_take",
                vec![
                    channel.into(),
                    continuation_ptr.into(),
                    captures.into(),
                    result_channel.into(),
                ],
            ),
            super::go_lowering::ParkingOperation::Put => {
                let value = self.compile_expr(&args[1])?;
                (
                    "clorus_chan_park_put",
                    vec![
                        channel.into(),
                        value.into(),
                        continuation_ptr.into(),
                        captures.into(),
                        result_channel.into(),
                    ],
                )
            }
            super::go_lowering::ParkingOperation::Alts => unreachable!(),
        };
        let park_fn = self
            .module
            .get_function(park_fn_name)
            .ok_or_else(|| format!("{} not declared", park_fn_name))?;
        self.builder
            .build_call(park_fn, &park_args, "go_park_register")
            .unwrap();
        Ok(result_channel)
    }

    fn leading_parking_form(forms: &[Expr]) -> Option<(super::go_lowering::ParkingOperation, &[Expr], &[Expr])> {
        let (first, tail) = forms.split_first()?;
        let Expr::Call { func, args } = first else {
            return None;
        };
        let operation = match func.as_str() {
            "<!" => super::go_lowering::ParkingOperation::Take,
            ">!" => super::go_lowering::ParkingOperation::Put,
            "alts!" => super::go_lowering::ParkingOperation::Alts,
            _ => return None,
        };
        Some((operation, args, tail))
    }

    fn forms_expr(forms: &[Expr]) -> Option<Expr> {
        match forms {
            [] => None,
            [expr] => Some(expr.clone()),
            exprs => Some(Expr::Do { exprs: exprs.to_vec() }),
        }
    }

    /// Emit one resumable state into the current function. Unlike the first
    /// parking slice above, this keeps the supplied result channel and can
    /// recursively emit another state when the suffix starts with `<!`/`>!`.
    fn emit_chained_park_state(
        &mut self,
        operation: super::go_lowering::ParkingOperation,
        args: &[Expr],
        tail: &[Expr],
        result_channel: PointerValue<'ctx>,
    ) -> Result<(), String> {
        let expected_arity = match operation {
            super::go_lowering::ParkingOperation::Take => 1,
            super::go_lowering::ParkingOperation::Put => 2,
            super::go_lowering::ParkingOperation::Alts => {
                return Err("alts! parking lowering is not implemented yet".to_string())
            }
        };
        if args.len() != expected_arity {
            return Err(format!("parking operation requires {} argument(s)", expected_arity));
        }

        let tail_expr = Self::forms_expr(tail);
        let free_vars = tail_expr
            .as_ref()
            .map(|expr| self.find_free_variables(expr))
            .unwrap_or_default();
        let value_ptr_type = self.context.i8_type().ptr_type(inkwell::AddressSpace::default());
        let continuation_name = self.next_generated_name("go_park_continuation");
        let continuation_type = value_ptr_type.fn_type(
            &[value_ptr_type.into(), value_ptr_type.into(), value_ptr_type.into()],
            false,
        );
        let continuation = self.module.add_function(&continuation_name, continuation_type, None);

        let saved_block = self.builder.get_insert_block();
        let saved_vars = self.variables.clone();
        let entry = self.context.append_basic_block(continuation, "entry");
        self.builder.position_at_end(entry);
        self.variables.clear();

        let captures_param = continuation.get_nth_param(0).unwrap().into_pointer_value();
        if !free_vars.is_empty() {
            let nth_fn = self.module.get_function("clorus_vector_nth")
                .ok_or("clorus_vector_nth not declared")?;
            for (index, var_name) in free_vars.iter().enumerate() {
                let captured = self.builder.build_call(
                    nth_fn,
                    &[
                        captures_param.into(),
                        self.context.i64_type().const_int(index as u64, false).into(),
                    ],
                    &format!("go_park_capture_{}", var_name),
                ).unwrap().try_as_basic_value().left().unwrap().into_pointer_value();
                let alloca = self.create_entry_block_alloca(var_name);
                self.builder.build_store(alloca, captured).unwrap();
                self.variables.insert(var_name.clone(), alloca);
            }
        }

        let resumed = continuation.get_nth_param(1).unwrap().into_pointer_value();
        let continuation_result = continuation.get_nth_param(2).unwrap().into_pointer_value();
        if let Some((next_op, next_args, next_tail)) = Self::leading_parking_form(tail) {
            self.emit_chained_park_state(next_op, next_args, next_tail, continuation_result)?;
        } else {
            let value = if let Some(expr) = &tail_expr {
                self.compile_expr(expr)?
            } else {
                resumed
            };
            let put_fn = self.module.get_function("clorus_chan_put")
                .ok_or("clorus_chan_put not declared")?;
            self.builder.build_call(
                put_fn,
                &[continuation_result.into(), value.into()],
                "go_park_complete",
            ).unwrap();
        }
        let nil_fn = self.module.get_function("clorus_value_nil")
            .ok_or("clorus_value_nil not declared")?;
        let nil = self.builder.build_call(nil_fn, &[], "go_park_nil")
            .unwrap().try_as_basic_value().left().unwrap().into_pointer_value();
        self.builder.build_return(Some(&nil)).unwrap();

        if let Some(block) = saved_block {
            self.builder.position_at_end(block);
        }
        self.variables = saved_vars;
        self.functions.insert(continuation_name, continuation);

        let channel = self.compile_expr(&args[0])?;
        let continuation_ptr = self.builder.build_pointer_cast(
            continuation.as_global_value().as_pointer_value(),
            value_ptr_type,
            "go_park_continuation_ptr",
        ).unwrap();
        let empty_fn = self.module.get_function("clorus_vector_empty")
            .ok_or("clorus_vector_empty not declared")?;
        let mut captures = self.builder.build_call(empty_fn, &[], "go_park_captures")
            .unwrap().try_as_basic_value().left().unwrap().into_pointer_value();
        if !free_vars.is_empty() {
            let conj_fn = self.module.get_function("clorus_vector_conj")
                .ok_or("clorus_vector_conj not declared")?;
            for var_name in &free_vars {
                let alloca = self.variables.get(var_name)
                    .ok_or_else(|| format!("Variable not found: {}", var_name))?;
                let value = self.builder.build_load(value_ptr_type, *alloca, &format!("go_park_capture_{}", var_name))
                    .unwrap().into_pointer_value();
                captures = self.builder.build_call(
                    conj_fn,
                    &[captures.into(), value.into()],
                    "go_park_capture_conj",
                ).unwrap().try_as_basic_value().left().unwrap().into_pointer_value();
            }
        }

        let (runtime_name, runtime_args): (&str, Vec<BasicMetadataValueEnum<'ctx>>) = match operation {
            super::go_lowering::ParkingOperation::Take => (
                "clorus_chan_park_take",
                vec![channel.into(), continuation_ptr.into(), captures.into(), result_channel.into()],
            ),
            super::go_lowering::ParkingOperation::Put => {
                let value = self.compile_expr(&args[1])?;
                (
                    "clorus_chan_park_put",
                    vec![channel.into(), value.into(), continuation_ptr.into(), captures.into(), result_channel.into()],
                )
            }
            super::go_lowering::ParkingOperation::Alts => unreachable!(),
        };
        let runtime_fn = self.module.get_function(runtime_name)
            .ok_or_else(|| format!("{} not declared", runtime_name))?;
        self.builder.build_call(runtime_fn, &runtime_args, "go_park_register").unwrap();
        Ok(())
    }

    fn compile_chained_park_go(
        &mut self,
        operation: super::go_lowering::ParkingOperation,
        args: &[Expr],
        tail: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        let chan_fn = self.module.get_function("clorus_chan")
            .ok_or("clorus_chan not declared")?;
        let result_channel = self.builder.build_call(
            chan_fn,
            &[self.context.i64_type().const_int(1, false).into()],
            "go_park_result_channel",
        ).unwrap().try_as_basic_value().left().unwrap().into_pointer_value();
        self.emit_chained_park_state(operation, args, tail, result_channel)?;
        Ok(result_channel)
    }

    /// Extracts an instance's runtime type name (the same `:__type__` map
    /// key real protocol method dispatch reads -- see the `Defprotocol`
    /// dispatch codegen) as a C string pointer, for `satisfies?`/
    /// `implements?`'s value-oriented argument. A value with no `:__type__`
    /// (e.g. a plain map) yields a null C string, which
    /// `clorus_protocol_satisfies_type_i32` safely treats as "no match".
    fn extract_instance_type_cstr(
        &mut self,
        val: PointerValue<'ctx>,
        keyword_fn: inkwell::values::FunctionValue<'ctx>,
        map_get_fn: inkwell::values::FunctionValue<'ctx>,
        string_data_fn: inkwell::values::FunctionValue<'ctx>,
    ) -> Result<PointerValue<'ctx>, String> {
        let type_key_str = self
            .builder
            .build_global_string_ptr("__type__", "satisfies_type_key")
            .unwrap();
        let type_key = self
            .builder
            .build_call(
                keyword_fn,
                &[type_key_str.as_pointer_value().into()],
                "satisfies_type_key_kw",
            )
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();

        let type_val = self
            .builder
            .build_call(
                map_get_fn,
                &[val.into(), type_key.into()],
                "satisfies_type_val",
            )
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();

        Ok(self
            .builder
            .build_call(string_data_fn, &[type_val.into()], "satisfies_type_cstr")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value())
    }

    /// Helper: compile string expression to C string pointer.
    /// Handles both string literals and values that evaluate to strings.
    pub(super) fn compile_string_to_ptr(
        &mut self,
        expr: &Expr,
    ) -> Result<PointerValue<'ctx>, String> {
        match expr {
            Expr::String(s) => {
                let c_str = self.builder.build_global_string_ptr(s, "str").unwrap();
                Ok(c_str.as_pointer_value())
            }
            Expr::Symbol(_) => {
                let value_ptr = self.compile_expr(expr)?;
                Ok(self.extract_cstring_from_value(value_ptr))
            }
            _ => Err("Expected string literal or string variable".to_string()),
        }
    }

    /// Compile clorus.core function calls (Clojure-style convenience functions)
    pub(super) fn compile_core_call(
        &mut self,
        func: &str,
        args: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        if func == "lazy-seq" {
            if args.is_empty() {
                return Err("lazy-seq requires at least one body expression".to_string());
            }

            // This is a special form, not a source-level function: compiling
            // the body as a zero-arity closure is what preserves laziness and
            // permits lexical captures. The native cell owns memoization,
            // lifecycle, and force synchronization.
            let body = if args.len() == 1 {
                args[0].clone()
            } else {
                Expr::Do {
                    exprs: args.to_vec(),
                }
            };
            let thunk = self.compile_expr(&Expr::Fn {
                params: Vec::new(),
                rest_param: None,
                body: Box::new(body),
            })?;
            let constructor = self
                .module
                .get_function("clorus_lazy_seq_new")
                .ok_or("clorus_lazy_seq_new not declared")?;
            let result = self
                .builder
                .build_call(constructor, &[thunk.into()], "lazy_seq_new")
                .unwrap();
            return Ok(result
                .try_as_basic_value()
                .left()
                .unwrap()
                .into_pointer_value());
        }

        // Numeric helpers present in clorus.core and frequently used qualified:
        // (inc x), (dec x), (zero? x)
        match func {
            "inc" => {
                if args.len() != 1 {
                    return Err("inc requires 1 argument".to_string());
                }
                let rewritten = vec![args[0].clone(), Expr::Long(1)];
                return self.compile_add(&rewritten);
            }
            "dec" => {
                if args.len() != 1 {
                    return Err("dec requires 1 argument".to_string());
                }
                let rewritten = vec![args[0].clone(), Expr::Long(1)];
                return self.compile_sub(&rewritten);
            }
            "zero?" => {
                if args.len() != 1 {
                    return Err("zero? requires 1 argument".to_string());
                }
                let rewritten = vec![args[0].clone(), Expr::Long(0)];
                return self.compile_eq(&rewritten);
            }
            _ => {}
        }

        if let Some(result) = self.compile_simple_mapped_call(func, args) {
            return result;
        }

        if let Some(runtime_predicate) = match func {
            "string?" | "__clorus_is_string" => Some("clorus_is_string_i32"),
            "char?" | "__clorus_is_char" => Some("clorus_is_char_i32"),
            "number?" | "__clorus_is_number" => Some("clorus_is_number_i32"),
            "vector?" | "__clorus_is_vector" => Some("clorus_is_vector_i32"),
            "list?" | "__clorus_is_list" => Some("clorus_is_list_i32"),
            "map?" | "__clorus_is_map" => Some("clorus_is_map_i32"),
            "set?" | "__clorus_is_set" => Some("clorus_is_set_i32"),
            "keyword?" | "__clorus_is_keyword" => Some("clorus_is_keyword_i32"),
            "symbol?" | "__clorus_is_symbol" => Some("clorus_is_symbol_i32"),
            "nil?" | "__clorus_is_nil" => Some("clorus_is_nil_i32"),
            "boolean?" | "bool?" | "__clorus_is_bool" => Some("clorus_is_bool_i32"),
            "seq?" | "__clorus_is_seq" => Some("clorus_is_seq_i32"),
            "coll?" | "__clorus_is_coll" => Some("clorus_is_coll_i32"),
            "fn?" | "__clorus_is_fn" => Some("clorus_is_fn_i32"),
            "__clorus_regex_valid" => Some("clorus_regex_valid_i32"),
            _ => None,
        } {
            return self.compile_unary_predicate_call(func, runtime_predicate, args);
        }

        if func == "isa?" {
            return self.compile_binary_predicate_call("isa?", "clorus_isa_i32", args);
        }

        if func == "satisfies?" || func == "extends?" || func == "implements?" {
            if args.len() != 2 {
                return Err(format!(
                    "{} requires 2 arguments: protocol, type-or-value",
                    func
                ));
            }

            let protocol_name_raw = match &args[0] {
                Expr::Symbol(s) | Expr::String(s) | Expr::Keyword(s) => s.clone(),
                _ => {
                    return Err(format!(
                        "{} requires a protocol symbol/string/keyword as first argument",
                        func
                    ));
                }
            };
            let protocol_name = protocol_name_raw
                .split('/')
                .last()
                .unwrap_or(&protocol_name_raw)
                .to_string();

            let keyword_fn = self
                .module
                .get_function("clorus_keyword")
                .ok_or("clorus_keyword not declared")?;
            let map_get_fn = self
                .module
                .get_function("clorus_map_get")
                .ok_or("clorus_map_get not declared")?;
            let string_data_fn = self
                .module
                .get_function("clorus_string_data")
                .ok_or("clorus_string_data not declared")?;
            let satisfies_fn = self
                .module
                .get_function("clorus_protocol_satisfies_type_i32")
                .ok_or("clorus_protocol_satisfies_type_i32 not declared")?;
            let bool_fn = self
                .module
                .get_function("clorus_value_boolean")
                .ok_or("clorus_value_boolean not declared")?;
            // `extends?` takes a TYPE (a bare type-name symbol/string, e.g.
            // `(extends? P QImpl)`/`(extends? P "QImpl")` -- QImpl itself
            // isn't a bound value, only its `->QImpl` constructor is).
            // `implements?`/`satisfies?` take a VALUE (an instance, e.g.
            // `(satisfies? P ok)` where `ok` is a local bound to `(->QImpl
            // 7)`) -- `satisfies?` additionally accepts a bare type name
            // too, as a convenience. Both conventions can use a bare
            // `Expr::Symbol` (`QImpl` vs `ok` are syntactically identical),
            // so a literal string/keyword is always a type name, but a
            // symbol must be resolved dynamically: try compiling it as an
            // ordinary (bound) expression first -- an unbound name (like a
            // deftype's own type name, which binds no variable) fails with
            // "Undefined variable" and *never* emits any IR before that
            // Err (checked: every branch up to that point is a table
            // lookup), so falling back to treating its text as a literal
            // type name on failure is safe.
            let type_cstr = match &args[1] {
                Expr::String(s) | Expr::Keyword(s) => {
                    self.builder
                        .build_global_string_ptr(s, "protocol_type_name")
                        .unwrap()
                        .as_pointer_value()
                }
                Expr::Symbol(s) => match self.compile_expr(&args[1]) {
                    Ok(val) => self.extract_instance_type_cstr(
                        val,
                        keyword_fn,
                        map_get_fn,
                        string_data_fn,
                    )?,
                    Err(_) => {
                        let ty_name = s.split('/').last().unwrap_or(s);
                        self.builder
                            .build_global_string_ptr(ty_name, "protocol_type_name")
                            .unwrap()
                            .as_pointer_value()
                    }
                },
                _ => {
                    let val = self.compile_expr(&args[1])?;
                    self.extract_instance_type_cstr(val, keyword_fn, map_get_fn, string_data_fn)?
                }
            };

            let protocol_name_str = self
                .builder
                .build_global_string_ptr(&protocol_name, "satisfies_protocol_name")
                .unwrap();
            let satisfies_i32 = self
                .builder
                .build_call(
                    satisfies_fn,
                    &[
                        type_cstr.into(),
                        protocol_name_str.as_pointer_value().into(),
                    ],
                    "satisfies_i32",
                )
                .unwrap()
                .try_as_basic_value()
                .left()
                .unwrap()
                .into_int_value();
            let satisfies_bool = self
                .builder
                .build_int_compare(
                    IntPredicate::NE,
                    satisfies_i32,
                    self.context.i32_type().const_zero(),
                    "satisfies_bool",
                )
                .unwrap();

            let boxed = self
                .builder
                .build_call(bool_fn, &[satisfies_bool.into()], "satisfies_boxed")
                .unwrap()
                .try_as_basic_value()
                .left()
                .unwrap()
                .into_pointer_value();
            return Ok(boxed);
        }

        match func {
            "gensym" => {
                if args.len() > 1 {
                    return Err("gensym takes 0 or 1 argument".to_string());
                }

                let prefix_cstr = if args.is_empty() {
                    self.context
                        .i8_type()
                        .ptr_type(inkwell::AddressSpace::default())
                        .const_null()
                } else {
                    self.compile_string_to_ptr(&args[0])?
                };

                let gensym_fn = self
                    .module
                    .get_function("clorus_gensym")
                    .ok_or("clorus_gensym not declared")?;

                let result = self
                    .builder
                    .build_call(gensym_fn, &[prefix_cstr.into()], "gensym_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }
            "derive" => self.compile_simple_2arg_call("derive", "clorus_derive", args),
            "underive" => self.compile_simple_2arg_call("underive", "clorus_underive", args),
            "keyword" => {
                // keyword accepts a name or namespace/name pair. Different
                // from compiler-internal clorus_keyword calls, this path
                // constructs a keyword from runtime values.
                let name_expr = match args {
                    [name] => name.clone(),
                    [namespace, name] => Expr::Call {
                        func: "str".to_string(),
                        args: vec![namespace.clone(), Expr::String("/".to_string()), name.clone()],
                    },
                    _ => {
                        return Err("keyword requires 1 or 2 arguments: [namespace] name".to_string())
                    }
                };
                let str_val = self.compile_expr(&name_expr)?;
                let cstr_ptr = self.extract_cstring_from_value(str_val);
                let keyword_fn = self
                    .module
                    .get_function("clorus_keyword")
                    .ok_or("clorus_keyword not declared")?;
                let result = self
                    .builder
                    .build_call(keyword_fn, &[cstr_ptr.into()], "keyword_call")
                    .unwrap();
                Ok(result.try_as_basic_value().left().unwrap().into_pointer_value())
            }
            "symbol" => {
                // symbol mirrors keyword's one- and two-argument construction
                // forms but interns a symbol value instead of a keyword.
                let name_expr = match args {
                    [name] => name.clone(),
                    [namespace, name] => Expr::Call {
                        func: "str".to_string(),
                        args: vec![namespace.clone(), Expr::String("/".to_string()), name.clone()],
                    },
                    _ => {
                        return Err("symbol requires 1 or 2 arguments: [namespace] name".to_string())
                    }
                };
                let str_val = self.compile_expr(&name_expr)?;
                let cstr_ptr = self.extract_cstring_from_value(str_val);
                let symbol_fn = self
                    .module
                    .get_function("clorus_symbol")
                    .ok_or("clorus_symbol not declared")?;
                let result = self
                    .builder
                    .build_call(symbol_fn, &[cstr_ptr.into()], "symbol_call")
                    .unwrap();
                Ok(result.try_as_basic_value().left().unwrap().into_pointer_value())
            }
            "namespace" => {
                if args.len() != 1 {
                    return Err("namespace requires 1 argument: keyword or symbol".to_string());
                }
                let val = self.compile_expr(&args[0])?;
                let namespace_fn = self
                    .module
                    .get_function("clorus_namespace")
                    .ok_or("clorus_namespace not declared")?;
                let result = self
                    .builder
                    .build_call(namespace_fn, &[val.into()], "namespace_call")
                    .unwrap();
                Ok(result.try_as_basic_value().left().unwrap().into_pointer_value())
            }
            "name" => {
                // name takes 1 arg: a keyword, symbol, or string -- returns
                // its name with no leading `:`/namespace, or the string
                // itself unchanged. (name :foo) => "foo".
                if args.len() != 1 {
                    return Err("name requires 1 argument: keyword, symbol, or string".to_string());
                }
                let val = self.compile_expr(&args[0])?;
                let name_fn = self
                    .module
                    .get_function("clorus_name")
                    .ok_or("clorus_name not declared")?;
                let result = self
                    .builder
                    .build_call(name_fn, &[val.into()], "name_call")
                    .unwrap();
                let str_ptr = result.try_as_basic_value().left().unwrap().into_pointer_value();
                Ok(self.box_owned_c_string(str_ptr))
            }
            "slurp" => {
                // slurp takes 1 arg: path (string)
                if args.len() != 1 {
                    return Err("slurp requires 1 argument: path".to_string());
                }

                let path_ptr = self.compile_string_to_ptr(&args[0])?;

                let slurp_fn = self
                    .module
                    .get_function("clorus_slurp")
                    .ok_or("slurp not declared. Did you forget (use clorus.core)?")?;

                let result = self
                    .builder
                    .build_call(slurp_fn, &[path_ptr.into()], "slurp_call")
                    .unwrap();

                // slurp returns an owned *mut c_char (CString::into_raw()).
                // Box it into a Value* string and free the source buffer.
                let str_ptr = result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                Ok(self.box_owned_c_string(str_ptr))
            }

            "spit" => {
                // spit takes 2 args: path (string), content (string)
                if args.len() != 2 {
                    return Err("spit requires 2 arguments: path, content".to_string());
                }

                let path_ptr = self.compile_string_to_ptr(&args[0])?;
                let content_ptr = self.compile_string_to_ptr(&args[1])?;

                let spit_fn = self
                    .module
                    .get_function("clorus_spit")
                    .ok_or("spit not declared. Did you forget (use clorus.core)?")?;

                let result = self
                    .builder
                    .build_call(spit_fn, &[path_ptr.into(), content_ptr.into()], "spit_call")
                    .unwrap();

                // spit returns i32 (1 = success, 0 = failure)
                let i32_result = result.try_as_basic_value().left().unwrap().into_int_value();
                let float_result = self
                    .builder
                    .build_unsigned_int_to_float(
                        i32_result,
                        self.context.f64_type(),
                        "i32_to_float",
                    )
                    .unwrap();

                Ok(self.box_number(float_result))
            }

            "get" => {
                // get takes 2-3 args: collection, key, [default]
                if args.len() < 2 || args.len() > 3 {
                    return Err(
                        "get requires 2 or 3 arguments: collection, key, [default]".to_string()
                    );
                }

                let coll_ptr = self.compile_expr(&args[0])?;
                let key_ptr = self.compile_expr(&args[1])?;

                let get_fn = self
                    .module
                    .get_function("clorus_get")
                    .ok_or("get not declared")?;

                if args.len() == 3 {
                    let default_ptr = self.compile_expr(&args[2])?;
                    let get_or_fn = self
                        .module
                        .get_function("clorus_get_or")
                        .ok_or("clorus_get_or not declared")?;
                    let result = self
                        .builder
                        .build_call(
                            get_or_fn,
                            &[coll_ptr.into(), key_ptr.into(), default_ptr.into()],
                            "get_or_call",
                        )
                        .unwrap();
                    Ok(result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value())
                } else {
                    let result = self
                        .builder
                        .build_call(get_fn, &[coll_ptr.into(), key_ptr.into()], "get_call")
                        .unwrap();
                    Ok(result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value())
                }
            }

            "get-in" => {
                // get-in takes 2-3 args: map, key-path, [default]
                if args.len() < 2 || args.len() > 3 {
                    return Err(
                        "get-in requires 2 or 3 arguments: map, key-path, [default]"
                            .to_string(),
                    );
                }

                let map_ptr = self.compile_expr(&args[0])?;
                let path_ptr = self.compile_expr(&args[1])?;
                if args.len() == 3 {
                    let default_ptr = self.compile_expr(&args[2])?;
                    self.call_runtime_fn(
                        "clorus_map_get_in_or",
                        &[map_ptr.into(), path_ptr.into(), default_ptr.into()],
                        "get_in_or_call",
                    )
                } else {
                    self.call_runtime_fn(
                        "clorus_map_get_in",
                        &[map_ptr.into(), path_ptr.into()],
                        "get_in_call",
                    )
                }
            }

            "assoc-in" => {
                if args.len() != 3 {
                    return Err("assoc-in requires 3 arguments: map, key-path, value".to_string());
                }
                self.compile_simple_3arg_call("assoc-in", "clorus_map_assoc_in", args)
            }

            "update-in" => {
                // update-in takes 3+ args:
                // (update-in m ks f) or (update-in m ks f a b ...)
                if args.len() < 3 {
                    return Err(
                        "update-in requires at least 3 arguments: map, key-path, function, [args...]"
                            .to_string(),
                    );
                }

                let map_ptr = self.compile_expr(&args[0])?;
                let path_ptr = self.compile_expr(&args[1])?;
                let func_ptr = self.compile_expr(&args[2])?;
                let current_value = self.call_runtime_fn(
                    "clorus_map_get_in",
                    &[map_ptr.into(), path_ptr.into()],
                    "update_in_current",
                )?;

                let i8_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let mut call_args: Vec<PointerValue<'ctx>> = vec![current_value];
                for arg in args.iter().skip(3) {
                    call_args.push(self.compile_expr(arg)?);
                }

                let args_array_ptr = if call_args.is_empty() {
                    i8_ptr_type.ptr_type(AddressSpace::default()).const_null()
                } else {
                    let array_type = i8_ptr_type.array_type(call_args.len() as u32);
                    let array_alloca = self.builder.build_alloca(array_type, "update_in_args_array").unwrap();
                    for (i, arg_val) in call_args.iter().enumerate() {
                        let elem_ptr = unsafe {
                            self.builder
                                .build_gep(
                                    array_type,
                                    array_alloca,
                                    &[
                                        self.context.i32_type().const_zero(),
                                        self.context.i32_type().const_int(i as u64, false),
                                    ],
                                    &format!("update_in_arg_{}_ptr", i),
                                )
                                .unwrap()
                        };
                        self.builder.build_store(elem_ptr, *arg_val).unwrap();
                    }
                    self.builder
                        .build_pointer_cast(
                            array_alloca,
                            i8_ptr_type.ptr_type(AddressSpace::default()),
                            "update_in_args_array_cast",
                        )
                        .unwrap()
                };

                let function_call_fn = self
                    .module
                    .get_function("clorus_function_call")
                    .ok_or("clorus_function_call not declared")?;
                let arg_count_val = self
                    .context
                    .i32_type()
                    .const_int(call_args.len() as u64, false);
                let updated_value = self
                    .builder
                    .build_call(
                        function_call_fn,
                        &[func_ptr.into(), args_array_ptr.into(), arg_count_val.into()],
                        "update_in_apply_call",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                self.call_runtime_fn(
                    "clorus_map_assoc_in",
                    &[map_ptr.into(), path_ptr.into(), updated_value.into()],
                    "update_in_assoc_call",
                )
            }

            "nth" => {
                // nth takes 2-3 args: collection, index, [default]
                if args.len() < 2 || args.len() > 3 {
                    return Err("nth requires 2 or 3 arguments: collection, index, [default]".to_string());
                }

                let coll_ptr = self.compile_expr(&args[0])?;
                let index_ptr = self.compile_expr(&args[1])?;

                // Unbox index to i64
                let index_float = self.unbox_number(index_ptr);
                let index_i64 = self
                    .builder
                    .build_float_to_signed_int(index_float, self.context.i64_type(), "index_to_i64")
                    .unwrap();

                let nth_fn = self
                    .module
                    .get_function("clorus_nth")
                    .ok_or("nth not declared")?;

                let result = self
                    .builder
                    .build_call(nth_fn, &[coll_ptr.into(), index_i64.into()], "nth_call")
                    .unwrap();
                let result_ptr = result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // If we have a default value and result is nil, return default.
                if args.len() == 3 {
                    let is_nil_fn = self
                        .module
                        .get_function("clorus_value_is_nil")
                        .ok_or("clorus_value_is_nil not declared")?;
                    let is_nil_result = self
                        .builder
                        .build_call(is_nil_fn, &[result_ptr.into()], "nth_is_nil_check")
                        .unwrap();
                    let is_nil_i32 = is_nil_result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_int_value();

                    let zero = self.context.i32_type().const_zero();
                    let is_nil = self
                        .builder
                        .build_int_compare(IntPredicate::NE, is_nil_i32, zero, "nth_is_nil_bool")
                        .unwrap();

                    let current_fn = self
                        .builder
                        .get_insert_block()
                        .unwrap()
                        .get_parent()
                        .unwrap();
                    let then_block = self
                        .context
                        .append_basic_block(current_fn, "nth_return_default");
                    let else_block = self
                        .context
                        .append_basic_block(current_fn, "nth_return_value");
                    let merge_block = self.context.append_basic_block(current_fn, "nth_merge");

                    self.builder
                        .build_conditional_branch(is_nil, then_block, else_block)
                        .unwrap();

                    self.builder.position_at_end(then_block);
                    let default_ptr = self.compile_expr(&args[2])?;
                    self.builder
                        .build_unconditional_branch(merge_block)
                        .unwrap();

                    self.builder.position_at_end(else_block);
                    self.builder
                        .build_unconditional_branch(merge_block)
                        .unwrap();

                    self.builder.position_at_end(merge_block);
                    let phi = self.builder.build_phi(
                        self.context.i8_type().ptr_type(AddressSpace::default()),
                        "nth_result",
                    ).unwrap();
                    phi.add_incoming(&[(&default_ptr, then_block), (&result_ptr, else_block)]);
                    Ok(phi.as_basic_value().into_pointer_value())
                } else {
                    Ok(result_ptr)
                }
            }

            "count" => {
                // count takes 1 arg: collection
                if args.len() != 1 {
                    return Err("count requires 1 argument: collection".to_string());
                }

                let coll_ptr = self.compile_expr(&args[0])?;

                let count_fn = self
                    .module
                    .get_function("clorus_count_value")
                    .ok_or("clorus_count_value not declared")?;

                let result = self
                    .builder
                    .build_call(count_fn, &[coll_ptr.into()], "count_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "meta" => {
                if args.len() != 1 {
                    return Err("meta requires 1 argument".to_string());
                }

                let target = self.compile_expr(&args[0])?;
                let meta_fn = self
                    .module
                    .get_function("clorus_meta")
                    .ok_or("clorus_meta not declared")?;
                let result = self
                    .builder
                    .build_call(meta_fn, &[target.into()], "meta_call")
                    .unwrap();
                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "with-meta" => {
                if args.len() != 2 {
                    return Err("with-meta requires 2 arguments".to_string());
                }

                let target = self.compile_expr(&args[0])?;
                let meta_map = self.compile_expr(&args[1])?;
                let with_meta_fn = self
                    .module
                    .get_function("clorus_with_meta")
                    .ok_or("clorus_with_meta not declared")?;
                let result = self
                    .builder
                    .build_call(
                        with_meta_fn,
                        &[target.into(), meta_map.into()],
                        "with_meta_call",
                    )
                    .unwrap();
                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "vary-meta" => {
                if args.len() < 2 {
                    return Err(
                        "vary-meta requires at least 2 arguments: value, function".to_string()
                    );
                }

                let target = self.compile_expr(&args[0])?;
                let fn_value = self.compile_expr(&args[1])?;

                let meta_fn = self
                    .module
                    .get_function("clorus_meta")
                    .ok_or("clorus_meta not declared")?;
                let current_meta = self
                    .builder
                    .build_call(meta_fn, &[target.into()], "vary_meta_current")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let mut dynamic_args: Vec<PointerValue> = vec![current_meta];
                for arg in &args[2..] {
                    dynamic_args.push(self.compile_expr(arg)?);
                }

                let args_array_ptr = if dynamic_args.is_empty() {
                    value_ptr_type
                        .ptr_type(AddressSpace::default())
                        .const_null()
                } else {
                    let array_type = value_ptr_type.array_type(dynamic_args.len() as u32);
                    let array_alloca = self
                        .builder
                        .build_alloca(array_type, "vary_meta_args")
                        .unwrap();

                    for (i, arg_val) in dynamic_args.iter().enumerate() {
                        let elem_ptr = unsafe {
                            self.builder
                                .build_gep(
                                    array_type,
                                    array_alloca,
                                    &[
                                        self.context.i32_type().const_zero(),
                                        self.context.i32_type().const_int(i as u64, false),
                                    ],
                                    &format!("vary_meta_arg_{}", i),
                                )
                                .unwrap()
                        };
                        self.builder.build_store(elem_ptr, *arg_val).unwrap();
                    }

                    self.builder
                        .build_pointer_cast(
                            array_alloca,
                            value_ptr_type.ptr_type(AddressSpace::default()),
                            "vary_meta_args_cast",
                        )
                        .unwrap()
                };

                let function_call_fn = self
                    .module
                    .get_function("clorus_function_call")
                    .ok_or("clorus_function_call not declared")?;
                let arg_count_val = self
                    .context
                    .i32_type()
                    .const_int(dynamic_args.len() as u64, false);
                let new_meta = self
                    .builder
                    .build_call(
                        function_call_fn,
                        &[fn_value.into(), args_array_ptr.into(), arg_count_val.into()],
                        "vary_meta_new_meta",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let with_meta_fn = self
                    .module
                    .get_function("clorus_with_meta")
                    .ok_or("clorus_with_meta not declared")?;
                let result = self
                    .builder
                    .build_call(
                        with_meta_fn,
                        &[target.into(), new_meta.into()],
                        "vary_meta_apply",
                    )
                    .unwrap();
                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "reset-meta!" => {
                if args.len() != 2 {
                    return Err("reset-meta! requires 2 arguments: value, meta-map".to_string());
                }

                let target = self.compile_expr(&args[0])?;
                let new_meta = self.compile_expr(&args[1])?;

                let with_meta_fn = self
                    .module
                    .get_function("clorus_with_meta")
                    .ok_or("clorus_with_meta not declared")?;
                let updated = self
                    .builder
                    .build_call(
                        with_meta_fn,
                        &[target.into(), new_meta.into()],
                        "reset_meta_apply",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let is_exception_fn = self
                    .module
                    .get_function("clorus_is_exception_i32")
                    .ok_or("clorus_is_exception_i32 not declared")?;
                let is_exception_i32 = self
                    .builder
                    .build_call(
                        is_exception_fn,
                        &[updated.into()],
                        "reset_meta_is_exception_i32",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let is_exception = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        is_exception_i32,
                        self.context.i32_type().const_zero(),
                        "reset_meta_is_exception",
                    )
                    .unwrap();

                let meta_fn = self
                    .module
                    .get_function("clorus_meta")
                    .ok_or("clorus_meta not declared")?;

                let function = self
                    .builder
                    .get_insert_block()
                    .and_then(|block| block.get_parent())
                    .expect("No parent function");
                let exception_bb = self
                    .context
                    .append_basic_block(function, "reset_meta_exception");
                let ok_bb = self.context.append_basic_block(function, "reset_meta_ok");
                let merge_bb = self
                    .context
                    .append_basic_block(function, "reset_meta_merge");

                self.builder
                    .build_conditional_branch(is_exception, exception_bb, ok_bb)
                    .unwrap();

                self.builder.position_at_end(exception_bb);
                self.builder.build_unconditional_branch(merge_bb).unwrap();
                let exception_bb_end = self.builder.get_insert_block().unwrap();

                self.builder.position_at_end(ok_bb);
                let meta_result = self
                    .builder
                    .build_call(meta_fn, &[target.into()], "reset_meta_ok_result")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                self.builder.build_unconditional_branch(merge_bb).unwrap();
                let ok_bb_end = self.builder.get_insert_block().unwrap();

                self.builder.position_at_end(merge_bb);
                let phi = self
                    .builder
                    .build_phi(
                        self.context.i8_type().ptr_type(AddressSpace::default()),
                        "reset_meta_result",
                    )
                    .unwrap();
                phi.add_incoming(&[(&updated, exception_bb_end), (&meta_result, ok_bb_end)]);
                Ok(phi.as_basic_value().into_pointer_value())
            }

            "alter-meta!" => {
                if args.len() < 2 {
                    return Err(
                        "alter-meta! requires at least 2 arguments: value, function".to_string()
                    );
                }

                let target = self.compile_expr(&args[0])?;
                let fn_value = self.compile_expr(&args[1])?;

                let meta_fn = self
                    .module
                    .get_function("clorus_meta")
                    .ok_or("clorus_meta not declared")?;
                let current_meta = self
                    .builder
                    .build_call(meta_fn, &[target.into()], "alter_meta_current")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let mut dynamic_args: Vec<PointerValue> = vec![current_meta];
                for arg in &args[2..] {
                    dynamic_args.push(self.compile_expr(arg)?);
                }

                let args_array_ptr = if dynamic_args.is_empty() {
                    value_ptr_type
                        .ptr_type(AddressSpace::default())
                        .const_null()
                } else {
                    let array_type = value_ptr_type.array_type(dynamic_args.len() as u32);
                    let array_alloca = self
                        .builder
                        .build_alloca(array_type, "alter_meta_args")
                        .unwrap();

                    for (i, arg_val) in dynamic_args.iter().enumerate() {
                        let elem_ptr = unsafe {
                            self.builder
                                .build_gep(
                                    array_type,
                                    array_alloca,
                                    &[
                                        self.context.i32_type().const_zero(),
                                        self.context.i32_type().const_int(i as u64, false),
                                    ],
                                    &format!("alter_meta_arg_{}", i),
                                )
                                .unwrap()
                        };
                        self.builder.build_store(elem_ptr, *arg_val).unwrap();
                    }

                    self.builder
                        .build_pointer_cast(
                            array_alloca,
                            value_ptr_type.ptr_type(AddressSpace::default()),
                            "alter_meta_args_cast",
                        )
                        .unwrap()
                };

                let function_call_fn = self
                    .module
                    .get_function("clorus_function_call")
                    .ok_or("clorus_function_call not declared")?;
                let arg_count_val = self
                    .context
                    .i32_type()
                    .const_int(dynamic_args.len() as u64, false);
                let new_meta = self
                    .builder
                    .build_call(
                        function_call_fn,
                        &[fn_value.into(), args_array_ptr.into(), arg_count_val.into()],
                        "alter_meta_new_meta",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let with_meta_fn = self
                    .module
                    .get_function("clorus_with_meta")
                    .ok_or("clorus_with_meta not declared")?;
                let updated = self
                    .builder
                    .build_call(
                        with_meta_fn,
                        &[target.into(), new_meta.into()],
                        "alter_meta_apply",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let is_exception_fn = self
                    .module
                    .get_function("clorus_is_exception_i32")
                    .ok_or("clorus_is_exception_i32 not declared")?;
                let is_exception_i32 = self
                    .builder
                    .build_call(
                        is_exception_fn,
                        &[updated.into()],
                        "alter_meta_is_exception_i32",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let is_exception = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        is_exception_i32,
                        self.context.i32_type().const_zero(),
                        "alter_meta_is_exception",
                    )
                    .unwrap();

                let function = self
                    .builder
                    .get_insert_block()
                    .and_then(|block| block.get_parent())
                    .expect("No parent function");
                let exception_bb = self
                    .context
                    .append_basic_block(function, "alter_meta_exception");
                let ok_bb = self.context.append_basic_block(function, "alter_meta_ok");
                let merge_bb = self
                    .context
                    .append_basic_block(function, "alter_meta_merge");

                self.builder
                    .build_conditional_branch(is_exception, exception_bb, ok_bb)
                    .unwrap();

                self.builder.position_at_end(exception_bb);
                self.builder.build_unconditional_branch(merge_bb).unwrap();
                let exception_bb_end = self.builder.get_insert_block().unwrap();

                self.builder.position_at_end(ok_bb);
                let meta_result = self
                    .builder
                    .build_call(meta_fn, &[target.into()], "alter_meta_ok_result")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                self.builder.build_unconditional_branch(merge_bb).unwrap();
                let ok_bb_end = self.builder.get_insert_block().unwrap();

                self.builder.position_at_end(merge_bb);
                let phi = self
                    .builder
                    .build_phi(
                        self.context.i8_type().ptr_type(AddressSpace::default()),
                        "alter_meta_result",
                    )
                    .unwrap();
                phi.add_incoming(&[(&updated, exception_bb_end), (&meta_result, ok_bb_end)]);
                Ok(phi.as_basic_value().into_pointer_value())
            }

            "var" => {
                if args.len() != 1 {
                    return Err("var requires 1 symbol argument".to_string());
                }

                if let Expr::Symbol(name) = &args[0] {
                    self.compile_expr(&Expr::Var { name: name.clone() })
                } else {
                    Err("var requires a symbol argument".to_string())
                }
            }

            "conj" | "__clorus_conj" => {
                // conj takes a collection followed by zero or more elements.
                if args.is_empty() {
                    return Err("conj requires at least 1 argument: collection".to_string());
                }

                let coll_ptr = self.compile_expr(&args[0])?;
                let elem_ptrs = args[1..]
                    .iter()
                    .map(|arg| self.compile_expr(arg))
                    .collect::<Result<Vec<_>, _>>()?;

                // Use generic clorus_conj which dispatches based on collection type
                let conj_fn = self
                    .module
                    .get_function("clorus_conj")
                    .ok_or("clorus_conj not declared")?;

                let mut result_ptr = coll_ptr;
                for elem_ptr in elem_ptrs {
                    result_ptr = self
                        .builder
                        .build_call(conj_fn, &[result_ptr.into(), elem_ptr.into()], "conj_call")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                Ok(result_ptr)
            }

            "list" => {
                // list takes 0+ args and returns a list with the same element order.
                let list_empty_fn = self
                    .module
                    .get_function("clorus_list_empty")
                    .ok_or("clorus_list_empty not declared")?;
                let list_cons_fn = self
                    .module
                    .get_function("clorus_list_cons")
                    .ok_or("clorus_list_cons not declared")?;

                // Build list from right to left because cons prepends.
                let mut list_ptr = self
                    .builder
                    .build_call(list_empty_fn, &[], "list_empty")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                for arg in args.iter().rev() {
                    let elem_ptr = self.compile_expr(arg)?;
                    list_ptr = self
                        .builder
                        .build_call(
                            list_cons_fn,
                            &[list_ptr.into(), elem_ptr.into()],
                            "list_cons",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                Ok(list_ptr)
            }

            "cons" => {
                // cons takes 2 args: element, collection
                // Note: cons is like conj but with reversed argument order (Clojure style)
                if args.len() != 2 {
                    return Err("cons requires 2 arguments: element, collection".to_string());
                }

                let elem_ptr = self.compile_expr(&args[0])?;
                let coll_ptr = self.compile_expr(&args[1])?;

                // Use clorus_list_cons
                let cons_fn = self
                    .module
                    .get_function("clorus_list_cons")
                    .ok_or("clorus_list_cons not declared")?;

                let result = self
                    .builder
                    .build_call(
                        cons_fn,
                        &[coll_ptr.into(), elem_ptr.into()], // Note: cons takes (list, elem)
                        "cons_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "disj" => {
                // disj takes a set followed by zero or more elements.
                if args.is_empty() {
                    return Err("disj requires at least 1 argument: set".to_string());
                }

                let set_ptr = self.compile_expr(&args[0])?;
                let elem_ptrs = args[1..]
                    .iter()
                    .map(|arg| self.compile_expr(arg))
                    .collect::<Result<Vec<_>, _>>()?;

                let disj_fn = self
                    .module
                    .get_function("clorus_set_disj")
                    .ok_or("clorus_set_disj not declared")?;

                let mut result_ptr = set_ptr;
                for elem_ptr in elem_ptrs {
                    result_ptr = self
                        .builder
                        .build_call(disj_fn, &[result_ptr.into(), elem_ptr.into()], "set_disj_call")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                Ok(result_ptr)
            }

            "assoc" => {
                // assoc takes a map followed by zero or more key/value pairs.
                if args.is_empty() || args[1..].len() % 2 != 0 {
                    return Err(
                        "assoc requires a map followed by zero or more key/value pairs".to_string(),
                    );
                }

                let map_ptr = self.compile_expr(&args[0])?;
                let mut pairs = Vec::with_capacity(args[1..].len() / 2);
                for pair in args[1..].chunks_exact(2) {
                    pairs.push((self.compile_expr(&pair[0])?, self.compile_expr(&pair[1])?));
                }

                let assoc_fn = self
                    .module
                    .get_function("clorus_map_assoc")
                    .ok_or("clorus_map_assoc not declared")?;

                let mut result_ptr = map_ptr;
                for (key_ptr, val_ptr) in pairs {
                    result_ptr = self
                        .builder
                        .build_call(
                            assoc_fn,
                            &[result_ptr.into(), key_ptr.into(), val_ptr.into()],
                            "map_assoc_call",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                Ok(result_ptr)
            }

            "dissoc" => {
                // dissoc takes a map followed by zero or more keys.
                if args.is_empty() {
                    return Err("dissoc requires at least 1 argument: map".to_string());
                }

                let map_ptr = self.compile_expr(&args[0])?;
                let key_ptrs = args[1..]
                    .iter()
                    .map(|arg| self.compile_expr(arg))
                    .collect::<Result<Vec<_>, _>>()?;

                let dissoc_fn = self
                    .module
                    .get_function("clorus_map_dissoc")
                    .ok_or("clorus_map_dissoc not declared")?;

                let mut result_ptr = map_ptr;
                for key_ptr in key_ptrs {
                    result_ptr = self
                        .builder
                        .build_call(
                            dissoc_fn,
                            &[result_ptr.into(), key_ptr.into()],
                            "map_dissoc_call",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                Ok(result_ptr)
            }

            "contains?" => {
                // contains? takes 2 args: collection, key/index/element
                if args.len() != 2 {
                    return Err("contains? requires 2 arguments: collection, key/index/element".to_string());
                }

                let coll_ptr = self.compile_expr(&args[0])?;
                let key_ptr = self.compile_expr(&args[1])?;

                let contains_fn = self
                    .module
                    .get_function("clorus_contains")
                    .ok_or("clorus_contains not declared")?;

                let result = self
                    .builder
                    .build_call(
                        contains_fn,
                        &[coll_ptr.into(), key_ptr.into()],
                        "contains_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "reduce" => {
                // reduce takes 2-3 args: function, init-val (optional), collection
                if args.len() < 2 || args.len() > 3 {
                    return Err(
                        "reduce requires 2 or 3 arguments: function, [init], collection"
                            .to_string(),
                    );
                }

                // Compile the reducing function - supports both named functions and inline lambdas
                let func_val = self.compile_expr(&args[0])?;

                let coll_ptr = if args.len() == 3 {
                    self.compile_expr(&args[2])?
                } else {
                    self.compile_expr(&args[1])?
                };

                // Reduction must use the sequence protocol rather than an
                // index/count loop.  A native lazy sequence deliberately has
                // no eager count, and indexing it repeatedly would both skip
                // it under the old count-based implementation and make a
                // finite lazy reduction quadratic.  `seq`, `first`, and
                // `rest` are the common contract for every sequential value.
                let seq_fn = self
                    .module
                    .get_function("clorus_seq")
                    .ok_or("seq not declared")?;
                let first_fn = self
                    .module
                    .get_function("clorus_first")
                    .ok_or("first not declared")?;
                let rest_fn = self
                    .module
                    .get_function("clorus_rest")
                    .ok_or("rest not declared")?;
                let sequence = self
                    .builder
                    .build_call(seq_fn, &[coll_ptr.into()], "reduce_sequence")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // `seq` is a forcing boundary. Preserve an exception from an
                // invalid lazy body rather than treating it as an empty input
                // or feeding nil into the reducing function.
                let current_fn = self
                    .builder
                    .get_insert_block()
                    .unwrap()
                    .get_parent()
                    .unwrap();
                let is_exception_fn = self
                    .module
                    .get_function("clorus_is_exception_i32")
                    .ok_or("clorus_is_exception_i32 not declared")?;
                let initial_is_exception_i32 = self
                    .builder
                    .build_call(
                        is_exception_fn,
                        &[sequence.into()],
                        "reduce_initial_is_exception",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let initial_is_exception = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        initial_is_exception_i32,
                        self.context.i32_type().const_zero(),
                        "reduce_initial_exception",
                    )
                    .unwrap();
                let initial_error_block = self
                    .context
                    .append_basic_block(current_fn, "reduce_initial_error");
                let reduce_start_block = self
                    .context
                    .append_basic_block(current_fn, "reduce_start");
                let result_block = self
                    .context
                    .append_basic_block(current_fn, "reduce_result");
                self.builder
                    .build_conditional_branch(
                        initial_is_exception,
                        initial_error_block,
                        reduce_start_block,
                    )
                    .unwrap();
                self.builder.position_at_end(initial_error_block);
                self.builder.build_unconditional_branch(result_block).unwrap();
                let initial_error_exit = self.builder.get_insert_block().unwrap();
                self.builder.position_at_end(reduce_start_block);

                let (init_val, initial_remaining) = if args.len() == 3 {
                    // (reduce f init coll) - explicit init value
                    let init_val = self.compile_expr(&args[1])?;
                    (init_val, sequence)
                } else {
                    // (reduce f coll) - use the first sequence element as
                    // init and begin at its remainder.
                    let first_elem = self
                        .builder
                        .build_call(
                            first_fn,
                            &[sequence.into()],
                            "first_elem",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    let rest = self
                        .builder
                        .build_call(rest_fn, &[sequence.into()], "initial_rest")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                    // `rest` returns the canonical empty list at the end;
                    // normalize it with `seq` so the loop's nil sentinel is
                    // consistent for every collection representation.
                    let remaining = self
                        .builder
                        .build_call(seq_fn, &[rest.into()], "initial_remaining")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                    (first_elem, remaining)
                };

                // Loop setup
                let loop_block = self.context.append_basic_block(current_fn, "reduce_loop");
                let loop_error_block = self
                    .context
                    .append_basic_block(current_fn, "reduce_sequence_error");
                let loop_check_block = self
                    .context
                    .append_basic_block(current_fn, "reduce_sequence_check");
                let body_block = self.context.append_basic_block(current_fn, "reduce_body");
                let end_block = self.context.append_basic_block(current_fn, "reduce_end");

                let remaining_alloca = self
                    .builder
                    .build_alloca(coll_ptr.get_type(), "remaining")
                    .unwrap();
                self.builder
                    .build_store(remaining_alloca, initial_remaining)
                    .unwrap();

                let acc_alloca = self
                    .builder
                    .build_alloca(init_val.get_type(), "accumulator")
                    .unwrap();
                self.builder.build_store(acc_alloca, init_val).unwrap();

                self.builder.build_unconditional_branch(loop_block).unwrap();

                // Loop condition
                self.builder.position_at_end(loop_block);
                let current_remaining = self
                    .builder
                    .build_load(coll_ptr.get_type(), remaining_alloca, "current_remaining")
                    .unwrap()
                    .into_pointer_value();
                let remaining_is_exception_i32 = self
                    .builder
                    .build_call(
                        is_exception_fn,
                        &[current_remaining.into()],
                        "reduce_remaining_is_exception",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let remaining_is_exception = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        remaining_is_exception_i32,
                        self.context.i32_type().const_zero(),
                        "reduce_remaining_exception",
                    )
                    .unwrap();
                self.builder
                    .build_conditional_branch(
                        remaining_is_exception,
                        loop_error_block,
                        loop_check_block,
                    )
                    .unwrap();

                self.builder.position_at_end(loop_error_block);
                self.builder
                    .build_store(acc_alloca, current_remaining)
                    .unwrap();
                self.builder.build_unconditional_branch(end_block).unwrap();

                self.builder.position_at_end(loop_check_block);
                let is_nil_fn = self
                    .module
                    .get_function("clorus_value_is_nil")
                    .ok_or("clorus_value_is_nil not declared")?;
                let is_nil_i32 = self
                    .builder
                    .build_call(is_nil_fn, &[current_remaining.into()], "remaining_is_nil")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let condition = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::EQ,
                        is_nil_i32,
                        self.context.i32_type().const_zero(),
                        "remaining_not_empty",
                    )
                    .unwrap();
                self.builder
                    .build_conditional_branch(condition, body_block, end_block)
                    .unwrap();

                // Loop body
                self.builder.position_at_end(body_block);
                let elem = self
                    .builder
                    .build_call(first_fn, &[current_remaining.into()], "elem")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let current_acc = self
                    .builder
                    .build_load(init_val.get_type(), acc_alloca, "current_acc")
                    .unwrap()
                    .into_pointer_value();

                // Call reducing function with (acc, elem) using dynamic dispatch
                let function_call_fn = self
                    .module
                    .get_function("clorus_function_call")
                    .ok_or("clorus_function_call not declared")?;

                let i8_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let args_array_type = i8_ptr_type.array_type(2);
                let args_array = self
                    .builder
                    .build_alloca(args_array_type, "reduce_args")
                    .unwrap();

                // Store acc as first arg
                let acc_ptr = unsafe {
                    self.builder
                        .build_gep(
                            args_array_type,
                            args_array,
                            &[
                                self.context.i32_type().const_zero(),
                                self.context.i32_type().const_zero(),
                            ],
                            "acc_ptr",
                        )
                        .unwrap()
                };
                self.builder.build_store(acc_ptr, current_acc).unwrap();

                // Store elem as second arg
                let elem_ptr = unsafe {
                    self.builder
                        .build_gep(
                            args_array_type,
                            args_array,
                            &[
                                self.context.i32_type().const_zero(),
                                self.context.i32_type().const_int(1, false),
                            ],
                            "elem_ptr",
                        )
                        .unwrap()
                };
                self.builder.build_store(elem_ptr, elem).unwrap();

                let args_array_ptr = self
                    .builder
                    .build_pointer_cast(
                        args_array,
                        i8_ptr_type.ptr_type(AddressSpace::default()),
                        "args_cast",
                    )
                    .unwrap();

                let new_acc = self
                    .builder
                    .build_call(
                        function_call_fn,
                        &[
                            func_val.into(),
                            args_array_ptr.into(),
                            self.context.i32_type().const_int(2, false).into(),
                        ],
                        "new_acc",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // A reducing function may itself fail. This is an immediate
                // result, just like an error forced from a lazy tail.
                let new_acc_is_exception_i32 = self
                    .builder
                    .build_call(
                        is_exception_fn,
                        &[new_acc.into()],
                        "reduce_acc_is_exception",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let new_acc_is_exception = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        new_acc_is_exception_i32,
                        self.context.i32_type().const_zero(),
                        "reduce_acc_exception",
                    )
                    .unwrap();
                let reducer_error_block = self
                    .context
                    .append_basic_block(current_fn, "reduce_acc_error");
                let reduced_check_block = self
                    .context
                    .append_basic_block(current_fn, "reduce_reduced_check");
                self.builder
                    .build_conditional_branch(
                        new_acc_is_exception,
                        reducer_error_block,
                        reduced_check_block,
                    )
                    .unwrap();

                self.builder.position_at_end(reducer_error_block);
                self.builder.build_store(acc_alloca, new_acc).unwrap();
                self.builder.build_unconditional_branch(end_block).unwrap();

                self.builder.position_at_end(reduced_check_block);
                self.builder.build_store(acc_alloca, new_acc).unwrap();

                // Early termination: a reducing function signals "stop" by
                // returning a `(reduced x)`-wrapped value (used pervasively
                // by transducers -- take/take-while wrap their result once
                // their condition first fails). Without this check, reduce
                // ignored that signal entirely and kept iterating the whole
                // collection regardless -- confirmed via transduce+take-while
                // silently including elements *after* the point it should
                // have stopped, since nothing ever unwrapped-and-broke on
                // the wrapper. Reduced values are {:type :reduced :value x}
                // maps (see clorus_reduced/clorus_is_reduced and stdlib's
                // reduced?/unreduced, which share this same representation).
                let is_reduced_fn = self
                    .module
                    .get_function("clorus_is_reduced")
                    .ok_or("clorus_is_reduced not declared")?;
                let is_reduced = self
                    .builder
                    .build_call(is_reduced_fn, &[new_acc.into()], "is_reduced")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let is_reduced_bool = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        is_reduced,
                        // clorus_is_reduced was declared via
                        // declare_value_to_bool_fn, which uses LLVM i8 (C
                        // ABI bool) for the return type, not i1 -- comparing
                        // against bool_type()'s i1 zero was a real operand
                        // type mismatch, invisible under JIT/-O0 but fatal
                        // during AOT's SelectionDAG type legalization
                        // (confirmed via lldb: crashed inside
                        // DAGTypeLegalizer::SExtOrZExtPromotedOperands).
                        self.context.i8_type().const_zero(),
                        "is_reduced_bool",
                    )
                    .unwrap();

                let unwrap_block = self.context.append_basic_block(current_fn, "reduce_unwrap");
                let continue_block = self.context.append_basic_block(current_fn, "reduce_continue");
                self.builder
                    .build_conditional_branch(is_reduced_bool, unwrap_block, continue_block)
                    .unwrap();

                self.builder.position_at_end(unwrap_block);
                let keyword_fn = self
                    .module
                    .get_function("clorus_keyword")
                    .ok_or("clorus_keyword not declared")?;
                let map_get_fn = self
                    .module
                    .get_function("clorus_map_get")
                    .ok_or("clorus_map_get not declared")?;
                let value_key_str = self
                    .builder
                    .build_global_string_ptr("value", "reduced_value_key")
                    .unwrap();
                let value_key = self
                    .builder
                    .build_call(
                        keyword_fn,
                        &[value_key_str.as_pointer_value().into()],
                        "reduced_value_kw",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                let unwrapped = self
                    .builder
                    .build_call(
                        map_get_fn,
                        &[new_acc.into(), value_key.into()],
                        "reduced_unwrapped",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                self.builder.build_store(acc_alloca, unwrapped).unwrap();
                self.builder.build_unconditional_branch(end_block).unwrap();

                self.builder.position_at_end(continue_block);
                let next_rest = self
                    .builder
                    .build_call(rest_fn, &[current_remaining.into()], "next_rest")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                let next_remaining = self
                    .builder
                    .build_call(seq_fn, &[next_rest.into()], "next_remaining")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                self.builder
                    .build_store(remaining_alloca, next_remaining)
                    .unwrap();
                self.builder.build_unconditional_branch(loop_block).unwrap();

                // End
                self.builder.position_at_end(end_block);
                let final_acc = self
                    .builder
                    .build_load(init_val.get_type(), acc_alloca, "final_acc")
                    .unwrap()
                    .into_pointer_value();
                self.builder.build_unconditional_branch(result_block).unwrap();
                let end_exit = self.builder.get_insert_block().unwrap();

                self.builder.position_at_end(result_block);
                let result = self
                    .builder
                    .build_phi(
                        self.context.i8_type().ptr_type(AddressSpace::default()),
                        "reduce_result_value",
                    )
                    .unwrap();
                result.add_incoming(&[
                    (&sequence, initial_error_exit),
                    (&final_acc, end_exit),
                ]);
                Ok(result.as_basic_value().into_pointer_value())
            }

            "atom" => {
                // atom takes 1 arg: initial value
                if args.len() != 1 {
                    return Err("atom requires 1 argument: initial value".to_string());
                }

                let initial_val = self.compile_expr(&args[0])?;

                let atom_fn = self
                    .module
                    .get_function("clorus_atom")
                    .ok_or("clorus_atom not declared")?;

                let result = self
                    .builder
                    .build_call(atom_fn, &[initial_val.into()], "atom_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "reset!" => {
                // reset! takes 2 args: atom, new-value
                if args.len() != 2 {
                    return Err("reset! requires 2 arguments: atom, new-value".to_string());
                }

                let atom_val = self.compile_expr(&args[0])?;
                let new_val = self.compile_expr(&args[1])?;

                let reset_fn = self
                    .module
                    .get_function("clorus_reset")
                    .ok_or("clorus_reset not declared")?;

                let result = self
                    .builder
                    .build_call(reset_fn, &[atom_val.into(), new_val.into()], "reset_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "swap!" => {
                // swap! takes 2+ args: atom, function, [args...]
                // For now, support: (swap! atom func arg)
                if args.len() < 2 {
                    return Err("swap! requires at least 2 arguments: atom, function".to_string());
                }

                let atom_val = self.compile_expr(&args[0])?;

                // Function value argument for swap! (supports fn literals and symbols)
                let func_val = match &args[1] {
                    Expr::Symbol(func_name) => {
                        match self.compile_expr(&args[1]) {
                            Ok(v) => v,
                            Err(_) => {
                                // Fallback: wrap core runtime function as a first-class function value.
                                let runtime_name = match func_name.as_str() {
                                    "+" => Some("clorus_add"),
                                    "-" => Some("clorus_sub"),
                                    "*" => Some("clorus_mul"),
                                    "/" => Some("clorus_div"),
                                    "mod" => Some("clorus_mod"),
                                    "conj" | "__clorus_conj" => Some("clorus_conj"),
                                    "disj" => Some("clorus_set_disj"),
                                    _ => None,
                                }
                                .ok_or_else(|| {
                                    format!("Function not found for swap!: {}", func_name)
                                })?;

                                let runtime_fn = self
                                    .module
                                    .get_function(runtime_name)
                                    .ok_or_else(|| format!("{} not declared", runtime_name))?;
                                let func_new_fn = self
                                    .module
                                    .get_function("clorus_function_new")
                                    .ok_or("clorus_function_new not declared")?;

                                let i8_ptr_type =
                                    self.context.i8_type().ptr_type(AddressSpace::default());
                                let fn_ptr = runtime_fn.as_global_value().as_pointer_value();
                                let fn_ptr_cast = self
                                    .builder
                                    .build_pointer_cast(fn_ptr, i8_ptr_type, "swap_runtime_fn_ptr")
                                    .unwrap();
                                let arity_val = self.context.i32_type().const_int(2, false);
                                let env_ptr = i8_ptr_type.const_null();
                                let env_size = self.context.i32_type().const_zero();

                                self.builder
                                    .build_call(
                                        func_new_fn,
                                        &[
                                            fn_ptr_cast.into(),
                                            arity_val.into(),
                                            env_ptr.into(),
                                            env_size.into(),
                                        ],
                                        "swap_runtime_func_val",
                                    )
                                    .unwrap()
                                    .try_as_basic_value()
                                    .left()
                                    .unwrap()
                                    .into_pointer_value()
                            }
                        }
                    }
                    _ => self.compile_expr(&args[1])?,
                };

                // For now, support single additional argument
                let arg_val = if args.len() >= 3 {
                    self.compile_expr(&args[2])?
                } else {
                    // No additional arg - pass null as sentinel for 1-arity swap! call.
                    self.context
                        .i8_type()
                        .ptr_type(AddressSpace::default())
                        .const_null()
                };

                let swap_fn = self
                    .module
                    .get_function("clorus_swap")
                    .ok_or("clorus_swap not declared")?;

                let result = self
                    .builder
                    .build_call(
                        swap_fn,
                        &[atom_val.into(), func_val.into(), arg_val.into()],
                        "swap_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "ref" => {
                // ref takes 1 arg: initial value
                if args.len() != 1 {
                    return Err("ref requires 1 argument: initial value".to_string());
                }

                let initial_val = self.compile_expr(&args[0])?;

                let ref_fn = self
                    .module
                    .get_function("clorus_ref")
                    .ok_or("clorus_ref not declared")?;

                let result = self
                    .builder
                    .build_call(ref_fn, &[initial_val.into()], "ref_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "ref-set" => {
                // ref-set takes 2 args: ref, new-value
                // Must be inside dosync
                if args.len() != 2 {
                    return Err("ref-set requires 2 arguments: ref, new-value".to_string());
                }

                let ref_val = self.compile_expr(&args[0])?;
                let new_val = self.compile_expr(&args[1])?;

                let ref_set_fn = self
                    .module
                    .get_function("clorus_ref_set")
                    .ok_or("clorus_ref_set not declared")?;

                let result = self
                    .builder
                    .build_call(
                        ref_set_fn,
                        &[ref_val.into(), new_val.into()],
                        "ref_set_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "alter" => {
                // alter takes 2+ args: ref, function, [args...]
                // The function is applied immediately to the current transactional value,
                // then the resulting value is staged as a regular write.
                if args.len() < 2 {
                    return Err("alter requires at least 2 arguments: ref, function".to_string());
                }

                let ref_val = self.compile_expr(&args[0])?;

                let ref_deref_fn = self
                    .module
                    .get_function("clorus_ref_deref")
                    .ok_or("clorus_ref_deref not declared")?;
                let current_val = self
                    .builder
                    .build_call(ref_deref_fn, &[ref_val.into()], "alter_deref")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let func_val = self.compile_expr(&args[1])?;
                let i8_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                let function_call_fn = self
                    .module
                    .get_function("clorus_function_call")
                    .ok_or("clorus_function_call not declared")?;

                let mut arg_values = Vec::new();
                arg_values.push(current_val);
                for arg in &args[2..] {
                    arg_values.push(self.compile_expr(arg)?);
                }

                let arg_count = arg_values.len();
                let args_array_ptr = if arg_count > 0 {
                    let array_type = i8_ptr_type.array_type(arg_count as u32);
                    let array_alloca = self.builder.build_alloca(array_type, "alter_args_array").unwrap();
                    for (i, arg_val) in arg_values.iter().enumerate() {
                        let elem_ptr = unsafe {
                            self.builder
                                .build_gep(
                                    array_type,
                                    array_alloca,
                                    &[
                                        self.context.i32_type().const_zero(),
                                        self.context.i32_type().const_int(i as u64, false),
                                    ],
                                    &format!("alter_arg_{}_ptr", i),
                                )
                                .unwrap()
                        };
                        self.builder.build_store(elem_ptr, *arg_val).unwrap();
                    }

                    self.builder
                        .build_pointer_cast(
                            array_alloca,
                            i8_ptr_type.ptr_type(AddressSpace::default()),
                            "alter_args_array_cast",
                        )
                        .unwrap()
                } else {
                    i8_ptr_type.ptr_type(AddressSpace::default()).const_null()
                };

                let arg_count_val = self.context.i32_type().const_int(arg_count as u64, false);
                let new_val = self
                    .builder
                    .build_call(
                        function_call_fn,
                        &[func_val.into(), args_array_ptr.into(), arg_count_val.into()],
                        "alter_apply",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let alter_fn = self
                    .module
                    .get_function("clorus_alter")
                    .ok_or("clorus_alter not declared")?;

                let result = self
                    .builder
                    .build_call(alter_fn, &[ref_val.into(), new_val.into()], "alter_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "commute" => {
                if args.len() < 2 {
                    return Err("commute requires at least 2 arguments: ref, function".to_string());
                }

                let ref_val = self.compile_expr(&args[0])?;
                let func_val = self.compile_expr(&args[1])?;
                let extra_args: Result<Vec<_>, String> = args[2..].iter().map(|arg| self.compile_expr(arg)).collect();
                let args_vec = self.build_rest_vector_from_values(&extra_args?)?;

                let commute_fn = self
                    .module
                    .get_function("clorus_commute")
                    .ok_or("clorus_commute not declared")?;
                let result = self
                    .builder
                    .build_call(commute_fn, &[ref_val.into(), func_val.into(), args_vec.into()], "commute_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "ensure" => {
                if args.len() != 1 {
                    return Err("ensure requires 1 argument: ref".to_string());
                }

                let ref_val = self.compile_expr(&args[0])?;
                let ensure_fn = self
                    .module
                    .get_function("clorus_ensure")
                    .ok_or("clorus_ensure not declared")?;
                let result = self
                    .builder
                    .build_call(ensure_fn, &[ref_val.into()], "ensure_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "merge" => {
                // (merge m1 m2 ...): idiomatic variadic call. clorus_map_merge
                // itself takes a single vector-of-maps argument (later maps'
                // keys win), so pack the call-site args into one here rather
                // than requiring callers to write (merge [m1 m2 ...]).
                let mut map_values = Vec::with_capacity(args.len());
                for arg in args {
                    map_values.push(self.compile_expr(arg)?);
                }
                let maps_vec = self.build_rest_vector_from_values(&map_values)?;

                let merge_fn = self
                    .module
                    .get_function("clorus_map_merge")
                    .ok_or("clorus_map_merge not declared")?;
                let result = self
                    .builder
                    .build_call(merge_fn, &[maps_vec.into()], "merge_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "agent" => {
                // agent takes 1 arg: initial value
                if args.len() != 1 {
                    return Err("agent requires 1 argument: initial value".to_string());
                }

                let initial_val = self.compile_expr(&args[0])?;

                let agent_fn = self
                    .module
                    .get_function("clorus_agent")
                    .ok_or("clorus_agent not declared")?;

                let result = self
                    .builder
                    .build_call(agent_fn, &[initial_val.into()], "agent_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "send" => {
                // send takes 2+ args: agent, function, [args...]
                if args.len() < 2 {
                    return Err("send requires at least 2 arguments: agent, function".to_string());
                }

                let agent_val = self.compile_expr(&args[0])?;

                // Get the function value to apply.
                // This supports named functions, closures, vars, and any first-class function value.
                let func_val = self.compile_expr(&args[1])?;

                // Pack remaining args into vector
                let vector_empty_fn = self
                    .module
                    .get_function("clorus_vector_empty")
                    .ok_or("clorus_vector_empty not declared")?;

                let mut args_vec = self
                    .builder
                    .build_call(vector_empty_fn, &[], "send_args_vec")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // Add each arg to vector
                let vector_conj_fn = self
                    .module
                    .get_function("clorus_vector_conj")
                    .ok_or("clorus_vector_conj not declared")?;

                for i in 2..args.len() {
                    let arg_val = self.compile_expr(&args[i])?;
                    args_vec = self
                        .builder
                        .build_call(
                            vector_conj_fn,
                            &[args_vec.into(), arg_val.into()],
                            &format!("send_arg_{}", i),
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                // Call clorus_send
                let send_fn = self
                    .module
                    .get_function("clorus_send")
                    .ok_or("clorus_send not declared")?;

                let result = self
                    .builder
                    .build_call(
                        send_fn,
                        &[agent_val.into(), func_val.into(), args_vec.into()],
                        "send_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "agent-error" => {
                // agent-error takes 1 arg: agent
                if args.len() != 1 {
                    return Err("agent-error requires 1 argument: agent".to_string());
                }

                let agent_val = self.compile_expr(&args[0])?;

                let agent_error_fn = self
                    .module
                    .get_function("clorus_agent_error")
                    .ok_or("clorus_agent_error not declared")?;

                let result = self
                    .builder
                    .build_call(agent_error_fn, &[agent_val.into()], "agent_error_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "await" => {
                // await takes 1 arg: agent or vector of agents
                if args.len() != 1 {
                    return Err("await requires 1 argument: agent or vector of agents".to_string());
                }

                let agents_val = self.compile_expr(&args[0])?;

                let await_fn = self
                    .module
                    .get_function("clorus_await")
                    .ok_or("clorus_await not declared")?;

                let result = self
                    .builder
                    .build_call(await_fn, &[agents_val.into()], "await_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "await-for" => {
                // await-for takes 2 args: agent, timeout-ms
                if args.len() != 2 {
                    return Err("await-for requires 2 arguments: agent, timeout-ms".to_string());
                }

                let agent_val = self.compile_expr(&args[0])?;
                let timeout_expr = self.compile_expr(&args[1])?;

                // Extract number value
                let value_as_double_fn = self
                    .module
                    .get_function("clorus_value_as_double")
                    .ok_or("clorus_value_as_double not declared")?;

                let timeout_f64 = self
                    .builder
                    .build_call(value_as_double_fn, &[timeout_expr.into()], "timeout_as_f64")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_float_value();

                // Convert f64 to i64
                let timeout_i64 = self
                    .builder
                    .build_float_to_signed_int(timeout_f64, self.context.i64_type(), "timeout_i64")
                    .unwrap();

                let await_for_fn = self
                    .module
                    .get_function("clorus_await_for")
                    .ok_or("clorus_await_for not declared")?;

                let result = self
                    .builder
                    .build_call(
                        await_for_fn,
                        &[agent_val.into(), timeout_i64.into()],
                        "await_for_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "chan" => {
                // chan takes 0 or 1 arg: optional capacity
                // (chan) => unbounded, (chan n) => buffered with capacity n
                let capacity = if args.is_empty() {
                    // Unbounded channel (-1)
                    self.context.i64_type().const_int(-1i64 as u64, false)
                } else if args.len() == 1 {
                    // Get capacity from argument
                    let cap_expr = self.compile_expr(&args[0])?;

                    // Channel capacities are normally integer literals, which
                    // are Long values.  Use the numeric accessor rather than
                    // the Double-only accessor so `(chan 1)` remains buffered
                    // instead of being silently lowered as `(chan 0)`.
                    let value_as_number_fn = self
                        .module
                        .get_function("clorus_value_as_number")
                        .ok_or("clorus_value_as_number not declared")?;

                    let cap_f64 = self
                        .builder
                        .build_call(value_as_number_fn, &[cap_expr.into()], "cap_as_f64")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_float_value();

                    // Convert f64 to i64
                    self.builder
                        .build_float_to_signed_int(cap_f64, self.context.i64_type(), "cap_i64")
                        .unwrap()
                } else {
                    return Err("chan takes 0 or 1 argument: optional capacity".to_string());
                };

                let chan_fn = self
                    .module
                    .get_function("clorus_chan")
                    .ok_or("clorus_chan not declared")?;

                let result = self
                    .builder
                    .build_call(chan_fn, &[capacity.into()], "chan_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            ">!!" => {
                // >!! takes 2 args: channel, value (blocking put)
                if args.len() != 2 {
                    return Err(">!! requires 2 arguments: channel, value".to_string());
                }

                let chan_val = self.compile_expr(&args[0])?;
                let value_val = self.compile_expr(&args[1])?;

                let chan_put_fn = self
                    .module
                    .get_function("clorus_chan_put")
                    .ok_or("clorus_chan_put not declared")?;

                let result = self
                    .builder
                    .build_call(
                        chan_put_fn,
                        &[chan_val.into(), value_val.into()],
                        "chan_put_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "<!!" => {
                // <!! takes 1 arg: channel (blocking take)
                if args.len() != 1 {
                    return Err("<!! requires 1 argument: channel".to_string());
                }

                let chan_val = self.compile_expr(&args[0])?;

                let chan_take_fn = self
                    .module
                    .get_function("clorus_chan_take")
                    .ok_or("clorus_chan_take not declared")?;

                let result = self
                    .builder
                    .build_call(chan_take_fn, &[chan_val.into()], "chan_take_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "<!" | ">!" | "alts!" => Err(format!(
                "{} is only valid as a parking operation inside a go block",
                func
            )),

            "close!" => {
                // close! takes 1 arg: channel
                if args.len() != 1 {
                    return Err("close! requires 1 argument: channel".to_string());
                }

                let chan_val = self.compile_expr(&args[0])?;

                let chan_close_fn = self
                    .module
                    .get_function("clorus_chan_close")
                    .ok_or("clorus_chan_close not declared")?;

                let result = self
                    .builder
                    .build_call(chan_close_fn, &[chan_val.into()], "chan_close_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "alts!!" => {
                // alts!! takes 1 arg: vector of channels
                // Returns [value channel] from first available channel
                if args.len() != 1 {
                    return Err("alts!! requires 1 argument: vector of channels".to_string());
                }

                let channels_val = self.compile_expr(&args[0])?;

                let alts_fn = self
                    .module
                    .get_function("clorus_alts")
                    .ok_or("clorus_alts not declared")?;

                let result = self
                    .builder
                    .build_call(alts_fn, &[channels_val.into()], "alts_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "go" => {
                // Like Clojure's go, accept a body of zero or more forms.  Keep
                // the body as one AST node so all execution modes lower the
                // same expression tree; the future parking-state-machine path
                // will replace only the execution strategy, not this syntax.
                let go_plan = super::go_lowering::GoBodyPlan::from_forms(args);
                let body = go_plan.body;
                // Consult the normalized body directly for the one-state
                // lowering. The plan still records all sites for later
                // multi-state lowering, but this check keeps the currently
                // supported leaf form independent of plan representation.
                if let Expr::Call { func, args } = &body {
                    let operation = match func.as_str() {
                        "<!" => Some(super::go_lowering::ParkingOperation::Take),
                        ">!" => Some(super::go_lowering::ParkingOperation::Put),
                        "alts!" => Some(super::go_lowering::ParkingOperation::Alts),
                        _ => None,
                    };
                    if let Some(operation) = operation {
                        return self.compile_direct_park_go(operation, args, None, None);
                    }
                }
                if let Expr::Do { exprs } = &body {
                    if let Some(Expr::Call { func, args }) = exprs.first() {
                        let operation = match func.as_str() {
                            "<!" => Some(super::go_lowering::ParkingOperation::Take),
                            ">!" => Some(super::go_lowering::ParkingOperation::Put),
                            "alts!" => Some(super::go_lowering::ParkingOperation::Alts),
                            _ => None,
                        };
                        if let Some(operation) = operation {
                            if Self::leading_parking_form(&exprs[1..]).is_some() {
                                return self.compile_chained_park_go(operation, args, &exprs[1..]);
                            }
                            let suffix = match &exprs[1..] {
                                [] => None,
                                [expr] => Some(expr.clone()),
                                exprs => Some(Expr::Do { exprs: exprs.to_vec() }),
                            };
                            return self.compile_direct_park_go(operation, args, suffix.as_ref(), None);
                        }
                    }
                }
                if let Expr::Let { bindings, body } = &body {
                    if let Some((clorus_syntax::Pattern::Symbol(binding), value_expr)) = bindings.first() {
                        if let Expr::Call { func, args } = value_expr.as_ref() {
                            let operation = match func.as_str() {
                                "<!" => Some(super::go_lowering::ParkingOperation::Take),
                                ">!" => Some(super::go_lowering::ParkingOperation::Put),
                                "alts!" => Some(super::go_lowering::ParkingOperation::Alts),
                                _ => None,
                            };
                            if let Some(operation) = operation {
                                let completion = if bindings.len() == 1 {
                                    (**body).clone()
                                } else {
                                    Expr::Let {
                                        bindings: bindings[1..].to_vec(),
                                        body: body.clone(),
                                    }
                                };
                                return self.compile_direct_park_go(
                                    operation,
                                    args,
                                    Some(&completion),
                                    Some(binding),
                                );
                            }
                        }
                    }
                }
                if !go_plan.parking_sites.is_empty() {
                    return Err(
                        "parking go bodies currently support one direct <! or >! form followed by ordinary forms; continuation chaining is not implemented yet"
                            .to_string(),
                    );
                }

                // Find free variables in the body (variables accessed but not defined locally)
                let free_vars = self.find_free_variables(&body);

                // Generate unique function name for go block
                let go_fn_name = self.next_generated_name("go_block");

                // Create function type: takes captures vector, returns Value*
                let value_ptr_type = self
                    .context
                    .i8_type()
                    .ptr_type(inkwell::AddressSpace::default());
                let fn_type = value_ptr_type.fn_type(&[value_ptr_type.into()], false);

                // Create the function
                let function = self.module.add_function(&go_fn_name, fn_type, None);

                // Save current state
                let saved_block = self.builder.get_insert_block();
                let saved_vars = self.variables.clone();

                // Create entry block for go function
                let entry = self.context.append_basic_block(function, "entry");
                self.builder.position_at_end(entry);

                // Get captures parameter
                let captures_param = function.get_nth_param(0).unwrap().into_pointer_value();

                // Unpack captured variables
                // captures is a vector: [var1_value, var2_value, ...]
                if !free_vars.is_empty() {
                    let nth_fn = self
                        .module
                        .get_function("clorus_vector_nth")
                        .ok_or("clorus_vector_nth not declared")?;

                    for (i, var_name) in free_vars.iter().enumerate() {
                        // Get value from captures vector
                        let index = self.context.i64_type().const_int(i as u64, false);
                        let var_value = self
                            .builder
                            .build_call(
                                nth_fn,
                                &[captures_param.into(), index.into()],
                                &format!("capture_{}", var_name),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();

                        // Create alloca for this variable
                        let alloca = self.create_entry_block_alloca(var_name);
                        self.builder.build_store(alloca, var_value).unwrap();
                        self.variables.insert(var_name.clone(), alloca);
                    }
                }

                // Compile the body expression
                let body_result = self.compile_expr(&body)?;

                // Return the result
                self.builder.build_return(Some(&body_result)).unwrap();

                // Restore position and state
                if let Some(block) = saved_block {
                    self.builder.position_at_end(block);
                }
                self.variables = saved_vars;

                // Register function
                self.functions.insert(go_fn_name.clone(), function);

                // Build captures vector
                let vector_empty_fn = self
                    .module
                    .get_function("clorus_vector_empty")
                    .ok_or("clorus_vector_empty not declared")?;

                let mut captures_vec = self
                    .builder
                    .build_call(vector_empty_fn, &[], "captures_vec")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // Add each captured variable to vector
                if !free_vars.is_empty() {
                    let vector_conj_fn = self
                        .module
                        .get_function("clorus_vector_conj")
                        .ok_or("clorus_vector_conj not declared")?;

                    for var_name in &free_vars {
                        // Get variable value
                        let var_alloca = self
                            .variables
                            .get(var_name)
                            .ok_or_else(|| format!("Variable not found: {}", var_name))?;
                        let var_value = self
                            .builder
                            .build_load(value_ptr_type, *var_alloca, var_name)
                            .unwrap()
                            .into_pointer_value();

                        // Add to vector
                        captures_vec = self
                            .builder
                            .build_call(
                                vector_conj_fn,
                                &[captures_vec.into(), var_value.into()],
                                &format!("capture_add_{}", var_name),
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();
                    }
                }

                // Get function pointer
                let func_ptr = function.as_global_value().as_pointer_value();

                // Cast to i8* for clorus_go
                let func_val = self
                    .builder
                    .build_pointer_cast(func_ptr, value_ptr_type, "go_func_ptr")
                    .unwrap();

                // Call clorus_go with function and captures
                let go_fn = self
                    .module
                    .get_function("clorus_go")
                    .ok_or("clorus_go not declared")?;

                let result = self
                    .builder
                    .build_call(go_fn, &[func_val.into(), captures_vec.into()], "go_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "apply" => {
                // apply takes 2+ args: function, [arg1 ...], collection
                if args.len() < 2 {
                    return Err(
                        "apply requires at least 2 arguments: function, [args...], collection"
                            .to_string(),
                    );
                }

                // Compile the function expression - supports both named functions and closures
                let func_val = self.compile_expr(&args[0])?;

                // Last argument must be a collection whose elements are appended.
                let coll_ptr = self.compile_expr(args.last().unwrap())?;
                let fixed_args: Vec<PointerValue<'ctx>> = args[1..args.len() - 1]
                    .iter()
                    .map(|arg| self.compile_expr(arg))
                    .collect::<Result<Vec<_>, _>>()?;
                let fixed_count = fixed_args.len() as u64;

                // `apply` must realize a finite lazy argument sequence before
                // sizing its native argument array. The raw i64 count helper
                // intentionally treats LazySeq as opaque for runtime kernels;
                // use the value-level count operation here because language
                // `apply` follows normal sequence semantics.
                let count_fn = self
                    .module
                    .get_function("clorus_count_value")
                    .ok_or("clorus_count_value not declared")?;
                let count_result = self
                    .builder
                    .build_call(count_fn, &[coll_ptr.into()], "apply_count")
                    .unwrap();
                let count_value = count_result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // Counting a lazy sequence is a forcing boundary. Preserve a
                // failure from its thunk exactly as `count` does instead of
                // unboxing an exception payload as though it were a number.
                let current_fn = self
                    .builder
                    .get_insert_block()
                    .unwrap()
                    .get_parent()
                    .unwrap();
                let is_exception_fn = self
                    .module
                    .get_function("clorus_is_exception_i32")
                    .ok_or("clorus_is_exception_i32 not declared")?;
                let is_exception_i32 = self
                    .builder
                    .build_call(
                        is_exception_fn,
                        &[count_value.into()],
                        "apply_count_is_exception",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();
                let is_exception = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        is_exception_i32,
                        self.context.i32_type().const_zero(),
                        "apply_count_exception",
                    )
                    .unwrap();
                let exception_block = self
                    .context
                    .append_basic_block(current_fn, "apply_count_exception_block");
                let apply_block = self
                    .context
                    .append_basic_block(current_fn, "apply_count_ok");
                let result_block = self
                    .context
                    .append_basic_block(current_fn, "apply_result");
                self.builder
                    .build_conditional_branch(is_exception, exception_block, apply_block)
                    .unwrap();

                self.builder.position_at_end(exception_block);
                self.builder.build_unconditional_branch(result_block).unwrap();
                let exception_exit = self.builder.get_insert_block().unwrap();

                self.builder.position_at_end(apply_block);
                let count_i64 = self
                    .builder
                    .build_float_to_signed_int(
                        self.unbox_number(count_value),
                        self.context.i64_type(),
                        "apply_count_i64",
                    )
                    .unwrap();
                let fixed_count_i64 = self.context.i64_type().const_int(fixed_count, false);
                let total_count_i64 = self
                    .builder
                    .build_int_add(count_i64, fixed_count_i64, "apply_total_count")
                    .unwrap();

                // Get nth function
                let nth_fn = self
                    .module
                    .get_function("clorus_nth")
                    .ok_or("clorus_nth not declared")?;

                // Create loop blocks to append collection elements after fixed args.
                let loop_block = self.context.append_basic_block(current_fn, "apply_loop");
                let body_block = self.context.append_basic_block(current_fn, "apply_body");
                let end_block = self.context.append_basic_block(current_fn, "apply_end");

                let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                // Allocate exact-size argument array at runtime.
                let args_array = self
                    .builder
                    .build_array_alloca(value_ptr_type, total_count_i64, "apply_args_array")
                    .unwrap();

                // Pre-fill fixed args at indices [0..fixed_count).
                for (i, arg_val) in fixed_args.iter().enumerate() {
                    let idx = self.context.i64_type().const_int(i as u64, false);
                    let elem_ptr = unsafe {
                        self.builder
                            .build_gep(value_ptr_type, args_array, &[idx], "apply_fixed_arg_ptr")
                            .unwrap()
                    };
                    self.builder.build_store(elem_ptr, *arg_val).unwrap();
                }

                // Index counter over collection elements.
                let index_alloca = self
                    .builder
                    .build_alloca(self.context.i64_type(), "apply_coll_index")
                    .unwrap();
                self.builder
                    .build_store(index_alloca, self.context.i64_type().const_zero())
                    .unwrap();
                self.builder.build_unconditional_branch(loop_block).unwrap();

                // Loop condition: index < collection_count
                self.builder.position_at_end(loop_block);
                let current_index = self
                    .builder
                    .build_load(self.context.i64_type(), index_alloca, "current_index")
                    .unwrap()
                    .into_int_value();

                let condition = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::SLT,
                        current_index,
                        count_i64,
                        "apply_loop_cond",
                    )
                    .unwrap();
                self.builder
                    .build_conditional_branch(condition, body_block, end_block)
                    .unwrap();

                // Loop body: extract collection element and store after fixed args.
                self.builder.position_at_end(body_block);
                let elem = self
                    .builder
                    .build_call(
                        nth_fn,
                        &[coll_ptr.into(), current_index.into()],
                        "apply_elem",
                    )
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                let target_index = self
                    .builder
                    .build_int_add(current_index, fixed_count_i64, "apply_target_index")
                    .unwrap();
                let elem_ptr = unsafe {
                    self.builder
                        .build_gep(
                            value_ptr_type,
                            args_array,
                            &[target_index],
                            "apply_elem_ptr",
                        )
                        .unwrap()
                };
                self.builder.build_store(elem_ptr, elem).unwrap();

                // Increment index
                let next_index = self
                    .builder
                    .build_int_add(
                        current_index,
                        self.context.i64_type().const_int(1, false),
                        "next_index",
                    )
                    .unwrap();
                self.builder.build_store(index_alloca, next_index).unwrap();
                self.builder.build_unconditional_branch(loop_block).unwrap();

                // After loop: call function with extracted arguments using dynamic dispatch
                self.builder.position_at_end(end_block);
                let count_i32 = self
                    .builder
                    .build_int_cast(total_count_i64, self.context.i32_type(), "count_i32")
                    .unwrap();

                // Call clorus_function_call for dynamic dispatch
                let function_call_fn = self
                    .module
                    .get_function("clorus_function_call")
                    .ok_or("clorus_function_call not declared")?;

                let apply_result = self
                    .builder
                    .build_call(
                        function_call_fn,
                        &[func_val.into(), args_array.into(), count_i32.into()],
                        "apply_call",
                    )
                    .unwrap();

                let apply_result = apply_result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();
                self.builder.build_unconditional_branch(result_block).unwrap();
                let apply_exit = self.builder.get_insert_block().unwrap();

                self.builder.position_at_end(result_block);
                let result = self
                    .builder
                    .build_phi(value_ptr_type, "apply_result_value")
                    .unwrap();
                result.add_incoming(&[
                    (&count_value, exception_exit),
                    (&apply_result, apply_exit),
                ]);
                Ok(result.as_basic_value().into_pointer_value())
            }

            "concat" => {
                // Inputs are evaluated eagerly, as ordinary arguments, but
                // their contents remain lazy. Lower through the stdlib state
                // machine rather than the old count/nth runtime helper so
                // concat shares the seq/first/rest contract with map, filter,
                // take, and drop.
                let rewritten = Expr::Call {
                    func: "concat-lazy".to_string(),
                    args: vec![Expr::Vector(args.to_vec())],
                };
                self.compile_expr(&rewritten)
            }

            "dedupe" => {
                if args.is_empty() {
                    // `(dedupe)` is the stateful transducer form. The state
                    // machine is source-level so it shares the same reducer
                    // completion and reduced-value contract as map/filter.
                    let rewritten = Expr::Call {
                        func: "dedupe-xf".to_string(),
                        args: vec![],
                    };
                    return self.compile_expr(&rewritten);
                }
                if args.len() != 1 {
                    return Err("dedupe requires zero arguments (transducer) or one collection".to_string());
                }

                // Public dedupe must consume the language sequence protocol,
                // not the finite count/nth runtime helper. The state-machine
                // lives in clorus.core so it preserves lazy tails and works
                // for unbounded inputs in both JIT and AOT execution.
                let rewritten = Expr::Call {
                    func: "dedupe-lazy".to_string(),
                    args: args.to_vec(),
                };
                self.compile_expr(&rewritten)
            }

            "distinct" => {
                if args.len() != 1 {
                    return Err("distinct requires 1 argument: collection".to_string());
                }

                // The legacy runtime helper consumes a finite collection via
                // count/nth. Route the public API through the stdlib state
                // machine so it preserves lazy tails and carries its persistent
                // seen set only as far as a consumer realizes the sequence.
                let rewritten = Expr::Call {
                    func: "distinct-lazy".to_string(),
                    args: args.to_vec(),
                };
                self.compile_expr(&rewritten)
            }

            "flatten" => {
                if args.len() != 1 {
                    return Err("flatten requires 1 argument: collection".to_string());
                }

                // The legacy helper recursively realizes vectors/lists into
                // a vector. Public flatten instead follows the language's
                // sequential? predicate and retains the depth-first walk as
                // a native lazy sequence, shared by JIT and AOT.
                let rewritten = Expr::Call {
                    func: "flatten-lazy".to_string(),
                    args: args.to_vec(),
                };
                self.compile_expr(&rewritten)
            }

            "interleave" => {
                // `interleave` is variadic, so package its already-evaluated
                // inputs in a finite vector. `interleave-lazy` then realizes
                // one round at a time through seq/first/rest rather than
                // treating a LazySeq as count-zero in the old runtime loop.
                let rewritten = Expr::Call {
                    func: "interleave-lazy".to_string(),
                    args: vec![Expr::Vector(args.to_vec())],
                };
                self.compile_expr(&rewritten)
            }

            "interpose" => {
                if args.len() != 2 {
                    return Err("interpose requires 2 arguments: separator and collection".to_string());
                }

                // The public form must not count/index its input: the source
                // state machine emits a separator only when it has observed a
                // following element, preserving lazy and infinite inputs.
                let rewritten = Expr::Call {
                    func: "interpose-lazy".to_string(),
                    args: args.to_vec(),
                };
                self.compile_expr(&rewritten)
            }

            // String operations
            "str" => {
                // str takes variable args and concatenates them
                // Create a vector of the arguments
                let vec_empty_fn = self
                    .module
                    .get_function("clorus_vector_empty")
                    .ok_or("clorus_vector_empty not declared")?;
                let mut vec_val = self
                    .builder
                    .build_call(vec_empty_fn, &[], "str_vec")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value();

                // Add each argument to the vector
                let vec_conj_fn = self
                    .module
                    .get_function("clorus_vector_conj")
                    .ok_or("clorus_vector_conj not declared")?;
                for arg in args {
                    let arg_val = self.compile_expr(arg)?;
                    vec_val = self
                        .builder
                        .build_call(
                            vec_conj_fn,
                            &[vec_val.into(), arg_val.into()],
                            "str_vec_conj",
                        )
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();
                }

                // Call clorus_str with the vector
                let str_fn = self
                    .module
                    .get_function("clorus_str")
                    .ok_or("clorus_str not declared")?;
                let result = self
                    .builder
                    .build_call(str_fn, &[vec_val.into()], "str_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "subs" => {
                // subs takes 2 or 3 args: string, start, [end]
                if args.len() < 2 || args.len() > 3 {
                    return Err("subs requires 2 or 3 arguments: string, start, [end]".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;
                let start_val = self.compile_expr(&args[1])?;
                let start_float = self.unbox_number(start_val);
                let start_i64 = self
                    .builder
                    .build_float_to_signed_int(start_float, self.context.i64_type(), "start_to_i64")
                    .unwrap();

                if args.len() == 2 {
                    // Call clorus_subs2
                    let subs_fn = self
                        .module
                        .get_function("clorus_subs2")
                        .ok_or("clorus_subs2 not declared")?;
                    let result = self
                        .builder
                        .build_call(subs_fn, &[str_val.into(), start_i64.into()], "subs2_call")
                        .unwrap();
                    Ok(result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value())
                } else {
                    // Call clorus_subs3
                    let end_val = self.compile_expr(&args[2])?;
                    let end_float = self.unbox_number(end_val);
                    let end_i64 = self
                        .builder
                        .build_float_to_signed_int(end_float, self.context.i64_type(), "end_to_i64")
                        .unwrap();

                    let subs_fn = self
                        .module
                        .get_function("clorus_subs3")
                        .ok_or("clorus_subs3 not declared")?;
                    let result = self
                        .builder
                        .build_call(
                            subs_fn,
                            &[str_val.into(), start_i64.into(), end_i64.into()],
                            "subs3_call",
                        )
                        .unwrap();
                    Ok(result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value())
                }
            }

            "split" => {
                // split takes 2 args: string, delimiter
                if args.len() != 2 {
                    return Err("split requires 2 arguments: string, delimiter".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;
                let delim_val = self.compile_expr(&args[1])?;

                let split_fn = self
                    .module
                    .get_function("clorus_split")
                    .ok_or("clorus_split not declared")?;
                let result = self
                    .builder
                    .build_call(split_fn, &[str_val.into(), delim_val.into()], "split_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "join" => {
                // join takes 2 args: separator, collection
                if args.len() != 2 {
                    return Err("join requires 2 arguments: separator, collection".to_string());
                }

                let sep_val = self.compile_expr(&args[0])?;
                let coll_val = self.compile_expr(&args[1])?;

                let join_fn = self
                    .module
                    .get_function("clorus_join")
                    .ok_or("clorus_join not declared")?;
                let result = self
                    .builder
                    .build_call(join_fn, &[sep_val.into(), coll_val.into()], "join_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "upper-case" => {
                // upper-case takes 1 arg: string
                if args.len() != 1 {
                    return Err("upper-case requires 1 argument: string".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;

                let upper_fn = self
                    .module
                    .get_function("clorus_upper_case")
                    .ok_or("clorus_upper_case not declared")?;
                let result = self
                    .builder
                    .build_call(upper_fn, &[str_val.into()], "upper_case_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "lower-case" => {
                // lower-case takes 1 arg: string
                if args.len() != 1 {
                    return Err("lower-case requires 1 argument: string".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;

                let lower_fn = self
                    .module
                    .get_function("clorus_lower_case")
                    .ok_or("clorus_lower_case not declared")?;
                let result = self
                    .builder
                    .build_call(lower_fn, &[str_val.into()], "lower_case_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "trim" => {
                // trim takes 1 arg: string
                if args.len() != 1 {
                    return Err("trim requires 1 argument: string".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;

                let trim_fn = self
                    .module
                    .get_function("clorus_trim")
                    .ok_or("clorus_trim not declared")?;
                let result = self
                    .builder
                    .build_call(trim_fn, &[str_val.into()], "trim_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "trim-left" => {
                // trim-left takes 1 arg: string
                if args.len() != 1 {
                    return Err("trim-left requires 1 argument: string".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;

                let trim_fn = self
                    .module
                    .get_function("clorus_trim_left")
                    .ok_or("clorus_trim_left not declared")?;
                let result = self
                    .builder
                    .build_call(trim_fn, &[str_val.into()], "trim_left_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "trim-right" => {
                // trim-right takes 1 arg: string
                if args.len() != 1 {
                    return Err("trim-right requires 1 argument: string".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;

                let trim_fn = self
                    .module
                    .get_function("clorus_trim_right")
                    .ok_or("clorus_trim_right not declared")?;
                let result = self
                    .builder
                    .build_call(trim_fn, &[str_val.into()], "trim_right_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "replace" => {
                // `replace` has two deliberately distinct public forms:
                // collection replacement `(replace smap coll)` is defined in
                // source core, while the legacy three-argument string form
                // stays on the native fast path. Resolve the source function
                // directly here because this name is also a compiler intrinsic.
                if args.len() == 2 {
                    let source_name = if self.functions.contains_key("replace") {
                        "replace"
                    } else {
                        "clorus_clorus_core_replace"
                    };
                    let source_fn = self
                        .functions
                        .get(source_name)
                        .copied()
                        .ok_or("source-core replace function not declared")?;
                    let smap = self.compile_expr(&args[0])?;
                    let coll = self.compile_expr(&args[1])?;
                    let null_env = self
                        .context
                        .i8_type()
                        .ptr_type(inkwell::AddressSpace::default())
                        .const_null();
                    let result = self
                        .builder
                        .build_call(
                            source_fn,
                            &[smap.into(), coll.into(), null_env.into()],
                            "replace_collection_call",
                        )
                        .unwrap();
                    return Ok(result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value());
                }

                // String replacement takes 3 arguments: string, match,
                // replacement.
                if args.len() != 3 {
                    return Err(
                        "replace requires either 2 arguments (replacement map and collection) or 3 arguments (string, match, replacement)".to_string()
                    );
                }

                let str_val = self.compile_expr(&args[0])?;
                let match_val = self.compile_expr(&args[1])?;
                let repl_val = self.compile_expr(&args[2])?;

                let replace_fn = self
                    .module
                    .get_function("clorus_replace")
                    .ok_or("clorus_replace not declared")?;
                let result = self
                    .builder
                    .build_call(
                        replace_fn,
                        &[str_val.into(), match_val.into(), repl_val.into()],
                        "replace_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "replace-first" => {
                // replace-first takes 3 args: string, match, replacement
                if args.len() != 3 {
                    return Err(
                        "replace-first requires 3 arguments: string, match, replacement"
                            .to_string(),
                    );
                }

                let str_val = self.compile_expr(&args[0])?;
                let match_val = self.compile_expr(&args[1])?;
                let repl_val = self.compile_expr(&args[2])?;

                let replace_fn = self
                    .module
                    .get_function("clorus_replace_first")
                    .ok_or("clorus_replace_first not declared")?;
                let result = self
                    .builder
                    .build_call(
                        replace_fn,
                        &[str_val.into(), match_val.into(), repl_val.into()],
                        "replace_first_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }
            "compare" | "__clorus_compare_values" => {
                if args.len() != 2 {
                    return Err("compare requires 2 arguments".to_string());
                }

                let left = self.compile_expr(&args[0])?;
                let right = self.compile_expr(&args[1])?;

                let compare_fn = self
                    .module
                    .get_function("clorus_compare_values")
                    .ok_or("clorus_compare_values not declared")?;
                let cmp_i64 = self
                    .builder
                    .build_call(compare_fn, &[left.into(), right.into()], "compare_call")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_int_value();

                let value_long_fn = self
                    .module
                    .get_function("clorus_value_long")
                    .ok_or("clorus_value_long not declared")?;
                let boxed = self
                    .builder
                    .build_call(value_long_fn, &[cmp_i64.into()], "compare_boxed")
                    .unwrap();

                Ok(boxed
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }
            "re-find" => {
                if args.len() != 2 {
                    return Err("re-find requires 2 arguments: pattern, string".to_string());
                }

                let pattern = self.compile_expr(&args[0])?;
                let input = self.compile_expr(&args[1])?;

                let re_find_fn = self
                    .module
                    .get_function("clorus_re_find")
                    .ok_or("clorus_re_find not declared")?;
                let result = self
                    .builder
                    .build_call(re_find_fn, &[pattern.into(), input.into()], "re_find_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }
            "re-matches" => {
                if args.len() != 2 {
                    return Err("re-matches requires 2 arguments: pattern, string".to_string());
                }

                let pattern = self.compile_expr(&args[0])?;
                let input = self.compile_expr(&args[1])?;

                let re_matches_fn = self
                    .module
                    .get_function("clorus_re_matches")
                    .ok_or("clorus_re_matches not declared")?;
                let result = self
                    .builder
                    .build_call(
                        re_matches_fn,
                        &[pattern.into(), input.into()],
                        "re_matches_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }
            "re-seq" => {
                if args.len() != 2 {
                    return Err("re-seq requires 2 arguments: pattern, string".to_string());
                }

                let pattern = self.compile_expr(&args[0])?;
                let input = self.compile_expr(&args[1])?;

                let re_seq_fn = self
                    .module
                    .get_function("clorus_re_seq")
                    .ok_or("clorus_re_seq not declared")?;
                let result = self
                    .builder
                    .build_call(re_seq_fn, &[pattern.into(), input.into()], "re_seq_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }
            "re-replace" => {
                if args.len() != 3 {
                    return Err("re-replace requires 3 arguments: string, pattern, replacement".to_string());
                }

                let input = self.compile_expr(&args[0])?;
                let pattern = self.compile_expr(&args[1])?;
                let replacement = self.compile_expr(&args[2])?;

                let re_replace_fn = self
                    .module
                    .get_function("clorus_re_replace")
                    .ok_or("clorus_re_replace not declared")?;
                let result = self
                    .builder
                    .build_call(
                        re_replace_fn,
                        &[input.into(), pattern.into(), replacement.into()],
                        "re_replace_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }
            "re-replace-first" => {
                if args.len() != 3 {
                    return Err(
                        "re-replace-first requires 3 arguments: string, pattern, replacement"
                            .to_string(),
                    );
                }

                let input = self.compile_expr(&args[0])?;
                let pattern = self.compile_expr(&args[1])?;
                let replacement = self.compile_expr(&args[2])?;

                let re_replace_first_fn = self
                    .module
                    .get_function("clorus_re_replace_first")
                    .ok_or("clorus_re_replace_first not declared")?;
                let result = self
                    .builder
                    .build_call(
                        re_replace_first_fn,
                        &[input.into(), pattern.into(), replacement.into()],
                        "re_replace_first_call",
                    )
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            // I/O operations
            "print" => {
                // print takes 1 arg: value to print
                if args.len() != 1 {
                    return Err("print requires 1 argument: value".to_string());
                }

                let val = self.compile_expr(&args[0])?;

                let print_fn = self
                    .module
                    .get_function("clorus_print")
                    .ok_or("clorus_print not declared")?;
                let result = self
                    .builder
                    .build_call(print_fn, &[val.into()], "print_call")
                    .unwrap();

                Ok(result
                    .try_as_basic_value()
                    .left()
                    .unwrap()
                    .into_pointer_value())
            }

            "println" => {
                // println is variadic - takes any number of arguments
                if args.is_empty() {
                    // No arguments - just print newline
                    let println_fn = self
                        .module
                        .get_function("clorus_println_variadic")
                        .ok_or("clorus_println_variadic not declared")?;

                    // Pass null for empty args
                    let i8_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
                    let null_ptr = i8_ptr_type.const_null();

                    let result = self
                        .builder
                        .build_call(println_fn, &[null_ptr.into()], "println_call")
                        .unwrap();
                    return Ok(result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value());
                } else if args.len() == 1 {
                    // Single argument - use optimized single-arg version
                    let val = self.compile_expr(&args[0])?;
                    let println_fn = self
                        .module
                        .get_function("clorus_println")
                        .ok_or("clorus_println not declared")?;
                    let result = self
                        .builder
                        .build_call(println_fn, &[val.into()], "println_call")
                        .unwrap();
                    return Ok(result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value());
                } else {
                    // Multiple arguments - use variadic version
                    // Create a vector of the arguments (like str does)
                    let vec_empty_fn = self
                        .module
                        .get_function("clorus_vector_empty")
                        .ok_or("clorus_vector_empty not declared")?;
                    let mut vec_val = self
                        .builder
                        .build_call(vec_empty_fn, &[], "println_vec")
                        .unwrap()
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value();

                    // Add each argument to the vector
                    let vec_conj_fn = self
                        .module
                        .get_function("clorus_vector_conj")
                        .ok_or("clorus_vector_conj not declared")?;
                    for arg in args {
                        let arg_val = self.compile_expr(arg)?;
                        vec_val = self
                            .builder
                            .build_call(
                                vec_conj_fn,
                                &[vec_val.into(), arg_val.into()],
                                "println_vec_conj",
                            )
                            .unwrap()
                            .try_as_basic_value()
                            .left()
                            .unwrap()
                            .into_pointer_value();
                    }

                    // Call variadic println with the vector
                    let println_fn = self
                        .module
                        .get_function("clorus_println_variadic")
                        .ok_or("clorus_println_variadic not declared")?;
                    let result = self
                        .builder
                        .build_call(println_fn, &[vec_val.into()], "println_call")
                        .unwrap();

                    return Ok(result
                        .try_as_basic_value()
                        .left()
                        .unwrap()
                        .into_pointer_value());
                }
            }

            "starts-with?" => {
                // starts-with? takes 2 args: string, prefix
                if args.len() != 2 {
                    return Err("starts-with? requires 2 arguments: string, prefix".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;
                let prefix_val = self.compile_expr(&args[1])?;

                let starts_with_fn = self
                    .module
                    .get_function("clorus_starts_with")
                    .ok_or("clorus_starts_with not declared")?;
                let result = self
                    .builder
                    .build_call(
                        starts_with_fn,
                        &[str_val.into(), prefix_val.into()],
                        "starts_with_call",
                    )
                    .unwrap();

                // Box as a real Bool-tagged Value, not box_number/Double --
                // see extract_bool_from_value's doc comment: boxing a
                // boolean result as a number makes it always truthy in
                // Clorus, since only nil/false are falsy and 0.0 is not.
                let i32_result = result.try_as_basic_value().left().unwrap().into_int_value();
                let float_result = self
                    .builder
                    .build_unsigned_int_to_float(
                        i32_result,
                        self.context.f64_type(),
                        "bool_to_float",
                    )
                    .unwrap();
                let bool_fn = self
                    .module
                    .get_function("clorus_value_bool")
                    .ok_or("clorus_value_bool not declared")?;
                let boxed = self
                    .builder
                    .build_call(bool_fn, &[float_result.into()], "starts_with_bool_value")
                    .unwrap();
                Ok(boxed.try_as_basic_value().left().unwrap().into_pointer_value())
            }

            "ends-with?" => {
                // ends-with? takes 2 args: string, suffix
                if args.len() != 2 {
                    return Err("ends-with? requires 2 arguments: string, suffix".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;
                let suffix_val = self.compile_expr(&args[1])?;

                let ends_with_fn = self
                    .module
                    .get_function("clorus_ends_with")
                    .ok_or("clorus_ends_with not declared")?;
                let result = self
                    .builder
                    .build_call(
                        ends_with_fn,
                        &[str_val.into(), suffix_val.into()],
                        "ends_with_call",
                    )
                    .unwrap();

                // Box as a real Bool-tagged Value, not box_number/Double --
                // see extract_bool_from_value's doc comment: boxing a
                // boolean result as a number makes it always truthy in
                // Clorus, since only nil/false are falsy and 0.0 is not.
                let i32_result = result.try_as_basic_value().left().unwrap().into_int_value();
                let float_result = self
                    .builder
                    .build_unsigned_int_to_float(
                        i32_result,
                        self.context.f64_type(),
                        "bool_to_float",
                    )
                    .unwrap();
                let bool_fn = self
                    .module
                    .get_function("clorus_value_bool")
                    .ok_or("clorus_value_bool not declared")?;
                let boxed = self
                    .builder
                    .build_call(bool_fn, &[float_result.into()], "ends_with_bool_value")
                    .unwrap();
                Ok(boxed.try_as_basic_value().left().unwrap().into_pointer_value())
            }

            "includes?" => {
                // includes? takes 2 args: string, substring
                if args.len() != 2 {
                    return Err("includes? requires 2 arguments: string, substring".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;
                let substr_val = self.compile_expr(&args[1])?;

                let includes_fn = self
                    .module
                    .get_function("clorus_includes")
                    .ok_or("clorus_includes not declared")?;
                let result = self
                    .builder
                    .build_call(
                        includes_fn,
                        &[str_val.into(), substr_val.into()],
                        "includes_call",
                    )
                    .unwrap();

                // Box as a real Bool-tagged Value (not box_number/Double --
                // see extract_bool_from_value's doc comment: boxing a
                // boolean result as a number instead of a Bool makes it
                // always truthy in Clorus, since only nil/false are falsy,
                // and 0.0 is not. Matches the pattern every other
                // boolean-returning builtin here uses, e.g. starts-with?.
                let i32_result = result.try_as_basic_value().left().unwrap().into_int_value();
                let float_result = self
                    .builder
                    .build_unsigned_int_to_float(
                        i32_result,
                        self.context.f64_type(),
                        "bool_to_float",
                    )
                    .unwrap();
                let bool_fn = self
                    .module
                    .get_function("clorus_value_bool")
                    .ok_or("clorus_value_bool not declared")?;
                let boxed = self
                    .builder
                    .build_call(bool_fn, &[float_result.into()], "includes_bool_value")
                    .unwrap();
                Ok(boxed.try_as_basic_value().left().unwrap().into_pointer_value())
            }

            "char-at" => {
                // char-at takes 2 args: string, Unicode-scalar index --
                // returns a Char value or nil if out of range.
                if args.len() != 2 {
                    return Err("char-at requires 2 arguments: string, index".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;
                let index_val = self.compile_expr(&args[1])?;
                let index_float = self.unbox_number(index_val);
                let index_i64 = self
                    .builder
                    .build_float_to_signed_int(index_float, self.context.i64_type(), "char_at_index")
                    .unwrap();

                let char_at_fn = self
                    .module
                    .get_function("clorus_char_at")
                    .ok_or("clorus_char_at not declared")?;
                let result = self
                    .builder
                    .build_call(char_at_fn, &[str_val.into(), index_i64.into()], "char_at_call")
                    .unwrap();
                Ok(result.try_as_basic_value().left().unwrap().into_pointer_value())
            }

            "index-of" => {
                // index-of takes 2 args: string, substring -- returns the
                // index as a number, or nil if not found.
                if args.len() != 2 {
                    return Err("index-of requires 2 arguments: string, substring".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;
                let substr_val = self.compile_expr(&args[1])?;

                let index_of_fn = self
                    .module
                    .get_function("clorus_index_of")
                    .ok_or("clorus_index_of not declared")?;
                let result = self
                    .builder
                    .build_call(index_of_fn, &[str_val.into(), substr_val.into()], "index_of_call")
                    .unwrap();
                Ok(result.try_as_basic_value().left().unwrap().into_pointer_value())
            }

            "last-index-of" => {
                // last-index-of takes 2 args: string, substring -- returns
                // the last matching index as a number, or nil if not found.
                if args.len() != 2 {
                    return Err("last-index-of requires 2 arguments: string, substring".to_string());
                }

                let str_val = self.compile_expr(&args[0])?;
                let substr_val = self.compile_expr(&args[1])?;

                let last_index_of_fn = self
                    .module
                    .get_function("clorus_last_index_of")
                    .ok_or("clorus_last_index_of not declared")?;
                let result = self
                    .builder
                    .build_call(
                        last_index_of_fn,
                        &[str_val.into(), substr_val.into()],
                        "last_index_of_call",
                    )
                    .unwrap();
                Ok(result.try_as_basic_value().left().unwrap().into_pointer_value())
            }

            _ => Err(format!("Unknown clorus.core function: {}", func)),
        }
    }

    /// Wrap expression in a function so we can JIT execute it
    pub fn wrap_in_function(
        &mut self,
        expr: &Expr,
        fn_name: &str,
    ) -> Result<FunctionValue<'ctx>, String> {
        // Function returns Value* now
        let value_ptr_type = self.context.i8_type().ptr_type(AddressSpace::default());
        let fn_type = value_ptr_type.fn_type(&[], false);
        let function = self.module.add_function(fn_name, fn_type, None);

        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);

        let result = self.compile_expr(expr)?; // Returns Value*
                                               // Ensure the entry block has a terminator. If compile_expr moved the builder,
                                               // link entry to the current block and return from there.
        let current_block = self.builder.get_insert_block();
        if let Some(block) = current_block {
            if entry.get_terminator().is_none() && entry != block {
                self.builder.position_at_end(entry);
                self.builder.build_unconditional_branch(block).unwrap();
            }
            if block.get_terminator().is_none() {
                self.builder.position_at_end(block);
                self.builder.build_return(Some(&result)).unwrap();
            }
        } else if entry.get_terminator().is_none() {
            // Fallback: if compile_expr cleared the insertion point, return from entry.
            self.builder.position_at_end(entry);
            self.builder.build_return(Some(&result)).unwrap();
        }

        Ok(function)
    }

    pub fn print_ir(&self) {
        println!("{}", self.module.print_to_string().to_string());
    }

}
