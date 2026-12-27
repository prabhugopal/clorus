# Clorus tests

```bash
./tests/run_all_tests.sh                    # the suite, on both engines
cargo test --workspace --release            # Rust unit tests
python3 tests/parity/run_core_parity.py     # against JVM Clojure (needs `clojure`)
python3 tests/math/check_accuracy.py        # Math against Java's bounds (needs `mpmath`)
```

What each folder holds, how to write a test, the runner's settings and how
to bless snapshots: [docs/guides/TESTING.md](../docs/guides/TESTING.md).
