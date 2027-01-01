# A program calling a Rust crate and std through the bridge: built on the
# first run, reused untouched by the next, linked into an executable; a
# reify missing a method its trait requires, a generic function as a value,
# a function passed where Rust takes a function pointer, a method returning
# impl Trait without a hint or with hints that differ, a hint that is no
# Rust type, and a call Rust rejects are compile errors saying why.
$CLORUS run; echo "exit $?"
$CLORUS run; echo "exit $?"
$CLORUS -q build; ./target/rust-bridge; echo "exit $?"
# A reify leaving out a method its trait requires.
sed -i.bak 's#(reify Shape (area \[this\] 4.0))#(reify Shape (name [this] "x"))#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
# A method returning impl Trait without a hint saying its type.
sed -i.bak 's#(^String title \[this\] t)#(title [this] t)#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
# Two of a trait's values hinting such a method's type differently.
sed -i.bak 's#(^Badge body \[this d\] (Badge/new "rb"))#(^Seal body [this d] (Seal/new))#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
# A generic function as a value.
sed -i.bak 's#(mapv g/words \["a b" "c"\])#(mapv g/shout ["a"])#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
# A function where Rust takes a function pointer.
sed -i.bak 's#(g/boxed inc 1)#(g/by-pointer inc)#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
# A hint that is no Rust type.
sed -i.bak 's#\^"Vec<i64>" \[1 2\]#^"Vec<i64" [1 2]#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
sed -i.bak 's#(g/sum \[1 2 3 4\])#(g/volume 1)#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
# A Rust call made as the file loads, in a form run so the macro of the
# form after it can expand: its adapter is built when it is first called;
# one that cannot be built is the error at its call.
sed -i.bak 's#^(defn area-sum#(println "at load" (g/sum [1 2]))\
(defn area-sum#' src/main.clrs
$CLORUS run; echo "exit $?"
sed -i.loaded 's#(g/sum \[1 2\]))#(g/volume 2))#' src/main.clrs
$CLORUS run; echo "exit $?"
mv src/main.clrs.bak src/main.clrs
