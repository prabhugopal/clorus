//! Counted loops whose array accesses are checked once, before the loop,
//! rather than at each access: loop versioning. An innermost loop
//!
//! ```clojure
//! (loop [j 0] (if (< j n) (do ... (aget b (+ base j)) ... (recur (inc j)))))
//! ```
//!
//! (what `dotimes`, `amap` and `areduce` expand to) runs with `j` from its
//! first value up to `n - 1`, so each access indexed `base + j`, with
//! `base` and `n` unchanged by the loop, reads from `base + first` to
//! `base + n - 1`. When both ends are in the array's bounds, every access
//! is: the loop runs a copy compiled without those bounds checks.
//! Otherwise it runs as compiled before, and fails where it always did,
//! after the same iterations. Computing the ends has no effect (no call,
//! no raise: an overflow chooses the checked loop), so a program cannot
//! tell which copy ran; the checks only stop being repeated. Everything
//! else the loop checks (overflow, an array's type) it still checks.
//!
//! Only innermost loops are copied, so code grows at most twofold.

use super::primitives::{ArrayView, Ty, Want};
use super::*;
use inkwell::values::{BasicValueEnum, IntValue};
use inkwell::IntPredicate;
use std::collections::{HashMap, HashSet};

/// What a loop's copy without bounds checks needs: its counter, where it
/// starts and stops, and the accesses it makes.
pub(super) struct BoundsPlan<'e> {
    init: &'e Expr,
    bound: Bound<'e>,
    accesses: Vec<Access<'e>>,
}

/// Where a counter stops: before a value, or before an array's length.
enum Bound<'e> {
    Value(&'e Expr),
    Length(&'e str),
}

/// An `aget` or `aset` of an array local, indexed by the counter plus
/// `terms`.
struct Access<'e> {
    /// The call's arguments, by address: what `compile_array_access` is
    /// given for this call, and no other.
    key: usize,
    array: &'e str,
    terms: Vec<&'e Expr>,
}

/// The additions an index may be the counter plus a term by.
const ADDS: [&str; 2] = ["+", "unchecked-add"];

/// The core functions a plan takes calls of to be what they are: the loop
/// may not bind any of them again, and below a `let` in it that does, no
/// access is followed.
const RELIED: [&str; 14] = [
    "<",
    "aget",
    "aset",
    "alength",
    "+",
    "-",
    "*",
    "inc",
    "dec",
    "unchecked-add",
    "unchecked-subtract",
    "unchecked-multiply",
    "unchecked-inc",
    "unchecked-dec",
];

impl<'ctx> CodeGen<'ctx> {
    /// The plan for running `(loop bindings body)` without bounds checks
    /// where its accesses are known in range; None for a loop of any
    /// other shape.
    pub(super) fn bounds_plan<'e>(&self, bindings: &'e [(Pattern, Box<Expr>)], body: &'e Expr) -> Option<BoundsPlan<'e>> {
        if !self.prims_enabled() {
            return None;
        }
        let Expr::If { condition, then_branch, else_branch } = body else { return None };
        let Expr::Call { func, args, .. } = condition.as_ref() else { return None };
        if self.inlined(func, &Vec::new()) != Some("<") || args.len() != 2 {
            return None;
        }
        let Expr::Symbol(counter) = &args[0] else { return None };
        let mut inside: HashSet<String> = bindings
            .iter()
            .filter_map(|(pattern, _)| match pattern {
                Pattern::Symbol(name) => Some(name.clone()),
                _ => None,
            })
            .collect();
        if inside.len() != bindings.len() || inside.iter().any(|name| RELIED.contains(&name.as_str())) {
            return None;
        }
        let k = bindings.iter().position(|(pattern, _)| matches!(pattern, Pattern::Symbol(name) if name == counter))?;
        let init = bindings[k].1.as_ref();
        if self.ty(init) != Ty::Prim(Prim::Long) || !self.invariant(init, &inside) {
            return None;
        }
        let bound = match &args[1] {
            Expr::Call { func, args, .. } if self.inlined(func, &Vec::new()) == Some("alength") && args.len() == 1 => match &args[0] {
                Expr::Symbol(array) if !inside.contains(array) && self.array_view(array).is_some() => Bound::Length(array),
                _ => return None,
            },
            value if self.invariant(value, &inside) => Bound::Value(value),
            _ => return None,
        };
        // The counter steps by one, and only where the test held. Only an
        // innermost loop is copied, so code at most doubles.
        let mut stepped = false;
        if !self.steps_by_one(then_branch, k, bindings.len(), counter, &mut stepped)
            || !stepped
            || has_recur(condition)
            || has_recur(else_branch)
            || has_loop(body)
        {
            return None;
        }
        let mut accesses = Vec::new();
        self.collect_accesses(then_branch, counter, &mut inside, &mut HashMap::new(), &mut accesses);
        (!accesses.is_empty()).then_some(BoundsPlan { init, bound, accesses })
    }

    /// Whether every `recur` in `expr` to the loop (not to a function in
    /// it), passing `count` arguments, passes `(inc counter)` as its `k`th:
    /// with neither the counter nor `inc` bound again around it. `found`
    /// is set where there is one.
    fn steps_by_one(&self, expr: &Expr, k: usize, count: usize, counter: &str, found: &mut bool) -> bool {
        let rebinds = |name: &str| name == counter || RELIED.contains(&name);
        match expr {
            Expr::Recur { args } => {
                *found = true;
                args.len() == count
                    && matches!(&args[k], Expr::Call { func, args, .. }
                        if matches!(self.inlined(func, &Vec::new()), Some("inc" | "unchecked-inc"))
                            && matches!(args.as_slice(), [Expr::Symbol(name)] if name == counter))
            }
            Expr::Fn { .. } | Expr::FnMulti { .. } | Expr::Defn { .. } | Expr::DefnMulti { .. } => true,
            Expr::Let { bindings, body } => {
                for (i, (pattern, init)) in bindings.iter().enumerate() {
                    if !self.steps_by_one(init, k, count, counter, found) {
                        return false;
                    }
                    if clorus_syntax::destructure::pattern_names(pattern).iter().any(|name| rebinds(name)) {
                        // Below it, a `recur` would pass another counter or step.
                        return !bindings[i + 1..].iter().any(|(_, init)| has_recur(init)) && !has_recur(body);
                    }
                }
                self.steps_by_one(body, k, count, counter, found)
            }
            // Its functions' recurs are theirs; its body's, the loop's.
            Expr::Letfn { bindings, body } => {
                if bindings.iter().any(|(name, _)| rebinds(name)) {
                    return !has_recur(body);
                }
                self.steps_by_one(body, k, count, counter, found)
            }
            _ => expr.children().into_iter().all(|child| self.steps_by_one(child, k, count, counter, found)),
        }
    }

    /// The accesses in `expr`, in forms that run as the loop's body does
    /// (not in a closure, a `go` block or a `try`), to an array local
    /// bound outside the loop, indexed by the counter plus terms the loop
    /// does not change. `inside` names what the loop binds (no term may
    /// read it); `aliases`, locals bound in the loop to the counter plus
    /// such terms.
    fn collect_accesses<'e>(
        &self,
        expr: &'e Expr,
        counter: &str,
        inside: &mut HashSet<String>,
        aliases: &mut HashMap<String, Vec<&'e Expr>>,
        out: &mut Vec<Access<'e>>,
    ) {
        match expr {
            Expr::Call { func, args, .. } if matches!(self.inlined(func, &Vec::new()), Some("aget" | "aset")) && args.len() >= 2 => {
                if let Expr::Symbol(array) = &args[0] {
                    if !inside.contains(array) && self.array_view(array).is_some() {
                        if let Some(terms) = self.offset(&args[1], counter, inside, aliases) {
                            out.push(Access { key: args.as_ptr() as usize, array, terms });
                        }
                    }
                }
                for arg in args {
                    self.collect_accesses(arg, counter, inside, aliases, out);
                }
            }
            Expr::Call { func, args, .. } if func != super::go_plan::GO => {
                for arg in args {
                    self.collect_accesses(arg, counter, inside, aliases, out);
                }
            }
            Expr::Let { bindings, body } => {
                // Its locals are the loop's own while it lasts.
                let (saved_inside, saved_aliases) = (inside.clone(), aliases.clone());
                let mut shadowed = false;
                for (pattern, init) in bindings {
                    self.collect_accesses(init, counter, inside, aliases, out);
                    match pattern {
                        Pattern::Symbol(name) if name != counter && !RELIED.contains(&name.as_str()) => {
                            match self.offset(init, counter, inside, aliases) {
                                Some(terms) => aliases.insert(name.clone(), terms),
                                None => aliases.remove(name),
                            };
                            inside.insert(name.clone());
                        }
                        // The counter or a function a plan relies on bound
                        // again, or a pattern: what follows is not followed.
                        _ => {
                            shadowed = true;
                            break;
                        }
                    }
                }
                if !shadowed {
                    self.collect_accesses(body, counter, inside, aliases, out);
                }
                *inside = saved_inside;
                *aliases = saved_aliases;
            }
            Expr::If { .. } | Expr::Do { .. } | Expr::Hinted { .. } | Expr::Recur { .. } | Expr::Throw { .. } | Expr::Vector(_) | Expr::Map(_) | Expr::Set(_) => {
                for child in expr.children() {
                    self.collect_accesses(child, counter, inside, aliases, out);
                }
            }
            _ => {}
        }
    }

    /// `expr` as the counter plus terms the loop does not change: the
    /// counter, a local bound to such a sum, or `(+ a b)` of one and a term.
    fn offset<'e>(&self, expr: &'e Expr, counter: &str, inside: &HashSet<String>, aliases: &HashMap<String, Vec<&'e Expr>>) -> Option<Vec<&'e Expr>> {
        match expr {
            Expr::Symbol(name) if name == counter => Some(Vec::new()),
            Expr::Symbol(name) => aliases.get(name).cloned(),
            Expr::Hinted { expr, .. } => self.offset(expr, counter, inside, aliases),
            Expr::Call { func, args, .. } if args.len() == 2 && self.inlined(func, &Vec::new()).is_some_and(|f| ADDS.contains(&f)) => {
                let (a, b) = (&args[0], &args[1]);
                if let Some(mut terms) = self.offset(a, counter, inside, aliases) {
                    if self.invariant(b, inside) {
                        terms.push(b);
                        return Some(terms);
                    }
                }
                if self.invariant(a, inside) {
                    if let Some(mut terms) = self.offset(b, counter, inside, aliases) {
                        terms.push(a);
                        return Some(terms);
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Whether `expr` is integer arithmetic (`+`, `-`, `*`, `inc`, `dec`
    /// and their unchecked forms) on long literals and long locals bound
    /// outside the loop (none `inside` names): a value the loop never
    /// changes, computed without effects.
    fn invariant(&self, expr: &Expr, inside: &HashSet<String>) -> bool {
        match expr {
            Expr::Long(_) => true,
            Expr::Symbol(name) => !inside.contains(name) && self.variables.get(name).is_some_and(|local| local.prim == Some(Prim::Long)),
            Expr::Hinted { expr, .. } => self.invariant(expr, inside),
            Expr::Call { func, args, .. } => {
                let arity = match self.inlined(func, &Vec::new()) {
                    Some("inc" | "dec" | "unchecked-inc" | "unchecked-dec") => args.len() == 1,
                    // As the loop folds them, left to right.
                    Some("+" | "*") => args.len() >= 2,
                    Some("-" | "unchecked-add" | "unchecked-subtract" | "unchecked-multiply") => args.len() == 2,
                    _ => false,
                };
                arity && args.iter().all(|arg| self.invariant(arg, inside))
            }
            _ => false,
        }
    }

    /// The array local `name`'s view, when it has one.
    fn array_view(&self, name: &str) -> Option<ArrayView<'ctx>> {
        self.variables.get(name).and_then(|local| local.view)
    }

    /// `(loop bindings body)`, run without the bounds checks `plan` finds
    /// redundant where its ranges hold, else as compiled before.
    pub(super) fn compile_versioned_loop(
        &mut self,
        plan: BoundsPlan<'_>,
        bindings: &[(Pattern, Box<Expr>)],
        body: &Expr,
        want: Want,
    ) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        let function = self.builder.get_insert_block().and_then(|b| b.get_parent()).ok_or("loop outside a function")?;
        let in_range = self.ranges_hold(&plan)?;
        let fast = self.context.append_basic_block(function, "loop_in_bounds");
        let slow = self.context.append_basic_block(function, "loop_checked");
        let done = self.context.append_basic_block(function, "loop_versions_done");
        self.builder.build_conditional_branch(in_range, fast, slow).unwrap();

        let mut results = Vec::new();
        for (block, unchecked) in [(fast, true), (slow, false)] {
            self.builder.position_at_end(block);
            if unchecked {
                self.unchecked_accesses.extend(plan.accesses.iter().map(|access| access.key));
            }
            let value = self.compile_loop_once(bindings, body, want);
            if unchecked {
                for access in &plan.accesses {
                    self.unchecked_accesses.remove(&access.key);
                }
            }
            let value = value?;
            let end = self.builder.get_insert_block().unwrap();
            if end.get_terminator().is_none() {
                results.push((value, end));
                self.builder.build_unconditional_branch(done).unwrap();
            }
        }
        self.builder.position_at_end(done);
        let values: Vec<_> = results.iter().filter_map(|(value, block)| value.map(|value| (value, *block))).collect();
        match values.first() {
            Some((first, _)) if want != Want::Nothing => {
                let phi = self.builder.build_phi(first.get_type(), "loop_version_result").unwrap();
                for (value, block) in &values {
                    phi.add_incoming(&[(value, *block)]);
                }
                Ok(Some(phi.as_basic_value()))
            }
            _ => Ok(None),
        }
    }

    /// An `i1`: whether the loop runs at least once and every access
    /// `plan` names stays in its array's bounds, and in Java's int index
    /// range, for every value the counter takes. Computed without effects:
    /// an overflow anywhere makes it false.
    fn ranges_hold(&mut self, plan: &BoundsPlan<'_>) -> Result<IntValue<'ctx>, String> {
        let i64_type = self.context.i64_type();
        let (first, mut ok) = self.range_value(plan.init)?;
        let end = match plan.bound {
            Bound::Value(value) => {
                let (end, end_ok) = self.range_value(value)?;
                ok = self.builder.build_and(ok, end_ok, "end_ok").unwrap();
                end
            }
            Bound::Length(array) => {
                let (len, cast) = self.view_length(array)?;
                ok = self.builder.build_and(ok, cast, "cast_ok").unwrap();
                len
            }
        };
        let runs = self.builder.build_int_compare(IntPredicate::SLT, first, end, "runs").unwrap();
        ok = self.builder.build_and(ok, runs, "runs_ok").unwrap();
        // The last value the counter takes; no overflow, as it is below `end`.
        let last = self.builder.build_int_sub(end, i64_type.const_int(1, false), "last").unwrap();
        let int_max = i64_type.const_int(i32::MAX as u64, false);
        for access in &plan.accesses {
            let mut base = i64_type.const_zero();
            for term in access.terms.clone() {
                let (value, value_ok) = self.range_value(term)?;
                let (sum, sum_ok) = self.checked_add(base, value)?;
                base = sum;
                ok = self.builder.build_and(ok, value_ok, "term_ok").unwrap();
                ok = self.builder.build_and(ok, sum_ok, "base_ok").unwrap();
            }
            let (low, low_ok) = self.checked_add(base, first)?;
            let (high, high_ok) = self.checked_add(base, last)?;
            let (len, cast) = self.view_length(access.array)?;
            let checks = [
                low_ok,
                high_ok,
                cast,
                self.builder.build_int_compare(IntPredicate::SGE, low, i64_type.const_zero(), "low_in").unwrap(),
                self.builder.build_int_compare(IntPredicate::SLT, high, len, "high_in").unwrap(),
                self.builder.build_int_compare(IntPredicate::SLE, high, int_max, "high_int").unwrap(),
            ];
            for check in checks {
                ok = self.builder.build_and(ok, check, "in_range").unwrap();
            }
        }
        Ok(ok)
    }

    /// An array local's length and whether its cast holds, from its view.
    fn view_length(&mut self, array: &str) -> Result<(IntValue<'ctx>, IntValue<'ctx>), String> {
        let view = self.array_view(array).ok_or_else(|| format!("{array} has no view"))?;
        let len = self.builder.build_load(self.context.i64_type(), view.len, "range_len").unwrap().into_int_value();
        let cast = self.builder.build_load(self.context.bool_type(), view.cast, "range_cast").unwrap().into_int_value();
        Ok((len, cast))
    }

    /// The value of an `invariant` expression and an `i1` saying it did
    /// not overflow: computed as the loop computes it, but never raising.
    fn range_value(&mut self, expr: &Expr) -> Result<(IntValue<'ctx>, IntValue<'ctx>), String> {
        let i64_type = self.context.i64_type();
        let yes = self.context.bool_type().const_all_ones();
        match expr {
            Expr::Long(n) => Ok((i64_type.const_int(*n as u64, true), yes)),
            Expr::Symbol(name) => {
                let slot = self.variables.get(name).ok_or_else(|| format!("local not found: {name}"))?.slot;
                Ok((self.builder.build_load(i64_type, slot, name).unwrap().into_int_value(), yes))
            }
            Expr::Hinted { expr, .. } => self.range_value(expr),
            Expr::Call { func, args, .. } => {
                let op = self.inlined(func, &Vec::new()).ok_or("not arithmetic")?.trim_start_matches("unchecked-").to_string();
                let mut values = Vec::new();
                let mut ok = yes;
                for arg in args {
                    let (value, value_ok) = self.range_value(arg)?;
                    ok = self.builder.build_and(ok, value_ok, "arg_ok").unwrap();
                    values.push(value);
                }
                let one = i64_type.const_int(1, false);
                let (mut acc, rest) = match op.as_str() {
                    "inc" => return self.checked_op("llvm.sadd.with.overflow", values[0], one).map(|(v, o)| (v, self.builder.build_and(ok, o, "ok").unwrap())),
                    "dec" => return self.checked_op("llvm.ssub.with.overflow", values[0], one).map(|(v, o)| (v, self.builder.build_and(ok, o, "ok").unwrap())),
                    _ => (values[0], &values[1..]),
                };
                let intrinsic = match op.as_str() {
                    "add" | "+" => "llvm.sadd.with.overflow",
                    "subtract" | "-" => "llvm.ssub.with.overflow",
                    _ => "llvm.smul.with.overflow",
                };
                for value in rest {
                    let (next, next_ok) = self.checked_op(intrinsic, acc, *value)?;
                    acc = next;
                    ok = self.builder.build_and(ok, next_ok, "ok").unwrap();
                }
                Ok((acc, ok))
            }
            _ => Err("not an invariant expression".to_string()),
        }
    }

    fn checked_add(&mut self, a: IntValue<'ctx>, b: IntValue<'ctx>) -> Result<(IntValue<'ctx>, IntValue<'ctx>), String> {
        self.checked_op("llvm.sadd.with.overflow", a, b)
    }

    /// `a op b` and an `i1` saying it did not overflow.
    fn checked_op(&mut self, intrinsic: &str, a: IntValue<'ctx>, b: IntValue<'ctx>) -> Result<(IntValue<'ctx>, IntValue<'ctx>), String> {
        let declaration = inkwell::intrinsics::Intrinsic::find(intrinsic)
            .and_then(|i| i.get_declaration(&self.module, &[self.context.i64_type().into()]))
            .ok_or_else(|| format!("{intrinsic} is unavailable"))?;
        let pair = self
            .builder
            .build_call(declaration, &[a.into(), b.into()], "range")
            .unwrap()
            .try_as_basic_value()
            .left()
            .ok_or("checked arithmetic returns no value")?
            .into_struct_value();
        let value = self.builder.build_extract_value(pair, 0, "range_value").unwrap().into_int_value();
        let overflowed = self.builder.build_extract_value(pair, 1, "range_overflowed").unwrap().into_int_value();
        Ok((value, self.builder.build_not(overflowed, "range_ok").unwrap()))
    }
}

/// Whether `expr` holds a `recur` to the loop it is in: not one in a
/// function (a `letfn`'s functions included), whose recurs are its own.
pub(super) fn has_recur(expr: &Expr) -> bool {
    match expr {
        Expr::Recur { .. } => true,
        Expr::Fn { .. } | Expr::FnMulti { .. } | Expr::Defn { .. } | Expr::DefnMulti { .. } => false,
        Expr::Letfn { body, .. } => has_recur(body),
        _ => expr.children().into_iter().any(has_recur),
    }
}

/// Whether `expr` holds a loop anywhere, a function's included.
fn has_loop(expr: &Expr) -> bool {
    matches!(expr, Expr::Loop { .. }) || expr.children().into_iter().any(has_loop)
}
