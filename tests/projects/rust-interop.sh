# examples/rust-interop, as its README-level demo of calling plain Rust:
# run, then built into an executable; a call into a crate the project does
# not depend on says how to add it.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/rust-interop; echo "exit $?"
sed -i.bak 's#(c/factorial 5)#(serde-json/to-string 5)#; s#(:rust \[counters :as c\]#(:rust [serde-json] [counters :as c]#' src/main.clrs
$CLORUS run; echo "exit $?"
# :only and :rename, as Clojure's require takes them: a renamed function is
# called by its new name, and one :only leaves out is an error at its call.
cp src/main.clrs.bak src/main.clrs
sed -i.bak 's#(:rust \[counters :as c\]#(:rust [counters :as c :only [add factorial negate greet shout counter-from checked-counter] :rename {checked-counter make-counter}]#; s#c/checked-counter#c/make-counter#g' src/main.clrs
$CLORUS run; echo "exit $?"
sed -i.bak 's#:only \[add factorial #:only [add #' src/main.clrs
$CLORUS run; echo "exit $?"
# Inline Rust that does not compile is an error at its rust/defn, in
# rustc's words, naming the line.
cp src/main.clrs.bak src/main.clrs
sed -i.bak 's#w.len()))#w.len() as u8))#' src/main.clrs
$CLORUS run; echo "exit $?"
