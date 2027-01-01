/// Abstract Syntax Tree definitions for Clorus
/// Represents Clojure-like S-expressions

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Expr {
    /// Long integers: 42, -100, 1000000
    Long(i64),

    /// Double floating-point: 3.14, 1e6, -2.5
    Double(f64),
    /// A BigInt or ratio literal, as its canonical printed text (`12N`,
    /// `1/2`).
    BigNum(String),

    /// Strings: "hello world"
    String(String),
    /// A regex literal, `#"pattern"`: a pattern, compiled where it is read
    /// as Clojure's reader does, and itself as quoted data.
    Regex(String),
    /// A literal of a default data reader, `#uuid "…"` or `#inst "…"`: its
    /// text, checked when read, is read into the value where it is
    /// evaluated, and the literal is itself as quoted data.
    Tagged { tag: String, text: String },
    /// A form that does not compile, found while it was rewritten (a
    /// malformed `(.method)`, `reify` or `extend-protocol`): compiling it
    /// is the compile error `message`, at `pos`.
    Error { message: String, pos: crate::pos::Pos },

    /// Characters: \a, \newline, \u03bb
    Char(char),

    /// Symbols: +, defn, my-var (used for variable references and operators)
    Symbol(String),

    /// Keywords: :name, :type
    Keyword(String),

    /// Boolean values: true, false
    Bool(bool),

    /// Nil value
    Nil,

    /// Lists: (+ 1 2), (defn foo [] 42); in code, a call of what its
    /// first item evaluates to (`((:f m) 1)`). With where it is in its
    /// source, for errors.
    List(Vec<Expr>, crate::pos::Pos),

    /// Vectors: [1 2 3]
    Vector(Vec<Expr>),

    /// Maps: {:name "Alice" :age 30}
    Map(Vec<(Expr, Expr)>),

    /// Sets: #{1 2 3}
    Set(Vec<Expr>),

    /// Let bindings: (let [x 10 y 20] (+ x y))
    /// bindings are pairs of (pattern, value), body is the expression to evaluate
    /// Supports destructuring: (let [[a b c] [1 2 3]] ...)
    Let {
        bindings: Vec<(Pattern, Box<Expr>)>,
        body: Box<Expr>,
    },

    /// `(letfn [(f [x] ...) (g ([] ...) ([y] ...))] body)`: local functions,
    /// each of one or more arities, that see each other (and themselves) by
    /// name. A named `(fn name ...)` is `(letfn [(name ...)] name)`.
    Letfn {
        bindings: Vec<(String, Vec<FunctionArity>)>,
        body: Box<Expr>,
    },

    /// Global definition: (def x 10) or (def ^:dynamic *x* 10)
    /// Supports metadata: ^:dynamic, ^:private, ^{:doc "..."}, etc.
    Def {
        name: String,
        /// None for `(def name)`, which interns the var and leaves its
        /// value as it is: unbound when the var is new.
        value: Option<Box<Expr>>,
        /// Metadata map - e.g., {:dynamic true, :doc "Output stream"}
        /// Parsed from ^:dynamic or ^{:key val}
        metadata: Option<Vec<(Expr, Expr)>>,
    },

    /// Function definition: (defn add [x y] (+ x y))
    /// Supports variadic functions: (defn sum [x & rest] ...)
    /// Supports destructuring: (defn process [[a b] c] ...)
    Defn {
        name: String,
        params: Vec<Pattern>,
        rest_param: Option<String>, // Parameter after &, collects remaining args
        body: Box<Expr>,
        metadata: Option<Vec<(Expr, Expr)>>,
        hints: Hints,
    },

    /// Multi-arity function definition: (defn greet ([] "Hi") ([name] (str "Hi " name)))
    /// Each arity is (params, rest_param, body)
    DefnMulti {
        name: String,
        arities: Vec<FunctionArity>,
        metadata: Option<Vec<(Expr, Expr)>>,
    },

    /// Forward declaration: (declare foo bar baz)
    /// Declares function names that will be defined later, enabling forward references
    /// Example: (declare helper) (defn main [] (helper 42)) (defn helper [x] (+ x 1))
    Declare {
        names: Vec<String>,
    },

    /// Anonymous function: (fn [x y] (+ x y))
    /// Creates a lambda that can be stored in variables or passed as argument
    /// Supports variadic functions: (fn [x & rest] ...)
    /// Supports destructuring: (fn [[a b] c] ...)
    Fn {
        params: Vec<Pattern>,
        rest_param: Option<String>, // Parameter after &, collects remaining args
        body: Box<Expr>,
        hints: Hints,
    },

    /// Multi-arity anonymous function: (fn ([] 0) ([x] x) ([x y] (+ x y)))
    FnMulti {
        arities: Vec<FunctionArity>,
    },

    /// Function call: (add 1 2)
    /// This is distinguished from List during semantic analysis
    Call {
        func: String,
        args: Vec<Expr>,
        /// Where the call is in its source, for errors.
        pos: crate::pos::Pos,
    },

    /// If expression: (if condition then-expr else-expr)
    If {
        condition: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
    },

    /// Do expression: (do expr1 expr2 expr3 ...)
    /// Evaluates multiple expressions in sequence, returns value of last expression
    Do {
        exprs: Vec<Expr>,
    },

    /// Quote: (quote x) or 'x
    /// Prevents evaluation and returns the expression as data
    /// Example: 'x returns the symbol x, '(1 2 3) returns a list [1 2 3]
    Quote {
        expr: Box<Expr>,
    },

    /// A form read with metadata (`^:flag [1]`) in quoted data, and only
    /// there: the form as data, its metadata the map given.
    QuotedMeta {
        expr: Box<Expr>,
        metadata: Vec<(Expr, Expr)>,
    },

    /// Deref: @my-atom or (deref my-atom)
    /// Dereferences an atom/ref to get its current value
    /// Example: @counter => current value of counter atom
    Deref {
        expr: Box<Expr>,
    },

    /// `^doubles (f)`, `(let [^longs a ...])`: an expression with a type
    /// hint the compiler uses (an array of longs or doubles, see
    /// `array_hint`; or, on a `let` or `loop` local's value, a primitive
    /// type, see `is_primitive_type`). Its value is `expr`'s; the hint tells
    /// the compiler what it is, as Clojure's `:tag` metadata on a form does.
    Hinted {
        tag: String,
        expr: Box<Expr>,
    },

    /// Var reference: (var x) or #'x
    /// Returns the Var object itself (not its value)
    /// Example: #'*out* => #<Var *out*>, not the value
    /// Used for alter-var-root, var metadata access
    Var {
        name: String,
    },

    /// Binding expression: (binding [*var1* val1 *var2* val2] body)
    /// Temporarily rebinds dynamic vars for the duration of body
    /// Thread-local, automatically restored on exit
    Binding {
        bindings: Vec<(String, Box<Expr>)>,  // var name -> new value
        body: Box<Expr>,
    },

    /// Assignment expression: (set! target value)
    /// Updates a local binding or var and returns the assigned value.
    SetBang {
        target: String,
        value: Box<Expr>,
    },

    /// Use/import statement: (use rust.fs) or (use rust.fs [read write])
    Use {
        module: String,        // e.g., "rust.fs"
        imports: Vec<String>,  // Specific imports, empty = import all
    },

    /// Namespace declaration: (ns my.app.core (:require [lib :as l]) (:rust [egui :as gui]))
    Ns {
        name: String,                  // e.g., "my.app.core"
        requires: Vec<RequireSpec>,    // (:require clauses)
        rust_imports: Vec<RustImport>, // (:rust clauses)
    },

    /// Require statement: (require '[my.lib :as lib :refer [func1 func2]])
    Require {
        specs: Vec<RequireSpec>,
    },

    /// Loop expression: (loop [x 0 y 10] (if (< x y) (recur (+ x 1) y) x))
    /// Creates a recursion point with bindings, can be jumped to with recur
    /// Supports destructuring: (loop [[a b] [1 2]] ...)
    Loop {
        bindings: Vec<(Pattern, Box<Expr>)>,
        body: Box<Expr>,
    },

    /// Recur expression: (recur new-x new-y)
    /// Jumps back to the nearest loop (or function start) with new binding values
    /// Must be in tail position
    Recur {
        args: Vec<Expr>,
    },

    /// Macro definition: (defmacro when [test & body] `(if ~test (do ~@body) nil))
    /// Defines a compile-time transformation that operates on code
    Defmacro {
        name: String,
        params: Vec<String>,
        rest_param: Option<String>,
        body: Box<Expr>,
    },

    /// Record type definition: (defrecord Person [name age email])
    /// Creates a named data structure with fields
    /// Generates constructor function ->RecordName and map->RecordName
    /// Defrecord: Immutable record type with fields
    /// (defrecord Person [name age email])
    /// Creates a constructor: (->Person "Alice" 30 "alice@example.com")
    /// Supports keyword field access: (:name person-instance)
    /// Supports assoc/dissoc operations
    /// Can also have inline protocol implementations like deftype
    Defrecord {
        name: String,                           // Record type name, e.g., "Person"
        fields: Vec<String>,                    // Field names, e.g., ["name", "age", "email"]
        /// Each field's type hint (`^double x`), as `fields` are ordered.
        field_hints: Vec<Option<String>>,
        protocols: Vec<(String, Vec<ProtocolMethodImpl>)>, // Inline protocol implementations (optional)
    },

    /// Deftype: Type with fields and inline protocol implementations
    /// (deftype Button [props state]
    ///   IComponent
    ///   (render [this ctx] ...)
    ///   (layout [this bounds] ...))
    /// Like defrecord but allows implementing protocols inline
    Deftype {
        name: String,                           // Type name, e.g., "Button"
        fields: Vec<String>,                    // Field names, e.g., ["props", "state"]
        /// Each field's type hint (`^double x`), as `fields` are ordered.
        field_hints: Vec<Option<String>>,
        protocols: Vec<(String, Vec<ProtocolMethodImpl>)>,  // (protocol_name, methods)
    },

    /// Protocol definition: (defprotocol Drawable (draw [this]) (bounds [this]))
    /// Defines a set of polymorphic methods that types can implement
    /// Methods are abstract - only signatures, no implementations
    Defprotocol {
        name: String,                      // Protocol name, e.g., "Drawable"
        /// The protocol's docstring, its var's `:doc`.
        doc: Option<String>,
        methods: Vec<ProtocolMethod>,      // Method signatures
        /// `:extend-via-metadata true`: a value's metadata may implement
        /// a method, under its symbol (`ns/method`).
        via_metadata: bool,
    },

    /// Extend a type to implement a protocol
    /// (extend-type Point Drawable (draw [this] ...) (bounds [this] ...))
    ExtendType {
        type_name: String,                 // Type being extended, e.g., "Point"
        protocol_name: String,             // Protocol being implemented, e.g., "Drawable"
        methods: Vec<ProtocolMethodImpl>,  // Method implementations
    },

    /// Multimethod definition: (defmulti area :type)
    /// Defines a polymorphic function that dispatches based on a dispatch function
    /// The dispatch function is called with the arguments to determine which method to invoke
    Defmulti {
        name: String,          // Multimethod name, e.g., "area"
        dispatch_fn: Box<Expr>, // Dispatch function, e.g., :type or (fn [x] (:type x))
        /// `:default` and `:hierarchy` options, as written.
        options: Vec<(String, Expr)>,
        metadata: Option<Vec<(Expr, Expr)>>,
    },

    /// Method implementation for a multimethod:
    /// (defmethod area :circle [shape] ...) or with several arities.
    Defmethod {
        name: String,              // Multimethod name, e.g., "area"
        dispatch_value: Box<Expr>, // Dispatch value, e.g., :circle
        /// The method, an `Fn` or `FnMulti`.
        method: Box<Expr>,
    },

    /// Try/Catch/Finally: (try body (catch type var handler) (finally cleanup))
    /// Exception handling with optional catch clauses and finally block
    Try {
        body: Box<Expr>,
        catch_clauses: Vec<CatchClause>,
        finally_block: Option<Box<Expr>>,
    },

    /// Throw: (throw exception-value)
    /// Throws an exception/error
    Throw {
        expr: Box<Expr>,
        /// Where the `throw` is in its source, for the exception's trace.
        pos: crate::pos::Pos,
    },
}

/// Specification for requiring a module
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RequireSpec {
    pub module: String,            // e.g., "my.lib.math"
    pub alias: Option<String>,     // :as math
    pub refer: Vec<String>,        // :refer [sin cos]
    pub refer_all: bool,           // :refer :all
    pub rename: Vec<(String, String)>, // :rename {old new}
}

impl RequireSpec {
    /// The names this spec refers, as `(local, source)`: each `:refer`red
    /// var by its own name, unless `:rename` gives it another, as Clojure's
    /// refer renames (`:refer [a] :rename {a b}` refers `b` only), and
    /// each renamed one.
    pub fn referred_names(&self) -> Vec<(&str, &str)> {
        let renamed = |name: &String| self.rename.iter().any(|(source, _)| source == name);
        self.refer
            .iter()
            .filter(|name| !renamed(name))
            .map(|name| (name.as_str(), name.as_str()))
            .chain(self.rename.iter().map(|(source, local)| (local.as_str(), source.as_str())))
            .collect()
    }
}

/// Specification for importing a Rust FFI library
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RustImport {
    pub library: String,           // e.g., "egui-hello"
    pub alias: Option<String>,     // :as gui
    /// `:only [a b]`: the only names callable through the import, as Rust
    /// names them; None, any.
    #[serde(default)]
    pub only: Option<Vec<String>>,
    /// `:rename {a b}`: names (as Rust names them) the program calls by
    /// another, as Clojure's `:rename` of a require.
    #[serde(default)]
    pub rename: Vec<(String, String)>,
}

/// Single arity of a multi-arity function
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FunctionArity {
    pub params: Vec<Pattern>,
    pub rest_param: Option<String>,
    pub body: Box<Expr>,
    pub hints: Hints,
}

/// A function arity's type hints, as Clojure reads them: a tag on each
/// fixed parameter (`^long x`) and one on the parameter vector, which is
/// the return's (`^double [x]`). `long` and `double` make primitive
/// parameters and returns; other tags are kept and not checked.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Hints {
    /// One per fixed parameter, in order (empty when none is hinted).
    pub params: Vec<Option<String>>,
    pub ret: Option<String>,
}

/// The primitive type a type hint names, as Clojure compiles hints:
/// `long` or `double`; any other hint is about an object's class.
pub fn primitive_hint(tag: &str) -> Option<&'static str> {
    match tag {
        "long" => Some("long"),
        "double" => Some("double"),
        _ => None,
    }
}

impl Expr {
    /// `self` placed at `pos`: a call with no position of its own takes it
    /// (one the compiler rewrote from the call written there).
    pub fn at(self, pos: crate::pos::Pos) -> Expr {
        match self {
            Expr::Call { func, args, pos: own } => Expr::Call { func, args, pos: own.or(pos) },
            other => other,
        }
    }
}

/// Whether a type hint names one of Java's primitive types, which Clojure
/// refuses on a local whose initial value is already primitive.
pub fn is_primitive_type(tag: &str) -> bool {
    matches!(tag, "long" | "double" | "int" | "float" | "short" | "byte" | "char" | "boolean")
}

/// Whether a type hint can only name a Rust type (`^"Vec<i64>"`, `^&str`,
/// `^i64`, `^geo::Point`): one Clojure never writes, so the compiler keeps
/// it on the expression for a Rust call to pass the value as.
pub fn rust_type_hint(tag: &str) -> bool {
    const PRIMITIVES: &[&str] =
        &["i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64"];
    PRIMITIVES.contains(&tag) || tag.contains(['<', '&', '[', '(']) || tag.contains("::")
}

/// The element type of the array a type hint names, when the compiler
/// reads and writes its elements in place: `longs` or `doubles`.
/// The tag the parser gives a `loop` marked `^:simd` (its form's
/// metadata): the compiler asks LLVM to vectorize it where that keeps its
/// meaning. Its floating-point and memory semantics are unchanged.
pub const SIMD_LOOP: &str = "clorus.simd-loop";

/// The tag of a loop marked `^{:simd true :reassoc true}`: as `SIMD_LOOP`,
/// and its floating-point `+`, `-` and `*` may also be regrouped (LLVM's
/// `reassoc`, no other fast-math flag), so a reduction can be computed in
/// several lanes at once.
pub const SIMD_REASSOC_LOOP: &str = "clorus.simd-loop.reassoc";

/// Whether `tag` marks a SIMD loop, and whether it may regroup.
pub fn simd_loop(tag: &str) -> Option<bool> {
    match tag {
        SIMD_LOOP => Some(false),
        SIMD_REASSOC_LOOP => Some(true),
        _ => None,
    }
}

pub fn array_hint(tag: &str) -> Option<&'static str> {
    match tag {
        "longs" => Some("long"),
        "doubles" => Some("double"),
        "ints" => Some("int"),
        "floats" => Some("float"),
        _ => None,
    }
}

impl Hints {
    /// The tag of fixed parameter `index`.
    pub fn param(&self, index: usize) -> Option<&str> {
        self.params.get(index).and_then(Option::as_deref)
    }
}

/// Single catch clause in a try expression
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CatchClause {
    pub exception_type: String,          // The class it catches
    pub binding: String,                 // Variable name to bind exception to
    pub handler: Box<Expr>,              // Handler expression
}

/// Protocol method signature
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProtocolMethod {
    pub name: String,              // Method name, e.g., "draw"
    /// The parameter count of each arity declared, `this` included:
    /// `(m [this] [this x])` is `[1, 2]`.
    pub arities: Vec<usize>,
    pub docstring: Option<String>, // Optional documentation
    /// The metadata on its name (`^{:added "1.3"}`), its var's.
    #[serde(default)]
    pub metadata: Vec<(Expr, Expr)>,
}

/// Protocol method implementation
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProtocolMethodImpl {
    pub name: String,              // Method name, e.g., "draw"
    pub params: Vec<Pattern>,      // Parameters with destructuring support
    pub body: Box<Expr>,           // Implementation body
    /// The type of its value, when a hint on its name says it:
    /// `(^Div render [this] ...)`.
    #[serde(default)]
    pub returns: Option<String>,
}

/// Destructuring patterns for let bindings and function parameters.
/// Read by `destructure::pattern_from_form`; lowered to symbol bindings by
/// `destructure::lower` before code generation.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Pattern {
    /// Simple binding: x
    Symbol(String),

    /// Vector destructuring: [a b & rest :as all]. The rest binding may
    /// itself be a pattern: [a & [b c]] or [a & {:keys [k]}].
    Vector {
        elements: Vec<Pattern>,
        rest: Option<Box<Pattern>>,
        as_binding: Option<String>,
    },

    /// Map destructuring: {:keys [x] :strs [y] :syms [z] w :w :or {x 0} :as m}.
    /// `:keys`, `:strs` and `:syms` are read into (local, key) bindings.
    Map {
        /// (binding pattern, key expression), in source order
        bindings: Vec<(Pattern, Expr)>,
        /// `:or` defaults, by local name
        defaults: Vec<(String, Expr)>,
        /// `:as` binding for the whole map
        as_binding: Option<String>,
    },

}

impl Expr {
    pub fn is_atom(&self) -> bool {
        matches!(
            self,
            Expr::Long(_)
                | Expr::Double(_)
                | Expr::BigNum(_)
                | Expr::String(_)
                | Expr::Regex(_)
                | Expr::Tagged { .. }
                | Expr::Error { .. }
                | Expr::Char(_)
                | Expr::Symbol(_)
                | Expr::Keyword(_)
                | Expr::Bool(_)
                | Expr::Nil
        )
    }

    /// The expressions directly inside this one that are evaluated as code,
    /// in source order. Quoted data has none.
    pub fn children(&self) -> Vec<&Expr> {
        fn arity_bodies(arities: &[FunctionArity]) -> impl Iterator<Item = &Expr> {
            arities.iter().map(|arity| arity.body.as_ref())
        }
        fn method_bodies(methods: &[ProtocolMethodImpl]) -> impl Iterator<Item = &Expr> {
            methods.iter().map(|method| method.body.as_ref())
        }
        match self {
            Expr::Long(_)
            | Expr::Double(_)
            | Expr::BigNum(_)
            | Expr::String(_)
            | Expr::Regex(_)
            | Expr::Tagged { .. }
            | Expr::Error { .. }
            | Expr::Char(_)
            | Expr::Symbol(_)
            | Expr::Keyword(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Quote { .. }
            | Expr::QuotedMeta { .. }
            | Expr::Var { .. }
            | Expr::Declare { .. }
            | Expr::Use { .. }
            | Expr::Ns { .. }
            | Expr::Require { .. }
            | Expr::Defprotocol { .. } => Vec::new(),
            Expr::List(items, ..) | Expr::Vector(items) | Expr::Set(items) => items.iter().collect(),
            Expr::Map(entries) => entries.iter().flat_map(|(k, v)| [k, v]).collect(),
            Expr::Let { bindings, body } | Expr::Loop { bindings, body } => {
                bindings.iter().map(|(_, init)| init.as_ref()).chain([body.as_ref()]).collect()
            }
            Expr::Letfn { bindings, body } => bindings
                .iter()
                .flat_map(|(_, arities)| arity_bodies(arities))
                .chain([body.as_ref()])
                .collect(),
            Expr::Def { value, .. } => value.iter().map(|v| &**v).collect(),
            Expr::Defn { body, .. } | Expr::Fn { body, .. } | Expr::Defmacro { body, .. } => vec![body],
            Expr::DefnMulti { arities, .. } | Expr::FnMulti { arities } => arity_bodies(arities).collect(),
            Expr::Call { args, .. } | Expr::Recur { args } => args.iter().collect(),
            Expr::If { condition, then_branch, else_branch } => vec![condition, then_branch, else_branch],
            Expr::Do { exprs } => exprs.iter().collect(),
            Expr::Deref { expr }
            | Expr::Hinted { expr, .. }
            | Expr::Throw { expr, .. } => vec![expr],
            Expr::Binding { bindings, body } => {
                bindings.iter().map(|(_, value)| value.as_ref()).chain([body.as_ref()]).collect()
            }
            Expr::SetBang { value, .. } => vec![value],
            Expr::Defrecord { protocols, .. } | Expr::Deftype { protocols, .. } => {
                protocols.iter().flat_map(|(_, methods)| method_bodies(methods)).collect()
            }
            Expr::ExtendType { methods, .. } => method_bodies(methods).collect(),
            Expr::Defmulti { dispatch_fn, options, .. } => {
                [dispatch_fn.as_ref()].into_iter().chain(options.iter().map(|(_, value)| value)).collect()
            }
            Expr::Defmethod { dispatch_value, method, .. } => vec![dispatch_value, method],
            Expr::Try { body, catch_clauses, finally_block } => [body.as_ref()]
                .into_iter()
                .chain(catch_clauses.iter().map(|clause| clause.handler.as_ref()))
                .chain(finally_block.as_deref())
                .collect(),
        }
    }

    /// Whether this expression, or one inside it, assigns `name` with `set!`.
    pub fn assigns(&self, name: &str) -> bool {
        matches!(self, Expr::SetBang { target, .. } if target == name)
            || self.children().into_iter().any(|child| child.assigns(name))
    }
}

/// The metadata key `defn` and `defmacro` give their parameter lists
/// under, as the text of the list Clojure's `:arglists` is: the var keeps
/// the text and reads it only when its metadata is asked for, so defining
/// a function builds no data for it.
pub const ARGLISTS_TEXT: &str = "clorus.core/arglists-text";
