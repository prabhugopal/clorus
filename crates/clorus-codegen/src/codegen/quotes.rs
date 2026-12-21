use super::*;

/// How a form is quoted: `'form` makes it data as it stands; `` `form ``
/// also evaluates what is unquoted in it (`~x`) and splices `~@xs`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Quoting {
    Quote,
    Syntax,
}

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

    /// `'form`: the form as data. Owned.
    pub(super) fn compile_quoted(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
        self.compile_quoted_form(expr, Quoting::Quote)
    }

    /// `` `form ``: the form as data, with its unquoted parts evaluated.
    /// Owned.
    pub(super) fn compile_syntax_quoted(&mut self, expr: &Expr) -> Result<PointerValue<'ctx>, String> {
        self.compile_quoted_form(expr, Quoting::Syntax)
    }

    fn compile_quoted_form(&mut self, expr: &Expr, quoting: Quoting) -> Result<PointerValue<'ctx>, String> {
        if Self::is_self_evaluating(expr) {
            return self.compile_expr_inner(expr);
        }
        let symbol = |name: &str| Expr::Symbol(name.to_string());
        match expr {
            Expr::Symbol(name) => self.quoted_symbol(name),
            Expr::Unquote { expr: inner } if quoting == Quoting::Syntax => self.compile_expr(inner),
            Expr::UnquoteSplicing { .. } if quoting == Quoting::Syntax => {
                Err("Unquote-splicing (~@) can only be used inside a collection".to_string())
            }
            Expr::Vector(items) => self.quoted_collection("clorus_vector_of", items, quoting),
            Expr::List(items, ..) => self.quoted_collection("clorus_list_of", items, quoting),
            Expr::Set(items) => self.quoted_collection("clorus_set_of", items, quoting),
            Expr::Map(entries) => {
                let mark = self.temporaries.len();
                let mut values = Vec::with_capacity(entries.len() * 2);
                for (key, value) in entries {
                    for part in [key, value] {
                        let quoted = self.compile_quoted_form(part, quoting)?;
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
                let items: Vec<Expr> = std::iter::once(symbol(func)).chain(args.iter().cloned()).collect();
                self.quoted_collection("clorus_list_of", &items, quoting)
            }
            // Reader forms inside quoted data are the lists they stand for,
            // as Clojure reads them: 'x is (quote x), and so on.
            Expr::Quote { expr: inner } => self.quoted_reader_form("quote", inner, quoting),
            Expr::SyntaxQuote { expr: inner } => self.quoted_reader_form("syntax-quote", inner, quoting),
            Expr::Unquote { expr: inner } => self.quoted_reader_form("clojure.core/unquote", inner, quoting),
            Expr::UnquoteSplicing { expr: inner } => {
                self.quoted_reader_form("clojure.core/unquote-splicing", inner, quoting)
            }
            _ => Err(format!("Cannot quote expression: {:?}", expr)),
        }
    }

    /// The symbol `name`, interned. Owned.
    pub(super) fn quoted_symbol(&mut self, name: &str) -> Result<PointerValue<'ctx>, String> {
        let text = self.builder.build_global_string_ptr(name, "quoted_symbol").unwrap();
        let symbol_fn = self.module.get_function("clorus_symbol").ok_or("clorus_symbol not declared")?;
        Ok(self
            .builder
            .build_call(symbol_fn, &[text.as_pointer_value().into()], "quoted_symbol_val")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_pointer_value())
    }

    /// `(head form)` as data.
    fn quoted_reader_form(
        &mut self,
        head: &str,
        form: &Expr,
        quoting: Quoting,
    ) -> Result<PointerValue<'ctx>, String> {
        let items = [Expr::Symbol(head.to_string()), form.clone()];
        self.quoted_collection("clorus_list_of", &items, quoting)
    }

    /// The collection `constructor` makes of `items`, quoted. In a
    /// syntax-quote, `~@xs` items are spliced: each item is then a segment,
    /// one item long or the spliced seq, and the segments are joined.
    fn quoted_collection(
        &mut self,
        constructor: &str,
        items: &[Expr],
        quoting: Quoting,
    ) -> Result<PointerValue<'ctx>, String> {
        let splices = quoting == Quoting::Syntax
            && items.iter().any(|item| matches!(item, Expr::UnquoteSplicing { .. }));
        let mark = self.temporaries.len();
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            let value = match item {
                Expr::UnquoteSplicing { expr: spliced } if splices => self.compile_expr(spliced)?,
                _ => {
                    let quoted = self.compile_quoted_form(item, quoting)?;
                    if splices {
                        self.hold_temporary(quoted);
                        self.call_with_values("clorus_vector_of", &[quoted], 1)?
                    } else {
                        quoted
                    }
                }
            };
            self.hold_temporary(value);
            values.push(value);
        }
        let constructor = if splices { format!("{constructor}_seqs") } else { constructor.to_string() };
        let collection = self.call_with_values(&constructor, &values, values.len())?;
        self.release_arguments(mark)?;
        if splices {
            // Joining walks the spliced seqs, which may raise.
            self.raise_if_exception(collection);
        }
        Ok(collection)
    }
}
