use clorus_syntax::pos::Pos;
use super::*;

impl<'ctx> CodeGen<'ctx> {
    /// Numeric and comparison operators: (symbol, two-argument runtime
    /// function, variadic runtime function). A two-argument call goes to the
    /// first, any other count to the second (which implements Clojure's
    /// 0/1/N-argument semantics, in the call-frame convention); used as a
    /// value, an operator is the variadic function. Both borrow their
    /// arguments.
    pub(super) const NUMERIC_OPS: &'static [(&'static str, &'static str, &'static str)] = &[
        ("+", "clorus_add", "clorus_add_variadic"),
        ("-", "clorus_sub", "clorus_sub_variadic"),
        ("*", "clorus_mul", "clorus_mul_variadic"),
        ("/", "clorus_div", "clorus_div_variadic"),
        ("=", "clorus_eq", "clorus_eq_variadic"),
        ("==", "clorus_num_eq", "clorus_num_eq_variadic"),
        ("<", "clorus_lt", "clorus_lt_variadic"),
        (">", "clorus_gt", "clorus_gt_variadic"),
        ("<=", "clorus_lte", "clorus_lte_variadic"),
        (">=", "clorus_gte", "clorus_gte_variadic"),
    ];

    pub(super) fn numeric_op(name: &str) -> Option<(&'static str, &'static str)> {
        Self::NUMERIC_OPS
            .iter()
            .find(|(symbol, _, _)| *symbol == name)
            .map(|(_, binary, variadic)| (*binary, *variadic))
    }

    pub(super) fn compile_numeric_op(
        &mut self,
        binary: &str,
        variadic: &str,
        args: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        // Unchecked, `(- x)` is `(* -1 x)` and `(+ a b c)` is
        // `(+ (+ a b) c)`, each an unchecked step, as Clojure inlines them.
        if self.namespace.unchecked_math && matches!(binary, "clorus_add" | "clorus_sub" | "clorus_mul") {
            if args.len() == 1 && binary == "clorus_sub" {
                return self.compile_binary_numeric("clorus_mul", &[Expr::Long(-1), args[0].clone()]);
            }
            if args.len() > 2 {
                let symbol = Self::NUMERIC_OPS.iter().find(|(_, b, _)| *b == binary).map(|(s, _, _)| *s).unwrap_or("+");
                let step = |a: Expr, b: Expr| Expr::Call { func: format!("clojure.core/{symbol}"), args: vec![a, b], pos: Pos::NONE };
                let nested = args[2..].iter().fold(step(args[0].clone(), args[1].clone()), |acc, arg| step(acc, arg.clone()));
                return self.compile_expr(&nested);
            }
        }
        if args.len() == 2 {
            return self.compile_binary_numeric(binary, args);
        }
        let mark = self.temporaries.len();
        let values = self.compile_arguments(args)?;
        let result = self.call_with_values(variadic, &values, values.len())?;
        self.release_arguments(mark)?;
        Ok(result)
    }

    /// Call a two-argument runtime function that borrows its arguments:
    /// each is owned for the call and released after.
    pub(super) fn compile_binary_runtime_call(
        &mut self,
        runtime_name: &str,
        args: &[Expr],
    ) -> Result<PointerValue<'ctx>, String> {
        let function = self
            .module
            .get_function(runtime_name)
            .ok_or_else(|| format!("{runtime_name} not declared"))?;
        let release = self
            .module
            .get_function("clorus_release")
            .ok_or("clorus_release not declared")?;
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            let value = self.compile_expr(arg)?;
            self.retain_if_bare_symbol_alias(arg, value)?;
            values.push(value);
        }
        let call_args: Vec<_> = values.iter().map(|v| (*v).into()).collect();
        let result = self
            .builder
            .build_call(function, &call_args, runtime_name)
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{runtime_name} returns no value"))?
            .into_pointer_value();
        for value in values {
            self.builder.build_call(release, &[value.into()], "release_arg").unwrap();
        }
        Ok(result)
    }

    /// `mod`, `quot` and `rem` take exactly two arguments, as in Clojure.
    pub(super) fn compile_mod(&mut self, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        if args.len() != 2 {
            return Err(format!("Wrong number of args ({}) passed to: mod", args.len()));
        }
        self.compile_binary_runtime_call("clorus_mod", args)
    }
}
