# The machine code a run generates is cached, and a second run reuses all
# of it: the first run loads the standard library from source (and caches
# what loading gave), the second from that cache, and both must compile it
# to the same modules, with the same names, or the second compiles again.
export CLORUS_CACHE_DIR="$PWD/cache"
objects() { find "$CLORUS_CACHE_DIR/$1" -type f 2>/dev/null | wc -l | tr -d ' '; }

$CLORUS -q run; echo "exit $?"
first=$(objects objects)
$CLORUS -q run; echo "exit $?"
echo "second run added $(( $(objects objects) - first )) JIT objects"

$CLORUS -q build; ./target/startup-cache; echo "exit $?"
first=$(objects aot)
rm -rf target
$CLORUS -q build; ./target/startup-cache; echo "exit $?"
echo "second build added $(( $(objects aot) - first )) AOT objects"
