use super::*;

impl<'ctx> CodeGen<'ctx> {
    /// Destructure a pattern and bind all variables
    /// Returns list of (var_name, alloca) for cleanup tracking
    pub(super) fn destructure_pattern(
        &mut self,
        pattern: &Pattern,
        value: PointerValue<'ctx>,
    ) -> Result<Vec<(String, PointerValue<'ctx>)>, String> {
        let mut bindings = Vec::new();

        match pattern {
            Pattern::Symbol(name) => {
                // Simple binding - store value to variable
                let alloca = self.create_entry_block_alloca(name);
                self.builder.build_store(alloca, value).unwrap();
                self.variables.insert(name.clone(), alloca);
                bindings.push((name.clone(), alloca));
            }

            Pattern::Ignore => {
                // No binding - just evaluate for side effects
            }

            Pattern::Vector { .. } | Pattern::Map { .. } => {
                return Err(format!(
                    "internal error: destructuring pattern reached code generation \
                     (clorus_syntax::destructure::lower should have rewritten it): {:?}",
                    clorus_syntax::destructure::pattern_to_form(pattern)
                ));
            }
        }

        Ok(bindings)
    }

    /// Collect all variable names from a pattern (for loop recur)
    pub(super) fn collect_pattern_names(pattern: &Pattern) -> Vec<String> {
        clorus_syntax::destructure::pattern_names(pattern)
    }
}
