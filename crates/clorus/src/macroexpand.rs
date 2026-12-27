//! Macro expansion on code as data, as Clojure's compiler does it: a list
//! whose head names a macro is replaced by what the macro returns for it,
//! repeatedly, and expansion continues into the result. A local of the same
//! name shadows a macro, and positions that are not evaluated (`quote`,
//! `case` test constants, protocol signatures, `ns`) are left as they are.

use clorus_syntax::pos::Pos;
use std::collections::HashSet;

use clorus_syntax::ast::ARGLISTS_TEXT;
use clorus_syntax::reader::Form;

/// The macros visible where a form is expanded, and how to run one.
pub trait Macros {
    /// The qualified name of the macro `symbol` names here, if it names one.
    fn resolve(&self, symbol: &str) -> Option<String>;
    /// Run the macro `name` on its call `form` (`args` are its arguments;
    /// `locals` the names bound where it is called, its `&env`, `None` when
    /// there are none) and return the form it expands to.
    fn expand(&mut self, name: &str, form: &Form, args: &[Form], locals: Option<&[String]>) -> Result<Form, String>;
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
        let Form::List(items, ..) = strip_meta(form) else { return Ok(None) };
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
        while let Some(mut expanded) = self.once(&form, locals)? {
            expanded.inherit(form.pos());
            form = expanded;
        }
        match form {
            Form::List(items, pos) => self.list(items, pos, locals),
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
    fn list(&mut self, items: Vec<Form>, pos: Pos, locals: &Locals) -> Result<Form, String> {
        let head = match items.first() {
            Some(Form::Symbol(s)) if !locals.contains(s) => bare(s).to_string(),
            _ => return Ok(Form::List(self.all(&items, locals)?, pos)),
        };
        let expanded = match head.as_str() {
            "defprotocol" => protocol_arglists(items),
            "quote" | "ns" | "require" | "definterface" => items,
            "fn" | "fn*" => self.function(&items, 1, locals)?,
            "defn" | "defn-" | "defmacro" => with_arglists(self.function(&items, 2, locals)?),
            "defmethod" => {
                // (defmethod name dispatch-value [params] body...)
                let mut out = items[..2].to_vec();
                out.push(self.form(&items[2], locals)?);
                out.extend(self.function(&items[1..], 2, locals)?.into_iter().skip(2));
                out
            }
            "let" | "let*" | "loop" | "loop*" | "binding" => self.binding_form(&items, locals)?,
            "letfn" | "letfn*" => self.letfn(&items, locals)?,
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
        Ok(Form::List(expanded, pos))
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
                Form::List(arity, pos) if matches!(arity.first().map(strip_meta), Some(Form::Vector(_))) => {
                    out.push(Form::List(self.arity(arity, &locals)?, *pos));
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
            Form::List(method, pos) if method.len() >= 2 && matches!(strip_meta(&method[1]), Form::Vector(_)) => {
                let mut out = vec![method[0].clone()];
                out.extend(self.arity(&method[1..], locals)?);
                Ok(Form::List(out, *pos))
            }
            Form::List(arities, pos) if arities.len() >= 2 && matches!(arities[1], Form::List(..)) => {
                // (name ([params] body) ([params] body))
                let mut out = vec![arities[0].clone()];
                for arity in &arities[1..] {
                    match arity {
                        Form::List(arity, at) if !arity.is_empty() => out.push(Form::List(self.arity(arity, locals)?, *at)),
                        other => out.push(other.clone()),
                    }
                }
                Ok(Form::List(out, *pos))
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

    /// `(letfn [(f [params] body)...] body...)`: every function name is
    /// visible in every function and in the body.
    fn letfn(&mut self, items: &[Form], locals: &Locals) -> Result<Vec<Form>, String> {
        let Some(Form::Vector(fns)) = items.get(1) else { return self.all(items, locals) };
        let names = fns.iter().filter_map(|f| match f {
            Form::List(parts, ..) => match parts.first() {
                Some(Form::Symbol(name)) => Some(name.clone()),
                _ => None,
            },
            _ => None,
        });
        let scope = locals.with(names);
        let mut out_fns = Vec::with_capacity(fns.len());
        for f in fns {
            match f {
                Form::List(parts, pos) => {
                    let mut with_head = vec![Form::Symbol("fn".into())];
                    with_head.extend(parts.iter().cloned());
                    let mut expanded = self.function(&with_head, 2, &scope)?;
                    expanded.remove(0);
                    out_fns.push(Form::List(expanded, *pos));
                }
                other => out_fns.push(other.clone()),
            }
        }
        let mut out = vec![items[0].clone(), Form::Vector(out_fns)];
        out.extend(self.all(&items[2..], &scope)?);
        Ok(out)
    }

    /// `(try body... (catch Class e body...) (finally body...))`, as
    /// Clojure's: a catch's class and binding are not expanded, its body
    /// is, with the binding a local.
    fn try_form(&mut self, items: &[Form], locals: &Locals) -> Result<Vec<Form>, String> {
        let mut out = vec![items[0].clone()];
        for item in &items[1..] {
            match item {
                Form::List(parts, pos) if matches!(parts.first(), Some(Form::Symbol(s)) if s == "catch") => {
                    let body_at = 3;
                    let binding = parts.get(body_at - 1).map(symbols_of).unwrap_or_default();
                    let mut catch = parts[..body_at.min(parts.len())].to_vec();
                    catch.extend(self.all(parts.get(body_at..).unwrap_or(&[]), &locals.with(binding))?);
                    out.push(Form::List(catch, *pos));
                }
                other => out.push(self.form(other, locals)?),
            }
        }
        Ok(out)
    }
}

/// A head symbol without the core namespace syntax-quote qualifies it with.
fn bare(symbol: &str) -> &str {
    symbol.strip_prefix("clojure.core/").unwrap_or(symbol)
}

/// `(defn name doc? attrs? [params] body...)` (or its arities), with the
/// name tagged with the list of its parameter vectors, Clojure's
/// `:arglists` for `defn` and `defmacro`, as text (see `ARGLISTS_TEXT`).
/// Parameter lists the form states itself, in the name's metadata or its
/// attribute map, are kept; so a form already given them (one expanded
/// again) is unchanged.
fn with_arglists(mut items: Vec<Form>) -> Vec<Form> {
    let keys = [Form::Keyword("arglists".into()), Form::Keyword(ARGLISTS_TEXT.into())];
    let states_arglists = |form: &Form| matches!(form, Form::Map(entries) if entries.iter().any(|(k, _)| keys.contains(k)));
    let mut name_meta = items.get(1);
    while let Some(Form::Meta { meta, form }) = name_meta {
        if states_arglists(meta) {
            return items;
        }
        name_meta = Some(form);
    }
    let mut arglists = Vec::new();
    for item in items.iter().skip(2) {
        match strip_meta(item) {
            Form::Vector(_) => {
                arglists.push(item.clone());
                break;
            }
            Form::List(arity, _) => match arity.first() {
                Some(params) if matches!(strip_meta(params), Form::Vector(_)) => arglists.push(params.clone()),
                _ => break,
            },
            Form::String(_) => {}
            map @ Form::Map(_) if !states_arglists(map) => {}
            _ => return items,
        }
    }
    if arglists.is_empty() || items.len() < 2 {
        return items;
    }
    let text = Form::String(Form::List(arglists, Pos::NONE).to_string());
    let name = items[1].clone();
    items[1] = Form::Meta { meta: Box::new(Form::Map(vec![(Form::Keyword(ARGLISTS_TEXT.into()), text)])), form: Box::new(name) };
    items
}

/// `(defprotocol P doc? options... (m [this] [this x] doc?)...)`, each
/// method's name tagged with the text of its parameter lists, as `defn`'s
/// are (see `with_arglists`).
fn protocol_arglists(items: Vec<Form>) -> Vec<Form> {
    items
        .into_iter()
        .enumerate()
        .map(|(i, item)| match item {
            Form::List(mut signature, pos) if i >= 2 && signature.len() >= 2 => {
                let vectors: Vec<Form> = signature[1..].iter().filter(|p| matches!(strip_meta(p), Form::Vector(_))).cloned().collect();
                if !vectors.is_empty() {
                    let text = Form::String(Form::List(vectors, Pos::NONE).to_string());
                    let name = signature[0].clone();
                    signature[0] = Form::Meta { meta: Box::new(Form::Map(vec![(Form::Keyword(ARGLISTS_TEXT.into()), text)])), form: Box::new(name) };
                }
                Form::List(signature, pos)
            }
            other => other,
        })
        .collect()
}

/// `form` without the parameter lists `with_arglists` and
/// `protocol_arglists` tagged names with: as the macros made it, for
/// showing.
pub fn without_arglists(form: &Form) -> Form {
    let all = |forms: &[Form]| forms.iter().map(without_arglists).collect::<Vec<_>>();
    match form {
        Form::Meta { meta, form: inner } => {
            let tagged = Form::Keyword(ARGLISTS_TEXT.into());
            match meta.as_ref() {
                Form::Map(entries) if entries.iter().any(|(k, _)| *k == tagged) => {
                    let rest: Vec<(Form, Form)> = entries.iter().filter(|(k, _)| *k != tagged).cloned().collect();
                    if rest.is_empty() {
                        without_arglists(inner)
                    } else {
                        Form::Meta { meta: Box::new(Form::Map(rest)), form: Box::new(without_arglists(inner)) }
                    }
                }
                _ => Form::Meta { meta: meta.clone(), form: Box::new(without_arglists(inner)) },
            }
        }
        Form::List(items, pos) => Form::List(all(items), *pos),
        Form::Vector(items) => Form::Vector(all(items)),
        Form::Set(items) => Form::Set(all(items)),
        Form::Map(entries) => Form::Map(entries.iter().map(|(k, v)| (without_arglists(k), without_arglists(v))).collect()),
        other => other.clone(),
    }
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
                "user/unless" => Form::List(vec![s("if"), args[0].clone(), Form::Nil, args[1].clone()], Pos::NONE),
                _ => Form::List(vec![s("do"), args[0].clone(), args[0].clone()], Pos::NONE),
            })
        }
    }

    fn expanded(source: &str) -> String {
        let form = read_all(source, &FileNamespace::default()).unwrap().remove(0);
        expand_all(&form, &mut Test).unwrap().to_string()
    }

    #[test]
    fn defn_and_defmacro_record_their_parameter_lists() {
        let tagged = |arglists: &str, rest: &str| format!("^{{:{ARGLISTS_TEXT} {arglists:?}}} {rest}");
        assert_eq!(expanded("(defn f \"doc\" [x] (twice x))"), format!("(defn {} \"doc\" [x] (do x x))", tagged("([x])", "f")));
        assert_eq!(
            expanded("(defn- f {:a 1} ([] 0) ([x & more] x))"),
            format!("(defn- {} {{:a 1}} ([] 0) ([x & more] x))", tagged("([] [x & more])", "f"))
        );
        assert_eq!(
            expanded("(defmacro m [{:keys [a] :or {a \"x\\ny\"}}] a)"),
            format!("(defmacro {} [{{:keys [a] :or {{a \"x\\ny\"}}}}] a)", tagged("([{:keys [a] :or {a \"x\\ny\"}}])", "m"))
        );
        // Parameter lists the form states are its own.
        assert_eq!(expanded("(defn f {:arglists '([y])} [x] x)"), "(defn f {:arglists (quote ([y]))} [x] x)");
        assert_eq!(expanded("(defn ^{:arglists '([y])} f [x] x)"), "(defn ^{:arglists (quote ([y]))} f [x] x)");
        assert_eq!(
            expanded("(defprotocol P \"doc\" :extend-via-metadata true (m [this] [this x] \"m doc\"))"),
            format!("(defprotocol P \"doc\" :extend-via-metadata true ({} [this] [this x] \"m doc\"))", tagged("([this] [this x])", "m"))
        );
        // Expanding again changes nothing; without them, the form is as written.
        let once = expanded("(defn f [x] x)");
        assert_eq!(expanded(&once), once);
        let source = "(defn ^:private f \"doc\" ([] 0) ([x] (twice x)))";
        let form = read_all(source, &FileNamespace::default()).unwrap().remove(0);
        assert_eq!(without_arglists(&expand_all(&form, &mut Test).unwrap()).to_string(), "(defn ^{:private true} f \"doc\" ([] 0) ([x] (do x x)))");
    }

    #[test]
    fn expands_calls_and_their_results() {
        assert_eq!(expanded("(unless a (twice b))"), "(if a nil (do b b))");
        assert_eq!(expanded("(f (twice (unless a b)))"), "(f (do (if a nil b) (if a nil b)))");
    }

    #[test]
    fn leaves_quoted_and_constant_positions() {
        assert_eq!(expanded("'(twice a)"), "(quote (twice a))");
    }

    #[test]
    fn locals_shadow_macros() {
        assert_eq!(expanded("(let [twice inc] (twice 1))"), "(let [twice inc] (twice 1))");
        assert_eq!(expanded("(fn [{:keys [twice]}] (twice 1))"), "(fn [{:keys [twice]}] (twice 1))");
        assert_eq!(expanded("(fn [x] (twice x))"), "(fn [x] (do x x))");
        assert_eq!(expanded("(letfn [(twice [x] x)] (twice 1))"), "(letfn [(twice [x] x)] (twice 1))");
        assert_eq!(expanded("(try (twice a) (catch E twice (twice 1)))"), "(try (do a a) (catch E twice (twice 1)))");
        // A catch's body is expanded, with its binding a local.
        assert_eq!(expanded("(try a (catch E e (twice e)))"), "(try a (catch E e (do e e)))");
    }

    #[test]
    fn expands_one_step_on_request() {
        let mut macros = Test;
        let form = read_all("(unless a (twice b))", &FileNamespace::default()).unwrap().remove(0);
        assert_eq!(expand_once(&form, &mut macros).unwrap().to_string(), "(if a nil (twice b))");
    }

    #[test]
    fn an_expansion_is_placed_at_its_call_and_its_arguments_keep_theirs() {
        let s = |n: &str| Form::Symbol(n.into());
        let argument = Form::List(vec![s("f"), s("b")], Pos::new(5, 15));
        let call = Form::List(vec![s("unless"), s("a"), argument], Pos::new(5, 3));
        let expanded = expand_all(&call, &mut Test).unwrap();
        let Form::List(items, pos) = &expanded else { panic!("{expanded:?}") };
        assert_eq!((pos.line, pos.column), (5, 3));
        let kept = items[3].pos();
        assert_eq!((kept.line, kept.column), (5, 15));
    }
}
