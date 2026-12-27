# clojure.string

Functions on strings. Indexes count characters, as subs and count do.

## `blank?`

*Function*

```clojure
(blank? s)
```

<pre class="docstring">True if s is nil, empty, or contains only whitespace.</pre>

## `capitalize`

*Function*

```clojure
(capitalize s)
```

<pre class="docstring">Converts first character of the string to upper-case, all other
characters to lower-case.</pre>

## `ends-with?`

*Function*

```clojure
(ends-with? s substr)
```

<pre class="docstring">True if s ends with substr.</pre>

## `escape`

*Function*

```clojure
(escape s cmap)
```

<pre class="docstring">Return a new string, using cmap to escape each character ch from s as
follows:

If (cmap ch) is nil, append ch to the new string.
If (cmap ch) is non-nil, append (str (cmap ch)) instead.</pre>

## `includes?`

*Function*

```clojure
(includes? s substr)
```

<pre class="docstring">True if s includes substr.</pre>

## `index-of`

*Function*

```clojure
(index-of s value)
(index-of s value from-index)
```

<pre class="docstring">Return index of value (string or char) in s, optionally searching
forward from from-index. Return nil if value not found.</pre>

## `join`

*Function*

```clojure
(join coll)
(join separator coll)
```

<pre class="docstring">Returns a string of all elements in coll, as returned by (seq coll),
separated by an optional separator.</pre>

## `last-index-of`

*Function*

```clojure
(last-index-of s value)
(last-index-of s value from-index)
```

<pre class="docstring">Return last index of value (string or char) in s, optionally searching
backward from from-index. Return nil if value not found.</pre>

## `lower-case`

*Function*

```clojure
(lower-case s)
```

<pre class="docstring">Converts string to all lower-case.</pre>

## `re-quote-replacement`

*Function*

```clojure
(re-quote-replacement replacement)
```

<pre class="docstring">Given a replacement string that you wish to be a literal replacement for a
pattern match in replace or replace-first, do the necessary escaping of
special characters in the replacement.</pre>

## `replace`

*Function*

```clojure
(replace s match replacement)
```

<pre class="docstring">Replaces all instance of match with replacement in s.

match/replacement can be:

string / string
char / char
pattern / (string or function of match).

In a string replacement, $1, $2, ... name the pattern's groups.</pre>

## `replace-first`

*Function*

```clojure
(replace-first s match replacement)
```

<pre class="docstring">Replaces the first instance of match with replacement in s, as replace.</pre>

## `reverse`

*Function*

```clojure
(reverse s)
```

<pre class="docstring">Returns s with its characters reversed.</pre>

## `split`

*Function*

```clojure
(split s re)
(split s re limit)
```

<pre class="docstring">Splits string on a regular expression. Optional argument limit is the
maximum number of parts. Not lazy. Returns vector of the parts. Trailing
empty strings are not returned - pass limit of -1 to return all.</pre>

## `split-lines`

*Function*

```clojure
(split-lines s)
```

<pre class="docstring">Splits s on \n or \r\n. Trailing empty lines are not returned.</pre>

## `starts-with?`

*Function*

```clojure
(starts-with? s substr)
```

<pre class="docstring">True if s starts with substr.</pre>

## `trim`

*Function*

```clojure
(trim s)
```

<pre class="docstring">Removes whitespace from both ends of string.</pre>

## `trim-newline`

*Function*

```clojure
(trim-newline s)
```

<pre class="docstring">Removes all trailing newline \n or return \r characters from string.</pre>

## `triml`

*Function*

```clojure
(triml s)
```

<pre class="docstring">Removes whitespace from the left side of string.</pre>

## `trimr`

*Function*

```clojure
(trimr s)
```

<pre class="docstring">Removes whitespace from the right side of string.</pre>

## `upper-case`

*Function*

```clojure
(upper-case s)
```

<pre class="docstring">Converts string to all upper-case.</pre>

