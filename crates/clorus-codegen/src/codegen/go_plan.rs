//! Source-level control-flow planning for native go continuations.
//! Slots identify lexical values; recur updates loop parameters simultaneously.
//! This module is independent of LLVM, the scheduler, JIT, and AOT.

use clorus_syntax::pos::Pos;
use clorus_syntax::{Expr, Pattern};
use std::collections::BTreeMap;

pub(super) type Slot = usize;
pub(super) type State = usize;
pub(super) type Scope = BTreeMap<String, Slot>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParkingOperation {
    Take,
    Put,
    Alts,
}

/// The form clojure.core.async's `go` macro expands to; the compiler
/// turns its body into a state machine.
pub(crate) const GO: &str = "__clorus-go";
/// The forms its `<!`, `>!` and `alts!` macros expand to.
pub(crate) const PARK_TAKE: &str = "__clorus-park-take";
pub(crate) const PARK_PUT: &str = "__clorus-park-put";
pub(crate) const PARK_ALTS: &str = "__clorus-park-alts";

/// A call's name without `clojure.core/`, as the compiler's own forms are
/// written by the macros that expand to them.
pub(crate) fn intrinsic(func: &str) -> &str {
    func.strip_prefix("clojure.core/").unwrap_or(func)
}

/// Whether `func` is a go block.
pub(crate) fn is_go(func: &str) -> bool {
    intrinsic(func) == GO
}

impl ParkingOperation {
    pub(crate) fn named(name: &str) -> Option<Self> {
        match intrinsic(name) {
            PARK_TAKE => Some(Self::Take),
            PARK_PUT => Some(Self::Put),
            PARK_ALTS => Some(Self::Alts),
            _ => None,
        }
    }

    /// The name a program writes it by: `<!`, `>!`, `alts!`.
    pub(crate) fn written(self) -> &'static str {
        match self {
            Self::Take => "<!",
            Self::Put => ">!",
            Self::Alts => "alts!",
        }
    }
    pub fn runtime_name(self) -> &'static str {
        match self {
            Self::Take => "clorus_chan_park_take",
            Self::Put => "clorus_chan_park_put",
            Self::Alts => "clorus_chan_park_alts",
        }
    }
    fn arity(self) -> usize {
        if self == Self::Put {
            2
        } else {
            1
        }
    }
}

#[derive(Debug)]
pub(super) enum Node {
    Eval {
        expression: Expr,
        scope: Scope,
        destination: Slot,
        next: State,
    },
    Bind {
        pattern: Pattern,
        source: Slot,
        bindings: Scope,
        scope: Scope,
        next: State,
    },
    Branch {
        condition: Slot,
        yes: State,
        no: State,
    },
    Copy {
        assignments: Vec<(Slot, Slot)>,
        next: State,
    },
    Jump(State),
    Park {
        operation: ParkingOperation,
        arguments: Vec<Slot>,
        resume: State,
    },
    Resume {
        destination: Slot,
        next: State,
    },
    Return(Slot),
}

#[derive(Debug)]
pub(super) struct GoPlan {
    pub nodes: Vec<Node>,
    pub slots: usize,
    pub entry: State,
    pub captures: Vec<String>,
}

#[derive(Clone)]
struct LoopTarget {
    entry: State,
    parameters: Vec<Slot>,
}

impl GoPlan {
    pub fn build(forms: &[Expr], captures: Vec<String>) -> Result<Self, String> {
        let scope = captures
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        let mut plan = Self {
            slots: captures.len(),
            captures,
            nodes: Vec::new(),
            entry: 0,
        };
        let result = plan.slot();
        let end = plan.push(Node::Return(result));
        plan.entry = plan.sequence(forms, &scope, result, end, None, true)?;
        Ok(plan)
    }
    fn slot(&mut self) -> Slot {
        let slot = self.slots;
        self.slots += 1;
        slot
    }
    fn push(&mut self, node: Node) -> State {
        let state = self.nodes.len();
        self.nodes.push(node);
        state
    }

    fn sequence(
        &mut self,
        forms: &[Expr],
        scope: &Scope,
        result: Slot,
        next: State,
        target: Option<&LoopTarget>,
        tail: bool,
    ) -> Result<State, String> {
        let Some((last, before)) = forms.split_last() else {
            return self.lower(&Expr::Nil, scope, result, next, target, false);
        };
        let mut entry = self.lower(last, scope, result, next, target, tail)?;
        for form in before.iter().rev() {
            let ignored = self.slot();
            entry = self.lower(form, scope, ignored, entry, target, false)?;
        }
        Ok(entry)
    }

    fn bind(&mut self, pattern: &Pattern, scope: &mut Scope) -> Result<Scope, String> {
        // Patterns arrive lowered to symbols (clorus_syntax::destructure).
        let bound = clorus_syntax::destructure::pattern_names(pattern);
        let mut bindings = Scope::new();
        for name in bound {
            let slot = self.slot();
            scope.insert(name.clone(), slot);
            bindings.insert(name, slot);
        }
        Ok(bindings)
    }

    // One step of the go-block lowering: the arguments are the scope and
    // loop state that every step threads through.
    #[allow(clippy::too_many_arguments)]
    fn lower_bindings(
        &mut self,
        bindings: &[(Pattern, Box<Expr>)],
        body: &Expr,
        scope: &Scope,
        result: Slot,
        next: State,
        outer_loop: Option<&LoopTarget>,
        tail: bool,
        is_loop: bool,
    ) -> Result<State, String> {
        let mut body_scope = scope.clone();
        let mut prepared = Vec::new();
        for (pattern, expression) in bindings {
            let before = body_scope.clone();
            let source = self.slot();
            let bound = self.bind(pattern, &mut body_scope)?;
            prepared.push((pattern, expression, before, source, bound));
        }
        let loop_target = if is_loop {
            Some(LoopTarget {
                entry: self.push(Node::Jump(usize::MAX)),
                parameters: prepared.iter().map(|item| item.3).collect(),
            })
        } else {
            None
        };
        let mut entry = self.lower(
            body,
            &body_scope,
            result,
            next,
            loop_target.as_ref().or(outer_loop),
            if is_loop { true } else { tail },
        )?;
        if let Some(loop_target) = &loop_target {
            // Re-destructure parameters on each back-edge, without rerunning
            // initializers. The initialization path must also bind sequentially.
            let mut reentry = entry;
            for (pattern, _, before, source, bound) in prepared.iter().rev() {
                reentry = self.push(Node::Bind {
                    pattern: (*pattern).clone(),
                    source: *source,
                    bindings: bound.clone(),
                    scope: before.clone(),
                    next: reentry,
                });
            }
            self.nodes[loop_target.entry] = Node::Jump(reentry);
        }
        for (pattern, expression, before, source, bound) in prepared.into_iter().rev() {
            entry = self.push(Node::Bind {
                pattern: pattern.clone(),
                source,
                bindings: bound,
                scope: before.clone(),
                next: entry,
            });
            entry = self.lower(expression, &before, source, entry, outer_loop, false)?;
        }
        Ok(entry)
    }

    fn lower(
        &mut self,
        expression: &Expr,
        scope: &Scope,
        result: Slot,
        next: State,
        target: Option<&LoopTarget>,
        tail: bool,
    ) -> Result<State, String> {
        match expression {
            // A hint changes no control flow: its expression is lowered.
            Expr::Hinted { expr, .. } => self.lower(expr, scope, result, next, target, tail),
            Expr::Do { exprs } => self.sequence(exprs, scope, result, next, target, tail),
            Expr::Let { bindings, body } => {
                self.lower_bindings(bindings, body, scope, result, next, target, tail, false)
            }
            Expr::Loop { bindings, body } => {
                self.lower_bindings(bindings, body, scope, result, next, target, tail, true)
            }
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let yes = self.lower(then_branch, scope, result, next, target, tail)?;
                let no = self.lower(else_branch, scope, result, next, target, tail)?;
                let test = self.slot();
                let branch = self.push(Node::Branch {
                    condition: test,
                    yes,
                    no,
                });
                self.lower(condition, scope, test, branch, target, false)
            }
            Expr::Recur { args } => {
                let target =
                    target.ok_or("recur in go requires an enclosing loop inside that go")?;
                if !tail {
                    return Err("recur in go must be in tail position".into());
                }
                if args.len() != target.parameters.len() {
                    return Err(format!(
                        "recur argument count mismatch: expected {}, got {}",
                        target.parameters.len(),
                        args.len()
                    ));
                }
                let values: Vec<_> = args.iter().map(|_| self.slot()).collect();
                let mut entry = self.push(Node::Copy {
                    assignments: target
                        .parameters
                        .iter()
                        .copied()
                        .zip(values.iter().copied())
                        .collect(),
                    next: target.entry,
                });
                for (arg, slot) in args.iter().zip(values).rev() {
                    entry = self.lower(arg, scope, slot, entry, Some(target), false)?;
                }
                Ok(entry)
            }
            Expr::Call { func, args, .. } if ParkingOperation::named(func).is_some() => {
                let operation = ParkingOperation::named(func).unwrap();
                if args.len() != operation.arity() {
                    return Err(format!(
                        "{} requires {} argument(s)",
                        operation.written(),
                        operation.arity()
                    ));
                }
                let arguments: Vec<_> = args.iter().map(|_| self.slot()).collect();
                let resume = self.push(Node::Resume {
                    destination: result,
                    next,
                });
                let mut entry = self.push(Node::Park {
                    operation,
                    arguments: arguments.clone(),
                    resume,
                });
                for (arg, slot) in args.iter().zip(arguments).rev() {
                    entry = self.lower(arg, scope, slot, entry, target, false)?;
                }
                Ok(entry)
            }
            // These expressions establish independent execution boundaries.
            Expr::Call { func, .. } if is_go(func) || func == "lazy-seq" => {
                self.eval(expression.clone(), scope.clone(), result, next)
            }
            Expr::Call { func, args, pos } if args.iter().any(needs_lowering) => {
                let (lowered, extended, operands) = self.operands(args, scope, Some(func));
                let end = self.eval(
                    Expr::Call {
                        func: func.clone(),
                        args: lowered,
                        pos: *pos,
                    },
                    extended,
                    result,
                    next,
                )?;
                self.lower_operands(args, operands, scope, end, target)
            }
            Expr::List(items, pos) if !items.is_empty() && items.iter().any(needs_lowering) => {
                // The reader retains primitive operator applications as
                // List nodes. Normalize them through the same operand graph.
                if let Expr::Symbol(func) = &items[0] {
                    return self.lower(
                        &Expr::Call {
                            func: func.clone(),
                            args: items[1..].to_vec(),
                            pos: *pos,
                        },
                        scope,
                        result,
                        next,
                        target,
                        tail,
                    );
                }
                if matches!(items[0], Expr::Keyword(_)) {
                    let (mut lowered, extended, operands) = self.operands(&items[1..], scope, None);
                    lowered.insert(0, items[0].clone());
                    let end = self.eval(Expr::List(lowered, *pos), extended, result, next)?;
                    return self.lower_operands(&items[1..], operands, scope, end, target);
                }
                let (mut lowered, extended, operands) = self.operands(items, scope, None);
                let Expr::Symbol(func) = lowered.remove(0) else {
                    unreachable!()
                };
                let end = self.eval(
                    Expr::Call {
                        func,
                        args: lowered,
                        pos: Pos::NONE,
                    },
                    extended,
                    result,
                    next,
                )?;
                self.lower_operands(items, operands, scope, end, target)
            }
            Expr::Vector(items) | Expr::Set(items) if items.iter().any(needs_lowering) => {
                let (lowered, extended, operands) = self.operands(items, scope, None);
                let rebuilt = if matches!(expression, Expr::Vector(_)) {
                    Expr::Vector(lowered)
                } else {
                    Expr::Set(lowered)
                };
                let end = self.eval(rebuilt, extended, result, next)?;
                self.lower_operands(items, operands, scope, end, target)
            }
            Expr::Map(pairs)
                if pairs
                    .iter()
                    .any(|(k, v)| needs_lowering(k) || needs_lowering(v)) =>
            {
                let items: Vec<_> = pairs
                    .iter()
                    .flat_map(|(k, v)| [k.clone(), v.clone()])
                    .collect();
                let (lowered, extended, operands) = self.operands(&items, scope, None);
                let rebuilt = Expr::Map(
                    lowered
                        .as_chunks::<2>().0.iter()
                        .map(|p| (p[0].clone(), p[1].clone()))
                        .collect(),
                );
                let end = self.eval(rebuilt, extended, result, next)?;
                self.lower_operands(&items, operands, scope, end, target)
            }
            Expr::Deref { expr } | Expr::Throw { expr, .. } if needs_lowering(expr) => {
                let items = std::slice::from_ref(expr.as_ref());
                let (mut lowered, extended, operands) = self.operands(items, scope, None);
                let expr = Box::new(lowered.remove(0));
                let rebuilt = match expression {
                    Expr::Throw { pos, .. } => Expr::Throw { expr, pos: *pos },
                    _ => Expr::Deref { expr },
                };
                let end = self.eval(rebuilt, extended, result, next)?;
                self.lower_operands(items, operands, scope, end, target)
            }
            Expr::SetBang {
                target: name,
                value,
            } => {
                if let Some(destination) = scope.get(name) {
                    let source = self.slot();
                    let copy = self.push(Node::Copy {
                        assignments: vec![(*destination, source), (result, source)],
                        next,
                    });
                    self.lower(value, scope, source, copy, target, false)
                } else if needs_lowering(value) {
                    let items = std::slice::from_ref(value.as_ref());
                    let (mut lowered, extended, operands) = self.operands(items, scope, Some(name));
                    let end = self.eval(
                        Expr::SetBang {
                            target: name.clone(),
                            value: Box::new(lowered.remove(0)),
                        },
                        extended,
                        result,
                        next,
                    )?;
                    self.lower_operands(items, operands, scope, end, target)
                } else {
                    self.eval(expression.clone(), scope.clone(), result, next)
                }
            }
            _ => {
                if contains_parking(expression) {
                    let form = format!("{expression:?}")
                        .chars()
                        .take(240)
                        .collect::<String>();
                    return Err(format!("parking across this go expression is not implemented yet (try/finally, binding, dosync, or letfn): {form}"));
                }
                self.eval(expression.clone(), scope.clone(), result, next)
            }
        }
    }

    fn eval(
        &mut self,
        expression: Expr,
        scope: Scope,
        destination: Slot,
        next: State,
    ) -> Result<State, String> {
        Ok(self.push(Node::Eval {
            expression,
            scope,
            destination,
            next,
        }))
    }
    fn operands(
        &mut self,
        items: &[Expr],
        scope: &Scope,
        callee: Option<&String>,
    ) -> (Vec<Expr>, Scope, Vec<Slot>) {
        let mut extended = scope.clone();
        let mut expressions = Vec::new();
        let mut slots = Vec::new();
        for _ in items {
            let slot = self.slot();
            let mut name = format!("__go_operand_{}", slot);
            while extended.contains_key(&name) || callee == Some(&name) {
                name.push('_');
            }
            extended.insert(name.clone(), slot);
            expressions.push(Expr::Symbol(name));
            slots.push(slot);
        }
        (expressions, extended, slots)
    }
    fn lower_operands(
        &mut self,
        items: &[Expr],
        slots: Vec<Slot>,
        scope: &Scope,
        next: State,
        target: Option<&LoopTarget>,
    ) -> Result<State, String> {
        let mut entry = next;
        for (item, slot) in items.iter().zip(slots).rev() {
            entry = self.lower(item, scope, slot, entry, target, false)?;
        }
        Ok(entry)
    }
}

// Control flow nested in an eager operand must use the same graph even if
// that operand itself does not suspend (notably local assignment and recur).
fn needs_lowering(expr: &Expr) -> bool {
    match expr {
        Expr::Let { .. }
        | Expr::Loop { .. }
        | Expr::If { .. }
        | Expr::Do { .. }
        | Expr::Recur { .. }
        | Expr::SetBang { .. } => true,
        Expr::Call { func, args, .. } => {
            !is_go(func)
                && func != "lazy-seq"
                && (ParkingOperation::named(func).is_some() || args.iter().any(needs_lowering))
        }
        Expr::Vector(items) | Expr::Set(items) | Expr::List(items, ..) => {
            items.iter().any(needs_lowering)
        }
        Expr::Map(pairs) => pairs
            .iter()
            .any(|(k, v)| needs_lowering(k) || needs_lowering(v)),
        Expr::Deref { expr } | Expr::Hinted { expr, .. } | Expr::Throw { expr, .. } => needs_lowering(expr),
        _ => contains_parking(expr),
    }
}

/// Suspension in this execution boundary, excluding data and delayed bodies.
pub(super) fn contains_parking(expr: &Expr) -> bool {
    match expr {
        Expr::Call { func, args, .. } => {
            if is_go(func) || func == "lazy-seq" {
                false
            } else {
                ParkingOperation::named(func).is_some() || args.iter().any(contains_parking)
            }
        }
        Expr::Let { bindings, body } | Expr::Loop { bindings, body } => {
            bindings.iter().any(|(_, e)| contains_parking(e)) || contains_parking(body)
        }
        Expr::Letfn { body, .. } => contains_parking(body),
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            contains_parking(condition)
                || contains_parking(then_branch)
                || contains_parking(else_branch)
        }
        Expr::Do { exprs }
        | Expr::Vector(exprs)
        | Expr::List(exprs, ..)
        | Expr::Set(exprs) => exprs.iter().any(contains_parking),
        Expr::Map(pairs) => pairs
            .iter()
            .any(|(k, v)| contains_parking(k) || contains_parking(v)),
        Expr::Binding { bindings, body } => {
            bindings.iter().any(|(_, e)| contains_parking(e)) || contains_parking(body)
        }
        Expr::Try {
            body,
            catch_clauses,
            finally_block,
        } => {
            contains_parking(body)
                || catch_clauses.iter().any(|c| contains_parking(&c.handler))
                || finally_block.as_ref().is_some_and(|e| contains_parking(e))
        }
        Expr::Recur { args } => args.iter().any(contains_parking),
        Expr::Deref { expr }
        | Expr::Hinted { expr, .. }
        | Expr::Throw { expr, .. } => contains_parking(expr),
        Expr::SetBang { value, .. } | Expr::Def { value: Some(value), .. } => contains_parking(value),
        Expr::Def { value: None, .. } => false,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clorus_syntax::parse;
    #[test]
    fn nested_parking_respects_execution_boundaries() {
        for source in [
            "(let [a 1 b (__clorus-park-take ch)] b)",
            "(loop [x 0] (if (< x 3) (recur (__clorus-park-take ch)) x))",
            "(+ 1 (__clorus-park-take ch))",
        ] {
            assert!(contains_parking(&parse(source).unwrap()[0]), "{source}");
        }
        for source in [
            "(fn [] (__clorus-park-take ch))",
            "(__clorus-go (__clorus-park-take ch))",
            "'(__clorus-park-take ch)",
            "(lazy-seq (__clorus-park-take ch))",
        ] {
            assert!(!contains_parking(&parse(source).unwrap()[0]), "{source}");
        }
    }
    #[test]
    fn loop_has_a_simultaneous_copy_back_edge() {
        let forms = parse("(loop [x 1 y 2] (do (__clorus-park-take ch) (recur y x)))").unwrap();
        let plan = GoPlan::build(&forms, vec!["ch".into()]).unwrap();
        let copies: Vec<_> = plan
            .nodes
            .iter()
            .filter_map(|n| {
                if let Node::Copy { assignments, next } = n {
                    Some((assignments, next))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].0.len(), 2);
        assert!(copies[0].0.iter().all(|(dest, source)| dest != source));
        assert!(matches!(plan.nodes[*copies[0].1], Node::Jump(_)));
    }
    #[test]
    fn invalid_recur_and_cleanup_scopes_fail_in_planning() {
        for (source, error) in [
            ("(recur 1)", "enclosing loop"),
            ("(loop [x 0] (do (recur 1) x))", "tail position"),
            ("(loop [x 0] (recur))", "argument count mismatch"),
            ("(try (__clorus-park-take ch) (finally nil))", "not implemented yet"),
            ("(binding [*x* 1] (__clorus-park-take ch))", "not implemented yet"),
        ] {
            assert!(
                GoPlan::build(&parse(source).unwrap(), vec!["ch".into()])
                    .unwrap_err()
                    .contains(error),
                "{source}"
            );
        }
    }
}
