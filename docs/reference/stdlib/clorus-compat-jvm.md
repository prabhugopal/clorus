# clorus.compat.jvm

The JVM's classes as Clojure code uses them, without a JVM: each static
method or field, constructor and exception class Clorus has -- Java's
Math, StringBuilder, BigDecimal and the rest, and Clojure's own Var and
MapEntry -- is a function or value here, implemented in Rust. Programs
do not name this namespace: the compiler reads (Math/floor x) as
(clorus.compat.jvm/Math-floor x), RoundingMode/HALF_UP as
clorus.compat.jvm/RoundingMode-HALF_UP and (StringBuilder.) as
(clorus.compat.jvm/new-StringBuilder), so a static method can also be
passed as a value, as Clojure 1.12's method values are. A member Clorus
does not have is an error naming it.

## `BigDecimal-ONE`

*Var*

## `BigDecimal-TEN`

*Var*

## `BigDecimal-TWO`

*Var*

## `BigDecimal-ZERO`

*Var*

## `BigDecimal-valueOf`

*Function*

```clojure
(BigDecimal-valueOf x)
(BigDecimal-valueOf unscaled scale)
```

<pre class="docstring">BigDecimal.valueOf: a long exactly, a double as its shortest decimal,
or (valueOf unscaled scale).</pre>

## `Boolean-parseBoolean`

*Function*

```clojure
(Boolean-parseBoolean s)
```

## `Boolean-valueOf`

*Function*

```clojure
(Boolean-valueOf x)
```

## `Character-digit`

*Function*

```clojure
(Character-digit c radix)
```

## `Character-forDigit`

*Function*

```clojure
(Character-forDigit d radix)
```

## `Character-getNumericValue`

*Function*

```clojure
(Character-getNumericValue c)
```

## `Character-isAlphabetic`

*Function*

```clojure
(Character-isAlphabetic c)
```

## `Character-isDigit`

*Function*

```clojure
(Character-isDigit c)
```

## `Character-isISOControl`

*Function*

```clojure
(Character-isISOControl c)
```

## `Character-isLetter`

*Function*

```clojure
(Character-isLetter c)
```

## `Character-isLetterOrDigit`

*Function*

```clojure
(Character-isLetterOrDigit c)
```

## `Character-isLowerCase`

*Function*

```clojure
(Character-isLowerCase c)
```

## `Character-isSpaceChar`

*Function*

```clojure
(Character-isSpaceChar c)
```

## `Character-isUpperCase`

*Function*

```clojure
(Character-isUpperCase c)
```

## `Character-isWhitespace`

*Function*

```clojure
(Character-isWhitespace c)
```

## `Character-toLowerCase`

*Function*

```clojure
(Character-toLowerCase c)
```

## `Character-toString`

*Function*

```clojure
(Character-toString c)
```

## `Character-toUpperCase`

*Function*

```clojure
(Character-toUpperCase c)
```

## `Character-valueOf`

*Function*

```clojure
(Character-valueOf c)
```

## `Double-isFinite`

*Function*

```clojure
(Double-isFinite d)
```

## `Double-isInfinite`

*Function*

```clojure
(Double-isInfinite d)
```

## `Double-isNaN`

*Function*

```clojure
(Double-isNaN d)
```

## `Double-parseDouble`

*Function*

```clojure
(Double-parseDouble s)
```

## `Double-toString`

*Function*

```clojure
(Double-toString d)
```

## `Double-valueOf`

*Function*

```clojure
(Double-valueOf x)
```

## `Integer-parseInt`

*Function*

```clojure
(Integer-parseInt s)
(Integer-parseInt s radix)
```

## `Integer-toBinaryString`

*Function*

```clojure
(Integer-toBinaryString n)
```

## `Integer-toHexString`

*Function*

```clojure
(Integer-toHexString n)
```

## `Integer-toOctalString`

*Function*

```clojure
(Integer-toOctalString n)
```

## `Integer-toString`

*Function*

```clojure
(Integer-toString n)
(Integer-toString n radix)
```

## `Integer-valueOf`

*Function*

```clojure
(Integer-valueOf x)
(Integer-valueOf s radix)
```

## `Long-parseLong`

*Function*

```clojure
(Long-parseLong s)
(Long-parseLong s radix)
```

## `Long-toBinaryString`

*Function*

```clojure
(Long-toBinaryString n)
```

## `Long-toHexString`

*Function*

```clojure
(Long-toHexString n)
```

## `Long-toOctalString`

*Function*

```clojure
(Long-toOctalString n)
```

## `Long-toString`

*Function*

```clojure
(Long-toString n)
(Long-toString n radix)
```

## `Long-valueOf`

*Function*

```clojure
(Long-valueOf x)
(Long-valueOf s radix)
```

## `MapEntry-create`

*Function*

```clojure
(MapEntry-create k v)
```

<pre class="docstring">MapEntry/create: the map entry of key k and value v, as a map's seq
gives them.</pre>

## `Math-IEEEremainder`

*Function*

```clojure
(Math-IEEEremainder a b)
```

## `Math-abs`

*Function*

```clojure
(Math-abs a)
```

## `Math-acos`

*Function*

```clojure
(Math-acos a)
```

## `Math-addExact`

*Function*

```clojure
(Math-addExact x y)
```

## `Math-asin`

*Function*

```clojure
(Math-asin a)
```

## `Math-atan`

*Function*

```clojure
(Math-atan a)
```

## `Math-atan2`

*Function*

```clojure
(Math-atan2 y x)
```

## `Math-cbrt`

*Function*

```clojure
(Math-cbrt a)
```

## `Math-ceil`

*Function*

```clojure
(Math-ceil a)
```

## `Math-copySign`

*Function*

```clojure
(Math-copySign m s)
```

## `Math-cos`

*Function*

```clojure
(Math-cos a)
```

## `Math-cosh`

*Function*

```clojure
(Math-cosh a)
```

## `Math-decrementExact`

*Function*

```clojure
(Math-decrementExact a)
```

## `Math-exp`

*Function*

```clojure
(Math-exp a)
```

## `Math-expm1`

*Function*

```clojure
(Math-expm1 a)
```

## `Math-floor`

*Function*

```clojure
(Math-floor a)
```

## `Math-floorDiv`

*Function*

```clojure
(Math-floorDiv x y)
```

## `Math-floorMod`

*Function*

```clojure
(Math-floorMod x y)
```

## `Math-getExponent`

*Function*

```clojure
(Math-getExponent a)
```

## `Math-hypot`

*Function*

```clojure
(Math-hypot x y)
```

## `Math-incrementExact`

*Function*

```clojure
(Math-incrementExact a)
```

## `Math-log`

*Function*

```clojure
(Math-log a)
```

## `Math-log10`

*Function*

```clojure
(Math-log10 a)
```

## `Math-log1p`

*Function*

```clojure
(Math-log1p a)
```

## `Math-max`

*Function*

```clojure
(Math-max a b)
```

<pre class="docstring">The greater of a and b, as Java's Math.max: of integers, as longs; else
as doubles, NaN if either is NaN and 0.0 greater than -0.0.</pre>

## `Math-min`

*Function*

```clojure
(Math-min a b)
```

<pre class="docstring">The lesser of a and b, as Java's Math.min: of integers, as longs; else
as doubles, NaN if either is NaN and -0.0 less than 0.0.</pre>

## `Math-multiplyExact`

*Function*

```clojure
(Math-multiplyExact x y)
```

## `Math-negateExact`

*Function*

```clojure
(Math-negateExact a)
```

## `Math-nextAfter`

*Function*

```clojure
(Math-nextAfter a b)
```

## `Math-nextDown`

*Function*

```clojure
(Math-nextDown a)
```

## `Math-nextUp`

*Function*

```clojure
(Math-nextUp a)
```

## `Math-pow`

*Function*

```clojure
(Math-pow a b)
```

## `Math-random`

*Function*

```clojure
(Math-random)
```

## `Math-rint`

*Function*

```clojure
(Math-rint a)
```

## `Math-round`

*Function*

```clojure
(Math-round a)
```

## `Math-scalb`

*Function*

```clojure
(Math-scalb d n)
```

## `Math-signum`

*Function*

```clojure
(Math-signum a)
```

## `Math-sin`

*Function*

```clojure
(Math-sin a)
```

## `Math-sinh`

*Function*

```clojure
(Math-sinh a)
```

## `Math-sqrt`

*Function*

```clojure
(Math-sqrt a)
```

## `Math-subtractExact`

*Function*

```clojure
(Math-subtractExact x y)
```

## `Math-tan`

*Function*

```clojure
(Math-tan a)
```

## `Math-tanh`

*Function*

```clojure
(Math-tanh a)
```

## `Math-toDegrees`

*Function*

```clojure
(Math-toDegrees a)
```

## `Math-toRadians`

*Function*

```clojure
(Math-toRadians a)
```

## `Math-ulp`

*Function*

```clojure
(Math-ulp a)
```

## `MathContext-DECIMAL128`

*Var*

## `MathContext-DECIMAL32`

*Var*

## `MathContext-DECIMAL64`

*Var*

## `MathContext-UNLIMITED`

*Var*

## `RoundingMode-CEILING`

*Var*

## `RoundingMode-DOWN`

*Var*

## `RoundingMode-FLOOR`

*Var*

## `RoundingMode-HALF_DOWN`

*Var*

## `RoundingMode-HALF_EVEN`

*Var*

## `RoundingMode-HALF_UP`

*Var*

## `RoundingMode-UNNECESSARY`

*Var*

## `RoundingMode-UP`

*Var*

## `RoundingMode-valueOf`

*Function*

```clojure
(RoundingMode-valueOf name)
```

<pre class="docstring">The rounding mode named name, as RoundingMode.valueOf.</pre>

## `String-format`

*Function*

```clojure
(String-format fmt & args)
```

## `String-join`

*Function*

```clojure
(String-join sep coll)
```

<pre class="docstring">(String/join sep coll): the strings of coll, sep between them, as Java's
String.join: a nil among them is "null", and anything but a string (or
another text, a StringBuilder) is refused, as are a nil sep and a coll that
is not a collection.</pre>

## `String-valueOf`

*Function*

```clojure
(String-valueOf x)
```

## `System-currentTimeMillis`

*Function*

```clojure
(System-currentTimeMillis)
```

<pre class="docstring">(System/currentTimeMillis): milliseconds since the Unix epoch.</pre>

## `System-exit`

*Function*

```clojure
(System-exit status)
```

## `System-getProperty`

*Function*

```clojure
(System-getProperty key)
(System-getProperty key default)
```

## `System-getenv`

*Function*

```clojure
(System-getenv)
(System-getenv name)
```

## `System-identityHashCode`

*Function*

```clojure
(System-identityHashCode x)
```

## `System-lineSeparator`

*Function*

```clojure
(System-lineSeparator)
```

## `System-nanoTime`

*Function*

```clojure
(System-nanoTime)
```

<pre class="docstring">(System/nanoTime): a nanosecond clock, for measuring elapsed time.</pre>

## `Thread-sleep`

*Function*

```clojure
(Thread-sleep ms)
```

<pre class="docstring">(Thread/sleep ms): this thread waits ms milliseconds.</pre>

## `Var-getThreadBindings`

*Function*

```clojure
(Var-getThreadBindings)
```

<pre class="docstring">Var/getThreadBindings: get-thread-bindings, as clojure.lang.Var's.</pre>

## `Var-popThreadBindings`

*Function*

```clojure
(Var-popThreadBindings)
```

<pre class="docstring">Var/popThreadBindings: pop-thread-bindings, as clojure.lang.Var's.</pre>

## `Var-pushThreadBindings`

*Function*

```clojure
(Var-pushThreadBindings bindings)
```

<pre class="docstring">Var/pushThreadBindings: push-thread-bindings, as clojure.lang.Var's.</pre>

## `new-BigDecimal`

*Function*

```clojure
(new-BigDecimal x)
(new-BigDecimal unscaled scale)
```

<pre class="docstring">(BigDecimal. x): a string read as a decimal number, an integer exactly,
a double as its exact binary value (where bigdec gives its shortest
decimal); (BigDecimal. unscaled scale): unscaled × 10^-scale.</pre>

## `new-BufferedReader`

*Function*

```clojure
(new-BufferedReader r)
(new-BufferedReader r size)
```

<pre class="docstring">(BufferedReader. r): a reader reading through the reader r; closing it
closes r. A size, as Java's second argument, changes nothing here.</pre>

## `new-File`

*Function*

```clojure
(new-File path)
(new-File parent child)
```

<pre class="docstring">(File. path) and (File. parent child), as Java's: the file path names,
and the file child names inside parent (a file, a path, or nil for
none).</pre>

## `new-MathContext`

*Function*

```clojure
(new-MathContext precision)
(new-MathContext precision rounding)
```

<pre class="docstring">(MathContext. precision) and (MathContext. precision rounding-mode): a
precision in significant digits (0 is unlimited) and how to round to it,
HALF_UP by default.</pre>

## `new-Object`

*Function*

```clojure
(new-Object)
```

<pre class="docstring">(Object.): a value with an identity of its own and nothing else, as a
lock for locking.</pre>

## `new-PushbackReader`

*Function*

```clojure
(new-PushbackReader r)
(new-PushbackReader r size)
```

<pre class="docstring">(PushbackReader. r): a reader reading through the reader r, as
clojure.edn/read and read take; closing it closes r.</pre>

## `new-String`

*Function*

```clojure
(new-String)
(new-String x)
(new-String bytes charset)
(new-String x offset n)
(new-String bytes offset n charset)
```

<pre class="docstring">(String.), (String. s), (String. bytes), (String. chars) and the forms
taking where to start, how many and a charset, as Java's: the text s
is; the text the bytes of a byte array are, decoded as UTF-8 unless
charset names ISO-8859-1 or US-ASCII (bytes that are no text decode as
U+FFFD); the text of a char array's chars.</pre>

## `new-StringBuilder`

*Function*

```clojure
(new-StringBuilder)
(new-StringBuilder init)
```

<pre class="docstring">(StringBuilder.), (StringBuilder. capacity) or (StringBuilder. text): a
string built in place by .append, .insert, .reverse and the rest; str of
it is the text.</pre>

## `new-StringReader`

*Function*

```clojure
(new-StringReader s)
```

<pre class="docstring">(StringReader. s): a reader of the string s.</pre>

## `new-StringWriter`

*Function*

```clojure
(new-StringWriter)
```

<pre class="docstring">(StringWriter.): a writer collecting what is written to it; str of it is
the text.</pre>

## `new-exception`

*Function*

```clojure
(new-exception class)
(new-exception class x)
(new-exception class msg x)
(new-exception class msg data cause)
```

<pre class="docstring">(Class. ...) for an exception class, as Java's constructors: (Class.),
(Class. message), (Class. cause), whose message is (str cause), and
(Class. message cause). ExceptionInfo's are ex-info's.</pre>

