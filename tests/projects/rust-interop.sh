# examples/rust-interop, as its README-level demo of calling plain Rust:
# run, then built into an executable; a call into a crate the project does
# not depend on says how to add it.
cp src/main.clrs main.orig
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
# A crate's contract (.clri), written from what the program called: the
# program runs as before under it; a function it leaves out, or types it
# states wrong, is an error at the call, and a method it leaves out an
# error as the method is called.
cp main.orig src/main.clrs
$CLORUS -q run > /dev/null; echo "exit $?"
$CLORUS interface counters; echo "exit $?"
cat interfaces/counters.clri; grep '^counters' Clorus.toml
$CLORUS -q run | tail -1; echo "exit $?"
cp interfaces/counters.clri contract.orig
sed -i.bak '/(fn factorial/d' interfaces/counters.clri
$CLORUS run; echo "exit $?"
cp contract.orig interfaces/counters.clri
sed -i.bak 's#(fn add \[f64 f64\] f64)#(fn add [f64 f64] i64)#' interfaces/counters.clri
$CLORUS run; echo "exit $?"
cp contract.orig interfaces/counters.clri
sed -i.bak '/(method peek)/d' interfaces/counters.clri
$CLORUS run; echo "exit $?"
