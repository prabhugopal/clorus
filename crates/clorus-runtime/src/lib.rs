//! Clorus Runtime Library
//!
//! Provides persistent data structures with reference counting for the Clorus language.
//! Designed to be called from LLVM-generated code.
//!
//! # Calling convention
//!
//! Compiled code calls the `clorus_*` exports through the C ABI. An export
//! that reads through a pointer is an `unsafe fn`, and its `# Safety` section
//! says what the caller must guarantee, in these terms:
//!
//! - A *live value* is a `*mut Value` the runtime made that has not been
//!   released for the last time, or a long held in the pointer itself (see
//!   [`value::is_immediate`]). Nil is a value like any other: null is not
//!   nil, and an argument may be null only where its export says so.
//! - Value arguments are *borrowed*: the export does not release them, and
//!   retains what it keeps. The caller still owns its reference afterwards.
//!   An export that *takes* an argument says so; the caller's reference to
//!   it is then the export's, and the caller must not release it.
//! - A returned value is *owned*: the caller releases it once. An error is
//!   returned the same way, as an exception value.
//!
//! Reference counts are atomic and mutable state (atoms, refs, transients)
//! is guarded, so a live value may be used from any thread. A Rust value a
//! bridge holds that is not `Send` is dropped on the thread that made it.

pub mod value;
pub mod list;
pub(crate) mod lock;
pub mod range;
pub mod chunk;
pub mod native_seq;
pub mod dispatch_cache;
pub mod vector;
pub mod map;
pub mod record;
pub(crate) mod blocks;
pub mod set;
pub mod atom;
pub mod keyword;
pub mod symbol;
pub mod collections;
pub mod string;
pub mod ref_type;
pub mod transaction;
pub mod agent;
pub mod thread_pool;
pub mod channel;
pub mod classes; // class?, supers, bases
pub mod go_block;
pub mod parking;
pub mod function;
pub mod io;
mod rc_debug;  // Reference-count debugging, only with the `debug-rc` feature
pub mod var;  // Var support for dynamic bindings
pub mod arithmetic;  // Type-aware arithmetic operations
pub mod bignum;
pub mod decimal;
pub mod stack; // BigInt and Ratio
pub mod protocols;  // Protocol dispatch for deftype/defrecord
pub mod hash;  // Structural hashing helpers
pub mod net;  // TCP socket primitives
pub mod file;   // Files: clojure.java.io/file
pub mod host;   // Host objects: a matcher, a file, ...
pub mod bridge; // The Rust bridge: the table bridge libraries convert values through
pub mod regex;  // Regular expression values: re-pattern, re-find, ...
pub mod text;  // clojure.string operations
pub mod namespace;  // Namespaces at run time: resolve, ns-publics, *ns*
pub mod format;  // format, as Java's Formatter
pub mod error;  // errors' kinds and messages, and what a catch catches
pub mod forms;  // reader forms as values and back: macros, read-string
pub mod input;   // readers: *in*, read-line, with-in-str
pub mod reference; // validators and watches of atoms, refs, agents and vars
pub mod monitor;  // locking
pub mod printer; // pr and print: print settings and print-method
pub mod method;  // (.method target args): type methods and host methods
pub mod instant; // UUIDs and instants: #uuid, #inst, random-uuid, inst-ms
pub mod read;   // read-string and clojure.edn
pub mod sources; // where source files are: clojure.repl/source
pub mod eval;   // eval and load-string: the compiler, when the program has it
pub mod diagnostic;  // errors as shown: message, place, source, notes, help
pub mod trace;  // where an exception passed, and the report of an uncaught one
pub mod writer;  // *out* and *err*: where printing goes
pub mod order;  // compare, as Clojure's
pub mod tree;  // the persistent search tree under sorted maps and sets
pub mod transient;  // transient vectors, maps and sets
pub mod array;  // Java-style arrays, primitive elements unboxed
mod interfaces;  // Clojure's collection interfaces, as traits, and RT's operations on them
pub mod deferred;  // delay, promise, future, volatile!
pub mod string_methods;  // (.indexOf s "x"): String's methods on strings
pub mod buffer;          // (rust/buffer :float n): elements Rust owns, lent to Rust calls
pub mod string_builder;  // (StringBuilder.): a string built in place
pub mod statics;  // Character/isDigit, Integer/parseInt, ...: java.lang statics
pub mod math;  // Math and clojure.math: Java's Math functions
pub mod system;  // System/getenv, System/getProperty, System/exit
pub(crate) mod once;  // Run-once cached thunks (lazy seqs, delays)
pub(crate) mod lazy_seq;  // Native lazy sequence realization cell (not public surface yet)
pub(crate) mod seq_node;  // General immutable sequence step for lazy tails
pub(crate) mod vector_seq;  // O(1) sequence cursor over immutable vectors
pub mod keep_alive;  // Retains every extern "C" fn for JIT hosts -- see build.rs

// Re-export main types
pub use value::{Value, ValueTag};
pub use list::PersistentList;
pub use vector::PersistentVector;
pub use map::ClorusHashMap;
pub use set::ClorusHashSet;
pub use atom::ClorusAtom;

/// Exported wrapper for 3-arity get-in semantics.
///
/// # Safety
///
/// `map_val`, `keys` and `not_found` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_map_get_in_or(
    map_val: *mut Value,
    keys: *mut Value,
    not_found: *mut Value,
) -> *mut Value {
    unsafe { collections::map_ops::clorus_map_get_in_or(map_val, keys, not_found) }
}
