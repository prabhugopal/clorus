use super::*;

impl<'ctx> CodeGen<'ctx> {
    /// Literals evaluate to themselves, so quoting one is compiling it:
    /// one path, so a quoted literal can never differ from the literal.
    fn is_self_evaluating(expr: &Expr) -> bool {
        matches!(
            expr,
            Expr::Long(_)
                | Expr::Double(_)
                | Expr::BigNum(_)
                | Expr::String(_)
                | Expr::Regex(_)
                | Expr::Tagged { .. }
                | Expr::Char(_)
                | Expr::Keyword(_)
                | Expr::Bool(_)
                | Expr::Nil
        )
    }

    /// `'form`: the form as data. Owned. (The reader has already expanded
    /// syntax-quote into the calls that build its form.)
    pub(super) fn compile_quoted(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
        if Self::is_self_evaluating(expr) {
            return self.compile_expr_inner(expr);
        }
        match expr {
            Expr::Symbol(name) => self.quoted_symbol(name),
            Expr::Vector(items) => self.quoted_collection("clorus_vector_of", items),
            Expr::List(items, ..) => self.quoted_collection("clorus_list_of", items),
            Expr::Set(items) => self.quoted_collection("clorus_set_of", items),
            Expr::Map(entries) => {
                let mark = self.temporaries.len();
                let mut values = Vec::with_capacity(entries.len() * 2);
                for (key, value) in entries {
                    for part in [key, value] {
                        let quoted = self.compile_quoted(part)?;
                        self.hold_temporary(quoted);
                        values.push(quoted);
                    }
                }
                let map = self.call_with_values("clorus_map_of", &values, entries.len())?;
                self.release_arguments(mark)?;
                Ok(map)
            }
            // A call read as data is the list it was written as.
            Expr::Call { func, args, .. } => {
                let items: Vec<Expr> =
                    std::iter::once(Expr::Symbol(func.clone())).chain(args.iter().cloned()).collect();
                self.quoted_collection("clorus_list_of", &items)
            }
            // 'x inside quoted data is the list (quote x), as Clojure reads it.
            Expr::Quote { expr: inner } => {
                self.quoted_collection("clorus_list_of", &[Expr::Symbol("quote".to_string()), (**inner).clone()])
            }
            _ => Err(format!("Cannot quote expression: {:?}", expr)),
        }
    }

    /// The symbol `name`, interned: a constant, kept in a slot of this
    /// module's own (see `clorus_symbol_literal`). Owned.
    pub(super) fn quoted_symbol(&mut self, name: &str) -> Result<PointerValue<'ctx>, String> {
        let ptr_type = self.context.ptr_type(inkwell::AddressSpace::default());
        let slot = self.module.add_global(ptr_type, None, "symlit");
        slot.set_linkage(inkwell::module::Linkage::Internal);
        slot.set_initializer(&ptr_type.const_null());
        let text = self.builder.build_global_string_ptr(name, "quoted_symbol").unwrap();
        let symbol_fn = self.module.get_function("clorus_symbol_literal").ok_or("clorus_symbol_literal not declared")?;
        Ok(self
            .builder
            .build_call(symbol_fn, &[slot.as_pointer_value().into(), text.as_pointer_value().into()], "quoted_symbol_val")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value())
    }

    /// The collection `constructor` makes of `items`, quoted.
    fn quoted_collection(&mut self, constructor: &str, items: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let mark = self.temporaries.len();
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            let quoted = self.compile_quoted(item)?;
            self.hold_temporary(quoted);
            values.push(quoted);
        }
        let collection = self.call_with_values(constructor, &values, values.len())?;
        self.release_arguments(mark)?;
        Ok(collection)
    }
}
