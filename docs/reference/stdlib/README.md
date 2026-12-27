# Standard library

The namespaces Clorus provides, each with its public functions, macros
and vars: how each is called and its docstring, as `doc` shows it. These
pages are generated from the docstrings, by
[`scripts/docs/stdlib-reference`](../../../scripts/docs/stdlib-reference/src/main.clrs).

| Namespace | |
|---|---|
| [`clojure.core`](clojure-core.md) | The core of the language: the functions and macros every namespace refers. |
| [`clojure.core.async`](clojure-core-async.md) | Channels, their buffers, go blocks that park instead of holding a thread, and the functions over them, as core.async's. |
| [`clojure.core.protocols`](clojure-core-protocols.md) | The protocols clojure.datafy calls, Datafiable and Navigable, extended by type or by metadata. |
| [`clojure.data`](clojure-data.md) | Non-core data functions. |
| [`clojure.datafy`](clojure-datafy.md) | Values as data, and navigating that data: datafy and nav. |
| [`clojure.edn`](clojure-edn.md) | Reading edn, Clojure's data notation without its code. |
| [`clojure.java.io`](clojure-java-io.md) | Files, and the readers and writers of them. |
| [`clojure.math`](clojure-math.md) | Clojure wrapper functions for java.lang.Math static methods. |
| [`clojure.pprint`](clojure-pprint.md) | A Pretty Printer for Clojure |
| [`clojure.repl`](clojure-repl.md) | Tools for the REPL: the documentation and source of what is loaded, the names in a namespace, and searches across all of them. |
| [`clojure.set`](clojure-set.md) | Set operations such as union/intersection. |
| [`clojure.string`](clojure-string.md) | Functions on strings. |
| [`clojure.template`](clojure-template.md) | An expression as a template of symbols, filled in with values. |
| [`clojure.test`](clojure-test.md) | Unit tests: deftest, is, are, testing, fixtures and run-tests. |
| [`clojure.walk`](clojure-walk.md) | This file defines a generic tree walker for Clojure data structures. |
| [`clorus.compat.jvm`](clorus-compat-jvm.md) | The JVM's classes as Clojure code uses them, without a JVM: each static method or field, constructor and exception class Clorus has -- Java's Math, StringBuilder, BigDecimal and the rest, and Clojure's own Var and MapEntry -- is a function or value here, implemented in Rust. |
| [`clorus.error`](clorus-error.md) | The kind of error an error is, as a keyword, for code that reports or dispatches on errors. |
| [`clorus.http`](clorus-http.md) | A small HTTP/1.1 server with Ring's contract: a handler is a function of a request map to a response map. |
| [`clorus.net`](clorus-net.md) | TCP sockets: a server socket to accept connections on, and connected sockets to read and write text on. |
| [`rust`](rust.md) | Rust interop's forms besides calls (see docs/RUST_INTEROP.md). |
