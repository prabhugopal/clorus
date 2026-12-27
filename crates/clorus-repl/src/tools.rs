//! What a REPL refers into the namespace it starts in, as Clojure's does:
//! `clojure.repl`'s `doc`, `source`, `dir`, `apropos` and `find-doc`.

use clorus::program::Program;

/// The names of `clojure.repl` a REPL refers.
pub const REFERRED: &[&str] = &["doc", "source", "dir", "apropos", "find-doc"];

/// The form that refers those of `REFERRED` that are not already names of
/// the REPL's namespace (`taken`): a name the program defines stays its own.
fn require_form(taken: &[String]) -> Option<String> {
    let names: Vec<&str> = REFERRED.iter().copied().filter(|name| !taken.iter().any(|t| t == name)).collect();
    (!names.is_empty()).then(|| format!("(clojure.core/require '[clojure.repl :refer [{}]])", names.join(" ")))
}

/// Refer the REPL's tools into the namespace `program`'s REPL is in. A
/// failure is reported, and the REPL goes on without them.
pub fn refer(program: &Program) {
    if let Some(form) = require_form(&program.var_names())
        && let Err(error) = program.eval(&form, |_| {})
    {
        eprintln!("warning: clojure.repl's tools are not available: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_the_namespace_has_is_not_referred() {
        assert_eq!(
            require_form(&["map".into(), "dir".into()]).as_deref(),
            Some("(clojure.core/require '[clojure.repl :refer [doc source apropos find-doc]])")
        );
        let all: Vec<String> = REFERRED.iter().map(|name| name.to_string()).collect();
        assert_eq!(require_form(&all), None);
    }
}
