#!/usr/bin/env python3
"""Check Clorus's Math functions against the error bounds Java gives them.

Each function runs on Clorus over fixed inputs, and each result is compared
with the exact value, computed by mpmath at 300 bits: it must be within the
bound Java's Math documents for that function (1 ulp for most, 2 for atan2,
2.5 for sinh, cosh and tanh; sqrt correctly rounded, IEEEremainder exact,
pow exact on integers whose power is a double). A result Java defines as
NaN (asin 2, log -1) must be NaN. Any result outside its bound fails.

Then, if a Clojure launcher (clj or clojure) is installed, the same inputs
run on Clojure and the results that differ from the JVM's Math are counted
per function. That report never fails: Java lets Math give any result
within its bound, so a JVM's last digit depends on the JVM and processor.

Finite inputs only: Java's exactly specified cases (zeros, NaN, infinities)
are tests/language/test-math-reproducible.clrs's.

Needs mpmath (pip install mpmath). See README.md.
"""
import json
import math
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
from fractions import Fraction
from pathlib import Path

try:
    import mpmath
except ImportError:
    sys.exit("tests/math/check_accuracy.py needs mpmath: pip install mpmath")

ROOT = Path(__file__).resolve().parents[2]
CLORUS_BIN = str(Path(os.environ.get("CLORUS_BIN", ROOT / "target" / "release" / "clorus")).resolve())
mpmath.mp.prec = 300

UNARY = ["sin", "cos", "tan", "asin", "acos", "atan", "sinh", "cosh", "tanh",
         "exp", "expm1", "log", "log10", "log1p", "cbrt", "sqrt"]
BINARY = ["atan2", "pow", "hypot", "IEEEremainder"]
FUNCTIONS = UNARY + BINARY

# Java's documented bound for each, in ulps; 0.5 is correctly rounded.
BOUND = {name: 1.0 for name in FUNCTIONS}
BOUND.update({"atan2": 2.0, "sinh": 2.5, "cosh": 2.5, "tanh": 2.5, "sqrt": 0.5, "IEEEremainder": 0.0})


def cbrt(x):
    return mpmath.cbrt(x) if x >= 0 else -mpmath.cbrt(-x)


EXACT = {
    "sin": mpmath.sin, "cos": mpmath.cos, "tan": mpmath.tan,
    "asin": mpmath.asin, "acos": mpmath.acos, "atan": mpmath.atan,
    "sinh": mpmath.sinh, "cosh": mpmath.cosh, "tanh": mpmath.tanh,
    "exp": mpmath.exp, "expm1": mpmath.expm1, "log": mpmath.log,
    "log10": mpmath.log10, "log1p": mpmath.log1p, "cbrt": cbrt,
    "sqrt": mpmath.sqrt, "atan2": mpmath.atan2, "pow": mpmath.power,
    "hypot": mpmath.hypot,
}


def inputs():
    """Fixed pairs (x, y) of finite doubles; y is the binary functions'."""
    rng = random.Random(7)
    xs = ([rng.uniform(-10, 10) for _ in range(1500)]
          + [rng.uniform(-1, 1) for _ in range(500)]
          + [10 ** rng.uniform(-300, 300) * rng.choice([1, -1]) for _ in range(500)]
          + [rng.uniform(0, 1e-5) for _ in range(300)]
          + [0.5, 2.0, 1e-300, 1e300, math.pi, math.pi / 2, 0.49999999999999994,
             2.5, -2.5, 709.0, -744.0, 22.0, 1e22, 1e-310])
    pairs = [(x, rng.uniform(-10, 10)) for x in xs]
    # Integer powers, which Java requires exact when the power is a double.
    pairs += [(float(a), float(b)) for a in range(-12, 13) for b in range(0, 25)]
    return pairs


def expression(name, x, y):
    return f"(Math/{name} {x})" if name in UNARY else f"(Math/{name} {x} {y})"


def program(path):
    """The source that prints each function's results, one input a line."""
    calls = " ".join(expression(name, "x", "y") for name in FUNCTIONS)
    return (
        "(require '[clojure.string :as str])\n"
        f"(doseq [line (str/split-lines (slurp {json.dumps(path)}))]\n"
        "  (let [[x y] (map #(Double/parseDouble %) (str/split line #\" \"))]\n"
        f"    (println (str/join \" \" (map pr-str [{calls}])))))\n"
    )


def run(command, cwd, env=None):
    p = subprocess.run(command, capture_output=True, text=True, cwd=cwd, env=env)
    if p.returncode != 0:
        sys.exit(f"{command[0]} failed:\n{p.stdout}\n{p.stderr}")
    return p.stdout


def parse(text):
    return {"##NaN": math.nan, "##Inf": math.inf, "##-Inf": -math.inf}.get(text) or float(text)


def results(output, count):
    rows = [line.split(" ") for line in output.splitlines() if re.match(r"^[-#0-9]", line)]
    if len(rows) != count:
        sys.exit(f"expected {count} result lines, got {len(rows)}:\n{output[:2000]}")
    return rows


def ulps_from_exact(result, exact):
    """How far result is from exact, in ulps of the double nearest exact."""
    nearest = float(exact)
    if math.isinf(nearest) or math.isinf(result):
        # Past the largest double: the bound allows the largest double or
        # infinity, of the exact value's sign.
        same_sign = math.copysign(1, result) == math.copysign(1, nearest)
        return 0.0 if same_sign and abs(result) >= sys.float_info.max else math.inf
    return float(abs(mpmath.mpf(result) - exact) / math.ulp(nearest))


def check(name, x, y, result):
    """The error of result in ulps (0 if exact), or None if it breaks Java's rules."""
    if name == "IEEEremainder":
        n = round(Fraction(x) / Fraction(y)) if y != 0 else None
        exact = math.nan if n is None else float(Fraction(x) - n * Fraction(y))
        return 0.0 if result == exact or (math.isnan(exact) and math.isnan(result)) else None
    if name == "pow" and x == int(x) and y == int(y) and y >= 0:
        power = Fraction(int(x)) ** int(y)
        if abs(power) <= sys.float_info.max and Fraction(float(power)) == power:
            return 0.0 if result == float(power) else None
    exact = EXACT[name](*((x,) if name in UNARY else (x, y)))
    if isinstance(exact, mpmath.mpc):
        if exact.imag != 0:
            return 0.0 if math.isnan(result) else None
        exact = exact.real
    if math.isnan(result):
        return None
    error = ulps_from_exact(result, exact)
    return error if error <= BOUND[name] else None


def main():
    pairs = inputs()
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "inputs.txt"
        path.write_text("".join(f"{x!r} {y!r}\n" for x, y in pairs))
        source = program(str(path))
        clorus_file = Path(tmp) / "math_results.clrs"
        clorus_file.write_text(source)
        env = dict(os.environ, CLORUS_ENTRY_FILE=str(clorus_file))
        env.setdefault("CLORUS_HOME", str(ROOT))
        clorus = results(run([CLORUS_BIN, "-q", "run"], ROOT / "tests", env), len(pairs))

        launcher = next((c for c in ("clj", "clojure") if shutil.which(c)), None)
        jvm = None
        if launcher:
            clojure_file = Path(tmp) / "math_results.clj"
            clojure_file.write_text(source)
            command = [launcher, "-M", str(clojure_file)] if launcher == "clj" else [launcher, str(clojure_file)]
            jvm = results(run(command, tmp), len(pairs))

    failures = []
    worst = {name: 0.0 for name in FUNCTIONS}
    for i, (x, y) in enumerate(pairs):
        for j, name in enumerate(FUNCTIONS):
            result = parse(clorus[i][j])
            error = check(name, x, y, result)
            if error is None:
                failures.append(f"  {expression(name, repr(x), repr(y))} = {clorus[i][j]}")
            else:
                worst[name] = max(worst[name], error)

    print(f"Math accuracy: {len(pairs)} inputs, against values exact to 300 bits")
    print(f"  {'function':<15}{'worst ulps':>11}{'Java allows':>13}" + (f"{'differs from JVM Math':>24}" if jvm else ""))
    for j, name in enumerate(FUNCTIONS):
        row = f"  {name:<15}{worst[name]:>11.3f}{BOUND[name]:>13}"
        if jvm:
            differ = sum(1 for i in range(len(pairs)) if clorus[i][j] != jvm[i][j])
            row += f"{differ:>15} of {len(pairs)}"
        print(row)
    if jvm is None:
        print("  (no Clojure launcher: the comparison with JVM Math is skipped)")
    else:
        print("  A difference from JVM Math is within both results' bounds: reported, never failed.")
    if failures:
        print(f"\n{len(failures)} results outside Java's bounds:")
        print("\n".join(failures[:50]))
        sys.exit(1)
    print("All within Java's bounds.")


if __name__ == "__main__":
    main()
