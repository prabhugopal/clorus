//! Inline protocol implementations of `defrecord` and `deftype`.

use super::*;
use clorus_syntax::ast::ProtocolMethodImpl;

/// Hidden local holding a method's receiver, so field locals can be read
/// from it even when the receiver parameter is destructured or ignored.
const RECEIVER_LOCAL: &str = "__clorus_receiver";

/// Wrap a method body so the type's fields are locals, as in Clojure:
/// `(area [s] (* side side))`. Parameters shadow fields of the same name.
fn body_with_field_locals(method: &ProtocolMethodImpl, fields: &[String]) -> Expr {
    let param_names: Vec<String> = method
        .params
        .iter()
        .flat_map(CodeGen::collect_pattern_names)
        .collect();
    let bindings: Vec<(Pattern, Box<Expr>)> = fields
        .iter()
        .filter(|field| !param_names.contains(field))
        .map(|field| {
            let read = Expr::Call {
                func: "get".to_string(),
                args: vec![Expr::Symbol(RECEIVER_LOCAL.to_string()), Expr::Keyword(field.clone())],
            };
            (Pattern::Symbol(field.clone()), Box::new(read))
        })
        .collect();
    if bindings.is_empty() {
        return (*method.body).clone();
    }
    Expr::Let { bindings, body: method.body.clone() }
}

impl<'ctx> CodeGen<'ctx> {
    /// Compile each inline method to a native function and register it in
    /// the runtime protocol registry under `type_name`.
    pub(super) fn compile_inline_protocol_impls(
        &mut self,
        type_name: &str,
        fields: &[String],
        protocols: &[(String, Vec<ProtocolMethodImpl>)],
    ) -> Result<(), String> {
        let value_ptr_type = self.context.ptr_type(AddressSpace::default());
        for (protocol_name, methods) in protocols {
            // "p/IComponent" registers as "IComponent".
            let protocol_simple_name = protocol_name.rsplit('/').next().unwrap_or(protocol_name);

            for method in methods {
                let func_name = format!("{}_{}_{}", type_name, protocol_name, method.name);
                let param_types: Vec<_> = method.params.iter().map(|_| value_ptr_type.into()).collect();
                let function =
                    self.module.add_function(&func_name, value_ptr_type.fn_type(&param_types, false), None);
                self.functions.insert(func_name.clone(), function);

                let saved_vars = self.variables.clone();
                let saved_block = self.builder.get_insert_block();
                let entry = self.context.append_basic_block(function, "entry");
                self.builder.position_at_end(entry);
                self.variables.clear();

                for (i, param_pattern) in method.params.iter().enumerate() {
                    let param_val = function.get_nth_param(i as u32).unwrap().into_pointer_value();
                    if i == 0 {
                        self.destructure_pattern(&Pattern::Symbol(RECEIVER_LOCAL.to_string()), param_val)?;
                    }
                    self.destructure_pattern(param_pattern, param_val)?;
                }

                let body = if method.params.is_empty() {
                    (*method.body).clone()
                } else {
                    body_with_field_locals(method, fields)
                };
                let result = self.compile_expr(&body)?;
                self.builder.build_return(Some(&result)).unwrap();

                self.variables = saved_vars;
                if let Some(block) = saved_block {
                    self.builder.position_at_end(block);
                }

                let register_fn = self
                    .module
                    .get_function("clorus_register_protocol_method")
                    .ok_or("clorus_register_protocol_method not declared")?;
                let type_name_str = self.builder.build_global_string_ptr(type_name, "type_name_str").unwrap();
                let proto_name_str =
                    self.builder.build_global_string_ptr(protocol_simple_name, "proto_name_str").unwrap();
                let method_name_str =
                    self.builder.build_global_string_ptr(&method.name, "method_name_str").unwrap();
                let fn_ptr_int = self
                    .builder
                    .build_ptr_to_int(
                        function.as_global_value().as_pointer_value(),
                        self.context.i64_type(),
                        "fn_ptr_int",
                    )
                    .unwrap();
                self.builder
                    .build_call(
                        register_fn,
                        &[
                            type_name_str.as_pointer_value().into(),
                            proto_name_str.as_pointer_value().into(),
                            method_name_str.as_pointer_value().into(),
                            fn_ptr_int.into(),
                        ],
                        "register_protocol",
                    )
                    .unwrap();
            }
        }
        Ok(())
    }
}
