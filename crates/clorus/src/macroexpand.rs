//! Macro expansion on code as data, as Clojure's compiler does it: a list
//! whose head names a macro is replaced by what the macro returns for it,
//! repeatedly, and expansion continues into the result. A local of the same
//! name shadows a macro, and positions that are not evaluated (`quote`,
//! `case` test constants, protocol signatures, `ns`) are left as they are.

use std::collections::HashSet;

use clorus_syntax::reader::Form;

/// The macros visible where a form is expanded, and how to run one.
pub trait Macros {
    /// The qualified name of the macro `symbol` names here, if it names one.
    fn resolve(&self, symbol: &str) -> Option<String>;
    /// Run the macro `name` on its call `form` (`args` are its arguments;
    /// `locals` the names bound where it is called, its `&env`, `None` when
    /// there are none) and return the form it expands to.
    fn expand(&mut self, name: &str, form: &Form, args: &[Form], locals: Option<&[String]>) -> Result<Form, String>;
    /// One step of the built-in macro `form` calls (`when`, `->`, ...), or
    /// `None` if it calls none.
    fn expand_builtin(&mut self, form: &Form) -> Result<Option<Form>, String>;
}

/// Expand every macro call in `form`.
pub fn expand_all(form: &Form, macros: &mut dyn Macros) -> Result<Form, String> {
    Expander { macros }.form(form, &Locals::default())
}

/// Expand `form` itself until it is no longer a macro call (its
/// subforms are left as they are), as `macroexpand` does.
pub fn expand(form: &Form, macros: &mut dyn Macros) -> Result<Form, String> {
    let mut form = form.clone();
    let mut expander = Expander { macros };
    while let Some(expanded) = expander.once(&form, &Locals::default())? {
        form = expanded;
    }
    Ok(form)
}

/// One expansion step of `form`, as `macroexpand-1` does; `form` itself
/// when it is not a macro call.
pub fn expand_once(form: &Form, macros: &mut dyn Macros) -> Result<Form, String> {
    let mut expander = Expander { macros };
    Ok(expander.once(form, &Locals::default())?.unwrap_or_else(|| form.clone()))
}

/// The locals bound where a form is.
#[derive(Clone, Default)]
struct Locals(HashSet<String>);

impl Locals {
    fn with(&self, names: impl IntoIterator<Item = String>) -> Locals {
        let mut next = self.clone();
        next.0.extend(names);
        next
    }
    fn contains(&self, name: &str) -> bool {
        self.0.contains(name)
    }
    /// The locals as a macro's `&env` lists them, sorted; `None` when there
    /// are none, where Clojure's `&env` is nil.
    fn env(&self) -> Option<Vec<String>> {
        (!self.0.is_empty()).then(|| {
            let mut names: Vec<String> = self.0.iter().cloned().collect();
            names.sort();
            names
        })
    }
}

struct Expander<'m> {
    macros: &'m mut dyn Macros,
}

impl Expander<'_> {
    /// The expansion of `form` if it is a macro call, one step.
    fn once(&mut self, form: &Form, locals: &Locals) -> Result<Option<Form>, String> {
        let Form::List(items) = strip_meta(form) else { return Ok(None) };
        let Some(Form::Symbol(head)) = items.first() else { return Ok(None) };
        if locals.contains(head) {
            return Ok(None);
        }
        match self.macros.resolve(head) {
            Some(name) => self.macros.expand(&name, form, &items[1..], locals.env().as_deref()).map(Some),
            None => Ok(None),
        }
    }

    fn form(&mut self, form: &Form, locals: &Locals) -> Result<Form, String> {
        let mut form = form.clone();
        while let Some(expanded) = self.once(&form, locals)? {
            form = expanded;
        }
        match form {
            Form::List(items) => self.list(items, locals),
            Form::Vector(items) => Ok(Form::Vector(self.all(&items, locals)?)),
            Form::Set(items) => Ok(Form::Set(self.all(&items, locals)?)),
            Form::Map(entries) => Ok(Form::Map(
                entries
                    .iter()
                    .map(|(k, v)| Ok((self.form(k, locals)?, self.form(v, locals)?)))
                    .collect::<Result<_, String>>()?,
            )),
            Form::Meta { meta, form } => {
                Ok(Form::Meta { meta: Box::new(self.form(&meta, locals)?), form: Box::new(self.form(&form, locals)?) })
            }
            other => Ok(other),
        }
    }

    fn all(&mut self, forms: &[Form], locals: &Locals) -> Result<Vec<Form>, String> {
        forms.iter().map(|f| self.form(f, locals)).collect()
    }

    /// A list that is not a macro call: a special form, or a call whose
    /// arguments are expanded.
    fn list(&mut self, items: Vec<Form>, locals: &Locals) -> Result<Form, String> {
        let head = match items.first() {
            Some(Form::Symbol(s)) if !locals.contains(s) => bare(s).to_string(),
            _ => return Ok(Form::List(self.all(&items, locals)?)),
        };
        let expanded = match head.as_str() {
            "quote" | "ns" | "require" | "import" | "defprotocol" | "definterface" | "comment" => items,
            "macroexpand" | "macroexpand-1" => self.macroexpand_call(&head, items)?,
            "fn" | "fn*" => self.function(&items, 1, locals)?,
            "defn" | "defn-" | "defmacro" => self.function(&items, 2, locals)?,
            "defmethod" => {
                // (defmethod name dispatch-value [params] body...)
                let mut out = items[..2].to_vec();
                out.push(self.form(&items[2], locals)?);
                out.extend(self.function(&items[1..], 2, locals)?.into_iter().skip(2));
                out
            }
            "let" | "let*" | "loop" | "loop*" | "when-let" | "if-let" | "when-some" | "if-some"
            | "when-first" | "with-open" | "dotimes" | "binding" => self.binding_form(&items, locals)?,
            "for" | "doseq" => self.comprehension(&items, locals)?,
            "letfn" | "letfn*" => self.letfn(&items, locals)?,
            "as->" => {
                // (as-> expr name forms...)
                let mut out = vec![items[0].clone(), self.form(&items[1], locals)?, items[2].clone()];
                let inner = locals.with(symbols_of(&items[2]));
                out.extend(self.all(&items[3..], &inner)?);
                out
            }
            "case" => self.case(&items, locals)?,
            "try" => self.try_form(&items, locals)?,
            "deftype" | "defrecord" => {
                // (deftype Name [fields] Protocol (method [params] body)...)
                let fields = items.get(2).map(symbols_of).unwrap_or_default();
                let inner = locals.with(fields);
                let mut out = items[..3.min(items.len())].to_vec();
                for item in &items[3.min(items.len())..] {
                    out.push(self.method(item, &inner)?);
                }
                out
            }
            "reify" | "extend-type" | "extend-protocol" => {
                let mut out = vec![items[0].clone()];
                for item in &items[1..] {
                    out.push(self.method(item, locals)?);
                }
                out
            }
            _ => self.all(&items, locals)?,
        };
        Ok(Form::List(expanded))
    }

    /// `(macroexpand '(m ...))` and `(macroexpand-1 '(m ...))`: the
    /// expansion, as quoted data, made at compile time. `macroexpand-1`
    /// expands one step; `macroexpand` until the form calls no macro. A
    /// form that calls none is its own expansion.
    fn macroexpand_call(&mut self, head: &str, items: Vec<Form>) -> Result<Vec<Form>, String> {
        let quote = |form: Form| Form::List(vec![Form::Symbol("quote".into()), form]);
        let mut expansion = match items.get(1).map(strip_meta) {
            Some(Form::List(quoted)) if items.len() == 2 && quoted.len() == 2 && quoted[0] == Form::Symbol("quote".into()) => {
                quoted[1].clone()
            }
            _ => return Err(format!("{head} takes one quoted form, as (macroexpand '(when x y))")),
        };
        while let Some(next) = self.step(&expansion)? {
            expansion = next;
            if head == "macroexpand-1" {
                break;
            }
        }
        Ok(vec![Form::Symbol("identity".into()), quote(expansion)])
    }

    /// One expansion step of `form`, by a macro defined in Clorus or a
    /// built-in one.
    fn step(&mut self, form: &Form) -> Result<Option<Form>, String> {
        match self.once(form, &Locals::default())? {
            Some(expanded) => Ok(Some(expanded)),
            None => self.macros.expand_builtin(form),
        }
    }

    /// A function form: `(fn name? [params] body...)` or with arities
    /// `(fn name? ([params] body...)...)`; `skip` leading items (the head,
    /// and for defn its name) precede the optional name/doc/attr-map.
    fn function(&mut self, items: &[Form], skip: usize, locals: &Locals) -> Result<Vec<Form>, String> {
        let mut out = items[..skip.min(items.len())].to_vec();
        let mut locals = locals.clone();
        if skip >= 2 {
            // defn's name is not a local of its body.
        } else if let Some(Form::Symbol(name)) = items.get(1) {
            locals = locals.with([name.clone()]);
        }
        for (i, item) in items.iter().enumerate().skip(skip) {
            match strip_meta(item) {
                Form::Vector(params) => {
                    let inner = locals.with(params.iter().flat_map(symbols_of));
                    out.push(item.clone());
                    out.extend(self.all(&items[i + 1..], &inner)?);
                    return Ok(out);
                }
                Form::List(arity) if matches!(arity.first().map(strip_meta), Some(Form::Vector(_))) => {
                    out.push(Form::List(self.arity(arity, &locals)?));
                }
                // The name, a docstring, an attribute map.
                _ => out.push(item.clone()),
            }
        }
        Ok(out)
    }

    /// `([params] body...)`.
    fn arity(&mut self, arity: &[Form], locals: &Locals) -> Result<Vec<Form>, String> {
        let params = symbols_of(&arity[0]);
        let mut out = vec![arity[0].clone()];
        out.extend(self.all(&arity[1..], &locals.with(params))?);
        Ok(out)
    }

    /// A method of deftype/reify/extend: `(name [params] body...)`, or a
    /// type or protocol name.
    fn method(&mut self, item: &Form, locals: &Locals) -> Result<Form, String> {
        match item {
            Form::List(method) if method.len() >= 2 && matches!(strip_meta(&method[1]), Form::Vector(_)) => {
                let mut out = vec![method[0].clone()];
                out.extend(self.arity(&method[1..], locals)?);
                Ok(Form::List(out))
            }
            Form::List(arities) if arities.len() >= 2 && matches!(arities[1], Form::List(_)) => {
                // (name ([params] body) ([params] body))
                let mut out = vec![arities[0].clone()];
                for arity in &arities[1..] {
                    match arity {
                        Form::List(arity) if !arity.is_empty() => out.push(Form::List(self.arity(arity, locals)?)),
                        other => out.push(other.clone()),
                    }
                }
                Ok(Form::List(out))
            }
            other => Ok(other.clone()),
        }
    }

    /// `(head [name init ...] body...)`: each init sees the names bound
    /// before it; the body sees them all.
    fn binding_form(&mut self, items: &[Form], locals: &Locals) -> Result<Vec<Form>, String> {
        let Some(Form::Vector(bindings)) = items.get(1).map(strip_meta) else {
            return self.all(items, locals);
        };
        let mut scope = locals.clone();
        let mut out_bindings = Vec::with_capacity(bindings.len());
        for pair in bindings.chunks(2) {
            out_bindings.push(pair[0].clone());
            if let Some(init) = pair.get(1) {
                out_bindings.push(self.form(init, &scope)?);
            }
            scope = scope.with(symbols_of(&pair[0]));
        }
        let mut out = vec![items[0].clone(), Form::Vector(out_bindings)];
        out.extend(self.all(&items[2..], &scope)?);
        Ok(out)
    }

    /// `(for [x xs :let [y ...] :when test] body)`, and `doseq`.
    fn comprehension(&mut self, items: &[Form], locals: &Locals) -> Result<Vec<Form>, String> {
        let Some(Form::Vector(bindings)) = items.get(1).map(strip_meta) else {
            return self.all(items, locals);
        };
        let mut scope = locals.clone();
        let mut out_bindings = Vec::with_capacity(bindings.len());
        for pair in bindings.chunks(2) {
            match (&pair[0], pair.get(1)) {
                (Form::Keyword(k), Some(Form::Vector(lets))) if k == "let" => {
                    let mut out_lets = Vec::with_capacity(lets.len());
                    for binding in lets.chunks(2) {
                        out_lets.push(binding[0].clone());
                        if let Some(init) = binding.get(1) {
                            out_lets.push(self.form(init, &scope)?);
                        }
                        scope = scope.with(symbols_of(&binding[0]));
                    }
                    out_bindings.push(pair[0].clone());
                    out_bindings.push(Form::Vector(out_lets));
                }
                (Form::Keyword(_), Some(test)) => {
                    out_bindings.push(pair[0].clone());
                    out_bindings.push(self.form(test, &scope)?);
                }
                (target, init) => {
                    out_bindings.push(target.clone());
                    if let Some(init) = init {
                        out_bindings.push(self.form(init, &scope)?);
                    }
                    scope = scope.with(symbols_of(target));
                }
            }
        }
        let mut out = vec![items[0].clone(), Form::Vector(out_bindings)];
        out.extend(self.all(&items[2..], &scope)?);
        Ok(out)
    }

    /// `(letfn [(f [params] body)...] body...)`: every function name is
    /// visible in every function and in the body.
    fn letfn(&mut self, items: &[Form], locals: &Locals) -> Result<Vec<Form>, String> {
        let Some(Form::Vector(fns)) = items.get(1) else { return self.all(items, locals) };
        let names = fns.iter().filter_map(|f| match f {
            Form::List(parts) => match parts.first() {
                Some(Form::Symbol(name)) => Some(name.clone()),
                _ => None,
            },
            _ => None,
        });
        let scope = locals.with(names);
        let mut out_fns = Vec::with_capacity(fns.len());
        for f in fns {
            match f {
                Form::List(parts) => {
                    let mut with_head = vec![Form::Symbol("fn".into())];
                    with_head.extend(parts.iter().cloned());
                    let mut expanded = self.function(&with_head, 2, &scope)?;
                    expanded.remove(0);
                    out_fns.push(Form::List(expanded));
                }
                other => out_fns.push(other.clone()),
            }
        }
        let mut out = vec![items[0].clone(), Form::Vector(out_fns)];
        out.extend(self.all(&items[2..], &scope)?);
        Ok(out)
    }

    /// `(case expr test then ... default?)`: tests are constants.
    fn case(&mut self, items: &[Form], locals: &Locals) -> Result<Vec<Form>, String> {
        let mut out = vec![items[0].clone()];
        if let Some(expr) = items.get(1) {
            out.push(self.form(expr, locals)?);
        }
        let clauses = items.get(2..).unwrap_or(&[]);
        for pair in clauses.chunks(2) {
            if pair.len() == 2 {
                out.push(pair[0].clone());
                out.push(self.form(&pair[1], locals)?);
            } else {
                out.push(self.form(&pair[0], locals)?);
            }
        }
        Ok(out)
    }

    /// `(try body... (catch Type e body...) (finally body...))`.
    fn try_form(&mut self, items: &[Form], locals: &Locals) -> Result<Vec<Form>, String> {
        let mut out = vec![items[0].clone()];
        for item in &items[1..] {
            match item {
                Form::List(parts) if matches!(parts.first(), Some(Form::Symbol(s)) if s == "catch") => {
                    let binding = parts.get(2).map(symbols_of).unwrap_or_default();
                    let mut catch = parts[..3.min(parts.len())].to_vec();
                    catch.extend(self.all(parts.get(3..).unwrap_or(&[]), &locals.with(binding))?);
                    out.push(Form::List(catch));
                }
                other => out.push(self.form(other, locals)?),
            }
        }
        Ok(out)
    }
}

/// A head symbol without the core namespace syntax-quote qualifies it with.
fn bare(symbol: &str) -> &str {
    ["clojure.core/", "clorus.core/"].iter().find_map(|p| symbol.strip_prefix(p)).unwrap_or(symbol)
}

fn strip_meta(form: &Form) -> &Form {
    match form {
        Form::Meta { form, .. } => strip_meta(form),
        other => other,
    }
}

/// The names a binding target (a symbol or a destructuring pattern) binds.
fn symbols_of(target: &Form) -> Vec<String> {
    let mut names = Vec::new();
    collect_symbols(target, &mut names);
    names
}

fn collect_symbols(target: &Form, names: &mut Vec<String>) {
    match strip_meta(target) {
        Form::Symbol(s) if s != "&" => names.push(s.rsplit('/').next().unwrap_or(s).to_string()),
        Form::Vector(items) => items.iter().for_each(|f| collect_symbols(f, names)),
        Form::Map(entries) => {
            for (key, value) in entries {
                match key {
                    // {:keys [a b] :as all}; :or holds defaults, not names.
                    Form::Keyword(k) if k == "or" => {}
                    Form::Keyword(_) => collect_symbols(value, names),
                    pattern => collect_symbols(pattern, names),
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clorus_syntax::reader::{read_all, FileNamespace};

    /// `unless` and `twice` are macros: `(unless c x)` is `(if c nil x)`,
    /// `(twice x)` is `(do x x)`.
    struct Test;

    impl Macros for Test {
        fn resolve(&self, symbol: &str) -> Option<String> {
            matches!(symbol, "unless" | "twice").then(|| format!("user/{symbol}"))
        }
        fn expand(&mut self, name: &str, _form: &Form, args: &[Form], _locals: Option<&[String]>) -> Result<Form, String> {
            let s = |n: &str| Form::Symbol(n.into());
            Ok(match name {
                "user/unless" => Form::List(vec![s("if"), args[0].clone(), Form::Nil, args[1].clone()]),
                _ => Form::List(vec![s("do"), args[0].clone(), args[0].clone()]),
            })
        }
        /// `when` is built in: `(when c x)` is `(if c x nil)`.
        fn expand_builtin(&mut self, form: &Form) -> Result<Option<Form>, String> {
            Ok(match form {
                Form::List(items) if items.first() == Some(&Form::Symbol("when".into())) && items.len() == 3 => {
                    Some(Form::List(vec![Form::Symbol("if".into()), items[1].clone(), items[2].clone(), Form::Nil]))
                }
                _ => None,
            })
        }
    }

    #[test]
    fn macroexpand_expands_a_quoted_form_at_compile_time() {
        // One step, of a macro defined in Clorus or a built-in one.
        assert_eq!(expanded("(macroexpand-1 '(unless a (twice b)))"), "(identity (quote (if a nil (twice b))))");
        assert_eq!(expanded("(macroexpand-1 '(when a b))"), "(identity (quote (if a b nil)))");
        // Until the form calls no macro; only the outer form, as Clojure's.
        assert_eq!(expanded("(macroexpand '(twice (when a b)))"), "(identity (quote (do (when a b) (when a b))))");
        assert_eq!(expanded("(macroexpand '(f x))"), "(identity (quote (f x)))");
    }

    fn expanded(source: &str) -> String {
        let form = read_all(source, &FileNamespace::default()).unwrap().remove(0);
        expand_all(&form, &mut Test).unwrap().to_string()
    }

    #[test]
    fn expands_calls_and_their_results() {
        assert_eq!(expanded("(unless a (twice b))"), "(if a nil (do b b))");
        assert_eq!(expanded("(f (twice (unless a b)))"), "(f (do (if a nil b) (if a nil b)))");
    }

    #[test]
    fn leaves_quoted_and_constant_positions() {
        assert_eq!(expanded("'(twice a)"), "(quote (twice a))");
        assert_eq!(expanded("(case x (twice) 1 (twice y))"), "(case x (twice) 1 (do y y))");
    }

    #[test]
    fn locals_shadow_macros() {
        assert_eq!(expanded("(let [twice inc] (twice 1))"), "(let [twice inc] (twice 1))");
        assert_eq!(expanded("(fn [{:keys [twice]}] (twice 1))"), "(fn [{:keys [twice]}] (twice 1))");
        assert_eq!(expanded("(fn [x] (twice x))"), "(fn [x] (do x x))");
        assert_eq!(expanded("(letfn [(twice [x] x)] (twice 1))"), "(letfn [(twice [x] x)] (twice 1))");
        assert_eq!(expanded("(for [x xs :let [twice f]] (twice x))"), "(for [x xs :let [twice f]] (twice x))");
        assert_eq!(expanded("(try (twice a) (catch E twice (twice 1)))"), "(try (do a a) (catch E twice (twice 1)))");
    }

    #[test]
    fn expands_one_step_on_request() {
        let mut macros = Test;
        let form = read_all("(unless a (twice b))", &FileNamespace::default()).unwrap().remove(0);
        assert_eq!(expand_once(&form, &mut macros).unwrap().to_string(), "(if a nil (twice b))");
    }
}
