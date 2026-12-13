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

    /// Generate a record/type constructor function: ->TypeName
    /// Creates a function that takes field values and returns a map
    /// Shared by defrecord and deftype implementations
    pub(super) fn generate_record_constructor(
        &mut self,
        type_name: &str,
        fields: &[String],
    ) -> Result<(), String> {
        let constructor_name = format!("->{}", type_name);

        let fn_type = self.clorus_fn_type(fields.len());
        let function = self.module.add_function(&constructor_name, fn_type, None);

        // Add function to table for calls
        self.functions.insert(constructor_name.clone(), function);

        // Save current state
        let saved_vars = self.variables.clone();
        let saved_block = self.builder.get_insert_block();

        // Create entry block for constructor
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);
        self.variables.clear();

        // Create empty map to hold record fields
        let map_empty_fn = self
            .module
            .get_function("clorus_map_empty")
            .ok_or("clorus_map_empty not declared")?;
        let mut map_val = self
            .builder
            .build_call(map_empty_fn, &[], "record_map")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();

        // Get map_assoc and keyword functions
        let map_assoc_fn = self
            .module
            .get_function("clorus_map_assoc")
            .ok_or("clorus_map_assoc not declared")?;
        let keyword_fn = self
            .module
            .get_function("clorus_keyword")
            .ok_or("clorus_keyword not declared")?;

        // For each field, add keyword->value pair to map
        for (i, field_name) in fields.iter().enumerate() {
            // Get parameter value for this field
            let param_val = function
                .get_nth_param(i as u32)
                .unwrap()
                .into_pointer_value();

            // Create keyword for field name
            let field_c_str = self
                .builder
                .build_global_string_ptr(field_name, "field_name")
                .unwrap();
            let keyword_val = self
                .builder
                .build_call(
                    keyword_fn,
                    &[field_c_str.as_pointer_value().into()],
                    &format!("field_keyword_{}", i),
                )
                .unwrap()
                .try_as_basic_value()
                .left()
                .unwrap()
                .into_pointer_value();

            // Add keyword->value pair to map
            map_val = self
                .builder
                .build_call(
                    map_assoc_fn,
                    &[map_val.into(), keyword_val.into(), param_val.into()],
                    &format!("record_map_{}", i),
                )
                .unwrap()
                .try_as_basic_value()
                .left()
                .unwrap()
                .into_pointer_value();
        }

        // Add __type__ field for runtime protocol dispatch
        // This lets the runtime identify what type an instance is
        let type_keyword_str = self
            .builder
            .build_global_string_ptr("__type__", "type_keyword_name")
            .unwrap();
        let type_keyword = self
            .builder
            .build_call(
                keyword_fn,
                &[type_keyword_str.as_pointer_value().into()],
                "type_keyword",
            )
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();

        // Create string value for type name
        let type_name_str = self
            .builder
            .build_global_string_ptr(type_name, "type_name_str")
            .unwrap();
        let string_fn = self
            .module
            .get_function("clorus_value_string")
            .ok_or("clorus_value_string not declared")?;
        let type_name_val = self
            .builder
            .build_call(
                string_fn,
                &[type_name_str.as_pointer_value().into()],
                "type_name_val",
            )
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();

        // Add __type__ -> "TypeName" to map
        map_val = self
            .builder
            .build_call(
                map_assoc_fn,
                &[map_val.into(), type_keyword.into(), type_name_val.into()],
                "record_with_type",
            )
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value();

        // Return the constructed record (map)
        self.builder.build_return(Some(&map_val)).unwrap();

        // Restore previous state
        self.variables = saved_vars;
        if let Some(block) = saved_block {
            self.builder.position_at_end(block);
        }

        Ok(())
    }
}
