# A program calling a Rust crate and std through the bridge: built on the
# first run, reused untouched by the next, linked into an executable; a
# reify missing a method its trait requires, a generic function as a value
# and a call Rust rejects are compile errors saying why.
$CLORUS run; echo "exit $?"
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/rust-bridge; echo "exit $?"
# A reify leaving out a method its trait requires.
sed -i.bak 's#(reify Shape (area \[this\] 4.0))#(reify Shape (name [this] "x"))#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
# A generic function as a value.
sed -i.bak 's#(mapv g/words \["a b" "c"\])#(mapv g/shout ["a"])#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
sed -i.bak 's#(g/sum \[1 2 3 4\])#(g/volume 1)#' src/main.clrs
$CLORUS run; echo "exit $?"
