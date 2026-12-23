# A program calling a Rust crate and std through the bridge: built on the
# first run, reused untouched by the next, linked into an executable; a call
# Rust rejects is a compile error saying why.
$CLORUS run; echo "exit $?"
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/rust-bridge; echo "exit $?"
sed -i.bak 's#(g/sum \[1 2 3 4\])#(g/volume 1)#' src/main.clrs
$CLORUS run; echo "exit $?"
