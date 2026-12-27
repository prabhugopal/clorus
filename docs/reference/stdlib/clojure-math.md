# clojure.math

Clojure wrapper functions for java.lang.Math static methods.

Function calls are inlined for performance, and type hinted for primitive
long or double parameters where appropriate. In general, Math static methods
are only included if there is a primitive equivalent in Math.

## `E`

*Var*

<pre class="docstring">Constant for e, the base for natural logarithms.</pre>

## `IEEE-remainder`

*Function*

```clojure
(IEEE-remainder dividend divisor)
```

<pre class="docstring">Returns the remainder per IEEE 754 such that remainder = dividend - divisor * n where n is the integer closest to the exact value of dividend / divisor.</pre>

## `PI`

*Var*

<pre class="docstring">Constant for pi, the ratio of the circumference of a circle to its diameter.</pre>

## `acos`

*Function*

```clojure
(acos a)
```

<pre class="docstring">Returns the arc cosine of a, in the range 0.0 to pi.</pre>

## `add-exact`

*Function*

```clojure
(add-exact x y)
```

<pre class="docstring">Returns the sum of x and y, throws ArithmeticException on overflow.</pre>

## `asin`

*Function*

```clojure
(asin a)
```

<pre class="docstring">Returns the arc sine of an angle, in the range -pi/2 to pi/2.</pre>

## `atan`

*Function*

```clojure
(atan a)
```

<pre class="docstring">Returns the arc tangent of a, in the range of -pi/2 to pi/2.</pre>

## `atan2`

*Function*

```clojure
(atan2 y x)
```

<pre class="docstring">Returns the angle theta from the conversion of rectangular coordinates (x, y) to polar coordinates (r, theta).</pre>

## `cbrt`

*Function*

```clojure
(cbrt a)
```

<pre class="docstring">Returns the cube root of a.</pre>

## `ceil`

*Function*

```clojure
(ceil a)
```

<pre class="docstring">Returns the smallest double greater than or equal to a, and equal to a mathematical integer.</pre>

## `copy-sign`

*Function*

```clojure
(copy-sign magnitude sign)
```

<pre class="docstring">Returns a double with the magnitude of the first argument and the sign of the second.</pre>

## `cos`

*Function*

```clojure
(cos a)
```

<pre class="docstring">Returns the cosine of an angle.</pre>

## `cosh`

*Function*

```clojure
(cosh x)
```

<pre class="docstring">Returns the hyperbolic cosine of x, (e^x + e^-x)/2.</pre>

## `decrement-exact`

*Function*

```clojure
(decrement-exact a)
```

<pre class="docstring">Returns a decremented by 1, throws ArithmeticException on overflow.</pre>

## `exp`

*Function*

```clojure
(exp a)
```

<pre class="docstring">Returns Euler's number e raised to the power of a.</pre>

## `expm1`

*Function*

```clojure
(expm1 x)
```

<pre class="docstring">Returns e^x - 1. Near 0, expm1(x)+1 is more accurate to e^x than exp(x).</pre>

## `floor`

*Function*

```clojure
(floor a)
```

<pre class="docstring">Returns the largest double less than or equal to a, and equal to a mathematical integer.</pre>

## `floor-div`

*Function*

```clojure
(floor-div x y)
```

<pre class="docstring">Integer division that rounds to negative infinity (as opposed to zero).</pre>

## `floor-mod`

*Function*

```clojure
(floor-mod x y)
```

<pre class="docstring">Integer modulus x - (floorDiv(x, y) * y). Sign matches y and is in the range -|y| &lt; r &lt; |y|.</pre>

## `get-exponent`

*Function*

```clojure
(get-exponent d)
```

<pre class="docstring">Returns the exponent of d.</pre>

## `hypot`

*Function*

```clojure
(hypot x y)
```

<pre class="docstring">Returns sqrt(x^2 + y^2) without intermediate underflow or overflow.</pre>

## `increment-exact`

*Function*

```clojure
(increment-exact a)
```

<pre class="docstring">Returns a incremented by 1, throws ArithmeticException on overflow.</pre>

## `log`

*Function*

```clojure
(log a)
```

<pre class="docstring">Returns the natural logarithm (base e) of a.</pre>

## `log10`

*Function*

```clojure
(log10 a)
```

<pre class="docstring">Returns the logarithm (base 10) of a.</pre>

## `log1p`

*Function*

```clojure
(log1p x)
```

<pre class="docstring">Returns ln(1+x). For small values of x, log1p(x) is more accurate than log(1.0+x).</pre>

## `multiply-exact`

*Function*

```clojure
(multiply-exact x y)
```

<pre class="docstring">Returns the product of x and y, throws ArithmeticException on overflow.</pre>

## `negate-exact`

*Function*

```clojure
(negate-exact a)
```

<pre class="docstring">Returns the negation of a, throws ArithmeticException on overflow.</pre>

## `next-after`

*Function*

```clojure
(next-after start direction)
```

<pre class="docstring">Returns the adjacent floating point number to start in the direction of the second argument.</pre>

## `next-down`

*Function*

```clojure
(next-down d)
```

<pre class="docstring">Returns the adjacent double of d in the direction of ##-Inf.</pre>

## `next-up`

*Function*

```clojure
(next-up d)
```

<pre class="docstring">Returns the adjacent double of d in the direction of ##Inf.</pre>

## `pow`

*Function*

```clojure
(pow a b)
```

<pre class="docstring">Returns the value of a raised to the power of b.</pre>

## `random`

*Function*

```clojure
(random)
```

<pre class="docstring">Returns a positive double between 0.0 and 1.0, chosen pseudorandomly with approximately random distribution.</pre>

## `rint`

*Function*

```clojure
(rint a)
```

<pre class="docstring">Returns the double closest to a and equal to a mathematical integer. If two values are equally close, return the even one.</pre>

## `round`

*Function*

```clojure
(round a)
```

<pre class="docstring">Returns the closest long to a. If equally close to two values, return the one closer to ##Inf.</pre>

## `scalb`

*Function*

```clojure
(scalb d scaleFactor)
```

<pre class="docstring">Returns d * 2^scaleFactor, scaling by a factor of 2.</pre>

## `signum`

*Function*

```clojure
(signum d)
```

<pre class="docstring">Returns the signum function of d - zero for zero, 1.0 if &gt;0, -1.0 if &lt;0.</pre>

## `sin`

*Function*

```clojure
(sin a)
```

<pre class="docstring">Returns the sine of an angle.</pre>

## `sinh`

*Function*

```clojure
(sinh x)
```

<pre class="docstring">Returns the hyperbolic sine of x, (e^x - e^-x)/2.</pre>

## `sqrt`

*Function*

```clojure
(sqrt a)
```

<pre class="docstring">Returns the positive square root of a.</pre>

## `subtract-exact`

*Function*

```clojure
(subtract-exact x y)
```

<pre class="docstring">Returns the difference of x and y, throws ArithmeticException on overflow.</pre>

## `tan`

*Function*

```clojure
(tan a)
```

<pre class="docstring">Returns the tangent of an angle.</pre>

## `tanh`

*Function*

```clojure
(tanh x)
```

<pre class="docstring">Returns the hyperbolic tangent of x, sinh(x)/cosh(x).</pre>

## `to-degrees`

*Function*

```clojure
(to-degrees r)
```

<pre class="docstring">Converts an angle in radians to an approximate equivalent angle in degrees.</pre>

## `to-radians`

*Function*

```clojure
(to-radians deg)
```

<pre class="docstring">Converts an angle in degrees to an approximate equivalent angle in radians.</pre>

## `ulp`

*Function*

```clojure
(ulp d)
```

<pre class="docstring">Returns the size of an ulp (unit in last place) for d.</pre>

