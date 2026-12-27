# stdlib-reference

Writes the standard library's reference, [`docs/reference/stdlib`](../../../docs/reference/stdlib/README.md):
a page for each namespace the stdlib defines, of its docstring and each
public var's usage and docstring, and an index of them. The docs site
shows them under Reference.

The pages are generated: change a docstring, then run this from here and
commit what it writes:

```sh
clorus run -- ../../../stdlib ../../../docs/reference/stdlib
```

CI runs it too, and fails when the pages are not what the docstrings
generate.
