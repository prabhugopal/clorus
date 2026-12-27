# Math accuracy

`check_accuracy.py` runs `Math`'s transcendental functions on Clorus over
about 3,400 fixed inputs and compares each result with the exact value,
computed by [mpmath](https://mpmath.org) at 300 bits. Each must be within
the error Java documents for its `Math` function: an ulp for most, 2 for
`atan2`, 2.5 for `sinh`, `cosh` and `tanh`; `sqrt` correctly rounded,
`IEEEremainder` exact, `pow` exact on integers whose power is a double. A
result Java defines as NaN must be NaN. Any other result fails the check.

If a Clojure launcher (`clj` or `clojure`) is installed, the same inputs
also run on Clojure, and the table counts the results that differ from the
JVM's `Math`. Those are reported, never failed: Java lets `Math` give any
result within its bound, so a JVM's last digit depends on the JVM and the
processor, and Clorus's (Rust's `libm` crate) on neither.

The other two math checks are in the suite, on both engines:
`tests/language/test-math-reproducible.clrs` checks that every function
gives the same results bit for bit on each platform CI runs, and the
cases Java specifies exactly (signed zeros, NaN, infinities, `round`'s
ties, `pow`'s special cases).

## Run

```bash
python3 -m venv ~/.venvs/clorus-math
~/.venvs/clorus-math/bin/pip install mpmath
CLORUS_BIN=target/release/clorus ~/.venvs/clorus-math/bin/python tests/math/check_accuracy.py
```
