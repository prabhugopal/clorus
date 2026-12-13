# Clorus Documentation

This repo now uses a canonical-doc model with **one human source of truth** and
**one machine source of truth** for status:

- Human canonical status: [generated/PARITY_STATUS.md](generated/PARITY_STATUS.md)
- Machine canonical status: [generated/STATUS.json](generated/STATUS.json)

Everything else is either:

- a derived view from those generated files, or
- narrative/reference documentation.

Top-level reference docs:

- [Language](LANGUAGE.md)
- [Compiler & Architecture](COMPILER_ARCHITECTURE.md)
- [Rust Interop](RUST_INTEROP.md)
- [Production Plan](PRODUCTION_PLAN.md)
- [Generated Coverage Summary](generated/COVERAGE_SUMMARY.md) — derived view

Proposed future architecture:

- [Native Interop Specification](design/NATIVE_INTEROP_SPEC.md) — explicit,
  generated, in-process Rust bridge design (proposed; not a current-status
  document)
- [Foundation, Parity, and Execution Specification](design/FOUNDATION_PARITY_EXECUTION_SPEC.md)
  — proposed language/runtime/stdlib/JIT-AOT/core.async strategy

Further reading lives in `design/` (architecture and decisions), `guides/`
(how-to), and `reference/` (language spec). Superseded and historical notes
were removed; git history keeps them.

## Regeneration

```bash
python3 scripts/docs/build_status.py
```

## Website

MkDocs config is defined at `mkdocs.yml`.
