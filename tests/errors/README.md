# Error snapshots

Each `NAME.clrs` here fails on purpose. What it writes to stderr, on both
engines, must be `NAME.stderr` exactly: the wording, place, source and trace
of Clorus's own errors (docs/design/ERRORS.md). Whether Clojure fails the
same way is checked by the other tests; the text is Clorus's.

After changing an error on purpose, accept the new output with

    tests/run_all_tests.sh --bless-errors

and review the diff of the `.stderr` files like any other change.
