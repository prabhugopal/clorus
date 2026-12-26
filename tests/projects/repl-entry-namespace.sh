# The REPL starts in the project's entry namespace as its file left it:
# its aliases and refers work there, as in Clojure, and still do after
# leaving it and coming back with in-ns. (A namespace prints with its
# address, which differs between runs.)
$CLORUS repl < input.txt > repl.out 2>&1; code=$?
sed -E 's/ 0x[0-9a-f]+ / 0x... /' repl.out; echo "exit $code"
