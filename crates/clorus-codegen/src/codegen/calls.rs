use super::*;
use inkwell::IntPredicate;

impl<'ctx> CodeGen<'ctx> {
    // ===== Code Generation Helpers for compile_core_call =====
    // These reduce boilerplate in the large match statement

    /// Helper: compile unary predicate that returns integer-like truthy and box as Value bool.
    pub(super) fn compile_unary_predicate_call(
        &mut self,
        func_display_name: &str,
        runtime_fn_name: &str,
        args: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        if args.len() != 1 {
            return Err(format!("{} requires 1 argument: value", func_display_name));
        }

        let mark = self.temporaries.len();
        let val = self.compile_argument(&args[0])?;
        let pred_fn = self
            .module
            .get_function(runtime_fn_name)
            .ok_or(format!("{} not declared", runtime_fn_name))?;
        let result = self
            .builder
            .build_call(
                pred_fn,
                &[val.into()],
                &format!("{}_call", func_display_name.replace('?', "_qmark")),
            )
            .unwrap();
        self.release_arguments(mark)?;

        let int_result = result
            .try_as_basic_value()
            .left()
            .ok_or(format!("{} returned no value", runtime_fn_name))?
            .into_int_value();
        // C `_Bool` only guarantees the least-significant bit.
        let normalized = self
            .builder
            .build_and(
                int_result,
                int_result.get_type().const_int(1, false),
                "pred_bool_lsb",
            )
            .unwrap();
        let zero = int_result.get_type().const_zero();
        let bool_val = self
            .builder
            .build_int_compare(IntPredicate::NE, normalized, zero, "pred_bool_val")
            .unwrap();

        let bool_fn = self
            .module
            .get_function("clorus_value_boolean")
            .ok_or("clorus_value_boolean not declared")?;
        let boxed = self
            .builder
            .build_call(bool_fn, &[bool_val.into()], "pred_boxed_bool")
            .unwrap();

        Ok(boxed
            .try_as_basic_value()
            .left()
            .ok_or("pred_boxed_bool returned no value")?
            .into_pointer_value())
    }

    /// Helper: compile binary predicate that returns integer-like truthy and box as Value bool.
    pub(super) fn compile_binary_predicate_call(
        &mut self,
        func_display_name: &str,
        runtime_fn_name: &str,
        args: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        if args.len() != 2 {
            return Err(format!("{} requires 2 arguments", func_display_name));
        }

        let mark = self.temporaries.len();
        let left = self.compile_argument(&args[0])?;
        let right = self.compile_argument(&args[1])?;

        let pred_fn = self
            .module
            .get_function(runtime_fn_name)
            .ok_or(format!("{} not declared", runtime_fn_name))?;
        let result = self
            .builder
            .build_call(
                pred_fn,
                &[left.into(), right.into()],
                &format!("{}_call", func_display_name.replace('?', "_qmark")),
            )
            .unwrap();
        self.release_arguments(mark)?;

        let int_result = result
            .try_as_basic_value()
            .left()
            .ok_or(format!("{} returned no value", runtime_fn_name))?
            .into_int_value();
        let normalized = self
            .builder
            .build_and(
                int_result,
                int_result.get_type().const_int(1, false),
                "pred2_bool_lsb",
            )
            .unwrap();
        let zero = int_result.get_type().const_zero();
        let bool_val = self
            .builder
            .build_int_compare(IntPredicate::NE, normalized, zero, "pred2_bool_val")
            .unwrap();

        let bool_fn = self
            .module
            .get_function("clorus_value_boolean")
            .ok_or("clorus_value_boolean not declared")?;
        let boxed = self
            .builder
            .build_call(bool_fn, &[bool_val.into()], "pred2_boxed_bool")
            .unwrap();

        Ok(boxed
            .try_as_basic_value()
            .left()
            .ok_or("pred2_boxed_bool returned no value")?
            .into_pointer_value())
    }

    pub(super) fn find_variadic_arity_variant(
        &self,
        function_base_name: &str,
        arg_count: usize,
    ) -> Option<String> {
        let prefix = format!("{}_arity_", function_base_name);
        let mut best: Option<(usize, String)> = None;

        for (name, (fixed_params, has_rest)) in self.function_signatures.iter() {
            if !*has_rest || !name.starts_with(&prefix) || *fixed_params > arg_count {
                continue;
            }

            match &best {
                Some((best_fixed, _)) if *best_fixed >= *fixed_params => {}
                _ => best = Some((*fixed_params, name.clone())),
            }
        }

        best.map(|(_, name)| name)
    }

    pub(super) fn has_any_arity_variants(&self, function_base_name: &str) -> bool {
        let prefix = format!("{}_arity_", function_base_name);
        self.function_signatures
            .keys()
            .any(|name| name.starts_with(&prefix))
    }
}
