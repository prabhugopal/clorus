# clojure.test

Unit tests: deftest, is, are, testing, fixtures and run-tests.

## `*initial-report-counters*`

*Dynamic var*

## `*load-tests*`

*Dynamic var*

<pre class="docstring">When false, deftest, with-test and set-test define no tests.</pre>

## `*report-counters*`

*Dynamic var*

## `*report-place*`

*Dynamic var*

<pre class="docstring">Where the assertion being checked is, {:file :line}, for :fail and
:error reports; `is` and `are` bind it.</pre>

## `*stack-trace-depth*`

*Dynamic var*

<pre class="docstring">Clojure's limit on stack trace lines; Clorus shows errors its own way.</pre>

## `*test-out*`

*Dynamic var*

## `*testing-contexts*`

*Dynamic var*

## `*testing-vars*`

*Dynamic var*

## `are`

*Macro*

```clojure
(are argv expr & args)
```

<pre class="docstring">Checks expr, as is does, for each group of (count argv) args bound to
argv: (are [x y] (= x y) 2 (+ 1 1) 4 (* 2 2)).</pre>

## `assert-any`

*Function*

```clojure
(assert-any msg form)
```

<pre class="docstring">The code that checks form, any expression: it reports its value.</pre>

## `assert-expr`

*Var*

<pre class="docstring">The code that checks form, by the symbol it starts with. Extend it for
assertions of your own, as thrown? is.</pre>

## `assert-predicate`

*Function*

```clojure
(assert-predicate msg form)
```

<pre class="docstring">The code that checks form, a call of a function: it reports what the
function returned for the arguments' values.</pre>

## `compose-fixtures`

*Function*

```clojure
(compose-fixtures f1 f2)
```

<pre class="docstring">The fixture that is f1 around f2.</pre>

## `default-fixture`

*Function*

```clojure
(default-fixture f)
```

<pre class="docstring">The fixture that runs the tests as they are.</pre>

## `deftest`

*Macro*

```clojure
(deftest name & body)
```

<pre class="docstring">Defines a test, a function of no arguments named name that runs body:
calling it runs the test (as test-var does), and test-ns and run-tests
run every test of a namespace.</pre>

## `deftest-`

*Macro*

```clojure
(deftest- name & body)
```

<pre class="docstring">deftest, private.</pre>

## `do-report`

*Function*

```clojure
(do-report m)
```

<pre class="docstring">Reports m, with where its assertion is when it is a :fail or :error.</pre>

## `function?`

*Function*

```clojure
(function? x)
```

<pre class="docstring">Does x (a form) name a function, not a macro, where it is expanded?</pre>

## `get-possibly-unbound-var`

*Function*

```clojure
(get-possibly-unbound-var v)
```

<pre class="docstring">The value of v, or nil when it is unbound.</pre>

## `inc-report-counter`

*Function*

```clojure
(inc-report-counter name)
```

<pre class="docstring">Counts one more of name in *report-counters*, when a run counts.</pre>

## `is`

*Macro*

```clojure
(is form)
(is form msg)
```

<pre class="docstring">Checks form and reports whether it holds, with msg when given: a call
of a function reports what it returned for its arguments' values,
(thrown? c body) that body throws an exception c catches, and
(thrown-with-msg? c re body) that its message matches re. Returns form's
value.</pre>

## `join-fixtures`

*Function*

```clojure
(join-fixtures fixtures)
```

<pre class="docstring">The fixture that is fixtures, the first outermost.</pre>

## `report`

*Var*

<pre class="docstring">Reports m, by its :type. Extend it to report another way.</pre>

## `run-all-tests`

*Function*

```clojure
(run-all-tests)
(run-all-tests re)
```

<pre class="docstring">Runs the tests of every namespace, or of those whose name re matches.</pre>

## `run-test`

*Macro*

```clojure
(run-test test-symbol)
```

<pre class="docstring">Runs the test test-symbol names, as run-test-var does.</pre>

## `run-test-var`

*Function*

```clojure
(run-test-var v)
```

<pre class="docstring">Runs the test of v, with its namespace's fixtures, reports the summary
and returns it.</pre>

## `run-tests`

*Function*

```clojure
(run-tests)
(run-tests & namespaces)
```

<pre class="docstring">Runs the tests of the namespaces (*ns* when none), reports the summary
and returns it: {:test :pass :fail :error :type :summary}.</pre>

## `set-test`

*Macro*

```clojure
(set-test name & body)
```

<pre class="docstring">Makes body the test of the var name names.</pre>

## `successful?`

*Function*

```clojure
(successful? summary)
```

<pre class="docstring">Did the run whose summary this is have no failures and no errors?</pre>

## `test-all-vars`

*Function*

```clojure
(test-all-vars ns)
```

<pre class="docstring">Runs every test of the namespace ns, in the order they are defined.</pre>

## `test-ns`

*Function*

```clojure
(test-ns ns)
```

<pre class="docstring">Runs the tests of the namespace ns (its test-ns-hook when it has one)
and returns the counts: {:test :pass :fail :error}.</pre>

## `test-var`

*Function*

```clojure
(test-var v)
```

<pre class="docstring">Runs the test of v, if it has one, reporting an exception it throws
outside any assertion as an :error.</pre>

## `test-vars`

*Function*

```clojure
(test-vars vars)
```

<pre class="docstring">Runs the tests of vars, grouped by namespace, with each namespace's
fixtures.</pre>

## `testing`

*Macro*

```clojure
(testing string & body)
```

<pre class="docstring">Runs body with string as the context of the assertions in it, shown
with any that fails.</pre>

## `testing-contexts-str`

*Function*

```clojure
(testing-contexts-str)
```

<pre class="docstring">The testing contexts, outermost first, as one string.</pre>

## `testing-vars-str`

*Function*

```clojure
(testing-vars-str m)
```

<pre class="docstring">The names of the vars being tested, and where m's assertion is: as the
FAIL and ERROR lines show them.</pre>

## `try-expr`

*Macro*

```clojure
(try-expr msg form)
```

<pre class="docstring">Checks form, reporting an exception it throws as an :error.</pre>

## `use-fixtures`

*Var*

<pre class="docstring">Wraps the tests of *ns* in fixtures: :once ones around all of them,
:each ones around each. A fixture is a function of the function that
runs the tests, which it calls.</pre>

## `with-test`

*Macro*

```clojure
(with-test definition & body)
```

<pre class="docstring">Defines definition (a def or defn) with body as its test.</pre>

## `with-test-out`

*Macro*

```clojure
(with-test-out & body)
```

<pre class="docstring">Runs body with *out* bound to *test-out*.</pre>

