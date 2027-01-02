//! Primitive locals and arithmetic, as Clojure compiles them.
//!
//! An expression whose type is statically a long, a double or a boolean is
//! compiled to a raw machine value (`i64`, `f64`, `i1`) and boxed only where
//! an object is needed. Locals bound to such values -- by `let`, or by
//! `loop` when every `recur` passes the same type -- hold the raw value.
//! The rules are Clojure's: the operators it inlines (`+`, `-`, `*`, `/`,
//! `inc`, `dec`, the comparisons, `zero?`, `pos?`, `neg?`, `long`,
//! `double`, the `unchecked-` operators) take primitive arguments, long
//! arithmetic throws "long overflow", and a loop local a `recur` passes
//! another type is boxed instead. Results are the same as boxed
//! arithmetic; only the allocations go.
//!
//! The native types grow, with the compute layer (docs/design/COMPUTE.md),
//! into the full list of numeric element types.

use super::*;
use inkwell::intrinsics::Intrinsic;
use inkwell::types::BasicTypeEnum;
use inkwell::values::{BasicValue, BasicValueEnum, FloatValue, IntValue};
use inkwell::FloatPredicate;

/// A native type a value can have unboxed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Prim {
    Long,
    Double,
    Boolean,
}

/// What an array compiled code reads and writes in place holds: its
/// elements' native type. `int` and `float` elements are computed with as
/// a long and a double, widened as Java widens them (a float exactly, by
/// its bits), and narrowed as they are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Elem {
    Long,
    Double,
    Int,
    Float,
}

impl Elem {
    /// The primitive an element is computed with.
    pub(super) fn prim(self) -> Prim {
        match self {
            Elem::Long | Elem::Int => Prim::Long,
            Elem::Double | Elem::Float => Prim::Double,
        }
    }

    /// The runtime's kind of array holding these.
    fn kind(self) -> u64 {
        use clorus_runtime::array::Kind;
        (match self {
            Elem::Long => Kind::Long,
            Elem::Double => Kind::Double,
            Elem::Int => Kind::Int,
            Elem::Float => Kind::Float,
        }) as u64
    }

    /// Bytes in an element, its alignment too.
    fn size(self) -> u32 {
        match self {
            Elem::Long | Elem::Double => 8,
            Elem::Int | Elem::Float => 4,
        }
    }
}

/// As Clojure names the type in its compiler's messages.
impl std::fmt::Display for Prim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Prim::Long => "long",
            Prim::Double => "double",
            Prim::Boolean => "boolean",
        })
    }
}

/// What a form's value is compiled as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Want {
    /// A boxed value.
    Object,
    /// A raw value of this type.
    Prim(Prim),
    /// No value: the form runs for its effects.
    Nothing,
}

/// What an expression's value statically is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ty {
    /// A boxed value of any type.
    Object,
    Prim(Prim),
    /// No value: control leaves (`recur`, `throw`).
    Never,
}

impl Ty {
    /// The type of a value that is either `self` or `other`.
    fn join(self, other: Ty) -> Ty {
        match (self, other) {
            (Ty::Never, ty) | (ty, Ty::Never) => ty,
            (a, b) if a == b => a,
            _ => Ty::Object,
        }
    }

    /// The numeric primitive, if this is one.
    pub(super) fn number(self) -> Option<Prim> {
        match self {
            Ty::Prim(p @ (Prim::Long | Prim::Double)) => Some(p),
            _ => None,
        }
    }
}

/// A local: the slot that holds it and, when it is unboxed, its native
/// type (the slot then holds the raw value). An object local known to be
/// an array of longs or doubles (hinted `^longs`, or bound to one made by
/// `long-array`) has that element type, so `aget`, `aset` and `alength` on
/// it compile to loads and stores. An object local bound by `let` to a
/// value whose kind is known (see `CodeGen::known_kind`) has that kind: a
/// local is never bound again, so it is that kind wherever it is read.
#[derive(Clone, Copy, Debug)]
pub(super) struct Local<'ctx> {
    pub slot: PointerValue<'ctx>,
    pub prim: Option<Prim>,
    pub array: Option<Elem>,
    /// The record or type it is known to be an instance of (see `records`).
    pub record: Option<usize>,
    /// For an array local, its cast done once where it is bound.
    pub view: Option<ArrayView<'ctx>>,
    pub known: Option<super::rust_bridge::Known>,
    /// For a virtual record (see `records`), never built: the index of its
    /// fields' slots in `CodeGen::virtual_fields`.
    pub fields: Option<usize>,
}

impl<'ctx> Local<'ctx> {
    pub(super) fn object(slot: PointerValue<'ctx>) -> Self {
        Local { slot, prim: None, array: None, record: None, view: None, known: None, fields: None }
    }

    pub(super) fn unboxed(slot: PointerValue<'ctx>, prim: Prim) -> Self {
        Local { slot, prim: Some(prim), array: None, record: None, view: None, known: None, fields: None }
    }
}

/// An array local's cast, done once where the local is bound rather than
/// at every `aget` and `aset`: whether its value is an array of its element
/// type and, when it is, the array's elements and length. A use raises the
/// cast error when it was not, as Clojure casts where the array is used.
#[derive(Clone, Copy, Debug)]
pub(super) struct ArrayView<'ctx> {
    /// An `i1`: whether the cast holds.
    pub cast: PointerValue<'ctx>,
    pub data: PointerValue<'ctx>,
    pub len: PointerValue<'ctx>,
    /// Made here and reached only by this thread (see `only_indexed`): its
    /// elements are read and written plainly, as no other thread can race.
    pub private: bool,
}

/// Locals bound inside the expression being analyzed, innermost last, in
/// front of the locals the compiler has bound.
/// Each is a local's name, its native type if unboxed, and the record or
/// type it is known to be an instance of (see `records`).
pub(super) type Scope = Vec<(String, Option<Prim>, Option<usize>)>;

impl<'ctx> CodeGen<'ctx> {
    /// Whether code being compiled here may use primitive values: a raise
    /// needs an exception target, which functions returning a value have.
    pub(super) fn prims_enabled(&self) -> bool {
        self.builder
            .get_insert_block()
            .and_then(|block| block.get_parent())
            .is_some_and(|function| {
                matches!(
                    function.get_type().get_return_type(),
                    Some(BasicTypeEnum::PointerType(_) | BasicTypeEnum::StructType(_))
                )
            })
    }

    /// The static type of `expr` where it is being compiled.
    pub(super) fn ty(&self, expr: &Expr) -> Ty {
        self.infer(expr, &mut Scope::new())
    }

    /// Whether `name` is a local, and its native type if unboxed.
    pub(super) fn local_prim(&self, name: &str, scope: &Scope) -> Option<Option<Prim>> {
        scope
            .iter()
            .rev()
            .find(|(local, ..)| local == name)
            .map(|(_, prim, _)| *prim)
            .or_else(|| self.variables.get(name).map(|local| local.prim))
    }

    /// The `clojure.core` function a call of `func` is, when it is one the
    /// compiler inlines: not shadowed by a local or by a var of the current
    /// namespace.
    pub(super) fn inlined<'f>(&self, func: &'f str, scope: &Scope) -> Option<&'f str> {
        if let Some(name) = func.strip_prefix("clojure.core/") {
            return Some(name);
        }
        if Self::is_qualified_name(func) || self.local_prim(func, scope).is_some() {
            return None;
        }
        let own = Self::mangle_symbol(&self.namespace.current, func);
        let defined_here = own != func && (self.globals.contains_key(&own) || self.functions.contains_key(&own));
        let referred = self
            .namespace
            .imports
            .get(func)
            .is_some_and(|binding| binding.namespace != Self::CORE_NAMESPACE);
        (!defined_here && !referred).then_some(func)
    }

    /// The type of `expr`, with `scope` bound in front of the compiler's
    /// locals.
    pub(super) fn infer(&self, expr: &Expr, scope: &mut Scope) -> Ty {
        match expr {
            Expr::Long(_) => Ty::Prim(Prim::Long),
            Expr::Double(_) => Ty::Prim(Prim::Double),
            Expr::Symbol(name) => match self.local_prim(name, scope) {
                Some(Some(prim)) => Ty::Prim(prim),
                Some(None) => Ty::Object,
                None => match self.constant(name) {
                    Some(value) => self.infer(value, scope),
                    None => Ty::Object,
                },
            },
            Expr::Call { func, args, .. } => match self.inlined(func, scope).map(|op| self.infer_call(op, args, scope)) {
                Some(ty) if ty != Ty::Object => ty,
                _ => self.infer_function_call(func, args, scope),
            },
            Expr::If { then_branch, else_branch, .. } => {
                self.infer(then_branch, scope).join(self.infer(else_branch, scope))
            }
            Expr::Do { exprs } => exprs.last().map_or(Ty::Object, |last| self.infer(last, scope)),
            // A `^:simd` loop is typed as the loop is.
            Expr::Hinted { tag, expr } if clorus_syntax::ast::simd_loop(tag).is_some() => self.infer(expr, scope),
            Expr::Let { bindings, body } => {
                let depth = scope.len();
                for (pattern, init) in bindings {
                    let prim = self.let_local_prim(pattern, init, bindings, body, scope);
                    let record = self.record_of(init, scope);
                    if let Some(name) = Self::pattern_symbol(pattern) {
                        scope.push((name.to_string(), prim, record));
                    }
                }
                let ty = self.infer(body, scope);
                scope.truncate(depth);
                ty
            }
            Expr::Loop { bindings, body } => {
                let prims = self.loop_prims(bindings, body, scope);
                let depth = scope.len();
                for ((pattern, init), prim) in bindings.iter().zip(prims) {
                    let record = self.record_of(init, scope);
                    if let Some(name) = Self::pattern_symbol(pattern) {
                        scope.push((name.to_string(), prim, record));
                    }
                }
                let ty = self.infer(body, scope);
                scope.truncate(depth);
                // A loop whose every path recurs never completes.
                ty
            }
            Expr::Recur { .. } | Expr::Throw { .. } => Ty::Never,
            _ => Ty::Object,
        }
    }

    /// The value of the `^:const` var `name` names, when it is not a local
    /// and its value was known when compiling.
    pub(super) fn constant(&self, name: &str) -> Option<&Expr> {
        if self.variables.contains_key(name) {
            return None;
        }
        self.constants.get(&self.global_name(name))
    }

    /// Note what a `def` of `mangled` makes it: a constant, when it is
    /// `^:const` and `value` is one when compiling, or else not (a var
    /// defined again stops being one).
    pub(super) fn record_constant(&mut self, mangled: &str, value: &Expr, metadata: &Option<Vec<(Expr, Expr)>>) {
        let is_const = metadata.iter().flatten().any(|(key, value)| {
            matches!(key, Expr::Keyword(k) if k == "const") && !matches!(value, Expr::Nil | Expr::Bool(false))
        });
        match is_const.then(|| self.fold_constant(value)).flatten() {
            Some(folded) => self.constants.insert(mangled.to_string(), folded),
            None => self.constants.remove(mangled),
        };
    }

    /// `expr` as a literal, when it is one or is arithmetic on numbers known
    /// when compiling: literals, other constants, `+`, `-`, `*`, `/` of
    /// doubles, `double`. Anything else (a long that overflows, a ratio) is
    /// left to run.
    fn fold_constant(&self, expr: &Expr) -> Option<Expr> {
        match expr {
            Expr::Long(_) | Expr::Double(_) | Expr::String(_) | Expr::Keyword(_) | Expr::Bool(_) | Expr::Nil => {
                Some(expr.clone())
            }
            Expr::Symbol(name) => self.constant(name).cloned(),
            Expr::Call { func, args, .. } => {
                let op = self.inlined(func, &Scope::new())?;
                let values: Vec<Expr> = args.iter().map(|arg| self.fold_constant(arg)).collect::<Option<_>>()?;
                let longs: Option<Vec<i64>> = values.iter().map(|v| if let Expr::Long(n) = v { Some(*n) } else { None }).collect();
                let doubles: Option<Vec<f64>> = values
                    .iter()
                    .map(|v| match v {
                        Expr::Long(n) => Some(*n as f64),
                        Expr::Double(x) => Some(*x),
                        _ => None,
                    })
                    .collect();
                match (op, longs, doubles) {
                    ("double", _, Some(x)) if x.len() == 1 => Some(Expr::Double(x[0])),
                    ("+", Some(n), _) => n.into_iter().try_fold(0, i64::checked_add).map(Expr::Long),
                    ("*", Some(n), _) => n.into_iter().try_fold(1, i64::checked_mul).map(Expr::Long),
                    ("-", Some(n), _) if !n.is_empty() => match n.split_first() {
                        Some((first, [])) => first.checked_neg().map(Expr::Long),
                        Some((first, rest)) => rest.iter().try_fold(*first, |a, b| a.checked_sub(*b)).map(Expr::Long),
                        None => None,
                    },
                    // Doubles are folded left to right, as they are computed.
                    ("+" | "*", None, Some(x)) => {
                        let start = if op == "+" { 0.0 } else { 1.0 };
                        Some(Expr::Double(x.into_iter().fold(start, |a, b| if op == "+" { a + b } else { a * b })))
                    }
                    ("-", None, Some(x)) if !x.is_empty() => match x.split_first() {
                        Some((first, [])) => Some(Expr::Double(-first)),
                        Some((first, rest)) => Some(Expr::Double(rest.iter().fold(*first, |a, b| a - b))),
                        None => None,
                    },
                    ("/", None, Some(x)) if x.len() >= 2 => {
                        Some(Expr::Double(x[1..].iter().fold(x[0], |a, b| a / b)))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn pattern_symbol(pattern: &Pattern) -> Option<&str> {
        match pattern {
            Pattern::Symbol(name) => Some(name),
            _ => None,
        }
    }

    fn infer_call(&self, op: &str, args: &[Expr], scope: &mut Scope) -> Ty {
        // A primitive field of a value known to be a record or type.
        if op == "__clorus_field" {
            return self.record_field(args, scope).map_or(Ty::Object, |(_, _, prim)| Ty::Prim(prim));
        }
        let numbers: Option<Vec<Prim>> = args.iter().map(|arg| self.infer(arg, scope).number()).collect();
        let widest = |prims: &[Prim]| {
            if prims.contains(&Prim::Double) {
                Prim::Double
            } else {
                Prim::Long
            }
        };
        match (op, numbers) {
            ("+" | "-" | "*" | "unchecked-add" | "unchecked-subtract" | "unchecked-multiply", Some(prims))
                if !prims.is_empty() && (op.len() == 1 || prims.len() == 2) =>
            {
                Ty::Prim(widest(&prims))
            }
            ("/", Some(prims)) if !prims.is_empty() && prims.contains(&Prim::Double) => Ty::Prim(Prim::Double),
            ("inc" | "dec" | "unchecked-inc" | "unchecked-dec" | "unchecked-negate", Some(prims)) if prims.len() == 1 => {
                Ty::Prim(prims[0])
            }
            ("<" | ">" | "<=" | ">=" | "==", Some(prims)) if prims.len() == 2 => Ty::Prim(Prim::Boolean),
            // A number against an object compares without boxing, as
            // Clojure's Numbers.lt(long, Object) does: the object's number
            // is read where it is one.
            ("<" | ">" | "<=" | ">=" | "==", None) if self.number_and_object(args, scope) => Ty::Prim(Prim::Boolean),
            ("zero?" | "pos?" | "neg?", None) if args.len() == 1 => Ty::Prim(Prim::Boolean),
            ("=", Some(prims)) if prims.len() == 2 && prims[0] == prims[1] => Ty::Prim(Prim::Boolean),
            ("zero?" | "pos?" | "neg?", Some(prims)) if prims.len() == 1 => Ty::Prim(Prim::Boolean),
            // Integer operations on longs, as Clojure inlines them.
            ("bit-and" | "bit-or" | "bit-xor" | "bit-and-not" | "min" | "max", Some(prims))
                if prims.len() >= 2 && prims.iter().all(|p| *p == Prim::Long) =>
            {
                Ty::Prim(Prim::Long)
            }
            ("bit-shift-left" | "bit-shift-right" | "unsigned-bit-shift-right" | "quot" | "rem" | "mod", Some(prims))
                if prims == [Prim::Long, Prim::Long] =>
            {
                Ty::Prim(Prim::Long)
            }
            ("bit-not", Some(prims)) if prims == [Prim::Long] => Ty::Prim(Prim::Long),
            ("even?" | "odd?", Some(prims)) if prims == [Prim::Long] => Ty::Prim(Prim::Boolean),
            // `min` and `max` of doubles: NaN if any is, as Clojure's.
            ("min" | "max", Some(prims)) if prims.len() >= 2 && prims.iter().all(|p| *p == Prim::Double) => {
                Ty::Prim(Prim::Double)
            }
            // clojure.math's and Math's functions of numbers held unboxed.
            ("__clorus_math1", _) if args.len() == 2 && self.infer(&args[1], scope).number().is_some() => {
                match Self::math_function(&args[0]) {
                    Some("round") => Ty::Prim(Prim::Long),
                    Some(name) if Self::math_index(clorus_runtime::math::UNARY, name).is_some() => Ty::Prim(Prim::Double),
                    _ => Ty::Object,
                }
            }
            ("__clorus_math2", _)
                if args.len() == 3
                    && Self::math_function(&args[0])
                        .is_some_and(|name| Self::math_index(clorus_runtime::math::BINARY, name).is_some())
                    && args[1..].iter().all(|arg| self.infer(arg, scope).number().is_some()) =>
            {
                Ty::Prim(Prim::Double)
            }
            ("long", _) if args.len() == 1 => Ty::Prim(Prim::Long),
            ("double", _) if args.len() == 1 => Ty::Prim(Prim::Double),
            // An array known to hold longs or doubles is read and written
            // in place (see `compile_array_access`).
            ("alength", _) if args.len() == 1 && self.array_local(&args[0], scope).is_some() => Ty::Prim(Prim::Long),
            ("aget", _) if args.len() == 2 => self.array_local(&args[0], scope).map_or(Ty::Object, |e| Ty::Prim(e.prim())),
            ("aset", _) if args.len() == 3 => {
                match (self.array_local(&args[0], scope), self.infer(&args[2], scope).number()) {
                    // A double into an integral array, or a long into a
                    // floating one, is Java's store error, which the
                    // runtime's aset raises.
                    (Some(Elem::Long | Elem::Int), Some(Prim::Double))
                    | (Some(Elem::Double | Elem::Float), Some(Prim::Long))
                    | (None, _)
                    | (_, None) => Ty::Object,
                    // What is stored: a float the double rounds to.
                    (Some(Elem::Float), Some(_)) => Ty::Prim(Prim::Double),
                    (Some(_), Some(value)) => Ty::Prim(value),
                }
            }
            _ => Ty::Object,
        }
    }

    /// The element type an array hint names: `^longs`, `^doubles`,
    /// `^ints`, `^floats`.
    pub(super) fn array_hint(tag: Option<&str>) -> Option<Elem> {
        match tag.and_then(clorus_syntax::ast::array_hint) {
            Some("long") => Some(Elem::Long),
            Some("double") => Some(Elem::Double),
            Some("int") => Some(Elem::Int),
            Some("float") => Some(Elem::Float),
            _ => None,
        }
    }

    /// The element type of the array `expr` is statically: a local known
    /// to be one, or what `long-array`, `double-array`, `int-array`,
    /// `float-array` or their casts (`longs`, ...) return.
    pub(super) fn array_type(&self, expr: &Expr, scope: &Scope) -> Option<Elem> {
        match expr {
            Expr::Symbol(_) => self.array_local(expr, scope),
            Expr::Hinted { tag, .. } => Self::array_hint(Some(tag)),
            Expr::Call { func, args, .. } if !args.is_empty() => match self.inlined(func, scope)? {
                "long-array" | "longs" => Some(Elem::Long),
                "double-array" | "doubles" => Some(Elem::Double),
                "int-array" | "ints" => Some(Elem::Int),
                "float-array" | "floats" => Some(Elem::Float),
                _ => None,
            },
            _ => None,
        }
    }

    /// The kind of the items of the array `expr` is or makes, where the
    /// compiler can tell: as `array_type` says, or integers, of what
    /// `byte-array`, `short-array` and their casts return.
    pub(super) fn array_items(&self, expr: &Expr) -> Option<Prim> {
        if let Some(elem) = self.array_type(expr, &Scope::new()) {
            return Some(elem.prim());
        }
        match expr {
            Expr::Call { func, args, .. } if !args.is_empty() && !self.variables.contains_key(func.as_str()) => {
                match self.inlined(func, &Scope::new())? {
                    "byte-array" | "bytes" | "short-array" | "shorts" => Some(Prim::Long),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether `expr` makes a new array of one of those types: one nothing
    /// else holds yet.
    pub(super) fn makes_array(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Call { func, args, .. } if !args.is_empty() => {
                matches!(
                    self.inlined(func, &Vec::new()),
                    Some("long-array" | "double-array" | "int-array" | "float-array")
                )
            }
            _ => false,
        }
    }

    /// Whether a local `name`, bound to a new array (see `makes_array`)
    /// before `later` bindings and `body`, stays this thread's: used only
    /// as the array `aget`, `aset` or `alength` reads or writes, in forms
    /// that run here, it reaches no other code and so no other thread.
    pub(super) fn private_array(&self, name: &str, later: &[(Pattern, Box<Expr>)], body: &Expr) -> bool {
        let shadowed = |pattern: &Pattern| !matches!(pattern, Pattern::Symbol(s) if s != name && !ARRAY_OPS.contains(&s.as_str()));
        ARRAY_OPS.iter().all(|op| !self.variables.contains_key(*op))
            && later.iter().all(|(pattern, init)| !shadowed(pattern) && only_indexed(name, init))
            && only_indexed(name, body)
    }

    /// The element type of `expr` when it is a local known to be an array
    /// compiled code reads in place (not one `scope` binds anew).
    fn array_local(&self, expr: &Expr, scope: &Scope) -> Option<Elem> {
        let Expr::Symbol(name) = expr else { return None };
        if scope.iter().any(|(local, ..)| local == name) {
            return None;
        }
        self.variables.get(name).and_then(|local| local.array)
    }

    /// Whether `args` are two operands, one a primitive number and the
    /// other an object.
    fn number_and_object(&self, args: &[Expr], scope: &mut Scope) -> bool {
        if args.len() != 2 {
            return false;
        }
        let tys = [self.infer(&args[0], scope), self.infer(&args[1], scope)];
        tys.iter().any(|ty| ty.number().is_some()) && tys.contains(&Ty::Object)
    }

    /// The native type a tag (`^long`, `^double`) makes a parameter or a
    /// return; other tags leave it an object.
    pub(super) fn hinted_prim(tag: Option<&str>) -> Option<Prim> {
        match tag.and_then(clorus_syntax::ast::primitive_hint) {
            Some("long") => Some(Prim::Long),
            Some("double") => Some(Prim::Double),
            _ => None,
        }
    }

    /// The raw value of `value`, an object, as `prim` (a long or double),
    /// converted as `long` or `double` converts it.
    pub(super) fn coerce_object(&mut self, value: PointerValue<'ctx>, prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        let convert = match prim {
            Prim::Long => "clorus_to_long",
            Prim::Double => "clorus_to_double",
            Prim::Boolean => return Err("a boolean is not a hinted number".to_string()),
        };
        self.convert_boxed(convert, value, prim)
    }

    /// The native type of the `let` local `pattern` bound to `init`, if it
    /// is unboxed: a symbol bound to a number, which `body` does not assign.
    pub(super) fn let_local_prim(
        &self,
        pattern: &Pattern,
        init: &Expr,
        bindings: &[(Pattern, Box<Expr>)],
        body: &Expr,
        scope: &mut Scope,
    ) -> Option<Prim> {
        let name = Self::pattern_symbol(pattern)?;
        if Self::assigned(name, bindings, body) {
            return None;
        }
        self.infer(init, scope).number()
    }

    /// Whether a binding form's initial values or body assign `name` with
    /// `set!`: such a local stays an object.
    fn assigned(name: &str, bindings: &[(Pattern, Box<Expr>)], body: &Expr) -> bool {
        body.assigns(name) || bindings.iter().any(|(_, init)| init.assigns(name))
    }

    /// The native type of each of a loop's locals, as Clojure decides it: a
    /// local whose initial value is a number is unboxed unless a `recur`
    /// passes it a value of another type, in which case it is boxed (and the
    /// others decided again, as their types may depend on it).
    pub(super) fn loop_prims(&self, bindings: &[(Pattern, Box<Expr>)], body: &Expr, scope: &mut Scope) -> Vec<Option<Prim>> {
        let mut prims = Vec::with_capacity(bindings.len());
        let depth = scope.len();
        for (pattern, init) in bindings {
            let prim = match Self::pattern_symbol(pattern) {
                Some(name) if !Self::assigned(name, bindings, body) => self.infer(init, scope).number(),
                _ => None,
            };
            prims.push(prim);
            let record = self.record_of(init, scope);
            if let Some(name) = Self::pattern_symbol(pattern) {
                scope.push((name.to_string(), prim, record));
            }
        }
        scope.truncate(depth);

        loop {
            for ((pattern, init), prim) in bindings.iter().zip(&prims) {
                let record = self.record_of(init, scope);
                if let Some(name) = Self::pattern_symbol(pattern) {
                    scope.push((name.to_string(), *prim, record));
                }
            }
            let mut recurs = Vec::new();
            self.recur_types(body, scope, &mut recurs);
            scope.truncate(depth);

            let mut changed = false;
            let count = prims.len();
            for args in recurs.iter().filter(|args| args.len() == count) {
                for (prim, arg) in prims.iter_mut().zip(args) {
                    if let Some(p) = *prim {
                        if !matches!(arg, Ty::Never) && *arg != Ty::Prim(p) {
                            *prim = None;
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                return prims;
            }
        }
    }

    /// The types of the arguments of each `recur` in tail position of
    /// `expr` that targets the enclosing loop.
    fn recur_types(&self, expr: &Expr, scope: &mut Scope, out: &mut Vec<Vec<Ty>>) {
        match expr {
            Expr::Recur { args } => out.push(args.iter().map(|arg| self.infer(arg, scope)).collect()),
            Expr::If { then_branch, else_branch, .. } => {
                self.recur_types(then_branch, scope, out);
                self.recur_types(else_branch, scope, out);
            }
            Expr::Do { exprs } => {
                if let Some(last) = exprs.last() {
                    self.recur_types(last, scope, out);
                }
            }
            Expr::Hinted { expr, .. } => self.recur_types(expr, scope, out),
            Expr::Let { bindings, body } => {
                let depth = scope.len();
                for (pattern, init) in bindings {
                    let prim = self.let_local_prim(pattern, init, bindings, body, scope);
                    let record = self.record_of(init, scope);
                    if let Some(name) = Self::pattern_symbol(pattern) {
                        scope.push((name.to_string(), prim, record));
                    }
                }
                self.recur_types(body, scope, out);
                scope.truncate(depth);
            }
            // Its body is in tail position; its functions are objects there.
            Expr::Letfn { bindings, body } => {
                let depth = scope.len();
                for (name, _) in bindings {
                    scope.push((name.clone(), None, None));
                }
                self.recur_types(body, scope, out);
                scope.truncate(depth);
            }
            _ => {}
        }
    }

    // ---- Compiling primitive values ----

    pub(super) fn prim_type(&self, prim: Prim) -> BasicTypeEnum<'ctx> {
        match prim {
            Prim::Long => self.context.i64_type().into(),
            Prim::Double => self.context.f64_type().into(),
            Prim::Boolean => self.context.bool_type().into(),
        }
    }

    /// A local slot for a value of type `prim`, in the entry block.
    pub(super) fn prim_slot(&self, prim: Prim, name: &str) -> PointerValue<'ctx> {
        self.entry_alloca(self.prim_type(prim), name)
    }

    /// Compile `expr`, whose type is `prim`, to its raw value.
    pub(super) fn compile_prim(&mut self, expr: &Expr, prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        match expr {
            Expr::Call { pos, .. } if pos.is_known() => self.at(*pos, |this| this.compile_prim_here(expr, prim)),
            _ => self.compile_prim_here(expr, prim),
        }
    }

    fn compile_prim_here(&mut self, expr: &Expr, prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        match expr {
            Expr::Long(n) => Ok(self.context.i64_type().const_int(*n as u64, true).into()),
            Expr::Double(x) => Ok(self.context.f64_type().const_float(*x).into()),
            Expr::Symbol(name) if !self.variables.contains_key(name) && self.constant(name).is_some() => {
                let value = self.constant(name).cloned().expect("a constant");
                self.compile_prim(&value, prim)
            }
            Expr::Symbol(name) => {
                let local = *self.variables.get(name).ok_or_else(|| format!("primitive local not found: {name}"))?;
                Ok(self.builder.build_load(self.prim_type(prim), local.slot, name).unwrap())
            }
            Expr::Call { func, args, .. } => {
                let operator = self.inlined(func, &Scope::new()).map(str::to_string);
                if let Some(op) = &operator {
                    self.warn_if_boxed_math(op, args);
                }
                match operator {
                    Some(op) if self.infer_call(&op, args, &mut Scope::new()) != Ty::Object => {
                        self.compile_prim_call(&op, args, prim)
                    }
                    _ => self
                        .compile_call_raw(func, args)?
                        .ok_or_else(|| format!("{func} has no primitive result")),
                }
            }
            Expr::If { condition, then_branch, else_branch } => {
                let test = self.compile_condition(condition)?;
                self.compile_prim_if(test, then_branch, else_branch, prim)
            }
            Expr::Hinted { tag, expr } if clorus_syntax::ast::simd_loop(tag).is_some() => {
                self.simd_next = clorus_syntax::ast::simd_loop(tag);
                self.compile_prim(expr, prim)
            }
            Expr::Let { bindings, body } => {
                self.compile_let(bindings, body, Want::Prim(prim))?.ok_or_else(|| "a let made no value".to_string())
            }
            Expr::Loop { bindings, body } => {
                self.compile_loop(bindings, body, Want::Prim(prim))?.ok_or_else(|| "a loop made no value".to_string())
            }
            Expr::Do { exprs } => {
                let (last, rest) = exprs.split_last().ok_or("empty do has no primitive value")?;
                for expr in rest {
                    self.compile_discarded(expr)?;
                }
                self.compile_prim(last, prim)
            }
            // Bindings are compiled once, as objects; the value they produce
            // is unboxed.
            _ => {
                let value = self.compile_expr(expr)?;
                if self.terminated() {
                    return Ok(self.prim_type(prim).const_zero());
                }
                let raw = self.unbox(value, prim);
                self.release_value(value)?;
                Ok(raw)
            }
        }
    }

    /// Compile `expr`, a number, as a value of the numeric type `target`.
    pub(super) fn compile_number(&mut self, expr: &Expr, target: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        let own = self.ty(expr).number().ok_or("not a primitive number")?;
        let value = self.compile_prim(expr, own)?;
        Ok(match (own, target) {
            (Prim::Long, Prim::Double) => self
                .builder
                .build_signed_int_to_float(value.into_int_value(), self.context.f64_type(), "to_double")
                .unwrap()
                .into(),
            _ => value,
        })
    }

    pub(super) fn terminated(&self) -> bool {
        self.builder.get_insert_block().is_some_and(|block| block.get_terminator().is_some())
    }

    /// `(if test then else)` of type `prim`, `test` already compiled.
    fn compile_prim_if(&mut self, test: IntValue<'ctx>, then_branch: &Expr, else_branch: &Expr, prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("if outside a function")?;
        let then_block = self.context.append_basic_block(function, "prim_then");
        let else_block = self.context.append_basic_block(function, "prim_else");
        let merge = self.context.append_basic_block(function, "prim_if");
        self.builder.build_conditional_branch(test, then_block, else_block).unwrap();
        let mut incoming = Vec::new();
        for (block, branch) in [(then_block, then_branch), (else_block, else_branch)] {
            self.builder.position_at_end(block);
            let value = match self.ty(branch) {
                // A branch that never completes (it recurs or throws on
                // every path): the code after it is never reached.
                Ty::Never => {
                    self.compile_expr(branch)?;
                    if !self.terminated() {
                        self.builder.build_unreachable().unwrap();
                    }
                    None
                }
                _ if prim == Prim::Boolean => Some(self.compile_prim(branch, prim)?),
                _ => Some(self.compile_number(branch, prim)?),
            };
            if let Some(value) = value.filter(|_| !self.terminated()) {
                incoming.push((value, self.builder.get_insert_block().unwrap()));
                self.builder.build_unconditional_branch(merge).unwrap();
            }
        }
        self.builder.position_at_end(merge);
        if incoming.is_empty() {
            self.builder.build_unreachable().unwrap();
            let after = self.context.append_basic_block(function, "after_prim_if");
            self.builder.position_at_end(after);
            return Ok(self.prim_type(prim).const_zero());
        }
        let phi = self.builder.build_phi(self.prim_type(prim), "prim_if_value").unwrap();
        for (value, block) in &incoming {
            phi.add_incoming(&[(value, *block)]);
        }
        Ok(phi.as_basic_value())
    }

    /// The truth of `condition` as an `i1`: compiled as a primitive
    /// boolean when it is one, else tested with Clojure's truthiness.
    pub(super) fn compile_condition(&mut self, condition: &Expr) -> Result<IntValue<'ctx>, String> {
        if self.prims_enabled() && self.ty(condition) == Ty::Prim(Prim::Boolean) {
            return Ok(self.compile_prim(condition, Prim::Boolean)?.into_int_value());
        }
        let value = self.compile_expr(condition)?;
        let truthy = self.truthy(value)?;
        if !self.borrows(condition) {
            self.release_value(value)?;
        }
        Ok(truthy)
    }

    fn truthy(&self, value: PointerValue<'ctx>) -> Result<IntValue<'ctx>, String> {
        let is_truthy = self.module.get_function("clorus_is_truthy").ok_or("clorus_is_truthy not declared")?;
        let truthy = self
            .builder
            .build_call(is_truthy, &[value.into()], "is_truthy")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or("clorus_is_truthy returns no value")?
            .into_int_value();
        Ok(self
            .builder
            .build_int_compare(IntPredicate::NE, truthy, self.context.i32_type().const_zero(), "truth")
            .unwrap())
    }

    fn compile_prim_call(&mut self, op: &str, args: &[Expr], prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        match op {
            "alength" | "aget" | "aset" => self.compile_array_access(op, args),
            "__clorus_field" => self.compile_record_field(args),
            "+" | "*" | "-" | "/" | "unchecked-add" | "unchecked-subtract" | "unchecked-multiply" => {
                let checked = !op.starts_with("unchecked") && !self.namespace.unchecked_math;
                let operator = match op {
                    "+" | "unchecked-add" => '+',
                    "-" | "unchecked-subtract" => '-',
                    "*" | "unchecked-multiply" => '*',
                    _ => '/',
                };
                let first = self.compile_number(&args[0], prim)?;
                if args.len() == 1 {
                    return match operator {
                        '-' => self.negate(first, prim, checked),
                        '/' => {
                            let one = self.context.f64_type().const_float(1.0);
                            Ok(self.builder.build_float_div(one, first.into_float_value(), "recip").unwrap().into())
                        }
                        _ => Ok(first),
                    };
                }
                let mut acc = first;
                for arg in &args[1..] {
                    let next = self.compile_number(arg, prim)?;
                    acc = self.arithmetic(operator, acc, next, prim, checked)?;
                }
                Ok(acc)
            }
            "inc" | "dec" | "unchecked-inc" | "unchecked-dec" => {
                let checked = !op.starts_with("unchecked") && !self.namespace.unchecked_math;
                let operator = if op.ends_with("inc") { '+' } else { '-' };
                let value = self.compile_number(&args[0], prim)?;
                let one = self.prim_one(prim);
                self.arithmetic(operator, value, one, prim, checked)
            }
            "unchecked-negate" => {
                let value = self.compile_number(&args[0], prim)?;
                self.negate(value, prim, false)
            }
            "<" | ">" | "<=" | ">=" | "==" | "=" => {
                let kinds = [self.ty(&args[0]).number(), self.ty(&args[1]).number()];
                if kinds.contains(&None) {
                    return Ok(self.compile_mixed_compare(op, &args[0], &args[1])?.into());
                }
                let common = if kinds.contains(&Some(Prim::Double)) { Prim::Double } else { Prim::Long };
                let a = self.compile_number(&args[0], common)?;
                let b = self.compile_number(&args[1], common)?;
                Ok(self.compare(op, a, b, common).into())
            }
            "zero?" | "pos?" | "neg?" => {
                let op = match op {
                    "zero?" => "==",
                    "pos?" => ">",
                    _ => "<",
                };
                let Some(kind) = self.ty(&args[0]).number() else {
                    return Ok(self.compile_mixed_compare(op, &args[0], &Expr::Long(0))?.into());
                };
                let value = self.compile_number(&args[0], kind)?;
                let zero = self.prim_type(kind).const_zero();
                Ok(self.compare(op, value, zero, kind).into())
            }
            "long" => self.compile_to_long(&args[0]),
            "double" => self.compile_to_double(&args[0]),
            "__clorus_math1" | "__clorus_math2" => self.compile_math(&args[0], &args[1..]),
            "bit-and" | "bit-or" | "bit-xor" | "bit-and-not" | "bit-not" | "bit-shift-left" | "bit-shift-right"
            | "unsigned-bit-shift-right" | "quot" | "rem" | "mod" | "even?" | "odd?" => self.compile_long_op(op, args),
            "min" | "max" => self.compile_min_max(op, args, prim),
            _ => Err(format!("{op} has no primitive form")),
        }
    }

    /// An integer operation of longs, as the runtime's: shifts by the count's
    /// low six bits, `quot`, `rem` and `mod` raising for a zero divisor and,
    /// as Java's long division, `quot` of the least long by -1 that long.
    fn compile_long_op(&mut self, op: &str, args: &[Expr]) -> Result<BasicValueEnum<'ctx>, String> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(self.compile_prim(arg, Prim::Long)?.into_int_value());
        }
        let i64_type = self.context.i64_type();
        let b = &self.builder;
        let value: IntValue<'ctx> = match op {
            "bit-not" => b.build_not(values[0], "bit_not").unwrap(),
            "even?" | "odd?" => {
                let low = b.build_and(values[0], i64_type.const_int(1, false), "low_bit").unwrap();
                let predicate = if op == "even?" { IntPredicate::EQ } else { IntPredicate::NE };
                b.build_int_compare(predicate, low, i64_type.const_zero(), "parity").unwrap()
            }
            "bit-shift-left" | "bit-shift-right" | "unsigned-bit-shift-right" => {
                let count = b.build_and(values[1], i64_type.const_int(63, false), "shift_count").unwrap();
                match op {
                    "bit-shift-left" => b.build_left_shift(values[0], count, "shl").unwrap(),
                    "bit-shift-right" => b.build_right_shift(values[0], count, true, "ashr").unwrap(),
                    _ => b.build_right_shift(values[0], count, false, "lshr").unwrap(),
                }
            }
            "quot" | "rem" | "mod" => {
                let (n, d) = (values[0], values[1]);
                let zero = b.build_int_compare(IntPredicate::EQ, d, i64_type.const_zero(), "by_zero").unwrap();
                self.raise_when(zero, "clorus_divide_by_zero")?;
                let b = &self.builder;
                let minus_one = b.build_int_compare(IntPredicate::EQ, d, i64_type.const_all_ones(), "by_minus_one").unwrap();
                // Dividing by -1 is negating (the least long staying itself,
                // as in Java), done by dividing by 1, without the overflow
                // LLVM leaves undefined.
                let divisor = b.build_select(minus_one, i64_type.const_int(1, false), d, "divisor").unwrap().into_int_value();
                if op == "quot" {
                    let q = b.build_int_signed_div(n, divisor, "quot").unwrap();
                    let negated = b.build_int_sub(i64_type.const_zero(), q, "negated").unwrap();
                    b.build_select(minus_one, negated, q, "quot").unwrap().into_int_value()
                } else {
                    let r = b.build_int_signed_rem(n, divisor, "rem").unwrap();
                    if op == "rem" {
                        r
                    } else {
                        // mod: the remainder moved to the divisor's sign.
                        let nonzero = b.build_int_compare(IntPredicate::NE, r, i64_type.const_zero(), "nonzero").unwrap();
                        let signs = b.build_xor(r, d, "signs").unwrap();
                        let differ = b.build_int_compare(IntPredicate::SLT, signs, i64_type.const_zero(), "differ").unwrap();
                        let adjust = b.build_and(nonzero, differ, "adjust").unwrap();
                        let moved = b.build_int_add(r, d, "moved").unwrap();
                        b.build_select(adjust, moved, r, "mod").unwrap().into_int_value()
                    }
                }
            }
            _ => {
                let mut acc = values[0];
                for next in &values[1..] {
                    acc = match op {
                        "bit-and" => b.build_and(acc, *next, "and").unwrap(),
                        "bit-or" => b.build_or(acc, *next, "or").unwrap(),
                        "bit-xor" => b.build_xor(acc, *next, "xor").unwrap(),
                        _ => {
                            let cleared = b.build_not(*next, "not").unwrap();
                            b.build_and(acc, cleared, "and_not").unwrap()
                        }
                    };
                }
                acc
            }
        };
        Ok(value.into())
    }

    /// `(min x y ...)` or `(max x y ...)` of longs or doubles, unboxed, as
    /// Clojure inlines them: pair by pair, left to right. Of doubles, each
    /// pair as `Math/min` and `Math/max` (NaN if either is, -0.0 below 0.0:
    /// LLVM's `minimum` and `maximum`); boxed, `min` and `max` compare
    /// instead (see core's).
    fn compile_min_max(&mut self, op: &str, args: &[Expr], prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        let mut acc = self.compile_prim(&args[0], prim)?;
        for arg in &args[1..] {
            let next = self.compile_prim(arg, prim)?;
            acc = if prim == Prim::Long {
                let predicate = if op == "max" { IntPredicate::SGT } else { IntPredicate::SLT };
                let b = &self.builder;
                let keep = b.build_int_compare(predicate, acc.into_int_value(), next.into_int_value(), "keep").unwrap();
                b.build_select(keep, acc, next, op).unwrap()
            } else {
                let name = if op == "max" { "llvm.maximum" } else { "llvm.minimum" };
                let f64_type = self.context.f64_type();
                let intrinsic = Intrinsic::find(name).ok_or_else(|| format!("{name} not found"))?;
                let function =
                    intrinsic.get_declaration(&self.module, &[f64_type.into()]).ok_or_else(|| format!("{name} not declared"))?;
                self.builder
                    .build_call(function, &[acc.into(), next.into()], op)
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .ok_or_else(|| format!("{name} returns no value"))?
            };
        }
        Ok(acc)
    }

    /// The name of the math function `op` (a keyword) names.
    fn math_function(op: &Expr) -> Option<&str> {
        match op {
            Expr::Keyword(name) => Some(name),
            _ => None,
        }
    }

    /// Where the function `name` is in the runtime's `table`.
    fn math_index(table: &[(&str, impl Sized)], name: &str) -> Option<u32> {
        table.iter().position(|(entry, _)| *entry == name).map(|i| i as u32)
    }

    /// `(__clorus_math1 :op x)` or `(__clorus_math2 :op x y)` of numbers,
    /// unboxed. The operations IEEE 754 defines exactly are LLVM's (so they
    /// can become one instruction); the rest call the runtime's, which the
    /// boxed path calls too, so both give the same bits.
    fn compile_math(&mut self, op: &Expr, operands: &[Expr]) -> Result<BasicValueEnum<'ctx>, String> {
        let name = Self::math_function(op).ok_or("math function not named")?;
        let mut values = Vec::with_capacity(operands.len());
        for operand in operands {
            values.push(self.compile_number(operand, Prim::Double)?);
        }
        let intrinsic = match (name, values.len()) {
            ("sqrt", 1) => Some("llvm.sqrt"),
            ("floor", 1) => Some("llvm.floor"),
            ("ceil", 1) => Some("llvm.ceil"),
            // Ties to even, the default rounding (`llvm.roundeven` would
            // call a `roundeven` some C libraries lack).
            ("rint", 1) => Some("llvm.rint"),
            ("copy-sign", 2) => Some("llvm.copysign"),
            _ => None,
        };
        let f64_type = self.context.f64_type();
        let args: Vec<BasicMetadataValueEnum<'ctx>> = values.iter().map(|v| (*v).into()).collect();
        let (function, args) = if let Some(intrinsic) = intrinsic {
            let declaration = Intrinsic::find(intrinsic)
                .and_then(|i| i.get_declaration(&self.module, &[f64_type.into()]))
                .ok_or_else(|| format!("{intrinsic} is unavailable"))?;
            (declaration, args)
        } else if name == "round" {
            (self.module.get_function("clorus_math_round_raw").ok_or("clorus_math_round_raw not declared")?, args)
        } else {
            let (runtime, table) = if values.len() == 1 {
                ("clorus_math1_raw", Self::math_index(clorus_runtime::math::UNARY, name))
            } else {
                ("clorus_math2_raw", Self::math_index(clorus_runtime::math::BINARY, name))
            };
            let index = table.ok_or_else(|| format!("no math function {name}"))?;
            let function = self.module.get_function(runtime).ok_or_else(|| format!("{runtime} not declared"))?;
            let mut indexed: Vec<BasicMetadataValueEnum<'ctx>> = vec![self.context.i32_type().const_int(u64::from(index), false).into()];
            indexed.extend(args);
            (function, indexed)
        };
        Ok(self.builder.build_call(function, &args, "math").unwrap().try_as_basic_value().left().ok_or("math returns no value")?)
    }

    /// `(op a b)`, a comparison of a primitive number and an object (in
    /// either order): the object's long or double is read inline; anything
    /// else goes to the runtime comparison, which compares it or raises
    /// Clojure's error.
    fn compile_mixed_compare(&mut self, op: &str, a: &Expr, b: &Expr) -> Result<IntValue<'ctx>, String> {
        let runtime = match op {
            "<" => "clorus_lt",
            ">" => "clorus_gt",
            "<=" => "clorus_lte",
            ">=" => "clorus_gte",
            _ => "clorus_num_eq",
        };
        // Operands are evaluated in order; the object stays pending until
        // the comparison is done.
        let mark = self.temporaries.len();
        let mut operands = Vec::with_capacity(2);
        for expr in [a, b] {
            operands.push(match self.ty(expr).number() {
                Some(kind) => (Some(kind), self.compile_prim(expr, kind)?),
                None => (None, self.compile_argument(expr)?.into()),
            });
        }
        let (object, (number_kind, number), object_is_left) = match (operands[0], operands[1]) {
            ((None, object), number @ (Some(_), _)) => (object.into_pointer_value(), number, true),
            (number @ (Some(_), _), (None, object)) => (object.into_pointer_value(), number, false),
            _ => return Err("a mixed comparison needs one number and one object".to_string()),
        };
        let number_kind = number_kind.expect("matched as a number");

        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("comparison outside a function")?;
        let check_tag = self.context.append_basic_block(function, "cmp_check_tag");
        let on_long = self.context.append_basic_block(function, "cmp_long");
        let not_long = self.context.append_basic_block(function, "cmp_not_long");
        let on_double = self.context.append_basic_block(function, "cmp_double");
        let slow = self.context.append_basic_block(function, "cmp_runtime");
        let merge = self.context.append_basic_block(function, "cmp_done");

        let null = self.context.ptr_type(AddressSpace::default()).const_null();
        let is_null = self.builder.build_int_compare(IntPredicate::EQ, object, null, "is_nil").unwrap();
        self.builder.build_conditional_branch(is_null, slow, check_tag).unwrap();

        self.builder.position_at_end(check_tag);
        let tag = self.value_tag(object);
        let long_tag = self.context.i8_type().const_int(clorus_runtime::value::ValueTag::Long as u64, false);
        let double_tag = self.context.i8_type().const_int(clorus_runtime::value::ValueTag::Double as u64, false);
        let is_long = self.builder.build_int_compare(IntPredicate::EQ, tag, long_tag, "is_long").unwrap();
        self.builder.build_conditional_branch(is_long, on_long, not_long).unwrap();
        self.builder.position_at_end(not_long);
        let is_double = self.builder.build_int_compare(IntPredicate::EQ, tag, double_tag, "is_double").unwrap();
        self.builder.build_conditional_branch(is_double, on_double, slow).unwrap();

        let mut incoming = Vec::new();
        for (block, kind) in [(on_long, Prim::Long), (on_double, Prim::Double)] {
            self.builder.position_at_end(block);
            let read = self.unbox(object, kind);
            let common = if kind == Prim::Double || number_kind == Prim::Double { Prim::Double } else { Prim::Long };
            let read = self.widen(read, kind, common);
            let fixed = self.widen(number, number_kind, common);
            let (left, right) = if object_is_left { (read, fixed) } else { (fixed, read) };
            let result = self.compare(op, left, right, common);
            incoming.push((result, self.builder.get_insert_block().unwrap()));
            self.builder.build_unconditional_branch(merge).unwrap();
        }

        self.builder.position_at_end(slow);
        let boxed = self.box_prim(number, number_kind)?;
        let (left, right) = if object_is_left { (object, boxed) } else { (boxed, object) };
        let compare = self.module.get_function(runtime).ok_or_else(|| format!("{runtime} not declared"))?;
        let result = self
            .builder
            .build_call(compare, &[left.into(), right.into()], "compared")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{runtime} returns no value"))?
            .into_pointer_value();
        self.release_value(boxed)?;
        self.raise_if_exception(result);
        let truth = self.truthy(result)?;
        self.release_value(result)?;
        incoming.push((truth, self.builder.get_insert_block().unwrap()));
        self.builder.build_unconditional_branch(merge).unwrap();

        self.builder.position_at_end(merge);
        let phi = self.builder.build_phi(self.context.bool_type(), "compared").unwrap();
        for (value, block) in &incoming {
            phi.add_incoming(&[(value, *block)]);
        }
        self.release_arguments(mark)?;
        Ok(phi.as_basic_value().into_int_value())
    }

    /// `(op a b)` for a two-argument `+`, `-` or `*` (`runtime` is the
    /// runtime's function for it) where an operand is not known to be a
    /// primitive number: when each such operand is a long, the long
    /// arithmetic runs in place (overflow raising, as Clojure's) and only
    /// the result is boxed; otherwise the runtime function does it, for any
    /// number, raising Clojure's error for anything else. Other operators,
    /// and operands with a double, go to the runtime function.
    pub(super) fn compile_binary_numeric(&mut self, runtime: &str, args: &[Expr]) -> Result<PointerValue<'ctx>, String> {
        let unchecked = self.namespace.unchecked_math;
        let (op, runtime) = match (runtime, unchecked) {
            ("clorus_add", false) => ('+', runtime),
            ("clorus_sub", false) => ('-', runtime),
            ("clorus_mul", false) => ('*', runtime),
            ("clorus_add", true) => ('+', "clorus_unchecked_add"),
            ("clorus_sub", true) => ('-', "clorus_unchecked_subtract"),
            ("clorus_mul", true) => ('*', "clorus_unchecked_multiply"),
            _ => return self.compile_binary_runtime_call(runtime, args),
        };
        let kinds: Vec<Option<Prim>> = args.iter().map(|arg| self.ty(arg).number()).collect();
        if !self.prims_enabled() || args.len() != 2 || kinds.iter().any(|kind| kind.is_some_and(|k| k != Prim::Long)) {
            return self.compile_binary_runtime_call(runtime, args);
        }
        let mark = self.temporaries.len();
        let mut operands = Vec::with_capacity(2);
        for (expr, kind) in args.iter().zip(&kinds) {
            operands.push(match kind {
                Some(kind) => (true, self.compile_prim(expr, *kind)?),
                None => (false, self.compile_argument(expr)?.into()),
            });
        }

        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("arithmetic outside a function")?;
        let fast = self.context.append_basic_block(function, "arith_long");
        let slow = self.context.append_basic_block(function, "arith_runtime");
        let merge = self.context.append_basic_block(function, "arith_done");
        let long_tag = self.context.i8_type().const_int(clorus_runtime::value::ValueTag::Long as u64, false);
        let null = self.context.ptr_type(AddressSpace::default()).const_null();
        for (raw, value) in &operands {
            if *raw {
                continue;
            }
            let object = value.into_pointer_value();
            let next = self.context.append_basic_block(function, "arith_check");
            let is_null = self.builder.build_int_compare(IntPredicate::EQ, object, null, "is_nil").unwrap();
            let check_tag = self.context.append_basic_block(function, "arith_tag");
            self.builder.build_conditional_branch(is_null, slow, check_tag).unwrap();
            self.builder.position_at_end(check_tag);
            let is_long = self.builder.build_int_compare(IntPredicate::EQ, self.value_tag(object), long_tag, "is_long").unwrap();
            self.builder.build_conditional_branch(is_long, next, slow).unwrap();
            self.builder.position_at_end(next);
        }
        self.builder.build_unconditional_branch(fast).unwrap();

        self.builder.position_at_end(fast);
        let longs: Vec<BasicValueEnum<'ctx>> = operands
            .iter()
            .map(|(raw, value)| if *raw { *value } else { self.unbox(value.into_pointer_value(), Prim::Long) })
            .collect();
        let result = self.arithmetic(op, longs[0], longs[1], Prim::Long, !unchecked)?;
        let boxed = self.box_prim(result, Prim::Long)?;
        let fast_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(merge).unwrap();

        self.builder.position_at_end(slow);
        let mut values = Vec::with_capacity(2);
        let mut boxes = Vec::new();
        for (raw, value) in &operands {
            if *raw {
                let boxed = self.box_prim(*value, Prim::Long)?;
                boxes.push(boxed);
                values.push(boxed);
            } else {
                values.push(value.into_pointer_value());
            }
        }
        let call = self.module.get_function(runtime).ok_or_else(|| format!("{runtime} not declared"))?;
        let computed = self
            .builder
            .build_call(call, &[values[0].into(), values[1].into()], "computed")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{runtime} returns no value"))?
            .into_pointer_value();
        for boxed in boxes {
            self.release_value(boxed)?;
        }
        self.raise_if_exception(computed);
        let slow_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(merge).unwrap();

        self.builder.position_at_end(merge);
        let phi = self.builder.build_phi(self.context.ptr_type(AddressSpace::default()), "arith").unwrap();
        phi.add_incoming(&[(&boxed, fast_end), (&computed, slow_end)]);
        self.release_arguments(mark)?;
        Ok(phi.as_basic_value().into_pointer_value())
    }

    /// What a top-level `(set! *unchecked-math* x)` sets the file's
    /// unchecked arithmetic to, when `x` is a literal (Clojure takes any
    /// true value, `:warn-on-boxed` too), and whether it is
    /// `:warn-on-boxed`; None for any other form.
    pub(super) fn unchecked_math_setting(&self, expr: &Expr) -> Option<(bool, bool)> {
        let Expr::SetBang { target, value } = expr else { return None };
        if self.global_name(target) != Self::mangle_symbol(Self::CORE_NAMESPACE, "*unchecked-math*") {
            return None;
        }
        match value.as_ref() {
            Expr::Bool(on) => Some((*on, false)),
            Expr::Nil => Some((false, false)),
            Expr::Keyword(k) => Some((true, k == "warn-on-boxed")),
            Expr::Long(_) | Expr::Double(_) | Expr::BigNum(_) | Expr::String(_) | Expr::Regex(_) | Expr::Tagged { .. } => Some((true, false)),
            _ => None,
        }
    }

    /// The math functions whose boxed calls `:warn-on-boxed` reports: the
    /// ones Clojure reports, those that take numbers and nothing else
    /// (`=`, `mod`, `compare` and the conversions are not among them).
    const BOXED_MATH: &'static [&'static str] = &[
        "+", "-", "*", "/", "<", ">", "<=", ">=", "==", "inc", "dec", "zero?", "pos?", "neg?", "abs", "num",
        "quot", "rem", "min", "max", "+'", "-'", "*'", "inc'", "dec'", "unchecked-add", "unchecked-subtract",
        "unchecked-multiply", "unchecked-inc", "unchecked-dec", "unchecked-negate", "bit-not", "bit-and", "bit-or",
        "bit-xor", "bit-shift-left", "bit-shift-right", "unsigned-bit-shift-right",
    ];

    /// Under `:warn-on-boxed`, report a call of the core math function `op`
    /// that boxes: one with an argument not known to be a primitive
    /// number, so it is computed on objects (in part, as `(< ^long x y)`).
    /// Each place is reported once, though a body can be compiled more
    /// than once (a counted loop, an inlined function).
    pub(super) fn warn_if_boxed_math(&mut self, op: &str, args: &[Expr]) {
        if !self.reports_warnings || !self.namespace.warn_on_boxed || !Self::BOXED_MATH.contains(&op) {
            return;
        }
        let kinds: Vec<Option<Prim>> = args.iter().map(|arg| self.ty(arg).number()).collect();
        if kinds.iter().all(Option::is_some) {
            return;
        }
        let kinds: Vec<String> =
            kinds.iter().map(|kind| kind.map_or_else(|| "boxed".to_string(), |prim| prim.to_string())).collect();
        let call = format!("({op} {})", kinds.join(" "));
        let pos = self.position;
        let place = if self.source_file.is_empty() { "NO_SOURCE_FILE".to_string() } else { self.source_file.clone() };
        if self.boxed_math_reported.insert((place.clone(), pos.line, pos.column, call.clone())) {
            eprintln!("Boxed math warning, {place}:{}:{} - call: {call}.", pos.line, pos.column);
        }
    }

    /// Clojure's rule for a `let` or `loop` local hinted as a primitive
    /// (`^long x`): its value must not already be one.
    pub(super) fn check_local_hints(&mut self, bindings: &[(Pattern, Box<Expr>)]) -> Result<(), String> {
        let mut scope = Vec::new();
        for (pattern, value) in bindings {
            if let Expr::Hinted { tag, expr } = value.as_ref() {
                if clorus_syntax::ast::is_primitive_type(tag) && self.infer(expr, &mut scope).number().is_some() {
                    self.error_subject = Self::pattern_symbol(pattern).map(|name| super::ErrorSubject {
                        symbol: name.to_string(),
                        label: Some(format!("hinted ^{tag}, but its value is already a primitive")),
                        unresolved_among: None,
                        help: None,
                    });
                    return Err("Can't type hint a local with a primitive initializer".to_string());
                }
            }
            if let Some(name) = Self::pattern_symbol(pattern) {
                let record = self.record_of(value, &scope);
                scope.push((name.to_string(), None, record));
            }
        }
        Ok(())
    }

    /// Whether `value` is a long held in its pointer (the runtime's
    /// `is_immediate`): its lowest bit is set.
    pub(super) fn is_immediate(&self, value: PointerValue<'ctx>) -> IntValue<'ctx> {
        let i64_type = self.context.i64_type();
        let bits = self.builder.build_ptr_to_int(value, i64_type, "bits").unwrap();
        let bit = i64_type.const_int(clorus_runtime::value::IMMEDIATE_BIT, false);
        let low = self.builder.build_and(bits, bit, "low_bit").unwrap();
        self.builder.build_int_compare(IntPredicate::NE, low, i64_type.const_zero(), "is_immediate").unwrap()
    }

    /// Where a (non-nil) value's fields can be read: the value itself, or,
    /// for a long held in its pointer, a constant shaped as a boxed long,
    /// whose tag is Long. Reading through it needs no branch.
    pub(super) fn readable(&self, value: PointerValue<'ctx>) -> PointerValue<'ctx> {
        let name = "clorus.long_cell";
        let cell = self.module.get_global(name).unwrap_or_else(|| {
            let i8_type = self.context.i8_type();
            let bytes: Vec<_> = (0..clorus_runtime::value::VALUE_SIZE)
                .map(|i| {
                    let byte = if i == clorus_runtime::value::VALUE_TAG_OFFSET { clorus_runtime::value::ValueTag::Long as u64 } else { 0 };
                    i8_type.const_int(byte, false)
                })
                .collect();
            let ty = i8_type.array_type(clorus_runtime::value::VALUE_SIZE as u32);
            let global = self.module.add_global(ty, None, name);
            global.set_initializer(&i8_type.const_array(&bytes));
            global.set_constant(true);
            global.set_linkage(inkwell::module::Linkage::Private);
            global.set_alignment(8);
            global
        });
        let immediate = self.is_immediate(value);
        self.builder
            .build_select(immediate, cell.as_pointer_value(), value, "readable")
            .unwrap()
            .into_pointer_value()
    }

    /// The type tag of the (non-nil) value `value`.
    pub(super) fn value_tag(&self, value: PointerValue<'ctx>) -> IntValue<'ctx> {
        let offset = self.context.i64_type().const_int(clorus_runtime::value::VALUE_TAG_OFFSET as u64, false);
        let readable = self.readable(value);
        let tag = unsafe { self.builder.build_gep(self.context.i8_type(), readable, &[offset], "tag_ptr") }.unwrap();
        self.builder.build_load(self.context.i8_type(), tag, "tag").unwrap().into_int_value()
    }

    /// `value`, of numeric type `from`, as type `to` (a long widened).
    fn widen(&self, value: BasicValueEnum<'ctx>, from: Prim, to: Prim) -> BasicValueEnum<'ctx> {
        match (from, to) {
            (Prim::Long, Prim::Double) => self
                .builder
                .build_signed_int_to_float(value.into_int_value(), self.context.f64_type(), "widened")
                .unwrap()
                .into(),
            _ => value,
        }
    }

    fn prim_one(&self, prim: Prim) -> BasicValueEnum<'ctx> {
        match prim {
            Prim::Double => self.context.f64_type().const_float(1.0).into(),
            _ => self.context.i64_type().const_int(1, false).into(),
        }
    }

    /// `a op b`. Long `+ - *` throw "long overflow" when `checked`.
    fn arithmetic(&mut self, op: char, a: BasicValueEnum<'ctx>, b: BasicValueEnum<'ctx>, prim: Prim, checked: bool) -> Result<BasicValueEnum<'ctx>, String> {
        if prim == Prim::Double {
            let (a, b): (FloatValue, FloatValue) = (a.into_float_value(), b.into_float_value());
            let value = match op {
                '+' => self.builder.build_float_add(a, b, "fadd"),
                '-' => self.builder.build_float_sub(a, b, "fsub"),
                '*' => self.builder.build_float_mul(a, b, "fmul"),
                _ => self.builder.build_float_div(a, b, "fdiv"),
            };
            let value = value.unwrap();
            // In a `:reassoc` loop, `+ - *` may be regrouped: only that
            // (LLVM's `reassoc`), no other fast-math liberty.
            if self.reassoc_depth > 0 && op != '/' {
                if let Some(instruction) = value.as_instruction_value() {
                    instruction.set_fast_math_flags(REASSOC);
                }
            }
            return Ok(value.into());
        }
        let (a, b) = (a.into_int_value(), b.into_int_value());
        if !checked {
            let value = match op {
                '+' => self.builder.build_int_add(a, b, "add"),
                '-' => self.builder.build_int_sub(a, b, "sub"),
                _ => self.builder.build_int_mul(a, b, "mul"),
            };
            return Ok(value.unwrap().into());
        }
        let intrinsic = match op {
            '+' => "llvm.sadd.with.overflow",
            '-' => "llvm.ssub.with.overflow",
            _ => "llvm.smul.with.overflow",
        };
        let declaration = Intrinsic::find(intrinsic)
            .and_then(|i| i.get_declaration(&self.module, &[self.context.i64_type().into()]))
            .ok_or_else(|| format!("{intrinsic} is unavailable"))?;
        let pair = self
            .builder
            .build_call(declaration, &[a.into(), b.into()], "checked")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or("checked arithmetic returns no value")?
            .into_struct_value();
        let value = self.builder.build_extract_value(pair, 0, "result").unwrap();
        let overflowed = self.builder.build_extract_value(pair, 1, "overflowed").unwrap().into_int_value();
        self.raise_when(overflowed, "clorus_long_overflow")?;
        Ok(value)
    }

    fn negate(&mut self, value: BasicValueEnum<'ctx>, prim: Prim, checked: bool) -> Result<BasicValueEnum<'ctx>, String> {
        if prim == Prim::Double {
            return Ok(self.builder.build_float_neg(value.into_float_value(), "fneg").unwrap().into());
        }
        let zero = self.context.i64_type().const_zero().into();
        self.arithmetic('-', zero, value, prim, checked)
    }

    fn compare(&self, op: &str, a: BasicValueEnum<'ctx>, b: BasicValueEnum<'ctx>, kind: Prim) -> IntValue<'ctx> {
        if kind == Prim::Double {
            let predicate = match op {
                "<" => FloatPredicate::OLT,
                ">" => FloatPredicate::OGT,
                "<=" => FloatPredicate::OLE,
                ">=" => FloatPredicate::OGE,
                _ => FloatPredicate::OEQ,
            };
            return self.builder.build_float_compare(predicate, a.into_float_value(), b.into_float_value(), "fcmp").unwrap();
        }
        let predicate = match op {
            "<" => IntPredicate::SLT,
            ">" => IntPredicate::SGT,
            "<=" => IntPredicate::SLE,
            ">=" => IntPredicate::SGE,
            _ => IntPredicate::EQ,
        };
        self.builder.build_int_compare(predicate, a.into_int_value(), b.into_int_value(), "icmp").unwrap()
    }

    /// When `condition` holds, raise the exception the runtime function
    /// `error` returns.
    fn raise_when(&mut self, condition: IntValue<'ctx>, error: &str) -> Result<(), String> {
        self.raise_when_with(condition, error, &[])
    }

    /// Raise the exception `error` (a runtime function making it from
    /// `args`) when `condition` holds; code after this runs when it does not.
    pub(super) fn raise_when_with(
        &mut self,
        condition: IntValue<'ctx>,
        error: &str,
        args: &[inkwell::values::BasicMetadataValueEnum<'ctx>],
    ) -> Result<(), String> {
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("raise outside a function")?;
        let raise = self.context.append_basic_block(function, "prim_raise");
        let cont = self.context.append_basic_block(function, "prim_ok");
        self.builder.build_conditional_branch(condition, raise, cont).unwrap();
        self.builder.position_at_end(raise);
        let make = self.module.get_function(error).ok_or_else(|| format!("{error} not declared"))?;
        let exception = self
            .builder
            .build_call(make, args, "exception")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{error} returns no value"))?
            .into_pointer_value();
        self.raise(exception)?;
        self.builder.position_at_end(cont);
        Ok(())
    }

    /// `(alength a)`, `(aget a i)` or `(aset a i v)` on `a`, a local known
    /// to be an array of longs, doubles, ints or floats, as Java compiles
    /// them: `a` is cast to its array type (Clojure's cast error when it is
    /// not one), the index converted to an int, and the element read or
    /// written in place after a bounds check. An int or float read is
    /// widened to a long or double (a float exactly); a long stored into
    /// an int array must fit (Clojure's "integer overflow" otherwise), and
    /// a double stored into a float array is rounded to a float, which
    /// `aset` returns. A long is not stored into a double or float array
    /// here: the runtime's `aset` refuses it, as Clojure does.
    fn compile_array_access(&mut self, op: &str, args: &[Expr]) -> Result<BasicValueEnum<'ctx>, String> {
        let element = self.array_local(&args[0], &Scope::new()).ok_or("not a known array")?;
        let Expr::Symbol(name) = &args[0] else { return Err("not a known array".to_string()) };
        let local = *self.variables.get(name).ok_or_else(|| format!("local not found: {name}"))?;
        let ptr = self.context.ptr_type(AddressSpace::default());
        let i64_type = self.context.i64_type();
        let value = self.builder.build_load(ptr, local.slot, name).unwrap().into_pointer_value();
        let kind = i64_type.const_int(element.kind(), false);
        let private = local.view.is_some_and(|view| view.private);
        let (len, data) = match local.view {
            Some(view) => {
                let cast = self.builder.build_load(self.context.bool_type(), view.cast, "cast").unwrap().into_int_value();
                let failed = self.builder.build_not(cast, "not_cast").unwrap();
                self.raise_when_with(failed, "clorus_array_cast_error", &[value.into(), kind.into()])?;
                let len = self.builder.build_load(i64_type, view.len, "len").unwrap().into_int_value();
                let data = self.builder.build_load(ptr, view.data, "data").unwrap().into_pointer_value();
                (len, data)
            }
            None => self.cast_array(value, kind)?,
        };
        if op == "alength" {
            return Ok(len.into());
        }

        // In a loop whose ranges were checked before it ran (see `bounds`),
        // the index is a long in bounds, so in Java's int range: no check.
        let unchecked = self.unchecked_accesses.contains(&(args.as_ptr() as usize));
        let index = if unchecked {
            self.compile_prim(&args[1], Prim::Long)?.into_int_value()
        } else {
            self.compile_array_index(&args[1])?
        };
        let stored = if op == "aset" {
            let value_prim = self.ty(&args[2]).number().ok_or("aset of a non-number")?;
            let raw = self.compile_prim(&args[2], value_prim)?;
            Some(self.narrow_element(raw, value_prim, element)?)
        } else {
            None
        };
        if !unchecked {
            let outside = self.builder.build_int_compare(IntPredicate::UGE, index, len, "outside").unwrap();
            self.raise_when_with(outside, "clorus_array_index_error", &[index.into(), len.into()])?;
        }
        let element_type = self.elem_type(element);
        let at = unsafe { self.builder.build_gep(element_type, data, &[index], "element_ptr") }.unwrap();
        // Unordered, as LLVM made it for Java's arrays: a thread racing
        // another on this element reads one value or the other, and the
        // runtime's own relaxed accesses to it are atomic too, so the race
        // is defined. It compiles to the plain load or store.
        // An array no other thread reaches is read and written plainly,
        // which LLVM optimizes more.
        let atomic = |instruction: inkwell::values::InstructionValue<'ctx>| -> Result<(), String> {
            if private {
                return Ok(());
            }
            instruction.set_alignment(element.size()).map_err(|e| e.to_string())?;
            instruction.set_atomic_ordering(inkwell::AtomicOrdering::Unordered).map_err(|e| e.to_string())
        };
        match stored {
            Some((converted, result)) => {
                atomic(self.builder.build_store(at, converted).unwrap())?;
                Ok(result)
            }
            None => {
                let loaded = self.builder.build_load(element_type, at, "element").unwrap();
                atomic(loaded.as_instruction_value().expect("a load"))?;
                Ok(self.widen_element(loaded, element))
            }
        }
    }

    /// The native type of an array's elements.
    fn elem_type(&self, element: Elem) -> BasicTypeEnum<'ctx> {
        match element {
            Elem::Long => self.context.i64_type().into(),
            Elem::Double => self.context.f64_type().into(),
            Elem::Int => self.context.i32_type().into(),
            Elem::Float => self.context.f32_type().into(),
        }
    }

    /// An element read from an array, as the long or double it is
    /// computed with: an int sign-extended, a float widened exactly.
    fn widen_element(&self, loaded: BasicValueEnum<'ctx>, element: Elem) -> BasicValueEnum<'ctx> {
        match element {
            Elem::Int => self.builder.build_int_s_extend(loaded.into_int_value(), self.context.i64_type(), "int_element").unwrap().into(),
            Elem::Float => self.builder.build_float_ext(loaded.into_float_value(), self.context.f64_type(), "float_element").unwrap().into(),
            Elem::Long | Elem::Double => loaded,
        }
    }

    /// `raw`, a `prim`, as an `element` to store, and what `aset` returns:
    /// into an int array, checked to fit ("integer overflow", as Clojure's
    /// `aset` raises); a double into a float array rounded to the nearest
    /// float, and the float, widened, returned. The kinds that reach here
    /// are those `infer` types `aset` for: no long into a floating array.
    fn narrow_element(&mut self, raw: BasicValueEnum<'ctx>, prim: Prim, element: Elem) -> Result<(BasicValueEnum<'ctx>, BasicValueEnum<'ctx>), String> {
        Ok(match (element, prim) {
            (Elem::Int, Prim::Long) => {
                let i32_type = self.context.i32_type();
                let int = self.builder.build_int_truncate(raw.into_int_value(), i32_type, "int_stored").unwrap();
                let back = self.builder.build_int_s_extend(int, self.context.i64_type(), "int_back").unwrap();
                let outside = self.builder.build_int_compare(IntPredicate::NE, back, raw.into_int_value(), "outside_int").unwrap();
                self.raise_when(outside, "clorus_int_overflow")?;
                (int.into(), raw)
            }
            (Elem::Float, Prim::Double) => {
                let float = self.builder.build_float_trunc(raw.into_float_value(), self.context.f32_type(), "float_stored").unwrap();
                (float.into(), self.widen_element(float.into(), Elem::Float))
            }
            (Elem::Long, Prim::Long) | (Elem::Double, Prim::Double) => (raw, raw),
            (element, prim) => return Err(format!("aset of a {prim:?} into an array of {element:?}")),
        })
    }

    /// `value` cast to an array of the runtime's `kind`, raising the cast
    /// error when it is not one: its length and elements.
    fn cast_array(&mut self, value: PointerValue<'ctx>, kind: IntValue<'ctx>) -> Result<(IntValue<'ctx>, PointerValue<'ctx>), String> {
        let missing = self.builder.build_is_null(value, "array_missing").unwrap();
        self.raise_when_with(missing, "clorus_array_cast_error", &[value.into(), kind.into()])?;
        let not_array = self.is_not_array(value);
        self.raise_when_with(not_array, "clorus_array_cast_error", &[value.into(), kind.into()])?;
        let header = self.array_header(value);
        let other_kind = self.is_other_kind(header, kind);
        self.raise_when_with(other_kind, "clorus_array_cast_error", &[value.into(), kind.into()])?;
        Ok(self.array_fields(header))
    }

    /// Whether `value`, not null, is not tagged an array. A value's tag, and
    /// an array value's array, never change: like the header's fields, they
    /// are read as invariant.
    fn is_not_array(&self, value: PointerValue<'ctx>) -> IntValue<'ctx> {
        let i8_type = self.context.i8_type();
        let i64_type = self.context.i64_type();
        let array_tag = i8_type.const_int(clorus_runtime::value::ValueTag::Array as u64, false);
        let tag_offset = i64_type.const_int(clorus_runtime::value::VALUE_TAG_OFFSET as u64, false);
        let readable = self.readable(value);
        let tag_ptr = unsafe { self.builder.build_gep(i8_type, readable, &[tag_offset], "tag_ptr") }.unwrap();
        let tag = self.invariant_load(i8_type.into(), tag_ptr, "tag").into_int_value();
        self.builder.build_int_compare(IntPredicate::NE, tag, array_tag, "not_array").unwrap()
    }

    /// The array an array value holds.
    fn array_header(&self, value: PointerValue<'ctx>) -> PointerValue<'ctx> {
        let i8_type = self.context.i8_type();
        let data_offset = self.context.i64_type().const_int(clorus_runtime::value::VALUE_DATA_OFFSET as u64, false);
        let payload = unsafe { self.builder.build_gep(i8_type, value, &[data_offset], "payload") }.unwrap();
        self.invariant_load(self.context.ptr_type(AddressSpace::default()).into(), payload, "array").into_pointer_value()
    }

    /// A field of an array's header.
    fn header_field(&self, header: PointerValue<'ctx>, offset: usize, name: &str) -> PointerValue<'ctx> {
        let offset = self.context.i64_type().const_int(offset as u64, false);
        unsafe { self.builder.build_gep(self.context.i8_type(), header, &[offset], name) }.unwrap()
    }

    /// Whether the array `header` holds another kind than `kind`.
    fn is_other_kind(&self, header: PointerValue<'ctx>, kind: IntValue<'ctx>) -> IntValue<'ctx> {
        let i8_type = self.context.i8_type();
        let kind_ptr = self.header_field(header, clorus_runtime::array::ARRAY_KIND_OFFSET, "kind_ptr");
        let stored_kind = self.invariant_load(i8_type.into(), kind_ptr, "kind").into_int_value();
        let kind_byte = i8_type.const_int(kind.get_zero_extended_constant().unwrap_or(0), false);
        self.builder.build_int_compare(IntPredicate::NE, stored_kind, kind_byte, "other_kind").unwrap()
    }

    /// The length and elements of the array `header`.
    fn array_fields(&self, header: PointerValue<'ctx>) -> (IntValue<'ctx>, PointerValue<'ctx>) {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let len_ptr = self.header_field(header, clorus_runtime::array::ARRAY_LEN_OFFSET, "len_ptr");
        let len = self.invariant_load(self.context.i64_type().into(), len_ptr, "len").into_int_value();
        let data_ptr = self.header_field(header, clorus_runtime::array::ARRAY_DATA_OFFSET, "data_ptr");
        let data = self.invariant_load(ptr.into(), data_ptr, "data").into_pointer_value();
        (len, data)
    }

    /// Cast the array local `name` once, here where it is bound (see
    /// `ArrayView`), in code that compiles array access inline.
    pub(super) fn bind_array_view(&mut self, name: &str, private: bool) {
        if !self.prims_enabled() {
            return;
        }
        let Some(local) = self.variables.get(name).copied() else { return };
        let Some(element) = local.array else { return };
        let ptr = self.context.ptr_type(AddressSpace::default());
        let bool_type = self.context.bool_type();
        let i64_type = self.context.i64_type();
        let kind = i64_type.const_int(element.kind(), false);
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).expect("a local is bound in a function");
        let value = self.builder.build_load(ptr, local.slot, name).unwrap().into_pointer_value();
        let tagged = self.context.append_basic_block(function, "view_tagged");
        let header_block = self.context.append_basic_block(function, "view_header");
        let fields = self.context.append_basic_block(function, "view_fields");
        let done = self.context.append_basic_block(function, "view_done");
        let start = self.builder.get_insert_block().unwrap();
        let missing = self.builder.build_is_null(value, "array_missing").unwrap();
        self.builder.build_conditional_branch(missing, done, tagged).unwrap();
        self.builder.position_at_end(tagged);
        let not_array = self.is_not_array(value);
        self.builder.build_conditional_branch(not_array, done, header_block).unwrap();
        self.builder.position_at_end(header_block);
        let header = self.array_header(value);
        let other_kind = self.is_other_kind(header, kind);
        self.builder.build_conditional_branch(other_kind, done, fields).unwrap();
        self.builder.position_at_end(fields);
        let (len, data) = self.array_fields(header);
        self.builder.build_unconditional_branch(done).unwrap();
        self.builder.position_at_end(done);
        let cast = self.builder.build_phi(bool_type, "cast").unwrap();
        let data_phi = self.builder.build_phi(ptr, "data").unwrap();
        let len_phi = self.builder.build_phi(i64_type, "len").unwrap();
        for block in [start, tagged, header_block] {
            cast.add_incoming(&[(&bool_type.const_zero(), block)]);
            data_phi.add_incoming(&[(&ptr.const_null(), block)]);
            len_phi.add_incoming(&[(&i64_type.const_zero(), block)]);
        }
        cast.add_incoming(&[(&bool_type.const_all_ones(), fields)]);
        data_phi.add_incoming(&[(&data, fields)]);
        len_phi.add_incoming(&[(&len, fields)]);
        let view = ArrayView {
            cast: self.entry_alloca(bool_type, &format!("{name}_cast")),
            data: self.entry_alloca(ptr, &format!("{name}_data")),
            len: self.entry_alloca(i64_type, &format!("{name}_len")),
            private,
        };
        self.builder.build_store(view.cast, cast.as_basic_value()).unwrap();
        self.builder.build_store(view.data, data_phi.as_basic_value()).unwrap();
        self.builder.build_store(view.len, len_phi.as_basic_value()).unwrap();
        if let Some(local) = self.variables.get_mut(name) {
            local.view = Some(view);
        }
    }

    /// An array index, as Clojure's `aget` and `aset` take one: `(int x)`
    /// of it, widened to i64. A long or a double beyond int's range raises
    /// `int`'s error for it, here, before `aset` evaluates its value, as
    /// Clojure's does (never reaching another element); a double within is
    /// truncated (NaN as 0). An index not statically a number is converted
    /// by the runtime, the same way.
    fn compile_array_index(&mut self, index: &Expr) -> Result<IntValue<'ctx>, String> {
        let i32_type = self.context.i32_type();
        let i64_type = self.context.i64_type();
        let int = match self.ty(index).number() {
            Some(Prim::Double) => {
                let raw = self.compile_prim(index, Prim::Double)?.into_float_value();
                let f64_type = self.context.f64_type();
                let below = self
                    .builder
                    .build_float_compare(FloatPredicate::OLT, raw, f64_type.const_float(i32::MIN as f64), "below_int")
                    .unwrap();
                let above = self
                    .builder
                    .build_float_compare(FloatPredicate::OGT, raw, f64_type.const_float(i32::MAX as f64), "above_int")
                    .unwrap();
                let outside = self.builder.build_or(below, above, "outside_int").unwrap();
                self.raise_when_with(outside, "clorus_int_out_of_range", &[raw.into()])?;
                // In range, or NaN, which converts to 0.
                let saturating = Intrinsic::find("llvm.fptosi.sat").ok_or("llvm.fptosi.sat not found")?;
                let function = saturating
                    .get_declaration(&self.module, &[i32_type.into(), f64_type.into()])
                    .ok_or("llvm.fptosi.sat not declared")?;
                self.builder
                    .build_call(function, &[raw.into()], "index_int")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .ok_or("llvm.fptosi.sat returns no value")?
                    .into_int_value()
            }
            Some(_) => {
                let raw = self.compile_prim(index, Prim::Long)?.into_int_value();
                let int = self.builder.build_int_truncate(raw, i32_type, "index_int").unwrap();
                let back = self.builder.build_int_s_extend(int, i64_type, "index_back").unwrap();
                let outside = self.builder.build_int_compare(IntPredicate::NE, back, raw, "outside_int").unwrap();
                self.raise_when(outside, "clorus_int_overflow")?;
                int
            }
            None => {
                // Held while it is converted, so a raise releases it.
                let mark = self.temporaries.len();
                let object = self.compile_expr(index)?;
                if !self.borrows(index) {
                    self.hold_temporary(object);
                }
                let raw = self.convert_boxed("clorus_array_index", object, Prim::Long)?.into_int_value();
                self.release_arguments(mark)?;
                self.builder.build_int_truncate(raw, i32_type, "index_int").unwrap()
            }
        };
        Ok(self.builder.build_int_s_extend(int, i64_type, "index").unwrap())
    }

    /// A load of memory that never changes once it is reachable (an array's
    /// header), so LLVM may move it out of a loop that stores elsewhere.
    pub(super) fn invariant_load(&self, ty: BasicTypeEnum<'ctx>, at: PointerValue<'ctx>, name: &str) -> BasicValueEnum<'ctx> {
        let value = self.builder.build_load(ty, at, name).unwrap();
        if let Some(load) = value.as_instruction_value() {
            let kind = self.context.get_kind_id("invariant.load");
            let _ = load.set_metadata(self.context.metadata_node(&[]), kind);
        }
        value
    }

    /// `(long x)`: a long as is; a double in long's range truncated (Java's
    /// cast); anything else, or a double out of range, through the runtime,
    /// which converts it or raises Clojure's error.
    fn compile_to_long(&mut self, arg: &Expr) -> Result<BasicValueEnum<'ctx>, String> {
        match self.ty(arg).number() {
            Some(Prim::Long) => self.compile_prim(arg, Prim::Long),
            Some(Prim::Double) => {
                let x = self.compile_prim(arg, Prim::Double)?.into_float_value();
                let f64_type = self.context.f64_type();
                let low = self.builder.build_float_compare(FloatPredicate::OLT, x, f64_type.const_float(-9.223_372_036_854_776e18), "below").unwrap();
                let high = self.builder.build_float_compare(FloatPredicate::OGT, x, f64_type.const_float(9.223_372_036_854_776e18), "above").unwrap();
                let out_of_range = self.builder.build_or(low, high, "out_of_range").unwrap();
                let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("long outside a function")?;
                let slow = self.context.append_basic_block(function, "to_long_slow");
                let fast = self.context.append_basic_block(function, "to_long_fast");
                self.builder.build_conditional_branch(out_of_range, slow, fast).unwrap();
                self.builder.position_at_end(slow);
                let boxed = self.box_prim(x.into(), Prim::Double)?;
                let converted = self.convert_boxed("clorus_to_long", boxed, Prim::Long)?;
                self.release_value(boxed)?;
                let slow_end = self.builder.get_insert_block().unwrap();
                let merge = self.context.append_basic_block(function, "to_long");
                self.builder.build_unconditional_branch(merge).unwrap();
                self.builder.position_at_end(fast);
                let saturating = Intrinsic::find("llvm.fptosi.sat")
                    .and_then(|i| i.get_declaration(&self.module, &[self.context.i64_type().into(), f64_type.into()]))
                    .ok_or("llvm.fptosi.sat is unavailable")?;
                let truncated = self
                    .builder
                    .build_call(saturating, &[x.into()], "truncated")
                    .unwrap()
                    .try_as_basic_value()
                    .left()
                    .ok_or("llvm.fptosi.sat returns no value")?;
                self.builder.build_unconditional_branch(merge).unwrap();
                self.builder.position_at_end(merge);
                let phi = self.builder.build_phi(self.context.i64_type(), "long").unwrap();
                phi.add_incoming(&[(&converted, slow_end), (&truncated, fast)]);
                Ok(phi.as_basic_value())
            }
            _ => self.compile_object_conversion("clorus_to_long", arg, Prim::Long),
        }
    }

    /// `(double x)`: a number widened; anything else through the runtime.
    fn compile_to_double(&mut self, arg: &Expr) -> Result<BasicValueEnum<'ctx>, String> {
        match self.ty(arg).number() {
            Some(_) => self.compile_number(arg, Prim::Double),
            None => self.compile_object_conversion("clorus_to_double", arg, Prim::Double),
        }
    }

    /// `arg`, an object, converted by the runtime function `convert`.
    fn compile_object_conversion(&mut self, convert: &str, arg: &Expr, prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        let mark = self.temporaries.len();
        let value = self.compile_argument(arg)?;
        let raw = self.convert_boxed(convert, value, prim)?;
        self.release_arguments(mark)?;
        Ok(raw)
    }

    /// The runtime conversion `convert` of the boxed `value`, unboxed;
    /// raises what it raises.
    fn convert_boxed(&mut self, convert: &str, value: PointerValue<'ctx>, prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        let function = self.module.get_function(convert).ok_or_else(|| format!("{convert} not declared"))?;
        let converted = self
            .builder
            .build_call(function, &[value.into()], "converted")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{convert} returns no value"))?
            .into_pointer_value();
        self.raise_if_exception(converted);
        let raw = self.unbox(converted, prim);
        self.release_value(converted)?;
        Ok(raw)
    }

    /// The raw value of `value`, a boxed value of type `prim`.
    pub(super) fn unbox(&self, value: PointerValue<'ctx>, prim: Prim) -> BasicValueEnum<'ctx> {
        if prim == Prim::Boolean {
            return self.truthy(value).expect("clorus_is_truthy is declared").into();
        }
        let offset = self.context.i64_type().const_int(clorus_runtime::value::VALUE_DATA_OFFSET as u64, false);
        if prim == Prim::Long {
            // Held in the pointer (the number shifted up one), or boxed.
            let i64_type = self.context.i64_type();
            let readable = self.readable(value);
            let payload = unsafe { self.builder.build_gep(self.context.i8_type(), readable, &[offset], "payload") }.unwrap();
            let boxed = self.builder.build_load(i64_type, payload, "boxed_long").unwrap().into_int_value();
            let bits = self.builder.build_ptr_to_int(value, i64_type, "bits").unwrap();
            let held = self.builder.build_right_shift(bits, i64_type.const_int(1, false), true, "held_long").unwrap();
            let immediate = self.is_immediate(value);
            return self.builder.build_select(immediate, held, boxed, "unboxed").unwrap();
        }
        let payload = unsafe { self.builder.build_gep(self.context.i8_type(), value, &[offset], "payload") }.unwrap();
        self.builder.build_load(self.prim_type(prim), payload, "unboxed").unwrap()
    }

    /// A new boxed value holding `value`, of type `prim`.
    pub(super) fn box_prim(&self, value: BasicValueEnum<'ctx>, prim: Prim) -> Result<PointerValue<'ctx>, String> {
        if prim == Prim::Long {
            return self.box_long(value.into_int_value());
        }
        let constructor = match prim {
            Prim::Long => "clorus_value_long",
            Prim::Double => "clorus_value_double",
            Prim::Boolean => "clorus_value_boolean",
        };
        let function = self.module.get_function(constructor).ok_or_else(|| format!("{constructor} not declared"))?;
        Ok(self
            .builder
            .build_call(function, &[value.into()], "boxed")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or_else(|| format!("{constructor} returns no value"))?
            .into_pointer_value())
    }

    /// A long as a value, inline: held in the pointer when it fits in 63
    /// bits (shifted up one, lowest bit set), else boxed by the runtime.
    fn box_long(&self, n: IntValue<'ctx>) -> Result<PointerValue<'ctx>, String> {
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("no function")?;
        let i64_type = self.context.i64_type();
        let ptr = self.context.ptr_type(AddressSpace::default());
        let one = i64_type.const_int(1, false);
        let shifted = self.builder.build_left_shift(n, one, "shifted").unwrap();
        let back = self.builder.build_right_shift(shifted, one, true, "back").unwrap();
        let fits = self.builder.build_int_compare(IntPredicate::EQ, back, n, "fits").unwrap();
        let held_block = self.context.append_basic_block(function, "long_held");
        let boxed_block = self.context.append_basic_block(function, "long_boxed");
        let done = self.context.append_basic_block(function, "long_done");
        self.builder.build_conditional_branch(fits, held_block, boxed_block).unwrap();
        self.builder.position_at_end(held_block);
        let tagged = self.builder.build_or(shifted, i64_type.const_int(clorus_runtime::value::IMMEDIATE_BIT, false), "tagged").unwrap();
        let held = self.builder.build_int_to_ptr(tagged, ptr, "held").unwrap();
        self.builder.build_unconditional_branch(done).unwrap();
        self.builder.position_at_end(boxed_block);
        let constructor = self.module.get_function("clorus_value_long").ok_or("clorus_value_long not declared")?;
        let boxed = self
            .builder
            .build_call(constructor, &[n.into()], "boxed")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or("clorus_value_long returns no value")?
            .into_pointer_value();
        let boxed_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(done).unwrap();
        self.builder.position_at_end(done);
        let phi = self.builder.build_phi(ptr, "long").unwrap();
        phi.add_incoming(&[(&held, held_block), (&boxed, boxed_end)]);
        Ok(phi.as_basic_value().into_pointer_value())
    }

    /// `expr`, which may be primitive, as a value of type `prim` for a
    /// primitive local or loop binding of that type.
    pub(super) fn compile_for_local(&mut self, expr: &Expr, prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        if self.ty(expr) == Ty::Never {
            // Control leaves (a `throw`): there is no value to bind.
            self.compile_expr(expr)?;
            return Ok(self.prim_type(prim).const_zero());
        }
        self.compile_number(expr, prim)
    }
}

/// The raw entry of a hinted `defn` arity, as Clojure's `invokePrim`: its
/// `^long` and `^double` parameters arrive unboxed, and with a primitive
/// return hint it returns the raw value with the exception it raised,
/// `{value, exception}`, the exception null when none was.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct RawSignature {
    /// One per fixed parameter.
    pub params: Vec<Option<Prim>>,
    pub has_rest: bool,
    pub ret: Option<Prim>,
}

impl<'ctx> CodeGen<'ctx> {
    /// The raw entry `arity` has: when a fixed parameter or the return is
    /// hinted `^long` or `^double`.
    pub(super) fn raw_signature(arity: super::bodies::Arity<'_>) -> Option<RawSignature> {
        let params: Vec<Option<Prim>> = arity
            .params
            .iter()
            .enumerate()
            .map(|(i, pattern)| match pattern {
                Pattern::Symbol(_) => Self::hinted_prim(arity.hints.param(i)),
                _ => None,
            })
            .collect();
        let ret = Self::hinted_prim(arity.hints.ret.as_deref());
        (ret.is_some() || params.iter().any(Option::is_some)).then(|| RawSignature {
            params,
            has_rest: arity.rest_param.is_some(),
            ret,
        })
    }

    /// The registered name of the raw entry of the function registered as
    /// `name`.
    pub(super) fn raw_entry_name(name: &str) -> String {
        format!("{name}__raw")
    }

    /// The LLVM type of a raw entry: native or object parameters, the rest
    /// seq, the environment; `{value, exception}` or an object returned.
    pub(super) fn raw_function_type(&self, signature: &RawSignature) -> inkwell::types::FunctionType<'ctx> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let mut params: Vec<inkwell::types::BasicMetadataTypeEnum> = signature
            .params
            .iter()
            .map(|prim| prim.map_or(ptr.into(), |prim| self.prim_type(prim)).into())
            .collect();
        if signature.has_rest {
            params.push(ptr.into());
        }
        params.push(ptr.into());
        match signature.ret {
            Some(ret) => self.raw_return_type(ret).fn_type(&params, false),
            None => ptr.fn_type(&params, false),
        }
    }

    /// `{value, exception}`, what a raw entry returning `prim` returns.
    pub(super) fn raw_return_type(&self, prim: Prim) -> inkwell::types::StructType<'ctx> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        self.context.struct_type(&[self.prim_type(prim), ptr.into()], false)
    }

    /// `{value, exception}` built from its two parts.
    pub(super) fn raw_return(&self, prim: Prim, value: BasicValueEnum<'ctx>, exception: PointerValue<'ctx>) -> BasicValueEnum<'ctx> {
        let pair = self.raw_return_type(prim).get_undef();
        let pair = self.builder.build_insert_value(pair, value, 0, "raw_value").unwrap();
        self.builder.build_insert_value(pair, exception, 1, "raw_exception").unwrap().as_basic_value_enum()
    }

    /// The raw entry a call `(func ...)` of `argc` arguments reaches, if
    /// any: its var's name, its registered name and its signature.
    fn raw_callee(&self, func: &str, argc: usize, scope: &Scope) -> Option<(String, String, RawSignature)> {
        // A raw call raises into an exception target, which only a
        // function returning a value has.
        if !self.prims_enabled() || self.local_prim(func, scope).is_some() {
            return None;
        }
        let (var_name, resolved) = self.static_callee(func, argc)?;
        let signature = self.raw_signatures.get(&resolved)?.clone();
        // A call with an argument count the arity does not take raises
        // "Wrong number of args" through the ordinary path.
        let fixed = signature.params.len();
        let accepts = if signature.has_rest { argc >= fixed } else { argc == fixed };
        accepts.then_some((var_name, resolved, signature))
    }

    /// The type of a call that is not an inlined operator: a hinted
    /// function's return.
    fn infer_function_call(&self, func: &str, args: &[Expr], scope: &Scope) -> Ty {
        match self.raw_callee(func, args.len(), scope).and_then(|(_, _, signature)| signature.ret) {
            Some(ret) => Ty::Prim(ret),
            None => Ty::Object,
        }
    }

    /// `(func args)` through its raw entry, when it has one: the value of
    /// the call, raw when the function's return is hinted.
    pub(super) fn compile_call_raw(&mut self, func: &str, args: &[Expr]) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        let Some((var_name, resolved, signature)) = self.raw_callee(func, args.len(), &Scope::new()) else {
            return Ok(None);
        };
        self.compile_raw_call(&var_name, &resolved, &signature, args).map(Some)
    }

    /// A call of the raw entry of `resolved`. Arguments for primitive
    /// parameters are compiled to their type, as `long` or `double`
    /// converts them; the call goes through the var instead, with boxed
    /// arguments, once the var has been replaced (redefinition,
    /// `with-redefs`).
    fn compile_raw_call(
        &mut self,
        var_name: &str,
        resolved: &str,
        signature: &RawSignature,
        args: &[Expr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let ptr = self.context.ptr_type(AddressSpace::default());
        let raw = self
            .functions
            .get(&Self::raw_entry_name(resolved), &self.module)
            .ok_or_else(|| format!("no raw entry for {resolved}"))?;

        // Arguments in order. Each object is pending until the call is
        // done; raw values need no release.
        let mark = self.temporaries.len();
        let mut values: Vec<(BasicValueEnum<'ctx>, Option<Prim>)> = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let prim = signature.params.get(i).copied().flatten();
            values.push(match prim {
                Some(prim) => (self.compile_as(arg, prim)?, Some(prim)),
                None => (self.compile_argument(arg)?.into(), None),
            });
        }
        let fixed = signature.params.len();
        let rest = if signature.has_rest {
            let rest: Vec<PointerValue<'ctx>> = values[fixed..].iter().map(|(v, _)| v.into_pointer_value()).collect();
            let seq = self.build_rest_args(&rest)?;
            self.hold_temporary(seq);
            Some(seq)
        } else {
            None
        };
        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = values[..fixed].iter().map(|(v, _)| (*v).into()).collect();
        call_args.extend(rest.map(BasicMetadataValueEnum::from));
        call_args.push(ptr.const_null().into());

        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("call outside a function")?;
        let flag = self.globals.get(&Self::direct_flag_name(var_name), &self.module);
        let var = self.globals.get(var_name, &self.module);
        let direct_block = self.context.append_basic_block(function, "raw_direct");
        let merge = self.context.append_basic_block(function, "raw_done");
        let mut incoming: Vec<(BasicValueEnum<'ctx>, BasicBlock<'ctx>)> = Vec::new();
        match (flag, var) {
            (Some(flag), Some(var)) => {
                let through_var = self.context.append_basic_block(function, "raw_through_var");
                let flag = self.builder.build_load(ptr, flag.as_pointer_value(), "direct_flag").unwrap();
                if let Some(load) = flag.into_pointer_value().as_instruction() {
                    load.set_alignment(8).map_err(|e| e.to_string())?;
                    load.set_atomic_ordering(inkwell::AtomicOrdering::Monotonic).map_err(|e| e.to_string())?;
                }
                let is_direct = self.builder.build_is_null(flag.into_pointer_value(), "is_direct").unwrap();
                self.builder.build_conditional_branch(is_direct, direct_block, through_var).unwrap();

                // Replaced: call whatever the var holds, with objects.
                self.builder.position_at_end(through_var);
                let inner = self.temporaries.len();
                let mut boxed = Vec::with_capacity(values.len());
                for (value, prim) in &values {
                    boxed.push(match prim {
                        Some(prim) => {
                            let object = self.box_prim(*value, *prim)?;
                            self.hold_temporary(object);
                            object
                        }
                        None => value.into_pointer_value(),
                    });
                }
                let callee = self.builder.build_load(ptr, var.as_pointer_value(), "var").unwrap().into_pointer_value();
                let result = self.call_value(callee, &boxed, "raw_var_call")?;
                self.release_arguments(inner)?;
                let value = match signature.ret {
                    Some(ret) => {
                        self.raise_if_exception(result);
                        let held = self.temporaries.len();
                        self.hold_temporary(result);
                        let raw = self.coerce_object(result, ret)?;
                        self.release_arguments(held)?;
                        raw
                    }
                    None => result.into(),
                };
                incoming.push((value, self.builder.get_insert_block().unwrap()));
                self.builder.build_unconditional_branch(merge).unwrap();
            }
            _ => {
                self.builder.build_unconditional_branch(direct_block).unwrap();
            }
        }

        self.builder.position_at_end(direct_block);
        let returned = self.builder.build_call(raw, &call_args, "raw_call").unwrap().try_as_basic_value().left().ok_or("a raw entry returns a value")?;
        let value = match signature.ret {
            Some(_) => {
                let pair = returned.into_struct_value();
                let exception = self.builder.build_extract_value(pair, 1, "raised").unwrap().into_pointer_value();
                let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).unwrap();
                let raised = self.context.append_basic_block(function, "raw_raised");
                let ok = self.context.append_basic_block(function, "raw_ok");
                let none = self.builder.build_is_null(exception, "no_exception").unwrap();
                self.builder.build_conditional_branch(none, ok, raised).unwrap();
                self.builder.position_at_end(raised);
                self.raise(exception)?;
                self.builder.position_at_end(ok);
                self.builder.build_extract_value(pair, 0, "raw_value").unwrap()
            }
            None => returned,
        };
        incoming.push((value, self.builder.get_insert_block().unwrap()));
        self.builder.build_unconditional_branch(merge).unwrap();

        self.builder.position_at_end(merge);
        let phi = self.builder.build_phi(value.get_type(), "raw_result").unwrap();
        for (value, block) in &incoming {
            phi.add_incoming(&[(value, *block)]);
        }
        self.release_arguments(mark)?;
        Ok(phi.as_basic_value())
    }

    /// The value of the raw call `(func args)` as an object: boxed when the
    /// function's return is hinted.
    pub(super) fn boxed_call_result(&mut self, func: &str, args: &[Expr], value: BasicValueEnum<'ctx>) -> Result<PointerValue<'ctx>, String> {
        match self.infer_function_call(func, args, &Scope::new()) {
            Ty::Prim(ret) => self.box_prim(value, ret),
            _ => Ok(value.into_pointer_value()),
        }
    }

    /// `expr` as `prim`, converted as `long` or `double` converts it.
    pub(super) fn compile_as(&mut self, expr: &Expr, prim: Prim) -> Result<BasicValueEnum<'ctx>, String> {
        if self.ty(expr) == Ty::Never {
            return self.compile_for_local(expr, prim);
        }
        match prim {
            Prim::Long => self.compile_to_long(expr),
            Prim::Double => self.compile_to_double(expr),
            Prim::Boolean => Err("a boolean is not a hinted number".to_string()),
        }
    }
}

/// The calls that read or write an array without keeping it.
const ARRAY_OPS: [&str; 3] = ["aget", "aset", "alength"];

/// LLVM's fast-math flag allowing reassociation (`LLVMFastMathAllowReassoc`).
const REASSOC: u32 = 1;

/// Whether `func` names one of `ARRAY_OPS`, as written or qualified (a
/// macro's expansion qualifies it; no local can shadow that name).
fn is_array_op(func: &str) -> bool {
    ARRAY_OPS.contains(&func.strip_prefix("clojure.core/").unwrap_or(func))
}

/// Whether `expr` uses the local `name` only as the array of `aget`,
/// `aset` or `alength`, in forms that run in this thread: not in a
/// closure, a `go` block (whose body runs elsewhere, though it is no
/// closure) or a definition; nowhere as a value. A form not known to run
/// here may not mention it at all.
fn only_indexed(name: &str, expr: &Expr) -> bool {
    let is_name = |e: &Expr| match e {
        Expr::Symbol(s) => s == name,
        Expr::Hinted { expr, .. } => matches!(expr.as_ref(), Expr::Symbol(s) if s == name),
        _ => false,
    };
    let rebinds = |bindings: &[(Pattern, Box<Expr>)]| {
        bindings
            .iter()
            .any(|(pattern, _)| !matches!(pattern, Pattern::Symbol(s) if s != name && !ARRAY_OPS.contains(&s.as_str())))
    };
    match expr {
        Expr::Symbol(s) => s != name,
        Expr::Call { func, args, .. } if is_array_op(func) => match args.split_first() {
            Some((array, rest)) if is_name(array) => rest.iter().all(|arg| only_indexed(name, arg)),
            _ => args.iter().all(|arg| only_indexed(name, arg)),
        },
        Expr::Call { func, .. } if func == name || func == super::go_plan::GO => !mentions_name(name, expr),
        Expr::Call { args, .. } => args.iter().all(|arg| only_indexed(name, arg)),
        Expr::Let { bindings, .. } | Expr::Loop { bindings, .. } if rebinds(bindings) => !mentions_name(name, expr),
        Expr::Let { .. }
        | Expr::Loop { .. }
        | Expr::Recur { .. }
        | Expr::If { .. }
        | Expr::Do { .. }
        | Expr::Hinted { .. }
        | Expr::Throw { .. }
        | Expr::Vector(_)
        | Expr::Map(_)
        | Expr::Set(_) => expr.children().into_iter().all(|child| only_indexed(name, child)),
        _ => !mentions_name(name, expr),
    }
}

/// Whether `expr` mentions the name `name` anywhere.
fn mentions_name(name: &str, expr: &Expr) -> bool {
    match expr {
        Expr::Symbol(s) => s == name,
        Expr::Call { func, .. } if func == name => true,
        Expr::SetBang { target, .. } if target == name => true,
        _ => expr.children().into_iter().any(|child| mentions_name(name, child)),
    }
}
