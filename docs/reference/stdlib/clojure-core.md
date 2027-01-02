# clojure.core

The core of the language: the functions and macros every namespace
refers.

## `*`

*Function*

```clojure
(*)
(* x)
(* x y)
(* x y & more)
```

<pre class="docstring">The product of the numbers; 1 for none. Throws on long overflow.</pre>

## `*'`

*Function*

```clojure
(*')
(*' x)
(*' x y)
(*' x y & more)
```

<pre class="docstring">The product of the numbers; (*') is 1. Long overflow gives a BigInt.</pre>

## `*1`

*Dynamic var*

<pre class="docstring">The REPL's most recent value.</pre>

## `*2`

*Dynamic var*

<pre class="docstring">The REPL's second most recent value.</pre>

## `*3`

*Dynamic var*

<pre class="docstring">The REPL's third most recent value.</pre>

## `*agent*`

*Dynamic var*

<pre class="docstring">The agent whose action is running on this thread, or nil.</pre>

## `*assert*`

*Dynamic var*

<pre class="docstring">When false, assert expands to nothing: checks are compiled only while
it is true, as Clojure's.</pre>

## `*clojure-version*`

*Dynamic var*

<pre class="docstring">The Clojure version whose clojure.core Clorus follows, as Clojure's
map gives it.</pre>

## `*command-line-args*`

*Dynamic var*

<pre class="docstring">The arguments the program was run with, after its name, as a seq of
strings; nil when there are none.</pre>

## `*data-readers*`

*Dynamic var*

<pre class="docstring">Tag symbol -&gt; function, for the tagged literals read-string reads.</pre>

## `*default-data-reader-fn*`

*Dynamic var*

<pre class="docstring">Called with the tag and the value for a tagged literal *data-readers*
has no function for; nil makes such a literal an error.</pre>

## `*e`

*Dynamic var*

<pre class="docstring">The REPL's most recent exception.</pre>

## `*err*`

*Dynamic var*

<pre class="docstring">The writer for errors: stderr.</pre>

## `*file*`

*Dynamic var*

<pre class="docstring">The file being loaded, as errors show it, while it loads; else
NO_SOURCE_PATH, as in Clojure.</pre>

## `*flush-on-newline*`

*Dynamic var*

<pre class="docstring">Whether a newline flushes *out*. (Clorus's writers write through: it is
always so.)</pre>

## `*in*`

*Dynamic var*

<pre class="docstring">The reader read-line and read read from: stdin, unless bound (as
with-in-str does).</pre>

## `*math-context*`

*Dynamic var*

<pre class="docstring">The precision and rounding BigDecimal arithmetic rounds its results to,
as with-precision binds it; nil for exact results.</pre>

## `*ns*`

*Dynamic var*

<pre class="docstring">The current namespace: where code being compiled, eval and load-string
define and resolve names. in-ns and ns change it; a program starts in user.</pre>

## `*out*`

*Dynamic var*

<pre class="docstring">The writer printing goes to: stdout, unless bound (as with-out-str does).</pre>

## `*print-dup*`

*Dynamic var*

<pre class="docstring">Whether pr prints through print-dup rather than print-method.</pre>

## `*print-length*`

*Dynamic var*

<pre class="docstring">The most items of a collection printed, the rest as ...; nil for all.</pre>

## `*print-level*`

*Dynamic var*

<pre class="docstring">How deep collections nest before printing as #; nil for any depth.</pre>

## `*print-meta*`

*Dynamic var*

<pre class="docstring">Whether pr prints a value's metadata before it, ^{...} x.</pre>

## `*print-namespace-maps*`

*Dynamic var*

<pre class="docstring">Whether a map whose keys share a namespace prints as #:ns{...}. A
program and the REPL run with it true, as clojure.main's do.</pre>

## `*print-readably*`

*Dynamic var*

<pre class="docstring">Whether strings and characters print as the reader reads them; print
binds it false.</pre>

## `*read-eval*`

*Dynamic var*

<pre class="docstring">Whether the reader evaluates #=(...); Clorus's reader has no #=, so
setting it changes nothing.</pre>

## `*reader-resolver*`

*Dynamic var*

<pre class="docstring">Resolves ::alias/kw when set; unused by Clorus's reader.</pre>

## `*repl*`

*Dynamic var*

<pre class="docstring">True while the REPL evaluates a form.</pre>

## `*suppress-read*`

*Dynamic var*

<pre class="docstring">Unused, as in Clojure.</pre>

## `*unchecked-math*`

*Dynamic var*

<pre class="docstring">When true where code is compiled, +, -, *, inc, dec and their kind on
longs wrap around on overflow instead of throwing. A top-level
(set! *unchecked-math* true) sets it for the rest of its file.

Set to :warn-on-boxed, it is true, and each math call compiled on a
boxed number (an argument not known to be a long or a double) is
reported on stderr, with its place and its arguments' kinds:
Boxed math warning, src/main.clrs:6:17 - call: (+ boxed boxed).</pre>

## `*warn-on-reflection*`

*Dynamic var*

<pre class="docstring">Clojure warns of calls it resolves by reflection when this is true. Clorus
resolves calls without reflection, so it changes nothing; code that sets
it still compiles.</pre>

## `+`

*Function*

```clojure
(+)
(+ x)
(+ x y)
(+ x y & more)
```

<pre class="docstring">The sum of the numbers; 0 for none. Throws on long overflow; see +' for
a result that grows instead.</pre>

## `+'`

*Function*

```clojure
(+')
(+' x)
(+' x y)
(+' x y & more)
```

<pre class="docstring">The sum of the numbers; (+') is 0. Long overflow gives a BigInt.</pre>

## `-`

*Function*

```clojure
(- x)
(- x y)
(- x y & more)
```

<pre class="docstring">x negated, or x minus each of the others in turn. Throws on long
overflow.</pre>

## `-'`

*Function*

```clojure
(-' x)
(-' x y)
(-' x y & more)
```

<pre class="docstring">x negated, or the numbers subtracted from the first in turn. Long
overflow gives a BigInt.</pre>

## `->`

*Macro*

```clojure
(-> x & forms)
```

<pre class="docstring">Threads the expr through the forms. Inserts x as the second item in the
first form, making a list of it if it is not a list already. If there are
more forms, inserts the first form as the second item in second form, etc.</pre>

## `->>`

*Macro*

```clojure
(->> x & forms)
```

<pre class="docstring">Threads the expr through the forms. Inserts x as the last item in the
first form, making a list of it if it is not a list already. If there are
more forms, inserts the first form as the last item in second form, etc.</pre>

## `->HostObject`

*Function*

```clojure
(->HostObject)
```

<pre class="docstring">A new HostObject of the given field values, in the order its fields are declared.</pre>

## `->ReaderConditional`

*Function*

```clojure
(->ReaderConditional form splicing?)
```

<pre class="docstring">A new ReaderConditional of the given field values, in the order its fields are declared.</pre>

## `->Reduced`

*Function*

```clojure
(->Reduced val)
```

<pre class="docstring">A new Reduced of the given field values, in the order its fields are declared.</pre>

## `->SequeMark`

*Function*

```clojure
(->SequeMark)
```

<pre class="docstring">A new SequeMark of the given field values, in the order its fields are declared.</pre>

## `->TaggedLiteral`

*Function*

```clojure
(->TaggedLiteral tag form)
```

<pre class="docstring">A new TaggedLiteral of the given field values, in the order its fields are declared.</pre>

## `.`

*Special form*

```clojure
(. target method args*)
(.method target args*)
```

<pre class="docstring">Calls method on target with args: a method a type or record implements,
or one the Rust interop provides for the value.</pre>

## `/`

*Function*

```clojure
(/ x)
(/ x y)
(/ x y & more)
```

<pre class="docstring">x divided by each of the others in turn; with one argument, 1/x. Integers
that don't divide evenly give a ratio; dividing an integer by zero throws.</pre>

## `<`

*Function*

```clojure
(< x)
(< x y)
(< x y & more)
```

<pre class="docstring">Whether the numbers are in strictly increasing order.</pre>

## `<=`

*Function*

```clojure
(<= x)
(<= x y)
(<= x y & more)
```

<pre class="docstring">Whether the numbers are in non-decreasing order.</pre>

## `=`

*Function*

```clojure
(= x)
(= x y)
(= x y & more)
```

<pre class="docstring">Whether the values are equal: numbers of the same category by value,
collections by their contents (a vector equals a list of the same items),
anything else by identity or its own equality.</pre>

## `==`

*Function*

```clojure
(== x)
(== x y)
(== x y & more)
```

<pre class="docstring">Whether the numbers are equal in value, whatever their kind: (== 1 1.0)
is true where (= 1 1.0) is false.</pre>

## `>`

*Function*

```clojure
(> x)
(> x y)
(> x y & more)
```

<pre class="docstring">Whether the numbers are in strictly decreasing order.</pre>

## `>=`

*Function*

```clojure
(>= x)
(>= x y)
(>= x y & more)
```

<pre class="docstring">Whether the numbers are in non-increasing order.</pre>

## `HostObject`

*Var*

## `Inst`

*Var*

<pre class="docstring">A point in time, as milliseconds since 1970-01-01T00:00Z.</pre>

## `NaN?`

*Function*

```clojure
(NaN? num)
```

<pre class="docstring">Whether the number is NaN.</pre>

## `ReaderConditional`

*Var*

## `Reduced`

*Var*

## `SequeMark`

*Var*

## `TaggedLiteral`

*Var*

## `Throwable->map`

*Function*

```clojure
(Throwable->map o)
```

<pre class="docstring">The exception o as data: :cause, the root cause's message; :data, its
ex-data; :via, each exception of the cause chain as :type (its class),
:message, :data and :at (where it was thrown); :trace, the root cause's
places.</pre>

## `abs`

*Function*

```clojure
(abs x)
```

<pre class="docstring">The absolute value of x.</pre>

## `accessor`

*Function*

```clojure
(accessor s key)
```

<pre class="docstring">Returns a fn that, given an instance of a structmap with the basis,
returns the value at the key.  The key must be in the basis. The
returned function should be (slightly) more efficient than using
get, but such use of accessors should be limited to known
performance-critical areas.</pre>

## `aclone`

*Function*

```clojure
(aclone array)
```

<pre class="docstring">A new array with array's elements.</pre>

## `add-tap`

*Function*

```clojure
(add-tap f)
```

<pre class="docstring">Adds f, a function of one argument, to the tap set: tap&gt; sends values
to every function in it, on a thread of its own.</pre>

## `add-watch`

*Function*

```clojure
(add-watch reference key f)
```

<pre class="docstring">Adds a watch function to an atom, ref, agent or var: (f key reference
old-state new-state), called after each change. A key added again
replaces its function. Returns the reference.</pre>

## `agent`

*Function*

```clojure
(agent state & options)
```

<pre class="docstring">An agent of state: a reference changed by the actions sent to it, run
one at a time on other threads. Options: :meta, :validator,
:error-handler (fn [agent error]), :error-mode (:continue or :fail;
:continue when there is a handler).</pre>

## `agent-error`

*Function*

```clojure
(agent-error a)
```

<pre class="docstring">The error agent a failed with, or nil.</pre>

## `agent-errors`

*Function*

```clojure
(agent-errors a)
```

<pre class="docstring">DEPRECATED: use agent-error. A seq of the error of agent a, or nil.</pre>

## `aget`

*Function*

```clojure
(aget array idx)
(aget array idx & idxs)
```

<pre class="docstring">The element at index idx of array (each idx in turn for nested arrays).</pre>

## `alength`

*Function*

```clojure
(alength array)
```

<pre class="docstring">The length of array.</pre>

## `alias`

*Function*

```clojure
(alias alias namespace-sym)
```

<pre class="docstring">Makes alias (a symbol) name the namespace namespace-sym names, in *ns*.</pre>

## `all-ns`

*Function*

```clojure
(all-ns)
```

<pre class="docstring">A seq of every namespace.</pre>

## `alter`

*Function*

```clojure
(alter ref fun & args)
```

<pre class="docstring">Sets the value of ref in the running transaction to (apply fun value
args). Returns the new value.</pre>

## `alter-meta!`

*Function*

```clojure
(alter-meta! r f & args)
```

<pre class="docstring">Sets the metadata of the reference (a namespace, var, atom, ref or agent)
to (f its-metadata args...), and returns that metadata.</pre>

## `alter-var-root`

*Function*

```clojure
(alter-var-root v f & args)
```

<pre class="docstring">Makes the var's root (apply f root args), atomically; returns it.</pre>

## `amap`

*Macro*

```clojure
(amap a idx ret expr)
```

<pre class="docstring">An array of a's elements, each the value of expr with idx bound to its
index and ret to the array being filled (a clone of a).</pre>

## `ancestors`

*Function*

```clojure
(ancestors tag)
(ancestors h tag)
```

<pre class="docstring">The immediate and indirect parents of tag in hierarchy h (the global
one by default), or nil; a class's include everything it inherits.</pre>

## `and`

*Macro*

```clojure
(and)
(and x)
(and x & more)
```

<pre class="docstring">Evaluates exprs one at a time, from left to right. If a form returns
logical false, and returns that value and doesn't evaluate the others,
otherwise it returns the value of the last expr. (and) returns true.</pre>

## `any?`

*Function*

```clojure
(any? x)
```

<pre class="docstring">True for any argument.</pre>

## `apply`

*Function*

```clojure
(apply f args)
(apply f x args)
(apply f x y args)
(apply f x y z args)
(apply f a b c d & args)
```

<pre class="docstring">f called with the arguments given before args and the items of args, the
last argument, which is a collection.</pre>

## `areduce`

*Macro*

```clojure
(areduce a idx ret init expr)
```

<pre class="docstring">Reduces array a: init bound to ret, then for each index idx, ret bound to
the value of expr.

^{:simd true :reassoc true} (areduce ...) lets the compiler regroup the
reduction's floating-point + - *, so it can sum in several lanes at once,
which can change the result's last bits; ^:simd alone keeps their order
(see simd-marks).</pre>

## `array-map`

*Function*

```clojure
(array-map & args)
```

<pre class="docstring">A map of each key to the value after it, keeping the order they are given
in (while it stays small, as Clojure's array maps do).</pre>

## `as->`

*Macro*

```clojure
(as-> expr name & forms)
```

<pre class="docstring">Binds name to expr, evaluates the first form in the lexical context of
that binding, then binds name to that result, repeating for each
successive form, returning the result of the last form.</pre>

## `aset`

*Function*

```clojure
(aset array idx val)
(aset array idx idx2 & idxv)
```

<pre class="docstring">Sets the element at idx of array (each idx in turn for nested arrays) to
val, and returns val. val must be of the array's kind: a double array,
or a float array, takes a double (aset-double converts an integer), an
integral array an integer.</pre>

## `aset-boolean`

*Function*

```clojure
(aset-boolean array idx val)
(aset-boolean array idx idx2 & idxv)
```

<pre class="docstring">Sets the element at idx (each idx in turn for nested arrays) to
(boolean val), and returns val.</pre>

## `aset-byte`

*Function*

```clojure
(aset-byte array idx val)
(aset-byte array idx idx2 & idxv)
```

<pre class="docstring">Sets the element at idx (each idx in turn for nested arrays) to
(byte val), and returns val.</pre>

## `aset-char`

*Function*

```clojure
(aset-char array idx val)
(aset-char array idx idx2 & idxv)
```

<pre class="docstring">Sets the element at idx (each idx in turn for nested arrays) to
(char val), and returns val.</pre>

## `aset-double`

*Function*

```clojure
(aset-double array idx val)
(aset-double array idx idx2 & idxv)
```

<pre class="docstring">Sets the element at idx (each idx in turn for nested arrays) to
(double val), and returns val.</pre>

## `aset-float`

*Function*

```clojure
(aset-float array idx val)
(aset-float array idx idx2 & idxv)
```

<pre class="docstring">Sets the element at idx (each idx in turn for nested arrays) to
(float val), and returns val.</pre>

## `aset-int`

*Function*

```clojure
(aset-int array idx val)
(aset-int array idx idx2 & idxv)
```

<pre class="docstring">Sets the element at idx (each idx in turn for nested arrays) to
(int val), and returns val.</pre>

## `aset-long`

*Function*

```clojure
(aset-long array idx val)
(aset-long array idx idx2 & idxv)
```

<pre class="docstring">Sets the element at idx (each idx in turn for nested arrays) to
(long val), and returns val.</pre>

## `aset-short`

*Function*

```clojure
(aset-short array idx val)
(aset-short array idx idx2 & idxv)
```

<pre class="docstring">Sets the element at idx (each idx in turn for nested arrays) to
(short val), and returns val.</pre>

## `assert`

*Macro*

```clojure
(assert x)
(assert x message)
```

<pre class="docstring">Evaluates expr and throws an exception if it does not evaluate to
logical true. Compiled only while *assert* is true.</pre>

## `assoc`

*Function*

```clojure
(assoc coll)
(assoc coll key value)
(assoc coll key value & kvs)
```

<pre class="docstring">The map with key mapped to value (each key to the value after it), or the
vector with the item at an index replaced (or added at its end).</pre>

## `assoc!`

*Function*

```clojure
(assoc! coll key val)
(assoc! coll key val & kvs)
```

<pre class="docstring">Associates each key with the value after it in transient coll; returns it.</pre>

## `assoc-in`

*Function*

```clojure
(assoc-in m [k & ks] v)
```

<pre class="docstring">m with the value at the path ks of nested associative structures set
to v, creating maps where levels are missing.</pre>

## `associative?`

*Function*

```clojure
(associative? coll)
```

<pre class="docstring">Does coll have values by key (assoc), as maps and vectors do?</pre>

## `atom`

*Function*

```clojure
(atom x)
(atom x & options)
```

<pre class="docstring">An atom of x: a reference changed with swap!, reset! and
compare-and-set!. Options: :meta, its metadata map; :validator, a
function each new value must pass (as must x).</pre>

## `await`

*Function*

```clojure
(await & agents)
```

<pre class="docstring">Blocks until each agent has run the actions sent to it so far (by this
thread or agent). Not in an agent action.</pre>

## `await-for`

*Function*

```clojure
(await-for timeout-ms & agents)
```

<pre class="docstring">As await, waiting at most timeout-ms in all: true if every agent got
there, false if the time ran out.</pre>

## `await1`

*Function*

```clojure
(await1 a)
```

<pre class="docstring">Awaits agent a, if it has actions queued. Returns a.</pre>

## `bases`

*Function*

```clojure
(bases c)
```

<pre class="docstring">The direct superclass and interfaces of class c, or nil.</pre>

## `bigdec`

*Function*

```clojure
(bigdec x)
```

<pre class="docstring">x as a BigDecimal: an integer exactly, a double as its shortest decimal
((bigdec 0.1) is 0.1M), a ratio divided out in *math-context*, a string
read as a decimal number.</pre>

## `bigint`

*Function*

```clojure
(bigint x)
```

<pre class="docstring">x as a BigInt: a number truncated toward zero, or a string read as a
decimal integer.</pre>

## `binding`

*Macro*

```clojure
(binding bindings & body)
```

<pre class="docstring">bindings =&gt; var-symbol init-expr

Binds each dynamic var to the value of its init-expr for this thread,
evaluates the body as do does, and restores the vars' previous values
however the body ends. The init-exprs are evaluated first, in order.</pre>

## `bit-and`

*Function*

```clojure
(bit-and x y)
(bit-and x y & more)
```

<pre class="docstring">The bitwise and of the integers.</pre>

## `bit-and-not`

*Function*

```clojure
(bit-and-not x y)
(bit-and-not x y & more)
```

<pre class="docstring">x with the bits of each of the others cleared: (bit-and x (bit-not y)).</pre>

## `bit-clear`

*Function*

```clojure
(bit-clear x n)
```

<pre class="docstring">x with bit n cleared.</pre>

## `bit-flip`

*Function*

```clojure
(bit-flip x n)
```

<pre class="docstring">x with bit n flipped.</pre>

## `bit-not`

*Function*

```clojure
(bit-not x)
```

<pre class="docstring">x with every bit flipped.</pre>

## `bit-or`

*Function*

```clojure
(bit-or x y)
(bit-or x y & more)
```

<pre class="docstring">The bitwise or of the integers.</pre>

## `bit-set`

*Function*

```clojure
(bit-set x n)
```

<pre class="docstring">x with bit n set.</pre>

## `bit-shift-left`

*Function*

```clojure
(bit-shift-left x n)
```

<pre class="docstring">x shifted left by n bits.</pre>

## `bit-shift-right`

*Function*

```clojure
(bit-shift-right x n)
```

<pre class="docstring">x shifted right by n bits, keeping its sign.</pre>

## `bit-test`

*Function*

```clojure
(bit-test x n)
```

<pre class="docstring">Whether bit n of x is set.</pre>

## `bit-xor`

*Function*

```clojure
(bit-xor x y)
(bit-xor x y & more)
```

<pre class="docstring">The bitwise exclusive or of the integers.</pre>

## `boolean`

*Function*

```clojure
(boolean x)
```

<pre class="docstring">false for nil and false, true for anything else.</pre>

## `boolean-array`

*Function*

```clojure
(boolean-array size-or-seq)
(boolean-array size init-val-or-seq)
```

<pre class="docstring">An array of booleans: size default elements, or the items of a seq; with
size and init, size elements each init, or a seq's items then defaults.</pre>

## `boolean?`

*Function*

```clojure
(boolean? x)
```

<pre class="docstring">Whether x is true or false.</pre>

## `booleans`

*Function*

```clojure
(booleans xs)
```

<pre class="docstring">xs, which must be an array of booleans, or nil.</pre>

## `bound-fn`

*Macro*

```clojure
(bound-fn & fntail)
```

<pre class="docstring">As fn, with the thread bindings in effect where it is made, as
bound-fn* gives them.</pre>

## `bound-fn*`

*Function*

```clojure
(bound-fn* f)
```

<pre class="docstring">A function that calls f with the thread bindings in effect where
bound-fn* was called, wherever, on whichever thread, it is called.</pre>

## `bound?`

*Function*

```clojure
(bound? & vars)
```

<pre class="docstring">Whether every var has a value: a root, or this thread's binding.</pre>

## `bounded-count`

*Function*

```clojure
(bounded-count n coll)
```

<pre class="docstring">coll's count if it is counted, else the number of its items up to n.</pre>

## `butlast`

*Function*

```clojure
(butlast coll)
```

<pre class="docstring">A seq of all but the last item of coll, or nil.</pre>

## `byte`

*Function*

```clojure
(byte x)
```

<pre class="docstring">x as a byte: a long in byte's range.</pre>

## `byte-array`

*Function*

```clojure
(byte-array size-or-seq)
(byte-array size init-val-or-seq)
```

<pre class="docstring">An array of bytes: size default elements, or the items of a seq; with
size and init, size elements each init, or a seq's items then defaults.</pre>

## `bytes`

*Function*

```clojure
(bytes xs)
```

<pre class="docstring">xs, which must be an array of bytes, or nil.</pre>

## `bytes?`

*Function*

```clojure
(bytes? x)
```

<pre class="docstring">Is x an array of bytes?</pre>

## `case`

*Macro*

```clojure
(case e & clauses)
```

<pre class="docstring">Takes an expression, and a set of clauses. Each clause can take the form
of either:

test-constant result-expr

(test-constant1 ... test-constantN)  result-expr

The test-constants are not evaluated. They must be compile-time literals,
and need not be quoted. If the expression is equal to a test-constant,
the corresponding result-expr is returned. A single default expression
can follow the clauses, and its value will be returned if no clause
matches. If no default expression is provided and no clause matches, an
exception is thrown.</pre>

## `cast`

*Function*

```clojure
(cast c x)
```

<pre class="docstring">Throws a ClassCastException if x is not a c, else returns x.</pre>

## `cat`

*Function*

```clojure
(cat rf)
```

<pre class="docstring">A transducer emitting the items of each input collection.</pre>

## `catch`

*Special form*

```clojure
(catch class name expr*)
```

<pre class="docstring">A clause of try: see try.</pre>

## `char`

*Function*

```clojure
(char x)
```

<pre class="docstring">The character with code x, or x if it is one.</pre>

## `char-array`

*Function*

```clojure
(char-array size-or-seq)
(char-array size init-val-or-seq)
```

<pre class="docstring">An array of chars: size default elements, or the items of a seq; with
size and init, size elements each init, or a seq's items then defaults.</pre>

## `char-escape-string`

*Var*

<pre class="docstring">The escape a string literal writes for a character, or nil: \n for a
newline, \" for a quote.</pre>

## `char-name-string`

*Var*

<pre class="docstring">The name a character literal writes for a character, or nil: newline
for \newline.</pre>

## `char?`

*Function*

```clojure
(char? x)
```

<pre class="docstring">Whether x is a character.</pre>

## `chars`

*Function*

```clojure
(chars xs)
```

<pre class="docstring">xs, which must be an array of chars, or nil.</pre>

## `chunk`

*Function*

```clojure
(chunk b)
```

## `chunk-append`

*Function*

```clojure
(chunk-append b x)
```

## `chunk-buffer`

*Function*

```clojure
(chunk-buffer capacity)
```

## `chunk-cons`

*Function*

```clojure
(chunk-cons chunk rest)
```

## `chunk-first`

*Function*

```clojure
(chunk-first s)
```

## `chunk-next`

*Function*

```clojure
(chunk-next s)
```

## `chunk-rest`

*Function*

```clojure
(chunk-rest s)
```

## `chunked-seq?`

*Function*

```clojure
(chunked-seq? s)
```

## `class`

*Function*

```clojure
(class x)
```

<pre class="docstring">The type of x, as a symbol; nil for nil.</pre>

## `class?`

*Function*

```clojure
(class? x)
```

<pre class="docstring">Does x (a symbol) name a class: a host class or a record or type?</pre>

## `clear-agent-errors`

*Function*

```clojure
(clear-agent-errors a)
```

<pre class="docstring">DEPRECATED: use restart-agent. Restarts a with its current state.</pre>

## `clojure-version`

*Function*

```clojure
(clojure-version)
```

<pre class="docstring">*clojure-version* as a string: major.minor.incremental, then
-qualifier when there is one.</pre>

## `coll?`

*Function*

```clojure
(coll? x)
```

<pre class="docstring">Whether x is a persistent collection: a list, vector, map, set or seq.</pre>

## `comment`

*Macro*

```clojure
(comment & body)
```

<pre class="docstring">Ignores body, yields nil.</pre>

## `commute`

*Function*

```clojure
(commute ref fun & args)
```

<pre class="docstring">Sets the value of ref in the running transaction to (apply fun value
args), and at commit applies fun again to the value committed by then,
so concurrent commutes don't conflict. Returns the value here.</pre>

## `comp`

*Function*

```clojure
(comp)
(comp f)
(comp f g)
(comp f g h)
(comp f g h i & more)
```

<pre class="docstring">The composition of the functions: (comp f g) called with args is
(f (apply g args)), the rightmost applied first. identity for none.</pre>

## `comparator`

*Function*

```clojure
(comparator pred)
```

<pre class="docstring">A comparator function from pred, a function of two arguments that is
true when the first comes before the second.</pre>

## `compare`

*Function*

```clojure
(compare x y)
```

<pre class="docstring">Negative, zero or positive as x is before, equal to or after y, as
Clojure orders values; throws for values that do not order.</pre>

## `compare-and-set!`

*Function*

```clojure
(compare-and-set! a old new)
```

<pre class="docstring">Sets the atom's value to newval only when its current value is oldval
(the same value, compared by identity); whether it did.</pre>

## `complement`

*Function*

```clojure
(complement f)
```

<pre class="docstring">A function that takes the arguments f takes and returns the logical
opposite of what f returns for them.</pre>

## `completing`

*Function*

```clojure
(completing f)
(completing f completion-fn)
```

<pre class="docstring">f, with a one-argument arity that calls cf on the final result (identity
by default), for use as transduce's reducing function.</pre>

## `concat`

*Function*

```clojure
(concat & colls)
```

<pre class="docstring">A lazy seq of the items of each of the collections in turn.</pre>

## `cond`

*Macro*

```clojure
(cond & clauses)
```

<pre class="docstring">Takes test/expr pairs. Evaluates each test one at a time; for the first
that is logical true, returns the value of its expr. With no clauses, nil.</pre>

## `cond->`

*Macro*

```clojure
(cond-> expr & clauses)
```

<pre class="docstring">Takes an expression and a set of test/form pairs. Threads expr (via -&gt;)
through each form for which the corresponding test expression is true.
Note that, unlike cond branching, cond-&gt; threading does not short circuit
after the first true test expression.</pre>

## `cond->>`

*Macro*

```clojure
(cond->> expr & clauses)
```

<pre class="docstring">Takes an expression and a set of test/form pairs. Threads expr (via -&gt;&gt;)
through each form for which the corresponding test expression is true.</pre>

## `condp`

*Macro*

```clojure
(condp pred expr & clauses)
```

<pre class="docstring">Takes a binary predicate, an expression, and a set of clauses. Each
clause can take the form of either:

test-expr result-expr

test-expr :&gt;&gt; result-fn

For each clause, (pred test-expr expr) is evaluated. If it returns logical
true, the clause is a match. If a binary clause matches, the result-expr
is returned, if a ternary clause matches, its result-fn, which must be a
unary function, is called with the result of the predicate as its
argument, the result of that call being the return value of condp. A
single default expression can follow the clauses, and its value will be
returned if no clause matches. If no default expression is provided and
no clause matches, an exception is thrown.</pre>

## `conj`

*Function*

```clojure
(conj)
(conj coll)
(conj coll x)
(conj coll x & xs)
```

<pre class="docstring">coll with the items added, each where its kind of collection adds most
cheaply: a vector at the end, a list at the front, a map entry (or a
map's entries), a set member. (conj nil x) is a list.</pre>

## `conj!`

*Function*

```clojure
(conj!)
(conj! coll)
(conj! coll x)
```

<pre class="docstring">Adds x to transient coll; returns it.</pre>

## `cons`

*Function*

```clojure
(cons x coll)
```

<pre class="docstring">A seq of x followed by the items of seq.</pre>

## `constantly`

*Function*

```clojure
(constantly x)
```

<pre class="docstring">A function that takes any arguments and returns x.</pre>

## `contains?`

*Function*

```clojure
(contains? coll key)
```

<pre class="docstring">Whether coll has key: a key of a map, a member of a set, an index of a
vector or string. It is not about values: (contains? [5] 5) is false.</pre>

## `count`

*Function*

```clojure
(count coll)
```

<pre class="docstring">The number of items in coll: the entries of a map, the characters of a
string; 0 for nil.</pre>

## `counted?`

*Function*

```clojure
(counted? coll)
```

<pre class="docstring">Does coll know its count without walking its items?</pre>

## `create-ns`

*Function*

```clojure
(create-ns sym)
```

<pre class="docstring">The namespace named by the symbol, made if there is none.</pre>

## `create-struct`

*Function*

```clojure
(create-struct & keys)
```

<pre class="docstring">Returns a structure basis object.</pre>

## `cycle`

*Function*

```clojure
(cycle coll)
```

<pre class="docstring">A lazy seq of coll's items over and over, as Clojure's Cycle: coll's seq
is made at once; () when coll is empty.</pre>

## `dec`

*Function*

```clojure
(dec x)
```

<pre class="docstring">x minus one. Throws on long overflow.</pre>

## `dec'`

*Function*

```clojure
(dec' x)
```

<pre class="docstring">x minus one. Long overflow gives a BigInt.</pre>

## `decimal?`

*Function*

```clojure
(decimal? x)
```

<pre class="docstring">Whether x is a BigDecimal.</pre>

## `declare`

*Macro*

```clojure
(declare & names)
```

<pre class="docstring">Makes a var for each name, with no root binding, so code before their
definitions can refer to them.</pre>

## `dedupe`

*Function*

```clojure
(dedupe)
(dedupe coll)
```

<pre class="docstring">A lazy seq of coll's items without consecutive repeats; with no coll, a
transducer. A transducer's state belongs to its reducing function, so
separate transductions do not share it.</pre>

## `def`

*Special form*

```clojure
(def symbol doc-string? init?)
```

<pre class="docstring">Makes the var symbol names in the current namespace (or finds it, when
it exists), sets its root to the value of init when given, and gives it
the metadata on symbol and the docstring. Evaluates to the var.</pre>

## `default-data-readers`

*Var*

<pre class="docstring">The tag readers every reader has: #uuid reads a UUID, #inst an instant
from an RFC 3339 timestamp.</pre>

## `definline`

*Macro*

```clojure
(definline name & decl)
```

<pre class="docstring">Defines a function from a template, like a macro's body, whose
expansion is its body; the template is its :inline metadata, as
Clojure's (the compiler does not inline it).</pre>

## `definterface`

*Macro*

```clojure
(definterface name & sigs)
```

<pre class="docstring">Defines the interface name, whose methods are sigs ((method [args])
...), as Clojure's: a deftype, reify or proxy implements it by listing
it, and its instances are instance? of it. Like a type's class, name names
it in its namespace, and other namespaces import it by its class name.</pre>

## `defmacro`

*Macro*

```clojure
(defmacro name doc-string? attr-map? [params*] body)
(defmacro name doc-string? attr-map? ([params*] body) +)
```

<pre class="docstring">As defn, defining a macro: a function the compiler calls with the
unevaluated forms of a call, whose result it compiles in the call's
place. In the body, &amp;form is the whole call and &amp;env its locals.</pre>

## `defmethod`

*Macro*

```clojure
(defmethod multifn dispatch-val & fn-tail)
```

<pre class="docstring">Adds the method (fn fn-tail) to the multimethod multifn, for
dispatch-val.</pre>

## `defmulti`

*Macro*

```clojure
(defmulti name docstring? attr-map? dispatch-fn & options)
```

<pre class="docstring">Defines name as a multimethod: a call applies dispatch-fn to the
arguments and calls the method defmethod gave for that dispatch value,
else the one for :default (or :default given among options). Options:
:default value and :hierarchy ref.</pre>

## `defn`

*Macro*

```clojure
(defn name doc-string? attr-map? [params*] body)
(defn name doc-string? attr-map? ([params*] body) +)
```

<pre class="docstring">Defines name as the function (fn name [params*] body), or with each
arity given; the docstring and attr-map become the var's metadata, with
its parameter lists under :arglists.</pre>

## `defn-`

*Macro*

```clojure
(defn- name & decls)
```

<pre class="docstring">As defn, defining a private var: one only its own namespace refers to.</pre>

## `defonce`

*Macro*

```clojure
(defonce name expr)
```

<pre class="docstring">Defines name as the value of expr only when name has no root value
yet; expr is not evaluated otherwise. Loading a file again keeps it.</pre>

## `defprotocol`

*Macro*

```clojure
(defprotocol name doc-string? & opts+sigs)
```

<pre class="docstring">sig =&gt; (method-name [this params*]+ doc-string?)

Defines the protocol name and a function for each method, which calls
the implementation for the type of its first argument (see extend-type,
extend-protocol, defrecord, deftype and reify). With
:extend-via-metadata true, a value's metadata may implement it too.</pre>

## `defrecord`

*Macro*

```clojure
(defrecord name [fields*] & opts+specs)
```

<pre class="docstring">Defines the record type name with the fields given, implementing the
protocols and methods in specs. A record is also a map of its fields'
keywords to their values, and takes other keys too. Defines -&gt;name, a
factory taking the fields in order, and map-&gt;name, one taking a map.</pre>

## `defstruct`

*Macro*

```clojure
(defstruct name & keys)
```

<pre class="docstring">Same as (def name (create-struct keys...))</pre>

## `deftype`

*Macro*

```clojure
(deftype name [fields*] & opts+specs)
```

<pre class="docstring">Defines the type name with the fields given, implementing the protocols
and methods in specs, which see the fields as locals. Defines -&gt;name, a
factory taking the fields in order.</pre>

## `delay`

*Macro*

```clojure
(delay & body)
```

<pre class="docstring">Takes a body of expressions and yields a Delay object that will invoke
the body only the first time it is forced (with force or deref/@), and
will cache the result and return it on all subsequent force calls.</pre>

## `delay?`

*Function*

```clojure
(delay? x)
```

<pre class="docstring">Whether x is a delay.</pre>

## `deliver`

*Function*

```clojure
(deliver promise val)
```

<pre class="docstring">Delivers the supplied value to the promise, releasing any pending derefs.
A subsequent call to deliver on a promise will have no effect.</pre>

## `denominator`

*Function*

```clojure
(denominator r)
```

<pre class="docstring">The denominator of the ratio r: a long when it fits, else a BigInt.</pre>

## `deref`

*Function*

```clojure
(deref r)
(deref r timeout-ms timeout-val)
```

<pre class="docstring">The value of ref: an atom's, var's, volatile's or agent's current value,
a delay's or future's (waiting for it, or for timeout-ms, then giving
timeout-val), a promise's once delivered. @ref is read as (deref ref).</pre>

## `derive`

*Function*

```clojure
(derive tag parent)
(derive h tag parent)
```

<pre class="docstring">Makes parent a parent of tag in hierarchy h, returning the new
hierarchy; with no h, in the global hierarchy, where tag and parent
must be namespace-qualified (tag may be a class).</pre>

## `descendants`

*Function*

```clojure
(descendants tag)
(descendants h tag)
```

<pre class="docstring">The immediate and indirect children of tag in hierarchy h (the global
one by default), or nil. A class's can't be known.</pre>

## `destructure`

*Function*

```clojure
(destructure bindings)
```

<pre class="docstring">The bindings vector bindings (as let takes) with every destructuring
form made plain bindings of symbols, as Clojure's destructure makes them;
for macros that bind as let does.</pre>

## `disj`

*Function*

```clojure
(disj coll & values)
```

<pre class="docstring">The set without the items.</pre>

## `disj!`

*Function*

```clojure
(disj! set)
(disj! set val)
(disj! set val & vals)
```

<pre class="docstring">Removes each val from transient set; returns it.</pre>

## `dissoc`

*Function*

```clojure
(dissoc coll & keys)
```

<pre class="docstring">The map without the keys.</pre>

## `dissoc!`

*Function*

```clojure
(dissoc! map key)
(dissoc! map key & ks)
```

<pre class="docstring">Removes each key from transient map; returns it.</pre>

## `distinct`

*Function*

```clojure
(distinct)
(distinct coll)
```

<pre class="docstring">A lazy seq of coll's items without repeats; with no coll, a transducer.</pre>

## `distinct?`

*Function*

```clojure
(distinct? x)
(distinct? x y)
(distinct? x y & more)
```

<pre class="docstring">Are no two of the arguments equal?</pre>

## `do`

*Special form*

```clojure
(do exprs*)
```

<pre class="docstring">Evaluates the expressions in order and returns the value of the last;
nil when there are none.</pre>

## `doall`

*Function*

```clojure
(doall coll)
(doall n coll)
```

<pre class="docstring">Realizes the whole of the lazy seq coll (or its first n items), which it
returns, so that its effects happen now.</pre>

## `dorun`

*Function*

```clojure
(dorun coll)
(dorun n coll)
```

<pre class="docstring">Realizes the whole of the lazy seq coll (or its first n items) for its
effects, and returns nil without holding on to it.</pre>

## `doseq`

*Macro*

```clojure
(doseq seq-exprs & body)
```

<pre class="docstring">Repeatedly executes body (presumably for side-effects) with bindings and
filtering as provided by "for". Does not retain the head of the
sequence. Returns nil.</pre>

## `dosync`

*Macro*

```clojure
(dosync & exprs)
```

<pre class="docstring">Runs exprs in a transaction: their changes to refs are made all at once
or not at all; when another transaction changed a ref they read, they
run again. Within a running transaction, it joins it.</pre>

## `dotimes`

*Macro*

```clojure
(dotimes bindings & body)
```

<pre class="docstring">bindings =&gt; name n

Repeatedly executes body (presumably for side-effects) with name bound to
integers from 0 through n-1.

^{:simd true :reassoc true} (dotimes [i n] ...) lets the compiler regroup
the loop's floating-point + - *, which can change a sum's last bits;
^:simd alone keeps their order (see simd-marks).</pre>

## `doto`

*Macro*

```clojure
(doto x & forms)
```

<pre class="docstring">Evaluates x then calls all of the functions with the value of x supplied
as the first argument. Returns x.</pre>

## `double`

*Function*

```clojure
(double x)
```

<pre class="docstring">x as a double.</pre>

## `double-array`

*Function*

```clojure
(double-array size-or-seq)
(double-array size init-val-or-seq)
```

<pre class="docstring">An array of doubles: size default elements, or the items of a seq; with
size and init, size elements each init, or a seq's items then defaults.</pre>

## `double?`

*Function*

```clojure
(double? x)
```

<pre class="docstring">Whether x is a double.</pre>

## `doubles`

*Function*

```clojure
(doubles xs)
```

<pre class="docstring">xs, which must be an array of doubles, or nil.</pre>

## `drop`

*Function*

```clojure
(drop n)
(drop n coll)
```

<pre class="docstring">A lazy seq of the items of coll after the first n. With no coll, a
transducer.</pre>

## `drop-last`

*Function*

```clojure
(drop-last coll)
(drop-last n coll)
```

<pre class="docstring">A lazy seq of all but the last n (default 1) items in coll.</pre>

## `drop-while`

*Function*

```clojure
(drop-while pred)
(drop-while pred coll)
```

<pre class="docstring">A lazy seq of the items of coll from the first for which pred is not
logically true. With no coll, a transducer.</pre>

## `eduction`

*Function*

```clojure
(eduction & xforms)
```

<pre class="docstring">The items xforms (applied left to right) produce from coll, as a
seqable that runs them each time it is walked.</pre>

## `empty`

*Function*

```clojure
(empty coll)
```

<pre class="docstring">An empty collection of the same kind as coll, with its metadata; nil for
anything else.</pre>

## `empty?`

*Function*

```clojure
(empty? coll)
```

<pre class="docstring">Whether coll has no items; true for nil.</pre>

## `ensure`

*Function*

```clojure
(ensure ref)
```

<pre class="docstring">The value of ref in the running transaction; no other transaction may
change it before this one commits.</pre>

## `ensure-reduced`

*Function*

```clojure
(ensure-reduced x)
```

<pre class="docstring">x, wrapped by reduced unless it is already.</pre>

## `error-handler`

*Function*

```clojure
(error-handler a)
```

<pre class="docstring">The error handler of agent a, or nil.</pre>

## `error-mode`

*Function*

```clojure
(error-mode a)
```

<pre class="docstring">The error mode of agent a: :continue or :fail.</pre>

## `eval`

*Function*

```clojure
(eval form)
```

<pre class="docstring">Evaluates form, data as read-string reads it: compiles it in the
namespace *ns* names, and runs it. Needs the compiler, which a program
run by `clorus run` and the REPL have, on the thread that loads the
program; a program built ahead of time has none.</pre>

## `even?`

*Function*

```clojure
(even? n)
```

<pre class="docstring">Whether n is even; throws when n is not an integer. As Clojure's: its
lowest bit, which a BigInt's low 64 bits carry too.</pre>

## `every-pred`

*Function*

```clojure
(every-pred & preds)
```

<pre class="docstring">A predicate that is true when each of the predicates is logically true
for each of its arguments; it stops at the first that is not.</pre>

## `every?`

*Function*

```clojure
(every? pred coll)
```

<pre class="docstring">Whether pred is logically true for every item of coll; true for an empty
one.</pre>

## `ex-cause`

*Function*

```clojure
(ex-cause ex)
```

<pre class="docstring">The exception that caused ex, or nil.</pre>

## `ex-data`

*Function*

```clojure
(ex-data ex)
```

<pre class="docstring">The data map of an exception made by ex-info, else nil.</pre>

## `ex-info`

*Function*

```clojure
(ex-info msg data)
(ex-info msg data cause)
```

<pre class="docstring">An ExceptionInfo with message msg, the map data (nil is {}), and
optionally a cause.</pre>

## `ex-message`

*Function*

```clojure
(ex-message ex)
```

<pre class="docstring">The message of the exception ex, or nil when ex is not one.</pre>

## `extend`

*Function*

```clojure
(extend atype & proto+mmaps)
```

<pre class="docstring">Implementations of protocol methods for the type atype: each protocol
is followed by a map of method name (a keyword) to function, as
(extend String P {:m (fn [s] ...)}). The maps are plain values, so
implementations can be shared (assoc'd onto a base map).</pre>

## `extend-protocol`

*Macro*

```clojure
(extend-protocol protocol & specs)
```

<pre class="docstring">specs =&gt; type (method [this params*] body)+ ...

Implements the protocol for each type.</pre>

## `extend-type`

*Macro*

```clojure
(extend-type type & specs)
```

<pre class="docstring">specs =&gt; protocol (method [this params*] body)+ ...

Implements the protocols for type.</pre>

## `extenders`

*Function*

```clojure
(extenders protocol)
```

<pre class="docstring">The types protocol is extended to, as class symbols (nil for nil).</pre>

## `extends?`

*Function*

```clojure
(extends? protocol t)
```

<pre class="docstring">Is protocol extended to type t?</pre>

## `false?`

*Function*

```clojure
(false? x)
```

<pre class="docstring">Whether x is the value false.</pre>

## `ffirst`

*Function*

```clojure
(ffirst coll)
```

<pre class="docstring">(first (first coll)).</pre>

## `file-seq`

*Function*

```clojure
(file-seq dir)
```

<pre class="docstring">A tree seq of the file dir and, when it is a directory, the files in
it and in its directories.</pre>

## `filter`

*Function*

```clojure
(filter pred)
(filter pred coll)
```

<pre class="docstring">A lazy seq of the items of coll for which pred is logically true. With no
coll, a transducer.</pre>

## `filterv`

*Function*

```clojure
(filterv pred coll)
```

<pre class="docstring">As filter, but eager and into a vector.</pre>

## `finally`

*Special form*

```clojure
(finally expr*)
```

<pre class="docstring">A clause of try: see try.</pre>

## `find`

*Function*

```clojure
(find map key)
```

<pre class="docstring">The entry of key in map (a map, a vector, or their transients), or nil.</pre>

## `find-keyword`

*Function*

```clojure
(find-keyword name)
(find-keyword ns name)
```

<pre class="docstring">The keyword named name (and namespace ns) if one has been made, else
nil; it makes none.</pre>

## `find-ns`

*Function*

```clojure
(find-ns sym)
```

<pre class="docstring">The namespace named by the symbol, or nil.</pre>

## `find-var`

*Function*

```clojure
(find-var sym)
```

<pre class="docstring">The var a namespace-qualified symbol names, or nil.</pre>

## `first`

*Function*

```clojure
(first coll)
```

<pre class="docstring">The first item of coll, or nil when it is empty or nil.</pre>

## `flatten`

*Function*

```clojure
(flatten x)
```

<pre class="docstring">Takes any nested combination of sequential things (lists, vectors,
etc.) and returns their contents as a single, flat lazy sequence.
(flatten nil) returns an empty sequence.</pre>

## `float`

*Function*

```clojure
(float x)
```

<pre class="docstring">x rounded to a float, an error beyond float's range. Clorus has no
Float: the result is the double the float widens to, so
(* (float 0.1) 3) is 0.30000000447034836, as in Clojure, and it prints
as that double does.</pre>

## `float-array`

*Function*

```clojure
(float-array size-or-seq)
(float-array size init-val-or-seq)
```

<pre class="docstring">An array of floats: size default elements, or the items of a seq; with
size and init, size elements each init, or a seq's items then defaults.</pre>

## `float?`

*Function*

```clojure
(float? x)
```

<pre class="docstring">Whether x is a floating-point number.</pre>

## `floats`

*Function*

```clojure
(floats xs)
```

<pre class="docstring">xs, which must be an array of floats, or nil.</pre>

## `flush`

*Function*

```clojure
(flush)
```

<pre class="docstring">Flushes *out*.</pre>

## `fn`

*Special form*

```clojure
(fn name? [params*] exprs*)
(fn name? ([params*] exprs*) +)
```

<pre class="docstring">params =&gt; positional-param* , or positional-param* &amp; rest-param

A function. Each arity takes its parameters (symbols or destructuring
patterns); rest-param, after &amp;, is bound to a sequence of the arguments
left, or nil. name, when given, is bound to the function itself in its
body, so it can call itself.</pre>

## `fn?`

*Function*

```clojure
(fn? x)
```

<pre class="docstring">Whether x is a function (made by fn or defn), not just something that
can be called.</pre>

## `fnext`

*Function*

```clojure
(fnext coll)
```

<pre class="docstring">(first (next coll)): the second item.</pre>

## `fnil`

*Function*

```clojure
(fnil f x)
(fnil f x y)
(fnil f x y z)
```

<pre class="docstring">f, with nil arguments replaced: a nil first argument by x, a nil second
by y, a nil third by z, as many as given.</pre>

## `for`

*Macro*

```clojure
(for seq-exprs body-expr)
```

<pre class="docstring">List comprehension. Takes a vector of one or more
binding-form/collection-expr pairs, each followed by zero or more
modifiers, and yields a lazy sequence of evaluations of expr. Collections
are iterated in a nested fashion, rightmost fastest, and nested
coll-exprs can refer to bindings created in prior binding-forms.
Supported modifiers are: :let [binding-form expr ...], :while test,
:when test.</pre>

## `force`

*Function*

```clojure
(force x)
```

<pre class="docstring">If x is a Delay, returns the (possibly cached) value of its expression,
else returns x.</pre>

## `format`

*Function*

```clojure
(format fmt & args)
```

<pre class="docstring">fmt with args formatted into it, as Java's String/format.</pre>

## `frequencies`

*Function*

```clojure
(frequencies coll)
```

<pre class="docstring">A map of each distinct item of coll to the number of times it occurs.</pre>

## `future`

*Macro*

```clojure
(future & body)
```

<pre class="docstring">Takes a body of expressions and yields a future object that will invoke
the body in another thread, and will cache the result and return it on
all subsequent calls to deref/@.</pre>

## `future-call`

*Function*

```clojure
(future-call f)
```

<pre class="docstring">Takes a function of no args and yields a future object that will invoke
the function in another thread, and will cache the result and return it
on all subsequent calls to deref/@.</pre>

## `future-cancel`

*Function*

```clojure
(future-cancel f)
```

<pre class="docstring">Cancels the future f when it has not completed; whether it did. A
cancelled future's deref throws.</pre>

## `future-cancelled?`

*Function*

```clojure
(future-cancelled? f)
```

<pre class="docstring">Whether the future f was cancelled.</pre>

## `future-done?`

*Function*

```clojure
(future-done? f)
```

<pre class="docstring">Whether the future f has completed: with a value, an exception, or
cancelled.</pre>

## `future?`

*Function*

```clojure
(future? x)
```

<pre class="docstring">Whether x is a future.</pre>

## `gensym`

*Function*

```clojure
(gensym)
(gensym prefix)
```

<pre class="docstring">A new symbol that no other has the name of: prefix ("G__" by default)
followed by a number.</pre>

## `get`

*Function*

```clojure
(get coll key)
(get coll key not-found)
```

<pre class="docstring">The value of key in the map, set, vector (by index) or string, or
not-found (nil by default) when it has none.</pre>

## `get-in`

*Function*

```clojure
(get-in m ks)
(get-in m ks not-found)
```

<pre class="docstring">The value in the nested associative structure m at the path of keys ks,
or not-found (nil) when there is none.</pre>

## `get-method`

*Function*

```clojure
(get-method mf dv)
```

<pre class="docstring">The method multimethod mf would run for dispatch value dv, or nil.</pre>

## `get-thread-bindings`

*Function*

```clojure
(get-thread-bindings)
```

<pre class="docstring">A map of each var this thread binds to the value it binds it to.</pre>

## `get-validator`

*Function*

```clojure
(get-validator reference)
```

<pre class="docstring">The validator of reference, or nil.</pre>

## `group-by`

*Function*

```clojure
(group-by f coll)
```

<pre class="docstring">A map of each value of f on an item of coll to a vector of the items that
gave it, in order.</pre>

## `halt-when`

*Function*

```clojure
(halt-when pred)
(halt-when pred retf)
```

<pre class="docstring">A transducer that ends the transduction at the first input satisfying
pred: its result is that input, or (retf result input) when retf is
given.</pre>

## `hash`

*Function*

```clojure
(hash x)
```

<pre class="docstring">x's hash code, consistent with =: equal values have equal hashes.</pre>

## `hash-combine`

*Function*

```clojure
(hash-combine seed x)
```

<pre class="docstring">seed's hash combined with the host hash of x.</pre>

## `hash-map`

*Function*

```clojure
(hash-map & keyvals)
```

<pre class="docstring">A map of each key to the value after it.</pre>

## `hash-ordered-coll`

*Function*

```clojure
(hash-ordered-coll coll)
```

<pre class="docstring">The hash of coll's items in order, as a list's or vector's.</pre>

## `hash-set`

*Function*

```clojure
(hash-set & args)
```

<pre class="docstring">A set of the items.</pre>

## `hash-unordered-coll`

*Function*

```clojure
(hash-unordered-coll coll)
```

<pre class="docstring">The hash of coll's items in any order, as a set's.</pre>

## `ident?`

*Function*

```clojure
(ident? x)
```

<pre class="docstring">Is x a keyword or a symbol?</pre>

## `identical?`

*Function*

```clojure
(identical? x y)
```

<pre class="docstring">Tests if 2 arguments are the same object.</pre>

## `identity`

*Function*

```clojure
(identity x)
```

<pre class="docstring">x itself.</pre>

## `if`

*Special form*

```clojure
(if test then else?)
```

<pre class="docstring">Evaluates test; when it is neither nil nor false, evaluates and returns
then, else evaluates and returns else (nil when there is none).</pre>

## `if-let`

*Macro*

```clojure
(if-let bindings then)
(if-let bindings then else)
```

<pre class="docstring">bindings =&gt; binding-form test

If test is true, evaluates then with binding-form bound to the value of
test, if not, yields else</pre>

## `if-not`

*Macro*

```clojure
(if-not test then)
(if-not test then else)
```

<pre class="docstring">Evaluates test. If logical false, evaluates and returns then expr,
otherwise else expr, if supplied, else nil.</pre>

## `if-some`

*Macro*

```clojure
(if-some bindings then)
(if-some bindings then else)
```

<pre class="docstring">bindings =&gt; binding-form test

If test is not nil, evaluates then with binding-form bound to the value of
test, if not, yields else</pre>

## `ifn?`

*Function*

```clojure
(ifn? x)
```

<pre class="docstring">Whether x can be called as a function: a function, or a keyword, symbol,
map, set, vector or var.</pre>

## `import`

*Macro*

```clojure
(import & specs)
```

<pre class="docstring">Imports classes into the current namespace, so their simple names name
them there: each spec is a class's qualified name (java.io.File), or a
list or vector of a package and names in it ([java.io File Writer]).
Specs may be quoted. java.lang's classes are imported into every
namespace. Returns the last class imported.</pre>

## `in-ns`

*Function*

```clojure
(in-ns name)
```

<pre class="docstring">Makes *ns* the namespace name names, made if there is none; returns it.</pre>

## `inc`

*Function*

```clojure
(inc x)
```

<pre class="docstring">x plus one. Throws on long overflow.</pre>

## `inc'`

*Function*

```clojure
(inc' x)
```

<pre class="docstring">x plus one. Long overflow gives a BigInt.</pre>

## `indexed?`

*Function*

```clojure
(indexed? coll)
```

<pre class="docstring">Does coll have items by index (nth in constant time)?</pre>

## `infinite?`

*Function*

```clojure
(infinite? num)
```

<pre class="docstring">Whether the number is positive or negative infinity.</pre>

## `inst-ms`

*Function*

```clojure
(inst-ms inst)
```

<pre class="docstring">The milliseconds since 1970-01-01T00:00Z of the instant inst.</pre>

## `inst-ms*`

*Function*

```clojure
(inst-ms* inst)
```

## `inst?`

*Function*

```clojure
(inst? x)
```

<pre class="docstring">Is x an instant: does it satisfy Inst?</pre>

## `instance?`

*Function*

```clojure
(instance? c x)
```

<pre class="docstring">Is x an instance of type c, or of a type that inherits from it?</pre>

## `int`

*Function*

```clojure
(int x)
```

<pre class="docstring">x as an int: a long in int's range, a double truncated toward zero, a
character's code. Throws when it does not fit.</pre>

## `int-array`

*Function*

```clojure
(int-array size-or-seq)
(int-array size init-val-or-seq)
```

<pre class="docstring">An array of ints: size default elements, or the items of a seq; with
size and init, size elements each init, or a seq's items then defaults.</pre>

## `int?`

*Function*

```clojure
(int? x)
```

<pre class="docstring">Whether x is a fixed-precision integer: a long, or one narrowed to an
int, short or byte, as Clojure's.</pre>

## `integer?`

*Function*

```clojure
(integer? x)
```

<pre class="docstring">Whether x is an integer: a fixed-precision one or a BigInt.</pre>

## `interleave`

*Function*

```clojure
(interleave)
(interleave c1)
(interleave c1 c2)
(interleave c1 c2 & colls)
```

<pre class="docstring">A lazy seq of the first item of each coll, then the second, and so on,
until one runs out.</pre>

## `intern`

*Function*

```clojure
(intern ns name)
(intern ns name val)
```

<pre class="docstring">The var named name in the namespace ns (or the namespace a symbol
names), made if there is none; with val, its root becomes val.</pre>

## `interpose`

*Function*

```clojure
(interpose sep)
(interpose sep coll)
```

<pre class="docstring">A lazy seq of coll's items with sep between them; with no coll, a
transducer.</pre>

## `into`

*Function*

```clojure
(into)
(into to)
(into to from)
(into to xform from)
```

<pre class="docstring">to with from's items conj'ed onto it, through xform when given; built
through a transient when to has one, keeping to's metadata.</pre>

## `into-array`

*Function*

```clojure
(into-array aseq)
(into-array type aseq)
```

<pre class="docstring">An array of aseq's items: of the class of its first item, or of type (a
class, or a primitive type as Long/TYPE).</pre>

## `ints`

*Function*

```clojure
(ints xs)
```

<pre class="docstring">xs, which must be an array of ints, or nil.</pre>

## `io!`

*Macro*

```clojure
(io! & body)
```

<pre class="docstring">Runs body, unless in a transaction, where it throws (with the message
given first, if any): for code a transaction must not run again.</pre>

## `isa?`

*Function*

```clojure
(isa? child parent)
(isa? h child parent)
```

<pre class="docstring">Is child equal to parent, or derived from it, directly or indirectly,
in hierarchy h (the global one by default), or a class that inherits
from it? Vectors are related item by item.</pre>

## `iterate`

*Function*

```clojure
(iterate f x)
```

<pre class="docstring">A lazy seq of x, (f x), (f (f x)), ...: f, which must be free of side
effects, is called only for the items reached, once each, as Clojure's
Iterate does; reduce calls it without making the seq.</pre>

## `iteration`

*Function*

```clojure
(iteration step & {:keys [somef vf kf initk], :or {vf identity, kf identity, somef some?, initk nil}})
```

<pre class="docstring">The values of successive calls of step, as a seqable: (step k) gives a
result; while (somef result) is true, (vf result) is a value, and
(kf result) the key of the next call, from initk. Ends when kf gives nil.</pre>

## `juxt`

*Function*

```clojure
(juxt & fns)
```

<pre class="docstring">A function that calls each of the functions with its arguments and
returns a vector of their results, in order.</pre>

## `keep`

*Function*

```clojure
(keep f)
(keep f coll)
```

<pre class="docstring">A lazy seq of the non-nil results of f on each item of coll (false
included). With no coll, a transducer.</pre>

## `keep-indexed`

*Function*

```clojure
(keep-indexed f)
(keep-indexed f coll)
```

<pre class="docstring">A lazy seq of the non-nil results of (f index item) for each item of
coll. With no coll, a transducer.</pre>

## `key`

*Function*

```clojure
(key e)
```

<pre class="docstring">The key of a map entry.</pre>

## `keys`

*Function*

```clojure
(keys m)
```

<pre class="docstring">A seq of the keys of map, or nil when it is empty.</pre>

## `keyword`

*Function*

```clojure
(keyword name)
(keyword ns name)
```

<pre class="docstring">The keyword of the name (and namespace) given; a keyword itself, or a
symbol's keyword.</pre>

## `keyword?`

*Function*

```clojure
(keyword? x)
```

<pre class="docstring">Whether x is a keyword.</pre>

## `last`

*Function*

```clojure
(last coll)
```

<pre class="docstring">The last item of coll, or nil; it walks the whole seq.</pre>

## `lazy-cat`

*Macro*

```clojure
(lazy-cat & colls)
```

<pre class="docstring">A lazy seq of the items of each coll, each coll evaluated only when
its items are first needed.</pre>

## `lazy-seq`

*Macro*

```clojure
(lazy-seq & body)
```

<pre class="docstring">A sequence that evaluates the body (as do does, to a sequence or nil)
only when it is first used, and keeps what it got for later uses.</pre>

## `let`

*Special form*

```clojure
(let [bindings*] exprs*)
```

<pre class="docstring">binding =&gt; binding-form init-expr

Evaluates each init-expr in order and binds its value to the
binding-form (a symbol, or a destructuring pattern of vectors and maps)
for the rest of the bindings and the body, then evaluates the body as do
does.</pre>

## `letfn`

*Special form*

```clojure
(letfn [fnspecs*] exprs*)
```

<pre class="docstring">fnspec =&gt; (fname [params*] exprs) or (fname ([params*] exprs)+)

Binds each fname to its function, every function seeing all the names,
so they may call each other; then evaluates the body as do does.</pre>

## `line-seq`

*Function*

```clojure
(line-seq rdr)
```

<pre class="docstring">The lines of the reader rdr as a lazy seq of strings.</pre>

## `list`

*Function*

```clojure
(list & items)
```

<pre class="docstring">A list of the items.</pre>

## `list*`

*Function*

```clojure
(list* args)
(list* a args)
(list* a b args)
(list* a b c args)
(list* a b c d & more)
```

<pre class="docstring">A seq of the given items followed by the items of the last argument.</pre>

## `list?`

*Function*

```clojure
(list? x)
```

<pre class="docstring">Whether x is a list.</pre>

## `load`

*Function*

```clojure
(load & paths)
```

<pre class="docstring">Loads each lib at path, as load-file does: a path beginning with / is in
the source paths ("/clojure/set" is clojure.set's file); another is in
the directory of *ns*'s. Needs the compiler, as eval does.</pre>

## `load-file`

*Function*

```clojure
(load-file path)
```

<pre class="docstring">Loads the file at path as requiring a lib loads one: its forms
compiled and run in order; returns what the last evaluates to. Needs the
compiler, as eval does.</pre>

## `load-string`

*Function*

```clojure
(load-string s)
```

<pre class="docstring">Reads and evaluates every form of the string s in order, as loading a
file does; returns what the last evaluates to. Needs the compiler, as
eval does.</pre>

## `loaded-libs`

*Function*

```clojure
(loaded-libs)
```

<pre class="docstring">A sorted set of the names of the libs loaded so far.</pre>

## `locking`

*Macro*

```clojure
(locking x & body)
```

<pre class="docstring">Runs body holding the monitor of x, which one thread at a time may hold
(the same thread again, nested).</pre>

## `long`

*Function*

```clojure
(long x)
```

<pre class="docstring">x as a long: a double truncated toward zero, a character's code.</pre>

## `long-array`

*Function*

```clojure
(long-array size-or-seq)
(long-array size init-val-or-seq)
```

<pre class="docstring">An array of longs: size default elements, or the items of a seq; with
size and init, size elements each init, or a seq's items then defaults.</pre>

## `longs`

*Function*

```clojure
(longs xs)
```

<pre class="docstring">xs, which must be an array of longs, or nil.</pre>

## `loop`

*Special form*

```clojure
(loop [bindings*] exprs*)
```

<pre class="docstring">Binds as let does, then evaluates the body, which recur may jump back
to with new values for the bindings, in order.</pre>

## `macroexpand`

*Function*

```clojure
(macroexpand form)
```

<pre class="docstring">form, expanded until it is not a call of a macro: only form itself, not
the forms in it.</pre>

## `macroexpand-1`

*Function*

```clojure
(macroexpand-1 form)
```

<pre class="docstring">form, expanded once if it is a call of a macro (its head names a macro
in *ns*); else form itself.</pre>

## `make-array`

*Function*

```clojure
(make-array type len)
(make-array type dim & more-dims)
```

<pre class="docstring">An array of type (a class, or a primitive type as Long/TYPE) of len
default elements; with more dimensions, an array of such arrays.</pre>

## `make-hierarchy`

*Function*

```clojure
(make-hierarchy)
```

<pre class="docstring">A new hierarchy, with no relations.</pre>

## `map`

*Function*

```clojure
(map f)
(map f coll)
(map f c1 c2)
(map f c1 c2 c3)
(map f c1 c2 c3 & colls)
```

<pre class="docstring">A lazy seq of f applied to each item of coll, or, with more collections,
to their items at the same position in each, up to the shortest. With no
collection, a transducer.</pre>

## `map->ReaderConditional`

*Function*

```clojure
(map->ReaderConditional m)
```

<pre class="docstring">A new ReaderConditional from the map m: its fields' values under their keywords, other keys kept as the record's own.</pre>

## `map->TaggedLiteral`

*Function*

```clojure
(map->TaggedLiteral m)
```

<pre class="docstring">A new TaggedLiteral from the map m: its fields' values under their keywords, other keys kept as the record's own.</pre>

## `map-entry?`

*Function*

```clojure
(map-entry? x)
```

<pre class="docstring">Whether x is an entry of a map, as its seq and find give them.</pre>

## `map-indexed`

*Function*

```clojure
(map-indexed f)
(map-indexed f coll)
```

<pre class="docstring">A lazy seq of (f index item) for each item of coll, the index counting
from 0. With no coll, a transducer.</pre>

## `map?`

*Function*

```clojure
(map? x)
```

<pre class="docstring">Whether x is a map.</pre>

## `mapcat`

*Function*

```clojure
(mapcat f)
(mapcat f & colls)
```

<pre class="docstring">(apply concat (map f colls)): f returns a collection for each item, and
the result is all of them in turn. With no collection, a transducer.</pre>

## `mapv`

*Function*

```clojure
(mapv f coll)
(mapv f c1 c2)
(mapv f c1 c2 c3)
(mapv f c1 c2 c3 & colls)
```

<pre class="docstring">As map, but eager and into a vector.</pre>

## `max`

*Function*

```clojure
(max x)
(max x y)
(max x y & more)
```

<pre class="docstring">The greatest of the numbers. NaN if any is NaN, as in Clojure.</pre>

## `max-key`

*Function*

```clojure
(max-key k x)
(max-key k x y)
(max-key k x y & more)
```

<pre class="docstring">The x for which (k x) is greatest; the last of those that tie.</pre>

## `memfn`

*Macro*

```clojure
(memfn name & args)
```

<pre class="docstring">Expands into code that creates a fn that expects to be passed an
object and any args and calls the named instance method on the
object passing the args. Use when you want to treat a Java method as
a first-class fn. name may be type-hinted with the method receiver's
type in order to avoid reflective calls.</pre>

## `memoize`

*Function*

```clojure
(memoize f)
```

<pre class="docstring">A function like f that returns, for arguments it has seen, the result
it returned for them then, without calling f again.</pre>

## `merge`

*Function*

```clojure
(merge & maps)
```

<pre class="docstring">The first map with the entries of the rest added; later keys win. Keeps
the first map's type (a record stays a record). nil when every map is nil.</pre>

## `merge-with`

*Function*

```clojure
(merge-with f)
(merge-with f m)
(merge-with f m1 m2)
(merge-with f m1 m2 & ms)
```

<pre class="docstring">The maps merged into the first, left to right; a key that is in more than
one gets (f value-so-far value).</pre>

## `meta`

*Function*

```clojure
(meta x)
```

<pre class="docstring">The metadata of obj, a map, or nil when it has none.</pre>

## `methods`

*Function*

```clojure
(methods mf)
```

<pre class="docstring">The map of dispatch value to method of multimethod mf.</pre>

## `min`

*Function*

```clojure
(min x)
(min x y)
(min x y & more)
```

<pre class="docstring">The least of the numbers. NaN if any is NaN, as in Clojure.</pre>

## `min-key`

*Function*

```clojure
(min-key k x)
(min-key k x y)
(min-key k x y & more)
```

<pre class="docstring">The x for which (k x) is least; the last of those that tie.</pre>

## `mix-collection-hash`

*Function*

```clojure
(mix-collection-hash hash-basis count)
```

<pre class="docstring">The hash of a collection from its items' combined hash and count.</pre>

## `mod`

*Function*

```clojure
(mod num div)
```

<pre class="docstring">num modulo div, rounded toward negative infinity: its sign is div's.
(mod -7 2) is 1.</pre>

## `monitor-enter`

*Special form*

```clojure
(monitor-enter x)
```

<pre class="docstring">Takes the lock on x. Use locking, which releases it however its
body ends.</pre>

## `monitor-exit`

*Special form*

```clojure
(monitor-exit x)
```

<pre class="docstring">Releases the lock on x taken by monitor-enter. Use locking instead.</pre>

## `name`

*Function*

```clojure
(name x)
```

<pre class="docstring">The name of a symbol or keyword, without its namespace, or a string
itself.</pre>

## `namespace`

*Function*

```clojure
(namespace x)
```

<pre class="docstring">The namespace of a symbol or keyword, or nil when it has none.</pre>

## `nat-int?`

*Function*

```clojure
(nat-int? x)
```

<pre class="docstring">Whether x is an integer at least zero.</pre>

## `neg-int?`

*Function*

```clojure
(neg-int? x)
```

<pre class="docstring">Whether x is an integer less than zero.</pre>

## `neg?`

*Function*

```clojure
(neg? x)
```

<pre class="docstring">Whether the number x is less than zero.</pre>

## `new`

*Special form*

```clojure
(new Class args*)
(Class. args*)
```

<pre class="docstring">A new instance of the type or record Class, made from args in the
order of its fields.</pre>

## `newline`

*Function*

```clojure
(newline)
```

<pre class="docstring">Writes a newline to *out*.</pre>

## `next`

*Function*

```clojure
(next coll)
```

<pre class="docstring">A seq of the items of coll after the first; nil when there are none.</pre>

## `nfirst`

*Function*

```clojure
(nfirst coll)
```

<pre class="docstring">(next (first coll)).</pre>

## `nil?`

*Function*

```clojure
(nil? x)
```

<pre class="docstring">Whether x is nil.</pre>

## `nnext`

*Function*

```clojure
(nnext coll)
```

<pre class="docstring">(next (next coll)).</pre>

## `not`

*Function*

```clojure
(not x)
```

<pre class="docstring">true when x is nil or false, else false.</pre>

## `not-any?`

*Function*

```clojure
(not-any? pred coll)
```

<pre class="docstring">Whether pred is logically true for no item of coll.</pre>

## `not-empty`

*Function*

```clojure
(not-empty coll)
```

<pre class="docstring">coll, or nil when it is empty.</pre>

## `not-every?`

*Function*

```clojure
(not-every? pred coll)
```

<pre class="docstring">(not (every? pred coll)).</pre>

## `not=`

*Function*

```clojure
(not= x)
(not= x y)
(not= x y & more)
```

<pre class="docstring">(not (= x y ...)).</pre>

## `ns`

*Macro*

```clojure
(ns name docstring? attr-map? references*)
```

<pre class="docstring">Makes the namespace name the current one, creating it when it does not
exist, and loads what its references say: (:require ...), (:use ...),
(:import ...), (:refer-clojure ...), as the functions of those names do.
The docstring and attr-map become the namespace's metadata.</pre>

## `ns-aliases`

*Function*

```clojure
(ns-aliases ns)
```

<pre class="docstring">A map of the namespace's aliases to the namespaces they name.</pre>

## `ns-imports`

*Function*

```clojure
(ns-imports ns)
```

<pre class="docstring">The classes the namespace ns imports, by the symbols that name them:
java.lang's, which every namespace imports, and those it imports.</pre>

## `ns-interns`

*Function*

```clojure
(ns-interns ns)
```

<pre class="docstring">A map of the vars interned in the namespace, by name.</pre>

## `ns-map`

*Function*

```clojure
(ns-map ns)
```

<pre class="docstring">Every mapping of the namespace ns: the vars it refers, and those
interned in it, private ones too.</pre>

## `ns-name`

*Function*

```clojure
(ns-name ns)
```

<pre class="docstring">The name of the namespace, a symbol.</pre>

## `ns-publics`

*Function*

```clojure
(ns-publics ns)
```

<pre class="docstring">A map of the namespace's public vars, by name.</pre>

## `ns-refers`

*Function*

```clojure
(ns-refers ns)
```

<pre class="docstring">A map of the vars the namespace refers, by name.</pre>

## `ns-resolve`

*Function*

```clojure
(ns-resolve ns sym)
(ns-resolve ns env sym)
```

<pre class="docstring">The var the symbol names in the namespace, or nil. With env, nil when
the symbol is one of its keys (a local).</pre>

## `ns-unalias`

*Function*

```clojure
(ns-unalias ns sym)
```

<pre class="docstring">Removes the alias sym from the namespace ns.</pre>

## `ns-unmap`

*Function*

```clojure
(ns-unmap ns sym)
```

<pre class="docstring">Removes what sym maps to in the namespace ns: a var interned there, one
it refers, or core's.</pre>

## `nth`

*Function*

```clojure
(nth coll index)
(nth coll index not-found)
```

<pre class="docstring">The item of coll at index; throws when there is none, unless not-found
is given, which it returns then. Constant time for vectors and strings,
linear for seqs.</pre>

## `nthnext`

*Function*

```clojure
(nthnext coll n)
```

<pre class="docstring">(next coll) taken n times: nil when coll has n items or fewer.</pre>

## `nthrest`

*Function*

```clojure
(nthrest coll n)
```

<pre class="docstring">(rest coll) taken n times: coll itself for n of 0 or less.</pre>

## `num`

*Function*

```clojure
(num x)
```

<pre class="docstring">x, which must be a number.</pre>

## `number?`

*Function*

```clojure
(number? x)
```

<pre class="docstring">Whether x is a number.</pre>

## `numerator`

*Function*

```clojure
(numerator r)
```

<pre class="docstring">The numerator of the ratio r: a long when it fits, else a BigInt.</pre>

## `object-array`

*Function*

```clojure
(object-array size-or-seq)
```

<pre class="docstring">An array of values: size nils, or the items of a seq.</pre>

## `odd?`

*Function*

```clojure
(odd? x)
```

<pre class="docstring">Whether the integer n is odd.</pre>

## `or`

*Macro*

```clojure
(or)
(or x)
(or x & more)
```

<pre class="docstring">Evaluates exprs one at a time, from left to right. If a form returns a
logical true value, or returns that value and doesn't evaluate the others,
otherwise it returns the value of the last expr. (or) returns nil.</pre>

## `parents`

*Function*

```clojure
(parents tag)
(parents h tag)
```

<pre class="docstring">The immediate parents of tag in hierarchy h (the global one by
default), or nil; a class's include its direct superclass and
interfaces.</pre>

## `parse-boolean`

*Function*

```clojure
(parse-boolean s)
```

<pre class="docstring">true for "true", false for "false", else nil.</pre>

## `parse-double`

*Function*

```clojure
(parse-double s)
```

<pre class="docstring">The double the string reads as (as Java's Double/valueOf), or nil.</pre>

## `parse-long`

*Function*

```clojure
(parse-long s)
```

<pre class="docstring">The long the string reads as, or nil.</pre>

## `parse-uuid`

*Function*

```clojure
(parse-uuid s)
```

<pre class="docstring">The UUID the string s names, read as #uuid reads it; nil when it names
none.</pre>

## `partial`

*Function*

```clojure
(partial f & args)
```

<pre class="docstring">f with its first arguments given: (partial f a) called with more is
(apply f a more).</pre>

## `partition`

*Function*

```clojure
(partition n coll)
(partition n step coll)
(partition n step pad coll)
```

<pre class="docstring">A lazy seq of lists of n items each, at offsets step (default n) apart.
With pad, its items complete the last partition up to n items; when there
are too few, that partition has fewer than n.</pre>

## `partition-all`

*Function*

```clojure
(partition-all n)
(partition-all n coll)
(partition-all n step coll)
```

<pre class="docstring">A lazy seq of vectors of n items of coll each, the last with fewer when
the items run out. With step, each starts step items after the one
before. With no coll, a transducer.</pre>

## `partition-by`

*Function*

```clojure
(partition-by f)
(partition-by f coll)
```

<pre class="docstring">A lazy seq of runs of the items of coll: a new run begins whenever f of
an item differs from f of the one before. With no coll, a transducer.</pre>

## `partitionv`

*Function*

```clojure
(partitionv n coll)
(partitionv n step coll)
(partitionv n step pad coll)
```

<pre class="docstring">partition, with each partition a vector.</pre>

## `partitionv-all`

*Function*

```clojure
(partitionv-all n)
(partitionv-all n coll)
(partitionv-all n step coll)
```

<pre class="docstring">partition-all, with each partition a vector; with no coll, a
transducer.</pre>

## `pcalls`

*Function*

```clojure
(pcalls & fns)
```

<pre class="docstring">A lazy seq of the values of the functions fns, called in parallel.</pre>

## `peek`

*Function*

```clojure
(peek coll)
```

<pre class="docstring">The item pop would remove: a list's first, a vector's last; nil when
coll is empty.</pre>

## `persistent!`

*Function*

```clojure
(persistent! t)
```

<pre class="docstring">The persistent collection transient t has become; t may not be used
afterwards.</pre>

## `pmap`

*Function*

```clojure
(pmap f coll)
(pmap f coll & colls)
```

<pre class="docstring">As map, but f is applied in parallel, a few items ahead of the
consumer: for when f is expensive enough to outweigh the coordination.</pre>

## `pop`

*Function*

```clojure
(pop coll)
```

<pre class="docstring">coll without the item peek returns: a list without its first, a vector
without its last. Throws when coll is empty.</pre>

## `pop!`

*Function*

```clojure
(pop! coll)
```

<pre class="docstring">Removes the last item from transient vector coll; returns it.</pre>

## `pop-thread-bindings`

*Function*

```clojure
(pop-thread-bindings)
```

<pre class="docstring">Undoes this thread's innermost push-thread-bindings.</pre>

## `pos-int?`

*Function*

```clojure
(pos-int? x)
```

<pre class="docstring">Whether x is an integer greater than zero.</pre>

## `pos?`

*Function*

```clojure
(pos? x)
```

<pre class="docstring">Whether the number x is greater than zero.</pre>

## `pr`

*Function*

```clojure
(pr & xs)
```

<pre class="docstring">Writes the readable forms of xs, separated by spaces, to *out*.</pre>

## `pr-str`

*Function*

```clojure
(pr-str & xs)
```

<pre class="docstring">Readable forms of xs separated by spaces, as a string.</pre>

## `prefer-method`

*Function*

```clojure
(prefer-method mf x y)
```

<pre class="docstring">Prefer dispatch value x over y when both match.</pre>

## `prefers`

*Function*

```clojure
(prefers mf)
```

<pre class="docstring">The map of dispatch value to the set of values it is preferred over.</pre>

## `print`

*Function*

```clojure
(print & more)
```

<pre class="docstring">Prints the values to *out*, separated by spaces, as people read them:
strings and characters as they are.</pre>

## `print-dup`

*Var*

<pre class="docstring">Writes x to the writer w as pr prints it when *print-dup* is true.</pre>

## `print-method`

*Var*

<pre class="docstring">Writes x to the writer w, as pr prints it. Dispatches on x's :type
metadata when it is a keyword, else its class.</pre>

## `print-simple`

*Function*

```clojure
(print-simple x w)
```

<pre class="docstring">Writes x to the writer w as str gives it.</pre>

## `print-str`

*Function*

```clojure
(print-str & xs)
```

<pre class="docstring">Display forms of xs separated by spaces, as a string.</pre>

## `printf`

*Function*

```clojure
(printf fmt & args)
```

<pre class="docstring">Prints (apply format fmt args).</pre>

## `println`

*Function*

```clojure
(println & more)
```

<pre class="docstring">As print, then a newline.</pre>

## `println-str`

*Function*

```clojure
(println-str & xs)
```

<pre class="docstring">As print-str, followed by a newline.</pre>

## `prn`

*Function*

```clojure
(prn & xs)
```

<pre class="docstring">As pr, followed by a newline.</pre>

## `prn-str`

*Function*

```clojure
(prn-str & xs)
```

<pre class="docstring">As pr-str, followed by a newline.</pre>

## `promise`

*Function*

```clojure
(promise)
```

<pre class="docstring">Returns a promise object that can be read with deref/@, and set, once
only, with deliver. Calls to deref/@ prior to delivery will block.</pre>

## `push-thread-bindings`

*Function*

```clojure
(push-thread-bindings bindings)
```

<pre class="docstring">Binds each var of the map bindings (each dynamic) to the value it maps
to, on this thread, until the matching pop-thread-bindings. Use
binding, which pops on every exit.</pre>

## `pvalues`

*Macro*

```clojure
(pvalues & exprs)
```

<pre class="docstring">A lazy seq of the values of exprs, evaluated in parallel.</pre>

## `qualified-ident?`

*Function*

```clojure
(qualified-ident? x)
```

<pre class="docstring">Is x a keyword or a symbol with a namespace?</pre>

## `qualified-keyword?`

*Function*

```clojure
(qualified-keyword? x)
```

<pre class="docstring">Is x a keyword with a namespace?</pre>

## `qualified-symbol?`

*Function*

```clojure
(qualified-symbol? x)
```

<pre class="docstring">Is x a symbol with a namespace?</pre>

## `quot`

*Function*

```clojure
(quot n d)
```

<pre class="docstring">num divided by div, rounded toward zero.</pre>

## `quote`

*Special form*

```clojure
(quote form)
```

<pre class="docstring">The form itself, not evaluated. 'form is read as (quote form).</pre>

## `rand`

*Function*

```clojure
(rand)
(rand n)
```

<pre class="docstring">A random double in [0, n), n defaulting to 1.</pre>

## `rand-int`

*Function*

```clojure
(rand-int n)
```

<pre class="docstring">A random integer in [0, n).</pre>

## `rand-nth`

*Function*

```clojure
(rand-nth coll)
```

<pre class="docstring">A random item of coll.</pre>

## `random-sample`

*Function*

```clojure
(random-sample prob)
(random-sample prob coll)
```

<pre class="docstring">coll's items, each kept with probability prob; with no coll, a
transducer.</pre>

## `random-uuid`

*Function*

```clojure
(random-uuid)
```

<pre class="docstring">A random (version 4) UUID.</pre>

## `range`

*Function*

```clojure
(range)
(range end)
(range start end)
(range start end step)
```

<pre class="docstring">The numbers from start (0) up to end (or forever), by step (1). Of longs,
a LongRange: counted, and reduced without a seq.</pre>

## `ratio?`

*Function*

```clojure
(ratio? x)
```

<pre class="docstring">Whether x is a ratio.</pre>

## `rational?`

*Function*

```clojure
(rational? x)
```

<pre class="docstring">Whether x is a rational number: an integer, a ratio or a BigDecimal.</pre>

## `rationalize`

*Function*

```clojure
(rationalize x)
```

<pre class="docstring">x as an exact number: a double or BigDecimal as the ratio of its
decimal (0.1 is 1/10); an integer or ratio as it is.</pre>

## `re-find`

*Function*

```clojure
(re-find m)
(re-find re s)
```

<pre class="docstring">The next match of the matcher m, or the first match of re in s, as
re-groups gives it; nil when there is none.</pre>

## `re-groups`

*Function*

```clojure
(re-groups m)
```

<pre class="docstring">The groups of the last match of the matcher m: the match when the
pattern has no groups, else a vector of the match and each group.</pre>

## `re-matcher`

*Function*

```clojure
(re-matcher re s)
```

<pre class="docstring">A matcher of the pattern re over the string s: it finds one match after
another (re-find of it, .find), or matches all of s (.matches).</pre>

## `re-matches`

*Function*

```clojure
(re-matches re s)
```

<pre class="docstring">The match of re on the whole of s, or nil when the whole doesn't match:
the matched string, or, when re has groups, a vector of it and each group.</pre>

## `re-pattern`

*Function*

```clojure
(re-pattern s)
```

<pre class="docstring">The regular expression s compiles to, or s itself when it is one.</pre>

## `re-seq`

*Function*

```clojure
(re-seq re s)
```

<pre class="docstring">A lazy seq of the successive matches of re in s, each as re-find gives
it.</pre>

## `read`

*Function*

```clojure
(read)
(read stream)
(read stream eof-error? eof-value)
(read stream eof-error? eof-value recursive?)
(read opts stream)
```

<pre class="docstring">The next form of stream (a reader, *in* by default), as data, read as
read-string reads text; it reads more of stream while a form is
unfinished. At the end of stream: eof-value when eof-error? is false,
else an error; with opts, its :eof, as read-string's.</pre>

## `read+string`

*Function*

```clojure
(read+string)
(read+string stream)
(read+string stream eof-error? eof-value)
(read+string stream eof-error? eof-value recursive?)
(read+string opts stream)
```

<pre class="docstring">As read, but [form text]: the form and the text it was read from.</pre>

## `read-line`

*Function*

```clojure
(read-line)
```

<pre class="docstring">The next line of *in*, without its line terminator; nil at the end.</pre>

## `read-string`

*Function*

```clojure
(read-string s)
(read-string opts s)
```

<pre class="docstring">The first form of the string s, as data, read in the namespace *ns*
names. opts: :eof (what reading no form gives, else an error),
:read-cond :allow (else #? is an error) and :features (keywords #?
selects besides :clorus and :default). Tagged literals are read by
*data-readers*, else *default-data-reader-fn*.</pre>

## `reader-conditional`

*Function*

```clojure
(reader-conditional form splicing?)
```

<pre class="docstring">The reader conditional #?form (#?@form when splicing?), as data.</pre>

## `reader-conditional?`

*Function*

```clojure
(reader-conditional? x)
```

<pre class="docstring">Is x a reader conditional?</pre>

## `realized?`

*Function*

```clojure
(realized? x)
```

<pre class="docstring">Returns true if a value has been produced for a promise, delay, future or
lazy sequence.</pre>

## `record?`

*Function*

```clojure
(record? x)
```

<pre class="docstring">Is x a record?</pre>

## `recur`

*Special form*

```clojure
(recur exprs*)
```

<pre class="docstring">Evaluates the expressions, then jumps back to the nearest enclosing loop
or function with them as its new bindings or arguments, in order. Only
in tail position; it uses no stack.</pre>

## `reduce`

*Function*

```clojure
(reduce f coll)
(reduce f init coll)
```

<pre class="docstring">f applied to init and the first item of coll, then to that result and
the next item, and so on; the last result. Without init the first item is
it (with no items, (f)). A reduced value from f stops it early.</pre>

## `reduce-kv`

*Function*

```clojure
(reduce-kv f init coll)
```

<pre class="docstring">As reduce, for an associative collection: f takes the result so far,
a key and its value. For a vector, the keys are the indexes.</pre>

## `reduced`

*Function*

```clojure
(reduced x)
```

<pre class="docstring">x, wrapped so that reduce (and a transduction) stops with it: deref
gives x.</pre>

## `reduced?`

*Function*

```clojure
(reduced? x)
```

<pre class="docstring">Is x a value wrapped by reduced?</pre>

## `reductions`

*Function*

```clojure
(reductions f coll)
(reductions f init coll)
```

<pre class="docstring">A lazy seq of the intermediate values of (reduce f init coll), init
first.</pre>

## `ref`

*Function*

```clojure
(ref x)
(ref x & options)
```

<pre class="docstring">A ref of x: a reference changed in transactions (dosync), with ref-set,
alter and commute. Options: :meta, :validator, :min-history and
:max-history.</pre>

## `ref-history-count`

*Function*

```clojure
(ref-history-count ref)
```

<pre class="docstring">How many past values ref keeps: always 0, since a Clorus transaction
that conflicts runs again rather than reading a past value.</pre>

## `ref-max-history`

*Function*

```clojure
(ref-max-history ref)
(ref-max-history ref n)
```

<pre class="docstring">The max-history of ref, or sets it to n and returns ref.</pre>

## `ref-min-history`

*Function*

```clojure
(ref-min-history ref)
(ref-min-history ref n)
```

<pre class="docstring">The min-history of ref, or sets it to n and returns ref.</pre>

## `ref-set`

*Function*

```clojure
(ref-set ref val)
```

<pre class="docstring">Sets the value of ref in the running transaction. Returns val.</pre>

## `refer`

*Function*

```clojure
(refer ns-sym & filters)
```

<pre class="docstring">Refers to the public vars of the namespace ns-sym names in *ns*, each
by its name. Filters choose them: :exclude, a collection of names to
leave; :only (or :refer), the names to refer; :rename, a map from names
to the names to refer them by.</pre>

## `refer-clojure`

*Macro*

```clojure
(refer-clojure & filters)
```

<pre class="docstring">Refers to clojure.core's public vars in *ns*, chosen by filters as
refer's are: the names it leaves out no longer name core's.</pre>

## `reify`

*Macro*

```clojure
(reify & opts+specs)
```

<pre class="docstring">An object of a new anonymous type implementing the protocols and
methods in specs, whose bodies see the locals around the reify.</pre>

## `release-pending-sends`

*Function*

```clojure
(release-pending-sends)
```

<pre class="docstring">Sends now the actions the running action has sent (else sent when it
finishes). Returns how many; 0 outside an action.</pre>

## `rem`

*Function*

```clojure
(rem n d)
```

<pre class="docstring">The remainder of num divided by div, rounded toward zero: its sign is
num's. (rem -7 2) is -1.</pre>

## `remove`

*Function*

```clojure
(remove pred)
(remove pred coll)
```

<pre class="docstring">A lazy seq of the items of coll for which pred is not logically true. With
no coll, a transducer.</pre>

## `remove-all-methods`

*Function*

```clojure
(remove-all-methods mf)
```

<pre class="docstring">Removes every method of mf.</pre>

## `remove-method`

*Function*

```clojure
(remove-method mf dv)
```

<pre class="docstring">Removes the method of mf for dispatch value dv.</pre>

## `remove-ns`

*Function*

```clojure
(remove-ns sym)
```

<pre class="docstring">Removes the namespace sym names; returns it, or nil when there is none.
clojure.core is not removed.</pre>

## `remove-tap`

*Function*

```clojure
(remove-tap f)
```

<pre class="docstring">Removes f from the tap set.</pre>

## `remove-watch`

*Function*

```clojure
(remove-watch reference key)
```

<pre class="docstring">Removes the watch of key from reference. Returns the reference.</pre>

## `repeat`

*Function*

```clojure
(repeat x)
(repeat n x)
```

<pre class="docstring">A lazy seq of x forever, or n times; reduce and drop need no seq.</pre>

## `repeatedly`

*Function*

```clojure
(repeatedly f)
(repeatedly n f)
```

<pre class="docstring">A lazy seq of calls to f, a function of no arguments, presumably with
side effects: infinite, or n long.</pre>

## `replace`

*Function*

```clojure
(replace smap)
(replace smap coll)
```

<pre class="docstring">coll with each item that is a key of smap replaced by its value: a vector
for a vector, else a lazy seq; with no coll, a transducer.</pre>

## `replicate`

*Function*

```clojure
(replicate n x)
```

<pre class="docstring">A lazy seq of n copies of x.</pre>

## `require`

*Function*

```clojure
(require & specs)
```

<pre class="docstring">Loads the libs the specs name, each unless it is loaded already, and
makes the aliases and referrals they ask for in the current namespace.
A spec is a lib's name, a symbol, or a vector of it and options:
[lib :as alias :refer [names] :rename {name new-name}]. A require that
is a top-level form of quoted specs is done as the program is compiled,
for the code after it; this one runs when called, and loading a lib
needs the compiler, as eval does.</pre>

## `requiring-resolve`

*Function*

```clojure
(requiring-resolve sym)
```

<pre class="docstring">The var the qualified symbol sym names, requiring its namespace first
when it does not resolve (which needs the compiler, as eval does).</pre>

## `reset!`

*Function*

```clojure
(reset! a v)
```

<pre class="docstring">Sets the value of atom a to v; returns v.</pre>

## `reset-meta!`

*Function*

```clojure
(reset-meta! r m)
```

<pre class="docstring">Sets the metadata of an atom, ref, agent or var to m. Returns m.</pre>

## `reset-vals!`

*Function*

```clojure
(reset-vals! a v)
```

<pre class="docstring">Sets the value of atom a to v; returns [old new].</pre>

## `resolve`

*Function*

```clojure
(resolve sym)
(resolve env sym)
```

<pre class="docstring">The var the symbol names in *ns*, or nil.</pre>

## `rest`

*Function*

```clojure
(rest coll)
```

<pre class="docstring">A seq of the items of coll after the first; an empty seq when there are
none.</pre>

## `restart-agent`

*Function*

```clojure
(restart-agent a new-state & options)
```

<pre class="docstring">Restarts the failed agent a with new-state, running its queued actions
(dropped with :clear-actions true). Returns new-state.</pre>

## `reverse`

*Function*

```clojure
(reverse coll)
```

<pre class="docstring">A seq of the items of coll in reverse order; not lazy.</pre>

## `reversible?`

*Function*

```clojure
(reversible? coll)
```

<pre class="docstring">Can rseq walk coll backwards?</pre>

## `rseq`

*Function*

```clojure
(rseq rev)
```

<pre class="docstring">The items of a vector or sorted collection in reverse, or nil.</pre>

## `rsubseq`

*Function*

```clojure
(rsubseq sc test key)
(rsubseq sc start-test start-key end-test end-key)
```

<pre class="docstring">As subseq, in reverse order.</pre>

## `run!`

*Function*

```clojure
(run! f coll)
```

<pre class="docstring">Calls proc on each item of coll, for its effects, and returns nil.</pre>

## `satisfies?`

*Function*

```clojure
(satisfies? protocol x)
```

<pre class="docstring">Does x's type, or x itself, implement protocol?</pre>

## `second`

*Function*

```clojure
(second coll)
```

<pre class="docstring">The second item of coll, or nil.</pre>

## `select-keys`

*Function*

```clojure
(select-keys m keyseq)
```

<pre class="docstring">A map of the entries of map whose keys are in keyseq, with map's
metadata.</pre>

## `send`

*Function*

```clojure
(send a f & args)
```

<pre class="docstring">Sends the action (apply f state args) to agent a, to run on the fixed
pool. Returns a.</pre>

## `send-off`

*Function*

```clojure
(send-off a f & args)
```

<pre class="docstring">Sends the action (apply f state args) to agent a, to run on a thread of
its own (for actions that block). Returns a.</pre>

## `seq`

*Function*

```clojure
(seq coll)
```

<pre class="docstring">A seq of the items of coll, or nil when it is empty. Works on lists,
vectors, maps (of their entries), sets, strings (of their characters),
nil and seqs.</pre>

## `seq-to-map-for-destructuring`

*Function*

```clojure
(seq-to-map-for-destructuring s)
```

<pre class="docstring">Keyword arguments s as a map: the map of its key-value pairs (an odd last
item, a trailing map, conj'ed on), its one item, or the empty map.</pre>

## `seq?`

*Function*

```clojure
(seq? x)
```

<pre class="docstring">Whether x is a seq: a list, a lazy seq, or one that seq or rest made.</pre>

## `seqable?`

*Function*

```clojure
(seqable? x)
```

<pre class="docstring">Can seq be called on x?</pre>

## `seque`

*Function*

```clojure
(seque s)
(seque n s)
```

<pre class="docstring">A seq of the items of s, read ahead of the consumer on another thread,
at most n items (100 by default) ahead.</pre>

## `sequence`

*Function*

```clojure
(sequence coll)
(sequence xform coll)
(sequence xform coll & colls)
```

<pre class="docstring">coll as a seq (the empty list when it has no items); with xform, a lazy
seq of the items xform produces from coll's (or several colls' items in
step).</pre>

## `sequential?`

*Function*

```clojure
(sequential? x)
```

<pre class="docstring">Do x's items have an order, as a vector's, list's or seq's?</pre>

## `set`

*Function*

```clojure
(set coll)
```

<pre class="docstring">A set of coll's items: coll itself, without metadata, when it is a set.</pre>

## `set!`

*Special form*

```clojure
(set! var-symbol expr)
```

<pre class="docstring">Sets the current thread's binding of a dynamic var (one bound by
binding) to the value of expr, and returns that value.</pre>

## `set-error-handler!`

*Function*

```clojure
(set-error-handler! a handler-fn)
```

<pre class="docstring">Sets the function agent a calls with itself and an action's error.</pre>

## `set-error-mode!`

*Function*

```clojure
(set-error-mode! a mode-keyword)
```

<pre class="docstring">Sets what agent a does when an action fails: :continue with the next,
or :fail, keeping the error until restart-agent.</pre>

## `set-validator!`

*Function*

```clojure
(set-validator! reference f)
```

<pre class="docstring">Sets the validator of an atom, ref, agent or var: a function of one
argument each new value must pass (returning false or throwing rejects
it), nil for none. The current value must pass it. Returns nil.</pre>

## `set?`

*Function*

```clojure
(set? x)
```

<pre class="docstring">Whether x is a set.</pre>

## `short`

*Function*

```clojure
(short x)
```

<pre class="docstring">x as a short: a long in short's range.</pre>

## `short-array`

*Function*

```clojure
(short-array size-or-seq)
(short-array size init-val-or-seq)
```

<pre class="docstring">An array of shorts: size default elements, or the items of a seq; with
size and init, size elements each init, or a seq's items then defaults.</pre>

## `shorts`

*Function*

```clojure
(shorts xs)
```

<pre class="docstring">xs, which must be an array of shorts, or nil.</pre>

## `shuffle`

*Function*

```clojure
(shuffle coll)
```

<pre class="docstring">A vector of coll's items in a random order.</pre>

## `shutdown-agents`

*Function*

```clojure
(shutdown-agents)
```

<pre class="docstring">In Clojure, lets the JVM exit while agent threads are idle. A Clorus
program ends when its main function returns, whatever its agents' and
futures' threads are doing, so there is nothing to shut down.</pre>

## `simple-ident?`

*Function*

```clojure
(simple-ident? x)
```

<pre class="docstring">Is x a keyword or a symbol without a namespace?</pre>

## `simple-keyword?`

*Function*

```clojure
(simple-keyword? x)
```

<pre class="docstring">Is x a keyword without a namespace?</pre>

## `simple-symbol?`

*Function*

```clojure
(simple-symbol? x)
```

<pre class="docstring">Is x a symbol without a namespace?</pre>

## `slurp`

*Function*

```clojure
(slurp f & opts)
```

<pre class="docstring">The whole text of f: the rest of a reader, else the file f names (a
string or a file). Text is UTF-8; opts such as :encoding are accepted.</pre>

## `some`

*Function*

```clojure
(some pred coll)
```

<pre class="docstring">The first logically true value of pred on an item of coll, else nil.</pre>

## `some->`

*Macro*

```clojure
(some-> expr & forms)
```

<pre class="docstring">When expr is not nil, threads it into the first form (via -&gt;), and when
that result is not nil, through the next etc</pre>

## `some->>`

*Macro*

```clojure
(some->> expr & forms)
```

<pre class="docstring">When expr is not nil, threads it into the first form (via -&gt;&gt;), and when
that result is not nil, through the next etc</pre>

## `some-fn`

*Function*

```clojure
(some-fn & preds)
```

<pre class="docstring">A function that returns the first logically true value of one of the
predicates on one of its arguments, else the last one's false or nil.</pre>

## `some?`

*Function*

```clojure
(some? x)
```

<pre class="docstring">Whether x is not nil.</pre>

## `sort`

*Function*

```clojure
(sort coll)
(sort comp coll)
```

<pre class="docstring">The items of coll in order, by compare or comp; stable.</pre>

## `sort-by`

*Function*

```clojure
(sort-by keyfn coll)
(sort-by keyfn comp coll)
```

<pre class="docstring">The items of coll in the order of (keyfn item), by compare or comp;
stable.</pre>

## `sorted-map`

*Function*

```clojure
(sorted-map & keyvals)
```

<pre class="docstring">A map of keyvals, kept in key order.</pre>

## `sorted-map-by`

*Function*

```clojure
(sorted-map-by comparator & keyvals)
```

<pre class="docstring">A map of keyvals, kept in the order of comparator.</pre>

## `sorted-set`

*Function*

```clojure
(sorted-set & keys)
```

<pre class="docstring">A set of keys, kept in order.</pre>

## `sorted-set-by`

*Function*

```clojure
(sorted-set-by comparator & keys)
```

<pre class="docstring">A set of keys, kept in the order of comparator.</pre>

## `sorted?`

*Function*

```clojure
(sorted? coll)
```

<pre class="docstring">Whether coll is a sorted map or set.</pre>

## `special-symbol?`

*Function*

```clojure
(special-symbol? s)
```

<pre class="docstring">Whether s names one of Clojure's special forms.</pre>

## `spit`

*Function*

```clojure
(spit f content & opts)
```

<pre class="docstring">Writes (str content) to the file f names (a string or a file),
replacing it, or at its end with :append true. Returns nil.</pre>

## `split-at`

*Function*

```clojure
(split-at n coll)
```

<pre class="docstring">[(take n coll) (drop n coll)].</pre>

## `split-with`

*Function*

```clojure
(split-with pred coll)
```

<pre class="docstring">[(take-while pred coll) (drop-while pred coll)]</pre>

## `splitv-at`

*Function*

```clojure
(splitv-at n coll)
```

<pre class="docstring">A vector of the first n items of coll, as a vector, and the rest.</pre>

## `str`

*Function*

```clojure
(str)
(str x)
(str x & more)
```

<pre class="docstring">The concatenation of the printed forms of the values, as print shows
them; nil is "". With no values, "".</pre>

## `string?`

*Function*

```clojure
(string? x)
```

<pre class="docstring">Whether x is a string.</pre>

## `struct`

*Function*

```clojure
(struct s & vals)
```

<pre class="docstring">Returns a new structmap instance with the keys of the
structure-basis. vals must be supplied for basis keys in order -
where values are not supplied they will default to nil.</pre>

## `struct-map`

*Function*

```clojure
(struct-map s & inits)
```

<pre class="docstring">Returns a new structmap instance with the keys of the
structure-basis. keyvals may contain all, some or none of the basis
keys - where values are not supplied they will default to nil.
keyvals can also contain keys not in the basis.</pre>

## `subs`

*Function*

```clojure
(subs s start)
(subs s start end)
```

<pre class="docstring">The part of string s from index start up to (not including) end, by
default its end. Indexes count characters.</pre>

## `subseq`

*Function*

```clojure
(subseq sc test key)
(subseq sc start-test start-key end-test end-key)
```

<pre class="docstring">The entries of sorted collection sc, in order, for which (test entry-key
key) holds, or those between a start and an end test.</pre>

## `subvec`

*Function*

```clojure
(subvec v start)
(subvec v start end)
```

<pre class="docstring">A vector of the items of v from index start up to (not including) end,
by default its end. Throws when they are out of range.</pre>

## `supers`

*Function*

```clojure
(supers c)
```

<pre class="docstring">The set of the classes and interfaces class c inherits from, or nil.</pre>

## `swap!`

*Function*

```clojure
(swap! a f & args)
```

<pre class="docstring">Sets the value of atom a to (apply f old args), retried until no other
thread changed it meanwhile; returns the new value.</pre>

## `swap-vals!`

*Function*

```clojure
(swap-vals! a f & args)
```

<pre class="docstring">As swap!; returns [old new].</pre>

## `symbol`

*Function*

```clojure
(symbol name)
(symbol ns name)
```

<pre class="docstring">The symbol of the name (and namespace) given; a symbol itself, or a
keyword's or var's symbol.</pre>

## `symbol?`

*Function*

```clojure
(symbol? x)
```

<pre class="docstring">Whether x is a symbol.</pre>

## `sync`

*Macro*

```clojure
(sync flags-ignored-for-now & body)
```

<pre class="docstring">Runs body in a transaction, as dosync does (flags are ignored, as
Clojure ignores them).</pre>

## `tagged-literal`

*Function*

```clojure
(tagged-literal tag form)
```

<pre class="docstring">The tagged literal #tag form, as data.</pre>

## `tagged-literal?`

*Function*

```clojure
(tagged-literal? x)
```

<pre class="docstring">Is x a tagged literal?</pre>

## `take`

*Function*

```clojure
(take n)
(take n coll)
```

<pre class="docstring">A lazy seq of the first n items of coll, or all of them when it has
fewer. With no coll, a transducer.</pre>

## `take-last`

*Function*

```clojure
(take-last n coll)
```

<pre class="docstring">A seq of the last n items of coll, or nil.</pre>

## `take-nth`

*Function*

```clojure
(take-nth n)
(take-nth n coll)
```

<pre class="docstring">A lazy seq of every nth item in coll; with no coll, a transducer.</pre>

## `take-while`

*Function*

```clojure
(take-while pred)
(take-while pred coll)
```

<pre class="docstring">A lazy seq of the items of coll up to the first for which pred is not
logically true. With no coll, a transducer.</pre>

## `tap>`

*Function*

```clojure
(tap> x)
```

<pre class="docstring">Sends x to the tap set's functions, if there is room in the queue of
1024 values for it: true when it was queued, false when it was not.</pre>

## `test`

*Function*

```clojure
(test v)
```

<pre class="docstring">Runs the function in v's :test metadata: :ok when it has one, else
:no-test.</pre>

## `the-ns`

*Function*

```clojure
(the-ns x)
```

<pre class="docstring">x if it is a namespace, else the namespace it names; throws if none.</pre>

## `thread-bound?`

*Function*

```clojure
(thread-bound? & vars)
```

<pre class="docstring">Whether this thread binds every var.</pre>

## `throw`

*Special form*

```clojure
(throw expr)
```

<pre class="docstring">Throws the exception expr evaluates to.</pre>

## `time`

*Macro*

```clojure
(time expr)
```

<pre class="docstring">Evaluates expr, prints how long it took in milliseconds, and returns its
value.</pre>

## `to-array`

*Function*

```clojure
(to-array coll)
```

<pre class="docstring">An object array of coll's items.</pre>

## `to-array-2d`

*Function*

```clojure
(to-array-2d coll)
```

<pre class="docstring">An array of object arrays, one of each collection in coll.</pre>

## `trampoline`

*Function*

```clojure
(trampoline f)
(trampoline f & args)
```

<pre class="docstring">Calls f with args, then, while what it returns is a function, calls
that with no arguments: mutual recursion without growing the stack.
Returns the first value that is not a function.</pre>

## `transduce`

*Function*

```clojure
(transduce xform f coll)
(transduce xform f init coll)
```

<pre class="docstring">reduce, with xform transforming f: (transduce xform f init coll). Without
init, (f) is it. The completed f is called on the final result.</pre>

## `transient`

*Function*

```clojure
(transient coll)
```

<pre class="docstring">A transient of the vector, hash map or hash set coll.</pre>

## `tree-seq`

*Function*

```clojure
(tree-seq branch? children root)
```

<pre class="docstring">A lazy seq of the nodes of a tree, depth first: root, then the trees of
(children node) for each node where (branch? node).</pre>

## `true?`

*Function*

```clojure
(true? x)
```

<pre class="docstring">Whether x is the value true.</pre>

## `try`

*Special form*

```clojure
(try expr* catch-clause* finally-clause?)
```

<pre class="docstring">catch-clause =&gt; (catch class name expr*)
finally-clause =&gt; (finally expr*)

Evaluates the expressions and returns the value of the last. When one
throws, the first catch clause whose class the exception is an instance
of (the class :default catches anything) is evaluated with name bound to the
exception, and its value is the try's. The finally clause is evaluated
last whatever happened, for its effects only.</pre>

## `type`

*Function*

```clojure
(type x)
```

<pre class="docstring">The :type in x's metadata, else its class.</pre>

## `unchecked-add`

*Function*

```clojure
(unchecked-add x y)
```

<pre class="docstring">x plus y, wrapping around on long overflow.</pre>

## `unchecked-add-int`

*Function*

```clojure
(unchecked-add-int x y)
```

<pre class="docstring">x plus y as 32-bit integers, wrapping around on overflow.</pre>

## `unchecked-byte`

*Function*

```clojure
(unchecked-byte x)
```

<pre class="docstring">x as an 8-bit integer: its low 8 bits, sign-extended.</pre>

## `unchecked-char`

*Function*

```clojure
(unchecked-char x)
```

<pre class="docstring">The character whose code is the low 16 bits of x.</pre>

## `unchecked-dec`

*Function*

```clojure
(unchecked-dec x)
```

<pre class="docstring">x minus one, wrapping around on long overflow.</pre>

## `unchecked-dec-int`

*Function*

```clojure
(unchecked-dec-int x)
```

<pre class="docstring">x minus one as a 32-bit integer, wrapping around on overflow.</pre>

## `unchecked-divide-int`

*Function*

```clojure
(unchecked-divide-int x y)
```

<pre class="docstring">x divided by y as 32-bit integers, rounded toward zero.</pre>

## `unchecked-double`

*Function*

```clojure
(unchecked-double x)
```

<pre class="docstring">x as a double.</pre>

## `unchecked-float`

*Function*

```clojure
(unchecked-float x)
```

<pre class="docstring">x rounded to a float, infinite beyond float's range: the double the
float widens to, as float gives.</pre>

## `unchecked-inc`

*Function*

```clojure
(unchecked-inc x)
```

<pre class="docstring">x plus one, wrapping around on long overflow.</pre>

## `unchecked-inc-int`

*Function*

```clojure
(unchecked-inc-int x)
```

<pre class="docstring">x plus one as a 32-bit integer, wrapping around on overflow.</pre>

## `unchecked-int`

*Function*

```clojure
(unchecked-int x)
```

<pre class="docstring">x as a 32-bit integer: its low 32 bits, sign-extended.</pre>

## `unchecked-long`

*Function*

```clojure
(unchecked-long x)
```

<pre class="docstring">x as a long, its fraction dropped, without a range check.</pre>

## `unchecked-multiply`

*Function*

```clojure
(unchecked-multiply x y)
```

<pre class="docstring">x times y, wrapping around on long overflow.</pre>

## `unchecked-multiply-int`

*Function*

```clojure
(unchecked-multiply-int x y)
```

<pre class="docstring">x times y as 32-bit integers, wrapping around on overflow.</pre>

## `unchecked-negate`

*Function*

```clojure
(unchecked-negate x)
```

<pre class="docstring">x negated, wrapping around on long overflow.</pre>

## `unchecked-negate-int`

*Function*

```clojure
(unchecked-negate-int x)
```

<pre class="docstring">x negated as a 32-bit integer, wrapping around on overflow.</pre>

## `unchecked-remainder-int`

*Function*

```clojure
(unchecked-remainder-int x y)
```

<pre class="docstring">The remainder of x divided by y as 32-bit integers.</pre>

## `unchecked-short`

*Function*

```clojure
(unchecked-short x)
```

<pre class="docstring">x as a 16-bit integer: its low 16 bits, sign-extended.</pre>

## `unchecked-subtract`

*Function*

```clojure
(unchecked-subtract x y)
```

<pre class="docstring">x minus y, wrapping around on long overflow.</pre>

## `unchecked-subtract-int`

*Function*

```clojure
(unchecked-subtract-int x y)
```

<pre class="docstring">x minus y as 32-bit integers, wrapping around on overflow.</pre>

## `underive`

*Function*

```clojure
(underive tag parent)
(underive h tag parent)
```

<pre class="docstring">Removes parent as a parent of tag in hierarchy h, returning the new
hierarchy; with no h, in the global hierarchy.</pre>

## `unquote`

*Var*

## `unquote-splicing`

*Var*

## `unreduced`

*Function*

```clojure
(unreduced x)
```

<pre class="docstring">x without its reduced wrapper, if it has one.</pre>

## `unsigned-bit-shift-right`

*Function*

```clojure
(unsigned-bit-shift-right x n)
```

<pre class="docstring">x shifted right by n bits, filling with zeros from the left.</pre>

## `update`

*Function*

```clojure
(update m k f)
(update m k f x)
(update m k f x y)
(update m k f x y z)
(update m k f x y z & more)
```

<pre class="docstring">The map m with the value of key k replaced by (f old-value args...);
old-value is nil when it has none.</pre>

## `update-in`

*Function*

```clojure
(update-in m ks f & args)
```

<pre class="docstring">m with the value at the path ks of nested associative structures set
to (apply f old args), creating maps where levels are missing.</pre>

## `update-keys`

*Function*

```clojure
(update-keys m f)
```

<pre class="docstring">The map m with each key replaced by (f key), the values kept.</pre>

## `update-vals`

*Function*

```clojure
(update-vals m f)
```

<pre class="docstring">The map m with each value replaced by (f value), the keys kept.</pre>

## `uri?`

*Function*

```clojure
(uri? x)
```

<pre class="docstring">Is x a URI? (Clorus has no URI type yet, so nothing is.)</pre>

## `use`

*Function*

```clojure
(use & args)
```

<pre class="docstring">As require, also referring every public name of each namespace (or those
:only names) into the current one.</pre>

## `uuid?`

*Function*

```clojure
(uuid? x)
```

<pre class="docstring">Is x a UUID?</pre>

## `val`

*Function*

```clojure
(val e)
```

<pre class="docstring">The value of a map entry.</pre>

## `vals`

*Function*

```clojure
(vals m)
```

<pre class="docstring">A seq of the values of map, or nil when it is empty.</pre>

## `var`

*Special form*

```clojure
(var symbol)
```

<pre class="docstring">The var symbol names, not its value. #'symbol is read as (var symbol).</pre>

## `var-get`

*Function*

```clojure
(var-get v)
```

<pre class="docstring">The value of the var: this thread's binding of it, else its root.</pre>

## `var-set`

*Function*

```clojure
(var-set v val)
```

<pre class="docstring">Makes val this thread's binding of the var, which this thread must
bind (binding, with-local-vars); returns val.</pre>

## `var?`

*Function*

```clojure
(var? x)
```

<pre class="docstring">Whether x is a var.</pre>

## `vary-meta`

*Function*

```clojure
(vary-meta x f & args)
```

<pre class="docstring">A value equal to obj with the metadata (f (meta obj) args...).</pre>

## `vec`

*Function*

```clojure
(vec coll)
```

<pre class="docstring">A vector of coll's items: coll itself, without metadata, when it is a
vector.</pre>

## `vector`

*Function*

```clojure
(vector & args)
```

<pre class="docstring">A vector of the items.</pre>

## `vector-of`

*Function*

```clojure
(vector-of t)
(vector-of t & elements)
```

<pre class="docstring">A vector whose elements are of the type t (:int :long :float :double
:byte :short :char or :boolean): each element added is cast to it, as
(long x) casts. It is a vector in every other way, but has no transient.</pre>

## `vector?`

*Function*

```clojure
(vector? x)
```

<pre class="docstring">Whether x is a vector.</pre>

## `volatile!`

*Function*

```clojure
(volatile! val)
```

<pre class="docstring">Creates and returns a Volatile with an initial value of val.</pre>

## `volatile?`

*Function*

```clojure
(volatile? x)
```

<pre class="docstring">Whether x is a volatile.</pre>

## `vreset!`

*Function*

```clojure
(vreset! vol newval)
```

<pre class="docstring">Sets the value of volatile to newval without regard for the current
value. Returns newval.</pre>

## `vswap!`

*Macro*

```clojure
(vswap! vol f & args)
```

<pre class="docstring">Non-atomically swaps the value of the volatile as if:
(apply f current-value-of-vol args). Returns the value that was swapped in.</pre>

## `when`

*Macro*

```clojure
(when test & body)
```

<pre class="docstring">Evaluates test. If logical true, evaluates body in an implicit do.</pre>

## `when-first`

*Macro*

```clojure
(when-first bindings & body)
```

<pre class="docstring">bindings =&gt; x xs

Roughly the same as (when (seq xs) (let [x (first xs)] body)) but xs is
evaluated only once</pre>

## `when-let`

*Macro*

```clojure
(when-let bindings & body)
```

<pre class="docstring">bindings =&gt; binding-form test

When test is true, evaluates body with binding-form bound to the value of
test</pre>

## `when-not`

*Macro*

```clojure
(when-not test & body)
```

<pre class="docstring">Evaluates test. If logical false, evaluates body in an implicit do.</pre>

## `when-some`

*Macro*

```clojure
(when-some bindings & body)
```

<pre class="docstring">bindings =&gt; binding-form test

When test is not nil, evaluates body with binding-form bound to the value
of test</pre>

## `while`

*Macro*

```clojure
(while test & body)
```

<pre class="docstring">Repeatedly executes body while test expression is true. Presumes some
side-effect will cause test to become false/nil. Returns nil</pre>

## `with-bindings`

*Macro*

```clojure
(with-bindings binding-map & body)
```

<pre class="docstring">Evaluates body with the vars of binding-map bound to the values they
map to, on this thread.</pre>

## `with-bindings*`

*Function*

```clojure
(with-bindings* binding-map f & args)
```

<pre class="docstring">Calls (apply f args) with the vars of binding-map bound to the values
they map to, on this thread.</pre>

## `with-in-str`

*Macro*

```clojure
(with-in-str s & body)
```

<pre class="docstring">Evaluates body with *in* bound to a reader of the string s.</pre>

## `with-local-vars`

*Macro*

```clojure
(with-local-vars name-vals-vec & body)
```

<pre class="docstring">Evaluates body with each name bound to a new var with no name, which
this thread binds to the value after it: read them with var-get or @,
change them with var-set.</pre>

## `with-meta`

*Function*

```clojure
(with-meta x m)
```

<pre class="docstring">A value equal to obj with the metadata m.</pre>

## `with-open`

*Macro*

```clojure
(with-open bindings & body)
```

<pre class="docstring">bindings =&gt; [name init ...]

Evaluates body in a try expression with names bound to the values of the
inits, and a finally clause that calls (.close name) on each name in
reverse order.</pre>

## `with-out-str`

*Macro*

```clojure
(with-out-str & body)
```

<pre class="docstring">Evaluates body with *out* bound to a new string writer and returns what
it printed.</pre>

## `with-precision`

*Macro*

```clojure
(with-precision precision & exprs)
```

<pre class="docstring">Runs body with BigDecimal arithmetic rounded to precision significant
digits: (with-precision 10 (/ 1M 3)), or with a rounding mode,
(with-precision 10 :rounding HALF_DOWN body): one of CEILING, FLOOR,
HALF_UP (the default), HALF_DOWN, HALF_EVEN, UP, DOWN and UNNECESSARY.</pre>

## `with-redefs`

*Macro*

```clojure
(with-redefs bindings & body)
```

<pre class="docstring">Evaluates body with each var named in bindings given the value after
it as its root, visible to every thread; the roots are restored after.</pre>

## `with-redefs-fn`

*Function*

```clojure
(with-redefs-fn binding-map func)
```

<pre class="docstring">Calls func with each var of binding-map given the value it maps to as
its root, visible to every thread; the roots are restored after.</pre>

## `xml-seq`

*Function*

```clojure
(xml-seq root)
```

<pre class="docstring">A tree seq of the xml elements of root, as clojure.xml parses them.</pre>

## `zero?`

*Function*

```clojure
(zero? x)
```

<pre class="docstring">Whether the number x is zero.</pre>

## `zipmap`

*Function*

```clojure
(zipmap keys vals)
```

<pre class="docstring">A map of each key to the value at the same position, up to the shorter.</pre>

