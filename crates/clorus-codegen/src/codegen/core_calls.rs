use super::*;

impl<'ctx> CodeGen<'ctx> {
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
                let value_ptr = self.compile_argument(expr)?;
                Ok(self.extract_cstring_from_value(value_ptr))
            }
            _ => Err("Expected string literal or string variable".to_string()),
        }
    }

    /// Compile a call of the core function `func`. Its arguments are
    /// compiled with `compile_argument`; the ones this code owns are released
    /// once the call is made.
    pub(super) fn compile_core_call(&mut self, func: &str, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let mark = self.temporaries.len();
        let result = self.compile_core_call_inner(func, args)?;
        self.release_arguments(mark)?;
        Ok(result)
    }

    fn compile_core_call_inner(
        &mut self,
        func: &str,
        args: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        if let Some((runtime_name, arity)) = Self::runtime_primitive(func) {
            return self.compile_runtime_primitive(func, runtime_name, arity, args);
        }
        if func == clorus_syntax::parser::DEFONCE_VALUE {
            return self.compile_defonce_value(args);
        }
        if func == clorus_syntax::protocols::NS_CLASS_PREFIX {
            if !args.is_empty() {
                return Err(format!("{func} takes no arguments"));
            }
            let prefix = clorus_syntax::protocols::munge(&self.namespace.current);
            return self.compile_expr(&Expr::String(prefix));
        }
        if func == clorus_syntax::protocols::NS_QUALIFIED {
            let [Expr::String(name)] = args else {
                return Err(format!("{func} takes one string literal"));
            };
            let qualified = format!("{}/{name}", self.namespace.current);
            return self.compile_expr(&Expr::String(qualified));
        }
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
            let thunk = self.compile_argument(&Expr::Fn {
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

        // Numeric helpers present in clojure.core and frequently used qualified:
        // (inc x), (dec x), (zero? x)
        match func {
            "inc" => {
                if args.len() != 1 {
                    return Err(format!("Wrong number of args ({}) passed to: inc", args.len()));
                }
                let rewritten = vec![args[0].clone(), Expr::Long(1)];
                return self.compile_binary_runtime_call("clorus_add", &rewritten);
            }
            "dec" => {
                if args.len() != 1 {
                    return Err(format!("Wrong number of args ({}) passed to: dec", args.len()));
                }
                let rewritten = vec![args[0].clone(), Expr::Long(1)];
                return self.compile_binary_runtime_call("clorus_sub", &rewritten);
            }
            "zero?" => {
                if args.len() != 1 {
                    return Err(format!("Wrong number of args ({}) passed to: zero?", args.len()));
                }
                let rewritten = vec![args[0].clone(), Expr::Long(0)];
                return self.compile_binary_runtime_call("clorus_num_eq", &rewritten);
            }
            _ => {}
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
            _ => None,
        } {
            return self.compile_unary_predicate_call(func, runtime_predicate, args);
        }

        if func == "isa?" {
            return self.compile_binary_predicate_call("isa?", "clorus_isa_i32", args);
        }

        match func {
            "gensym" => {
                if args.len() > 1 {
                    return Err("gensym takes 0 or 1 argument".to_string());
                }

                let prefix_cstr = if args.is_empty() {
                    self.context.ptr_type(inkwell::AddressSpace::default())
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
                let str_val = self.compile_argument(&name_expr)?;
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
                let str_val = self.compile_argument(&name_expr)?;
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
                let val = self.compile_argument(&args[0])?;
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
                let val = self.compile_argument(&args[0])?;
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
            "get" => {
                // get takes 2-3 args: collection, key, [default]
                if args.len() < 2 || args.len() > 3 {
                    return Err(
                        "get requires 2 or 3 arguments: collection, key, [default]".to_string()
                    );
                }

                let coll_ptr = self.compile_argument(&args[0])?;
                let key_ptr = self.compile_argument(&args[1])?;

                let get_fn = self
                    .module
                    .get_function("clorus_get")
                    .ok_or("get not declared")?;

                if args.len() == 3 {
                    let default_ptr = self.compile_argument(&args[2])?;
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

                let map_ptr = self.compile_argument(&args[0])?;
                let path_ptr = self.compile_argument(&args[1])?;
                if args.len() == 3 {
                    let default_ptr = self.compile_argument(&args[2])?;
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

            "update-in" => {
                // update-in takes 3+ args:
                // (update-in m ks f) or (update-in m ks f a b ...)
                if args.len() < 3 {
                    return Err(
                        "update-in requires at least 3 arguments: map, key-path, function, [args...]"
                            .to_string(),
                    );
                }

                let map_ptr = self.compile_argument(&args[0])?;
                let path_ptr = self.compile_argument(&args[1])?;
                let func_ptr = self.compile_argument(&args[2])?;
                let current_value = self.call_runtime_fn(
                    "clorus_map_get_in",
                    &[map_ptr.into(), path_ptr.into()],
                    "update_in_current",
                )?;

                let i8_ptr_type = self.context.ptr_type(AddressSpace::default());
                let mut call_args: Vec<PointerValue<'ctx>> = vec![current_value];
                for arg in args.iter().skip(3) {
                    call_args.push(self.compile_argument(arg)?);
                }

                let args_array_ptr = if call_args.is_empty() {
                    self.context.ptr_type(AddressSpace::default()).const_null()
                } else {
                    let array_type = i8_ptr_type.array_type(call_args.len() as u32);
                    let array_alloca = self.entry_alloca(array_type, "update_in_args_array");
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
                            self.context.ptr_type(AddressSpace::default()),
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

            "nth" => match args.len() {
                2 => self.compile_runtime_primitive("nth", "clorus_nth_value", 2, args),
                3 => self.compile_runtime_primitive("nth", "clorus_nth_or", 3, args),
                n => Err(format!("Wrong number of args ({n}) passed to: nth")),
            },

            "count" => {
                // count takes 1 arg: collection
                if args.len() != 1 {
                    return Err("count requires 1 argument: collection".to_string());
                }

                let coll_ptr = self.compile_argument(&args[0])?;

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

                let target = self.compile_argument(&args[0])?;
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

                let target = self.compile_argument(&args[0])?;
                let meta_map = self.compile_argument(&args[1])?;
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

                let target = self.compile_argument(&args[0])?;
                let fn_value = self.compile_argument(&args[1])?;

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

                let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                let mut dynamic_args: Vec<PointerValue> = vec![current_meta];
                for arg in &args[2..] {
                    dynamic_args.push(self.compile_argument(arg)?);
                }

                let args_array_ptr = if dynamic_args.is_empty() {
                    self.context.ptr_type(AddressSpace::default())
                        .const_null()
                } else {
                    let array_type = value_ptr_type.array_type(dynamic_args.len() as u32);
                    let array_alloca = self.entry_alloca(array_type, "vary_meta_args");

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
                            self.context.ptr_type(AddressSpace::default()),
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

                let target = self.compile_argument(&args[0])?;
                let new_meta = self.compile_argument(&args[1])?;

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
                        self.context.ptr_type(AddressSpace::default()),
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

                let target = self.compile_argument(&args[0])?;
                let fn_value = self.compile_argument(&args[1])?;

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

                let value_ptr_type = self.context.ptr_type(AddressSpace::default());
                let mut dynamic_args: Vec<PointerValue> = vec![current_meta];
                for arg in &args[2..] {
                    dynamic_args.push(self.compile_argument(arg)?);
                }

                let args_array_ptr = if dynamic_args.is_empty() {
                    self.context.ptr_type(AddressSpace::default())
                        .const_null()
                } else {
                    let array_type = value_ptr_type.array_type(dynamic_args.len() as u32);
                    let array_alloca = self.entry_alloca(array_type, "alter_meta_args");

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
                            self.context.ptr_type(AddressSpace::default()),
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
                        self.context.ptr_type(AddressSpace::default()),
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

            "conj" | "__clorus_conj" => self.compile_chained_call("conj", "clorus_conj", args, 1),

            "list" => {
                let values = self.compile_arguments(args)?;
                self.call_with_values("clorus_list_of", &values, values.len())
            }

            "cons" => {
                // (cons x coll): an O(1) sequence step whose tail is
                // (seq coll). Lazy tails are not forced.
                if args.len() != 2 {
                    return Err("cons requires 2 arguments: element, collection".to_string());
                }
                let elem_ptr = self.compile_argument(&args[0])?;
                let coll_ptr = self.compile_argument(&args[1])?;
                self.call_runtime_fn("clorus_seq_cons", &[elem_ptr.into(), coll_ptr.into()], "cons_call")
            }

            "disj" => self.compile_chained_call("disj", "clorus_set_disj", args, 1),

            "assoc" => self.compile_chained_call("assoc", "clorus_map_assoc", args, 2),

            "dissoc" => self.compile_chained_call("dissoc", "clorus_map_dissoc", args, 1),

            "contains?" => {
                // contains? takes 2 args: collection, key/index/element
                if args.len() != 2 {
                    return Err("contains? requires 2 arguments: collection, key/index/element".to_string());
                }

                let coll_ptr = self.compile_argument(&args[0])?;
                let key_ptr = self.compile_argument(&args[1])?;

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

            "atom" => {
                // atom takes 1 arg: initial value
                if args.len() != 1 {
                    return Err("atom requires 1 argument: initial value".to_string());
                }

                let initial_val = self.compile_argument(&args[0])?;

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

                let atom_val = self.compile_argument(&args[0])?;
                let new_val = self.compile_argument(&args[1])?;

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

                let atom_val = self.compile_argument(&args[0])?;

                // Function value argument for swap! (supports fn literals and symbols)
                let func_val = match &args[1] {
                    Expr::Symbol(func_name) => {
                        match self.compile_argument(&args[1]) {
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
                                    self.context.ptr_type(AddressSpace::default());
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
                    _ => self.compile_argument(&args[1])?,
                };

                // For now, support single additional argument
                let arg_val = if args.len() >= 3 {
                    self.compile_argument(&args[2])?
                } else {
                    // No additional arg - pass null as sentinel for 1-arity swap! call.
                    self.context.ptr_type(AddressSpace::default())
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

                let initial_val = self.compile_argument(&args[0])?;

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

                let ref_val = self.compile_argument(&args[0])?;
                let new_val = self.compile_argument(&args[1])?;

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

                let ref_val = self.compile_argument(&args[0])?;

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

                let func_val = self.compile_argument(&args[1])?;
                let i8_ptr_type = self.context.ptr_type(AddressSpace::default());
                let function_call_fn = self
                    .module
                    .get_function("clorus_function_call")
                    .ok_or("clorus_function_call not declared")?;

                let mut arg_values = Vec::new();
                arg_values.push(current_val);
                for arg in &args[2..] {
                    arg_values.push(self.compile_argument(arg)?);
                }

                let arg_count = arg_values.len();
                let args_array_ptr = if arg_count > 0 {
                    let array_type = i8_ptr_type.array_type(arg_count as u32);
                    let array_alloca = self.entry_alloca(array_type, "alter_args_array");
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
                            self.context.ptr_type(AddressSpace::default()),
                            "alter_args_array_cast",
                        )
                        .unwrap()
                } else {
                    self.context.ptr_type(AddressSpace::default()).const_null()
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

                let ref_val = self.compile_argument(&args[0])?;
                let func_val = self.compile_argument(&args[1])?;
                let extra_args: Result<Vec<_>, String> = args[2..].iter().map(|arg| self.compile_argument(arg)).collect();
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

                let ref_val = self.compile_argument(&args[0])?;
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

            "agent" => {
                // agent takes 1 arg: initial value
                if args.len() != 1 {
                    return Err("agent requires 1 argument: initial value".to_string());
                }

                let initial_val = self.compile_argument(&args[0])?;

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

                let agent_val = self.compile_argument(&args[0])?;

                // Get the function value to apply.
                // This supports named functions, closures, vars, and any first-class function value.
                let func_val = self.compile_argument(&args[1])?;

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
                    let arg_val = self.compile_argument(&args[i])?;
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

                let agent_val = self.compile_argument(&args[0])?;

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

                let agents_val = self.compile_argument(&args[0])?;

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

            "chan" => {
                // chan takes 0 or 1 arg: optional capacity
                // (chan) => unbounded, (chan n) => buffered with capacity n
                let capacity = if args.is_empty() {
                    // Unbounded channel (-1)
                    self.context.i64_type().const_int(-1i64 as u64, false)
                } else if args.len() == 1 {
                    // Get capacity from argument
                    let cap_expr = self.compile_argument(&args[0])?;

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

                let chan_val = self.compile_argument(&args[0])?;
                let value_val = self.compile_argument(&args[1])?;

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

                let chan_val = self.compile_argument(&args[0])?;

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

                let chan_val = self.compile_argument(&args[0])?;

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

                let channels_val = self.compile_argument(&args[0])?;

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

            "go" => self.compile_go_state_machine(args),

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
                // lives in clojure.core so it preserves lazy tails and works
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
            "str" => self.call_with_args_vector("clorus_str", args),

            "subs" => {
                // subs takes 2 or 3 args: string, start, [end]
                if args.len() < 2 || args.len() > 3 {
                    return Err("subs requires 2 or 3 arguments: string, start, [end]".to_string());
                }

                let str_val = self.compile_argument(&args[0])?;
                let start_val = self.compile_argument(&args[1])?;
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
                    let end_val = self.compile_argument(&args[2])?;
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

            "compare" | "__clorus_compare_values" => {
                if args.len() != 2 {
                    return Err("compare requires 2 arguments".to_string());
                }

                let left = self.compile_argument(&args[0])?;
                let right = self.compile_argument(&args[1])?;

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
            // I/O operations: as Clojure, any number of arguments, written
            // in display form separated by spaces.
            "print" => self.call_with_args_vector("clorus_print_variadic", args),
            "println" => self.call_with_args_vector("clorus_println_variadic", args),

            _ => Err(format!("Unknown clojure.core function: {}", func)),
        }
    }

    /// Wrap expression in a function so we can JIT execute it
    pub fn wrap_in_function(
        &mut self,
        expr: &Expr,
        fn_name: &str,
    ) -> Result<FunctionValue<'ctx>, String> {
        // Function returns Value* now
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());
        let fn_type = value_ptr_type.fn_type(&[], false);
        let function = self.add_defined_function(fn_name, fn_type);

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

    /// Name of the function `emit_entry_point` defines.
    pub const ENTRY_POINT: &'static str = "__clorus_entry";

    /// Define `__clorus_entry(args) -> Value*` as `(apply -main args)` in
    /// the current namespace, when that namespace defines `-main`. Both
    /// engines start a program through it, so `-main` may declare any
    /// arity, exactly as in Clojure, and a wrong argument count is an
    /// ordinary arity error. Returns whether `-main` exists.
    pub fn emit_entry_point(&mut self) -> Result<bool, String> {
        let main = Self::mangle_symbol(&self.namespace.current, "-main");
        if !self.functions.contains_key(&main) {
            return Ok(false);
        }

        let ptr = self.context.ptr_type(AddressSpace::default());
        let function = self
            .module
            .add_function(Self::ENTRY_POINT, ptr.fn_type(&[ptr.into()], false), None);
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);

        const ARGS: &str = "__clorus_command_line_args";
        let saved_vars = std::mem::take(&mut self.variables);
        let args_slot = self.create_entry_block_alloca(ARGS);
        let args = function.get_nth_param(0).unwrap().into_pointer_value();
        self.builder.build_store(args_slot, args).unwrap();
        self.variables.insert(ARGS.to_string(), args_slot);

        let call = Expr::Call {
            func: Self::APPLY_PRIMITIVE.to_string(),
            args: vec![Expr::Symbol("-main".to_string()), Expr::Symbol(ARGS.to_string())],
        };
        let result = self.compile_expr(&call);
        self.variables = saved_vars;
        let result = result?;
        if let Some(block) = self.builder.get_insert_block().filter(|b| b.get_terminator().is_none()) {
            self.builder.position_at_end(block);
            self.builder.build_return(Some(&result)).unwrap();
        }
        Ok(true)
    }

    pub fn print_ir(&self) {
        println!("{}", self.module.print_to_string().to_string());
    }


    /// `defonce`'s value: the global's current value when it has one (the
    /// init form is then not evaluated), otherwise the init form's value.
    fn compile_defonce_value(&mut self, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let [Expr::Symbol(name), init] = args else {
            return Err("defonce requires a name and an init form".to_string());
        };
        let mangled = Self::mangle_symbol(&self.namespace.current, name);
        let global = self
            .globals
            .get(&mangled, &self.module)
            .ok_or_else(|| format!("defonce: {name} is not interned"))?;
        let ptr_type = self.context.ptr_type(inkwell::AddressSpace::default());
        let current = self
            .builder
            .build_load(ptr_type, global.as_pointer_value(), "defonce_current")
            .unwrap()
            .into_pointer_value();
        let unbound = self.builder.build_is_null(current, "defonce_unbound").unwrap();
        let function = self
            .builder
            .get_insert_block()
            .and_then(|b| b.get_parent())
            .ok_or("defonce outside a function")?;
        let init_block = self.context.append_basic_block(function, "defonce_init");
        let keep_block = self.context.append_basic_block(function, "defonce_keep");
        let done_block = self.context.append_basic_block(function, "defonce_done");
        self.builder
            .build_conditional_branch(unbound, init_block, keep_block)
            .unwrap();

        self.builder.position_at_end(init_block);
        let initial = self.compile_expr(init)?;
        let init_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(done_block).unwrap();

        // Defined already: the var's current value.
        self.builder.position_at_end(keep_block);
        let kept = self.maybe_deref_var_value(current, "defonce_kept")?;
        let keep_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(done_block).unwrap();

        self.builder.position_at_end(done_block);
        let phi = self.builder.build_phi(ptr_type, "defonce_value").unwrap();
        phi.add_incoming(&[(&initial, init_end), (&kept, keep_end)]);
        Ok(phi.as_basic_value().into_pointer_value())
    }

    /// A call to a runtime primitive: the runtime function borrows its
    /// arguments, so each one is owned here for the call and released after.
    fn compile_runtime_primitive(
        &mut self,
        func: &str,
        runtime_name: &str,
        arity: usize,
        args: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        if args.len() != arity {
            return Err(format!("{func} takes {arity} argument(s), got {}", args.len()));
        }
        let function = self
            .module
            .get_function(runtime_name)
            .ok_or_else(|| format!("{runtime_name} not declared"))?;
        let mark = self.temporaries.len();
        let values = self.compile_arguments(args)?;
        let call_args: Vec<_> = values.iter().map(|v| (*v).into()).collect();
        let result = self
            .builder
            .build_call(function, &call_args, &format!("{runtime_name}_call"))
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{runtime_name} returns no value"))?
            .into_pointer_value();
        self.release_arguments(mark)?;
        Ok(result)
    }

    /// Call `runtime_name` with one vector of the values of `args` (the
    /// runtime borrows it), for runtime functions that take their arguments
    /// as a vector.
    pub(super) fn call_with_args_vector(
        &mut self,
        runtime_name: &str,
        args: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        let target = self
            .module
            .get_function(runtime_name)
            .ok_or_else(|| format!("{runtime_name} not declared"))?;
        let mark = self.temporaries.len();
        let values = self.compile_arguments(args)?;
        let vector = self.call_with_values("clorus_vector_of", &values, values.len())?;
        self.hold_temporary(vector);
        // Runtime functions in the variadic calling convention also take an
        // environment pointer; a direct call has none.
        let mut call_args: Vec<inkwell::values::BasicMetadataValueEnum> = vec![vector.into()];
        if target.count_params() == 2 {
            call_args.push(self.context.ptr_type(AddressSpace::default()).const_null().into());
        }
        let result = self
            .builder
            .build_call(target, &call_args, &format!("{runtime_name}_call"))
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{runtime_name} returns no value"))?
            .into_pointer_value();
        self.release_arguments(mark)?;
        Ok(result)
    }

    /// `(name coll items...)` where `step`, a runtime function of a
    /// collection and one group of `width` items, is applied to each group in
    /// turn: conj, assoc and the like. With no items the result is `coll`.
    fn compile_chained_call(
        &mut self,
        name: &str,
        step: &str,
        args: &[Expr],
        width: usize,
    ) -> Result<PointerValue<'ctx>, String> {
        // Calls outside the chained shape behave as Clojure's: (conj) is [],
        // and the others evaluate their arguments, then throw its error.
        if args.is_empty() {
            return match name {
                "conj" => self.compile_expr(&Expr::Vector(Vec::new())),
                _ => self.compile_expr(&raise(format!("Wrong number of args (0) passed to: clojure.core/{name}"))),
            };
        }
        if (args.len() - 1) % width != 0 {
            let mut exprs = args.to_vec();
            exprs.push(raise(format!(
                "{name} expects even number of arguments after map/vector, found odd number"
            )));
            return self.compile_expr(&Expr::Do { exprs });
        }
        let function = self.module.get_function(step).ok_or_else(|| format!("{step} not declared"))?;
        let start = self.compile_argument(&args[0])?;
        let items = self.compile_arguments(&args[1..])?;
        if items.is_empty() {
            self.retain_all(&[start])?;
            return Ok(start);
        }
        let mut result = start;
        for group in items.chunks_exact(width) {
            if result != start {
                // An intermediate collection: pending until the call ends.
                self.hold_temporary(result);
            }
            let call_args: Vec<inkwell::values::BasicMetadataValueEnum> =
                std::iter::once(result).chain(group.iter().copied()).map(Into::into).collect();
            result = self
                .builder
                .build_call(function, &call_args, &format!("{name}_call"))
                .unwrap()
                .try_as_basic_value()
                .left()
                .ok_or_else(|| format!("{step} returns no value"))?
                .into_pointer_value();
        }
        Ok(result)
    }
}

/// `(throw (ex-info message {}))`: an error raised where it is evaluated.
fn raise(message: String) -> Expr {
    Expr::Throw {
        expr: Box::new(Expr::Call {
            func: "ex-info".to_string(),
            args: vec![Expr::String(message), Expr::Map(Vec::new())],
        }),
    }
}
