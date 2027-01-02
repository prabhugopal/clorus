//! Where an owned local is read for the last time, so that the read can
//! hand its reference on instead of lending it. `(recur (conj v x) ...)`
//! and `(let [m2 (assoc m :k 1)] ...)` give `conj` and `assoc` the local's
//! only reference, and the runtime changes the collection in place when no
//! other value refers to it (see the runtime's `collections::in_place`).
//! A call through a function value, `(f acc x)`, gives the function its
//! first argument's reference the same way: a compiled arity with an owned
//! entry takes it (see `owned_first_param`), anything else is called as
//! usual and the reference released after (the runtime's
//! `call_owning_first`).
//! Whether anything else refers to it is the runtime's to see, from the
//! reference count; what the compiler guarantees is that the local itself
//! is not read again, and that no value read from it is still borrowed.
//!
//! A read is a last read when, after it, nothing the scope evaluates reads
//! the local. The analysis follows only the forms whose order of
//! evaluation it knows: the branches of `if`, the last form of `do`, the
//! bindings and body of `let`, a nested `loop`'s initial values (not its
//! body, which repeats), the arguments of `recur` and of a call, where the
//! other arguments must not read the local, since a value read from it
//! there would still be borrowed. Anything else (`fn`, `try`, `letfn`,
//! `binding` and the rest) ends the search, so a read there is never
//! moved.
//!
//! The move itself is guarded twice: a recorded read moves only while its
//! name still resolves to the slot it was recorded for (a closure's copy of
//! the local has another slot), and the slot is cleared, so the scope's own
//! release of the local releases nothing.

use std::collections::HashMap;

use super::CodeGen;
use clorus_syntax::{Expr, Pattern};
use inkwell::values::PointerValue;
use inkwell::AddressSpace;

/// The reads recorded as last reads: each read's node, and the slot of the
/// local it reads.
pub(super) type LastUses<'ctx> = HashMap<*const Expr, PointerValue<'ctx>>;

/// The calls that take their first argument's reference at a last read,
/// and change it in place when they can.
pub(super) fn takes_collection(func: &str) -> bool {
    matches!(func, "conj" | "__clorus_conj" | "assoc")
}

/// A last read found: the read, and whether a call takes it to change in
/// place: a `takes_collection` call's collection, or the first argument of
/// a defined function's arity with an owned entry (else the first argument
/// of another call).
struct Read {
    expr: *const Expr,
    collection: bool,
}

impl<'ctx> CodeGen<'ctx> {
    /// Whether `arity` gets an owned entry, taking its first argument's
    /// reference, as `reduce` gives up its accumulator: its first parameter
    /// is a symbol with a last read in the body, and nothing in the arity
    /// makes the parameter other than one object local (a hint, a raw
    /// entry, a `recur` to the function, which rebinds it).
    pub(super) fn owned_first_param(&self, arity: super::bodies::Arity<'_>) -> bool {
        let Some(Pattern::Symbol(name)) = arity.params.first() else { return false };
        if arity.hints.param(0).is_some() || Self::raw_signature(arity).is_some() || super::bounds::has_recur(arity.body) {
            return false;
        }
        let mut found = Vec::new();
        self.tail(name, arity.body, &mut found);
        found.iter().any(|read| read.collection)
    }

    /// Record the last reads of the `let` local `name` (in `slot`) in what
    /// its scope evaluates after binding it: the `later` bindings, then
    /// `body`. Returns the reads recorded, for `forget_last_uses`.
    pub(super) fn record_let_last_uses(
        &mut self,
        name: &str,
        slot: PointerValue<'ctx>,
        later: &[(Pattern, Box<Expr>)],
        body: &Expr,
    ) -> Vec<*const Expr> {
        let mut found = Vec::new();
        self.let_tail(name, later, body, &mut found);
        self.record(found, slot)
    }

    /// Record the last reads of the `loop` local `name` (in `slot`) in one
    /// pass through the loop's `body`.
    pub(super) fn record_loop_last_uses(&mut self, name: &str, slot: PointerValue<'ctx>, body: &Expr) -> Vec<*const Expr> {
        let mut found = Vec::new();
        self.tail(name, body, &mut found);
        self.record(found, slot)
    }

    fn record(&mut self, found: Vec<Read>, slot: PointerValue<'ctx>) -> Vec<*const Expr> {
        found
            .into_iter()
            .map(|read| {
                self.last_uses.insert(read.expr, slot);
                read.expr
            })
            .collect()
    }

    /// Forget `reads`, once the scope that recorded them is compiled.
    pub(super) fn forget_last_uses(&mut self, reads: &[*const Expr]) {
        for read in reads {
            self.last_uses.remove(read);
        }
    }

    /// The var, registered arity and owned entry a call `(func args)` of
    /// `argc` arguments reaches statically, when that arity has an owned
    /// entry and the first argument is one of its fixed parameters (a
    /// variadic arity gets the rest as a seq, as any call builds it).
    pub(super) fn owned_static_callee(&self, func: &str, argc: usize) -> Option<(String, String, inkwell::values::FunctionValue<'ctx>)> {
        let (var_name, resolved) = self.static_callee(func, argc)?;
        let (fixed, has_rest) = self.function_signatures.get(&resolved).copied()?;
        let fits = if has_rest { argc >= fixed } else { argc == fixed };
        if fixed == 0 || !fits {
            return None;
        }
        let owned = self.owned_entries.get(&resolved, &self.module)?;
        Some((var_name, resolved, owned))
    }

    /// Whether `expr` is a recorded last read that `take_last_use` would
    /// move, checked before anything is compiled.
    pub(super) fn can_take_last_use(&self, expr: &Expr) -> bool {
        let Expr::Symbol(name) = expr else { return false };
        let Some(slot) = self.last_uses.get(&(expr as *const Expr)) else { return false };
        self.variables.get(name).is_some_and(|local| local.slot == *slot && local.prim.is_none())
    }

    /// The local `expr` reads, owned, when `expr` is a recorded last read of
    /// it: the reference moves out of the local's slot, which is cleared.
    /// None for any other expression, which the caller compiles as usual.
    pub(super) fn take_last_use(&mut self, expr: &Expr) -> Option<PointerValue<'ctx>> {
        let Expr::Symbol(name) = expr else { return None };
        let slot = *self.last_uses.get(&(expr as *const Expr))?;
        let local = self.variables.get(name)?;
        if local.slot != slot || local.prim.is_some() {
            return None;
        }
        self.materialize(name).ok()?;
        let ptr = self.context.ptr_type(AddressSpace::default());
        let value = self.builder.build_load(ptr, slot, &format!("{name}_moved")).unwrap().into_pointer_value();
        self.builder.build_store(slot, ptr.const_null()).unwrap();
        Some(value)
    }

    /// Whether `expr` reads the local `name`, anywhere in it, closures
    /// included.
    fn mentions(&self, name: &str, expr: &Expr) -> bool {
        self.find_free_variables(expr).iter().any(|free| free == name)
    }

    fn mentions_any<'e>(&self, name: &str, mut exprs: impl Iterator<Item = &'e Expr>) -> bool {
        exprs.any(|expr| self.mentions(name, expr))
    }

    /// The last reads in `expr`, given that nothing evaluated after it reads
    /// `name` and nothing read from `name` before it is still borrowed.
    fn tail(&self, name: &str, expr: &Expr, found: &mut Vec<Read>) {
        match expr {
            // The test's value is used up before a branch runs.
            Expr::If { then_branch, else_branch, .. } => {
                self.tail(name, then_branch, found);
                self.tail(name, else_branch, found);
            }
            // The earlier forms' values are dropped.
            Expr::Do { exprs } => {
                if let Some(last) = exprs.last() {
                    self.tail(name, last, found);
                }
            }
            Expr::Let { bindings, body } => self.let_tail(name, bindings, body, found),
            // A nested loop's initial values are evaluated once, in order;
            // its body repeats.
            Expr::Loop { bindings, body } => {
                for (k, (pattern, init)) in bindings.iter().enumerate() {
                    if !self.read_after(name, &bindings[k + 1..], Some(body)) {
                        self.tail(name, init, found);
                    }
                    if binds(pattern, name) {
                        return;
                    }
                }
            }
            Expr::Recur { args } => self.argument_tails(name, None, args, found),
            Expr::Call { func, args, .. } => {
                // Calling the local itself reads it after its arguments.
                if func == name {
                    return;
                }
                self.argument_tails(name, Some(func), args, found);
            }
            _ => {}
        }
    }

    /// The last reads among `args`, evaluated left to right: an argument is
    /// a tail when no other argument reads `name`. The first argument of a
    /// call that is `name` itself is one: a `takes_collection` call's, or
    /// any other's, which moves it when it calls a function value.
    fn argument_tails(&self, name: &str, func: Option<&str>, args: &[Expr], found: &mut Vec<Read>) {
        for (k, arg) in args.iter().enumerate() {
            let others = args.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, other)| other);
            if self.mentions_any(name, others) {
                continue;
            }
            match arg {
                Expr::Symbol(read) if read == name && k == 0 && func.is_some() => {
                    let collection = func.is_some_and(|func| takes_collection(func) || self.owned_static_callee(func, args.len()).is_some());
                    found.push(Read { expr: arg as *const Expr, collection });
                }
                _ => self.tail(name, arg, found),
            }
        }
    }

    /// The last reads in a `let`'s `bindings` and `body`, evaluated in that
    /// order. Each binding's value is owned by its local, so nothing read
    /// earlier is still borrowed.
    fn let_tail(&self, name: &str, bindings: &[(Pattern, Box<Expr>)], body: &Expr, found: &mut Vec<Read>) {
        for (k, (pattern, init)) in bindings.iter().enumerate() {
            if !self.read_after(name, &bindings[k + 1..], Some(body)) {
                self.tail(name, init, found);
            }
            // Past here the name is another local's.
            if binds(pattern, name) {
                return;
            }
        }
        self.tail(name, body, found);
    }

    /// Whether `bindings`, then `body`, read `name` before rebinding it.
    fn read_after(&self, name: &str, bindings: &[(Pattern, Box<Expr>)], body: Option<&Expr>) -> bool {
        for (pattern, init) in bindings {
            if self.mentions(name, init) {
                return true;
            }
            if binds(pattern, name) {
                return false;
            }
        }
        body.is_some_and(|body| self.mentions(name, body))
    }
}

/// Whether `pattern` binds `name` (destructuring is lowered to symbols
/// before code generation).
fn binds(pattern: &Pattern, name: &str) -> bool {
    matches!(pattern, Pattern::Symbol(bound) if bound == name)
}
