# Everything it writes is in its own directory, the project's copy.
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

# The standard library is named alike in every project, so another
# project reuses its machine code and adds only its own modules'.
mkdir another && cp -R src another/ && sed 's/^name = .*/name = "another-app"/' Clorus.toml > another/Clorus.toml
first=$(objects objects)
(cd another && $CLORUS -q run; echo "exit $?")
echo "another project added $(( $(objects objects) - first )) JIT objects"

# A run loading the standard library from its cache finds the machine code
# by the keys recorded there. With one object evicted it compiles that one
# again, under the same key, and the next run finds them all.
before=$(objects objects)
rm "$(find "$CLORUS_CACHE_DIR/objects" -type f | sort | head -1)"
$CLORUS -q run; echo "exit $?"
echo "after one object was evicted, a run stored $(( $(objects objects) - before + 1 ))"
first=$(objects objects)
$CLORUS -q run; echo "exit $?"
echo "and the next run added $(( $(objects objects) - first ))"
# Every recorded key is the one the module's IR gives: checked, nothing
# is reported.
CLORUS_CHECK_OBJECT_KEYS=1 $CLORUS -q run; echo "exit $?"

# An edited standard library file is loaded from source again, and its
# modules keyed afresh: the edit is seen, from source and from the cache.
cp -R "$CLORUS_HOME/stdlib" stdlib-copy
export CLORUS_STDLIB="$PWD/stdlib-copy"
$CLORUS -q run src/marker.clrs; echo "exit $?"
echo '(def startup-cache-marker "edited")' >> "$CLORUS_STDLIB/clorus/compat/jvm.clrs"
CLORUS_CHECK_OBJECT_KEYS=1 $CLORUS -q run src/marker.clrs; echo "exit $?"
CLORUS_CHECK_OBJECT_KEYS=1 $CLORUS -q run src/marker.clrs; echo "exit $?"
unset CLORUS_STDLIB

$CLORUS -q build; ./target/startup-cache; echo "exit $?"
first=$(objects aot)
rm -rf target
$CLORUS -q build; ./target/startup-cache; echo "exit $?"
echo "second build added $(( $(objects aot) - first )) AOT objects"
