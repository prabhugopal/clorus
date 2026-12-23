# examples/rust-interop, as its README-level demo of calling plain Rust:
# run, then built into an executable; a call into a crate the project does
# not depend on says how to add it.
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/rust-interop; echo "exit $?"
sed -i.bak 's#(c/factorial 5)#(serde-json/to-string 5)#; s#(:rust \[counters :as c\]#(:rust [serde-json] [counters :as c]#' src/main.clrs
$CLORUS run; echo "exit $?"
