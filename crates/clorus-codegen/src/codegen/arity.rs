use super::*;

impl<'ctx> CodeGen<'ctx> {
    pub(super) fn runtime_arity(fixed_param_count: usize, has_rest_param: bool) -> i32 {
        if has_rest_param {
            // Negative arity encodes variadic with fixed prefix:
            // fixed = (-arity - 1)
            -((fixed_param_count as i32) + 1)
        } else {
            fixed_param_count as i32
        }
    }

    pub(super) fn arity_variant_name(
        base_name: &str,
        fixed_param_count: usize,
        has_rest_param: bool,
    ) -> String {
        if has_rest_param {
            format!("{}_arity_{}_var", base_name, fixed_param_count)
        } else {
            format!("{}_arity_{}", base_name, fixed_param_count)
        }
    }

    /// The value of a `& rest` parameter for these extra arguments, as
    /// Clojure: nil when there are none, otherwise a seq of them.
    pub(super) fn build_rest_args(
        &self,
        values: &[PointerValue<'ctx>],
    ) -> Result<PointerValue<'ctx>, String> {
        let packed = self.build_rest_vector_from_values(values)?;
        if values.is_empty() {
            return Ok(packed);
        }
        let rest_seq = self
            .module
            .get_function("clorus_rest_seq")
            .ok_or("clorus_rest_seq not declared")?;
        Ok(self
            .builder
            .build_call(rest_seq, &[packed.into()], "rest_seq")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value())
    }

    pub(super) fn build_rest_vector_from_values(
        &self,
        values: &[PointerValue<'ctx>],
    ) -> Result<PointerValue<'ctx>, String> {
        // Real Clojure binds a `& rest` param to nil, not an empty
        // collection, when zero extra args are passed -- e.g. `(defn f [k
        // & ks] ...)` called as `(f :x)` gives ks = nil, so `(if ks ...)`
        // correctly detects "no more". Confirmed breaking dissoc-in (and
        // likely every other "consume one, recurse on the rest" idiom):
        // this used to always build an (empty but non-nil) vector, which
        // `if`/`and`/`or` treat as truthy, so a base-case check like
        // `(if ks (recurse) (done))` never took the "done" branch.
        if values.is_empty() {
            return self.nil_value();
        }

        self.call_with_values("clorus_vector_of", values, values.len())
    }

}
