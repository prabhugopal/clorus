//! The bridge of a running program: the calls it makes, built as they are
//! met and settled by asking `rustc`.

use crate::*;

/// A function call, the positions of its open arguments, and the types
/// they are passed as in each way it is called.
pub(crate) type FunctionCall = (clorus::RustCall, Vec<usize>, Vec<Vec<String>>);

/// A generic call `rustc` settled: its adapter, and which arguments were
/// open and the types each accepted combination passes them as.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Resolved {
    pub(crate) source: String,
    pub(crate) open: Vec<usize>,
    pub(crate) types: Vec<Vec<String>>,
    /// The reifies it was probed with (their ways): with others, it is
    /// probed again.
    #[serde(default)]
    pub(crate) reified: Vec<String>,
    /// For a function used as a value, how many arguments it takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) value_arity: Option<usize>,
    /// Whether it is a path to a constant used as a value (see `values`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) constant: bool,
    /// The handle types its arguments' source calls returned when it was
    /// probed (see `ways::sourced`): when they change, it is probed again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) sourced: Vec<String>,
    /// Why no way passes its arguments, for a call given what another Rust
    /// call returned, settled later: its adapter raises this, and if no way
    /// passes them once every call is settled it is the program's error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) refused: Option<String>,
}

/// What a program calls Rust through, for the length of a session: the
/// adapters it has called, the bridge they are built into, and every
/// bridge library loaded so far (kept loaded: values they made may live).
///
/// The adapters a project has called are kept in the bridge directory
/// (`calls.json`, `adapters.json`, `methods.json`), so the next run starts
/// with them: its first build is the last run's, found in the cache, and
/// Cargo does not run.
pub struct BridgeHost {
    pub(crate) dependencies: BTreeMap<String, RustDependency>,
    pub(crate) target: PathBuf,
    pub(crate) verbose: bool,
    /// Every call known, functions and methods: the project's earlier ones
    /// and this session's.
    pub(crate) calls: BTreeMap<String, clorus::RustCall>,
    /// The ones this session called: a failure in another is no error.
    pub(crate) called: BTreeSet<String>,
    /// Adapters probing settled (generic calls), by symbol.
    pub(crate) resolved: BTreeMap<String, Resolved>,
    /// What `rustc` settled of the program's methods (see `methods`).
    pub(crate) methods: methods::Methods,
    /// What `rustc` settled of the program's reifies of Rust traits (see
    /// `traits`).
    pub(crate) traits: traits::Traits,
    /// The reifies settled this session: one that fails to build is an
    /// error, where one settled before is settled again.
    pub(crate) settled_now: BTreeSet<String>,
    pub(crate) built: Option<Bridge>,
    pub(crate) loaded: Vec<LoadedBridge>,
    /// The dependencies' contracts (`.clri`): what a program may call.
    pub(crate) contracts: interface::Contracts,
}

impl BridgeHost {
    /// The host, calling only what `contracts` let a program call.
    pub fn with_contracts(mut self, contracts: interface::Contracts) -> Self {
        self.contracts = contracts;
        self
    }

    /// `call` as the bridge builds it: a function its crate's contract
    /// lists by another name calls it by its Rust name. None for one the
    /// contract does not list, or lists taking other arguments (an earlier
    /// run's, before the contract changed).
    pub(crate) fn effective(&self, call: &clorus::RustCall) -> Option<clorus::RustCall> {
        if call.is_method() || call.source.is_some() {
            return Some(call.clone());
        }
        match self.contracts.function(&call.path) {
            interface::Lookup::Free => Some(call.clone()),
            interface::Lookup::Listed(item) if item.params.as_ref().is_some_and(|p| p.len() != call.arity) => None,
            interface::Lookup::Listed(item) => {
                let root = call.path.split("::").next().unwrap_or_default();
                let mut call = call.clone();
                call.path = format!("{root}::{}", item.rust);
                Some(call)
            }
            interface::Lookup::Unlisted(_) => None,
        }
    }

    /// The contract's item for a function call, when it states types: what
    /// its adapter passes and returns.
    pub(crate) fn typed(&self, symbol: &str) -> Option<&interface::Item> {
        let call = self.calls.get(symbol)?;
        match self.contracts.function(&call.path) {
            interface::Lookup::Listed(item) if item.params.is_some() || item.returns.is_some() => Some(item),
            _ => None,
        }
    }

    /// A host for a project whose Rust dependencies are `dependencies`
    /// (paths absolute), building in `target`.
    pub fn new(dependencies: BTreeMap<String, RustDependency>, target: PathBuf, verbose: bool) -> Self {
        let calls = read_json::<Vec<clorus::RustCall>>(&calls_file(&target))
            .unwrap_or_default()
            .into_iter()
            .map(|call| (call.symbol.clone(), call))
            .collect();
        // What `rustc` settled, while what settled it is the same.
        let current = fs::read_to_string(settling_file(&target)).is_ok_and(|key| key == settling_key(&dependencies, &target));
        let (resolved, methods, traits) = if current {
            (
                read_json(&resolved_file(&target)).unwrap_or_default(),
                read_json(&methods::file(&target)).unwrap_or_default(),
                read_json(&traits::file(&target)).unwrap_or_default(),
            )
        } else {
            Default::default()
        };
        BridgeHost {
            dependencies,
            target,
            verbose,
            calls,
            called: Default::default(),
            resolved,
            methods,
            traits,
            settled_now: Default::default(),
            built: None,
            loaded: Vec::new(),
            contracts: Default::default(),
        }
    }

    /// The contract (`.clri` text) of the crate a dependency `name` names,
    /// from the calls the program made when it last ran: each function it
    /// calls, typed as `rustc` says it is (a generic one untyped, its types
    /// for the program to state), and each method by the type it is called
    /// on.
    pub fn interface_source(&self, name: &str) -> Result<String, String> {
        let root = name.replace('-', "_");
        let mut paths: Vec<&str> = self
            .calls
            .values()
            .filter(|c| !c.is_method() && c.source.is_none() && c.path.split("::").next() == Some(root.as_str()))
            .map(|c| c.path.as_str())
            .collect();
        paths.sort();
        paths.dedup();
        let methods = self.methods.called_on(&self.calls, &root);
        if paths.is_empty() && methods.is_empty() {
            return Err(format!(
                "no calls into {name} are recorded: run the program once, with no interface for {name}, so Clorus knows what it calls"
            ));
        }
        // What `rustc` says each function is: a `()` it is not. In a module
        // of its own, where nothing else is imported, so `rustc` names types
        // as briefly as it can (`String`).
        let spec = BridgeSpec { dependencies: self.dependencies.clone(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let probes: BTreeMap<String, String> = paths
            .iter()
            .enumerate()
            .map(|(i, path)| {
                let name = format!("clorus_signature_{i}");
                (name.clone(), format!("#[allow(dead_code)]\nmod {name} {{\n    fn signature() {{ let _: () = ::{path}; }}\n}}\n"))
            })
            .collect();
        clorus::status::status("Checking", format!("{} function{} of {name}", paths.len(), if paths.len() == 1 { "" } else { "s" }));
        let said = check(&spec, &probes, &self.target)?;
        let mut functions = Vec::new();
        let mut types: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (i, path) in paths.iter().enumerate() {
            let signature = said.get(&format!("clorus_signature_{i}")).and_then(|r| interface::signature(&r.said));
            let rest = &path[root.len() + 2..];
            match rest.rsplit_once("::") {
                Some((ty, function)) => types.entry(ty.to_string()).or_default().push(interface::function_item(function, signature.as_ref())),
                None => functions.push(interface::function_item(rest, signature.as_ref())),
            }
        }
        for (ty, called) in &methods {
            let items = types.entry(ty.clone()).or_default();
            items.extend(called.iter().map(|method| format!("(method {method})")));
        }
        Ok(interface::source(name, &functions, &types))
    }

    /// The bridge last built.
    pub fn built(&self) -> Option<&Bridge> {
        self.built.as_ref()
    }

    /// The bridge as a static library, for an executable to link: built for
    /// the calls of the bridge last built, if one was.
    pub fn static_library(&self) -> Result<Option<crate::native::StaticLibrary>, String> {
        if self.built.is_none() {
            return Ok(None);
        }
        build_static(&self.spec(), &self.target).map(Some).map_err(|e| e.to_string())
    }

    /// The function calls the bridge builds, as it builds them (see
    /// `effective`).
    pub(crate) fn functions(&self) -> impl Iterator<Item = clorus::RustCall> + '_ {
        self.calls.values().filter(|call| !call.is_method() && !call.is_reified()).filter_map(|call| self.effective(call))
    }

    /// How `call`'s open arguments may be passed, as `rustc` said of it:
    /// its closures that say what they return, also returning that.
    pub(crate) fn passing_for(&self, call: &clorus::RustCall, rejected: &Rejected, reified: &[String], data: bool) -> Passing {
        let returns = returns::ways(call, &rejected.wrapped, |returned| self.returned_exprs(returned));
        // A method is passed the types found so far as it settles; an
        // argument the code says another Rust call returned, that call's.
        let likes = if call.is_method() { self.likes() } else { Vec::new() };
        let likes_at = self.likes_at(call);
        Passing { returns, likes, likes_at, known: call.known.iter().cloned().collect(), ..rejected.passing(reified, data) }
    }

    /// For each argument of `call` the code says another Rust call
    /// returned, the types of handle that call returns, once settled.
    pub(crate) fn likes_at(&self, call: &clorus::RustCall) -> BTreeMap<usize, Vec<String>> {
        call.known
            .iter()
            .filter_map(|(at, kind)| {
                let symbol = kind.strip_prefix(clorus::RETURNED_KIND)?;
                let exprs = self.returned_exprs(&clorus::Returned::Call(symbol.to_string()));
                (!exprs.is_empty()).then_some((*at, exprs))
            })
            .collect()
    }

    /// The ways an argument can be a reify of the program's (see
    /// `traits::ways`): those settled.
    pub(crate) fn reified_ways(&self) -> Vec<String> {
        traits::ways(&self.settled_reifies().into_iter().map(|(call, _)| call.path.clone()).collect::<Vec<_>>())
    }

    /// The reifies settled, with what is settled of each.
    pub(crate) fn settled_reifies(&self) -> Vec<(&clorus::RustCall, &traits::Settled)> {
        self.calls
            .values()
            .filter(|call| call.is_reified())
            .filter_map(|call| Some((call, self.traits.settled.get(&call.symbol)?)))
            .collect()
    }

    /// Settle the reifies this session made that are not settled, in one
    /// check: what each trait's impl is written from. A reify that cannot
    /// implement its trait is an error, at the reify.
    pub(crate) fn settle_traits(&mut self) -> Result<(), Vec<clorus::RustCallError>> {
        let bare = BridgeSpec { dependencies: self.dependencies.clone(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let unsettled: Vec<clorus::RustCall> = self
            .calls
            .values()
            .filter(|call| call.is_reified() && self.called.contains(&call.symbol) && !self.traits.settled.contains_key(&call.symbol))
            .cloned()
            .collect();
        if unsettled.is_empty() {
            return Ok(());
        }
        let probes: BTreeMap<String, String> = unsettled.iter().map(traits::probe_source).collect();
        clorus::status::status("Checking", format!("Rust traits the program reifies ({})", unsettled.len()));
        let said = check(&bare, &probes, &self.target).map_err(|e| vec![e.into()])?;
        let mut errors = Vec::new();
        for call in &unsettled {
            let (name, _) = traits::probe_source(call);
            let said = said.get(&name).map(|r| r.said.as_str()).unwrap_or_default();
            match traits::settle(call, said) {
                Ok(settled) => {
                    self.traits.settled.insert(call.symbol.clone(), settled);
                    self.settled_now.insert(call.symbol.clone());
                }
                Err(message) => {
                    self.calls.remove(&call.symbol);
                    errors.push(clorus::RustCallError { symbol: Some(call.symbol.clone()), message });
                }
            }
        }
        // Reifies of one trait hinting a method's `impl Trait` differently.
        let mut by_trait: BTreeMap<&str, Vec<(&clorus::RustCall, &traits::Settled)>> = BTreeMap::new();
        for (call, settled) in self.settled_reifies() {
            by_trait.entry(&call.path).or_default().push((call, settled));
        }
        let conflicting: Vec<(String, String)> = by_trait.values().filter_map(|reifies| traits::conflicts(reifies)).collect();
        for (symbol, message) in conflicting {
            self.calls.remove(&symbol);
            self.traits.settled.remove(&symbol);
            errors.push(clorus::RustCallError { symbol: Some(symbol), message });
        }
        if errors.is_empty() {
            Ok(())
        } else {
            self.remember();
            Err(errors)
        }
    }

    /// The program's Rust functions used as values, settled: how many
    /// arguments each takes, which `rustc` says, makes its adapter (see
    /// `values`), held as a settled function's is.
    pub(crate) fn settle_values(&mut self) -> Result<(), Vec<clorus::RustCallError>> {
        let unsettled: Vec<clorus::RustCall> = self
            .calls
            .values()
            .filter(|call| call.value && !self.resolved.contains_key(&call.symbol))
            .cloned()
            .collect();
        if unsettled.is_empty() {
            return Ok(());
        }
        let bare = BridgeSpec { dependencies: self.dependencies.clone(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let probes: BTreeMap<String, String> = unsettled.iter().map(values::probe_source).collect();
        clorus::status::status("Checking", format!("Rust functions used as values ({})", unsettled.len()));
        let said = check(&bare, &probes, &self.target).map_err(|e| vec![e.into()])?;
        let ways = self.reified_ways();
        let mut errors = Vec::new();
        for call in &unsettled {
            let (name, _) = values::probe_source(call);
            let rejected = said.get(&name).cloned().unwrap_or_default();
            match values::settle(call, &rejected) {
                Ok(valued) => {
                    let (source, value_arity, constant) = match valued {
                        values::Valued::Function(arity) => (values::source(call, arity), Some(arity), false),
                        values::Valued::Constant => (values::constant_source(call), None, true),
                    };
                    let resolved = Resolved { source, open: Vec::new(), types: vec![Vec::new()], reified: ways.clone(), value_arity, constant, sourced: Vec::new(), refused: None };
                    self.resolved.insert(call.symbol.clone(), resolved);
                }
                Err(message) => {
                    self.calls.remove(&call.symbol);
                    errors.push(clorus::RustCallError { symbol: Some(call.symbol.clone()), message });
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            self.remember();
            Err(errors)
        }
    }

    /// Build `new` calls, with every one known, into a bridge, and load it.
    /// An earlier run's adapter that no longer compiles (its crate changed
    /// or went) is dropped; one this session calls is an error, naming the
    /// call and saying what `rustc` said. A method alone builds nothing: it
    /// is only ever called on a value a function returned.
    pub fn add(&mut self, new: &[clorus::RustCall]) -> Result<(), Vec<clorus::RustCallError>> {
        let strangers: Vec<clorus::RustCallError> = new
            .iter()
            .filter_map(|call| {
                let root = crate_of(call)?;
                (!self.dependencies.keys().any(|name| name.replace('-', "_") == root)).then(|| clorus::RustCallError {
                    symbol: Some(call.symbol.clone()),
                    message: format!(
                        "{} cannot be called: `{root}` is not a Rust dependency of this project; add it with `clorus add {root}`",
                        call.path
                    ),
                })
            })
            .collect();
        // What a contract does not list, or lists taking other arguments.
        let refused: Vec<clorus::RustCallError> = new
            .iter()
            .filter(|call| !call.is_method() && call.source.is_none() && !call.is_reified())
            .filter_map(|call| {
                let message = match self.contracts.function(&call.path) {
                    interface::Lookup::Unlisted(message) => message,
                    interface::Lookup::Listed(item) => match &item.params {
                        Some(params) if params.len() != call.arity && !call.value => format!(
                            "{} takes {} argument{}, as {} says, not {}",
                            call.path,
                            params.len(),
                            if params.len() == 1 { "" } else { "s" },
                            item.at,
                            call.arity
                        ),
                        _ => return None,
                    },
                    interface::Lookup::Free => return None,
                };
                Some(clorus::RustCallError { symbol: Some(call.symbol.clone()), message })
            })
            .collect();
        // A hint that is no Rust type (`^"Vec<i64"`).
        let mishinted: Vec<clorus::RustCallError> = new
            .iter()
            .flat_map(|call| {
                call.hinted.iter().filter(|(_, ty)| syn::parse_str::<syn::Type>(ty).is_err()).map(|(at, ty)| clorus::RustCallError {
                    symbol: Some(call.symbol.clone()),
                    message: format!("{}: argument {at} is hinted `{ty}`, which is not a Rust type", call.path),
                })
            })
            .collect();
        if !strangers.is_empty() || !refused.is_empty() || !mishinted.is_empty() {
            return Err(strangers.into_iter().chain(refused).chain(mishinted).collect());
        }
        for call in new {
            self.called.insert(call.symbol.clone());
            // Kept as settled (where its generic arguments go), with what
            // the program's code says of it now.
            let known = self.calls.entry(call.symbol.clone()).or_insert_with(|| call.clone());
            known.untold = call.untold.clone();
            // In as many places as the program now makes it.
            known.sites = known.sites.max(call.sites);
        }
        if self.functions().next().is_none() {
            // Nothing to build, and nothing written: a program that calls
            // no Rust function leaves no bridge behind.
            return Ok(());
        }
        // Clojure's functions on whatever Rust values the program has.
        for call in clorus::RustCall::clojure_functions() {
            self.calls.entry(call.symbol.clone()).or_insert(call);
        }
        // The program's reifies, settled; a call probed with others is
        // probed again, as each is a way of passing an argument.
        self.settle_traits()?;
        let ways = self.reified_ways();
        self.resolved.retain(|_, resolved| resolved.reified == ways);
        self.settle_values()?;
        let bridge = loop {
            let bridge = self.build_functions()?;
            let before = lib_rs(&self.spec(), Uses::default()).0;
            self.settle_methods().map_err(|e| vec![e.into()])?;
            // A generic call given what another Rust call returned, probed
            // before that call was settled: probed again with the types it
            // returns (`connect` given what the method `local_addr` returned,
            // which settles after the functions do).
            let stale: Vec<String> = self
                .resolved
                .iter()
                .filter(|(symbol, resolved)| self.calls.get(*symbol).is_some_and(|call| ways::sourced(&self.likes_at(call), &resolved.open) != resolved.sourced))
                .map(|(symbol, _)| symbol.clone())
                .collect();
            for symbol in &stale {
                self.resolved.remove(symbol);
            }
            if lib_rs(&self.spec(), Uses::default()).0 == before && stale.is_empty() {
                break bridge;
            }
        };
        // A call no way passes, with every call it is given the value of
        // settled: the program's error.
        let refused: Vec<clorus::RustCallError> = self
            .resolved
            .iter()
            .filter(|(symbol, _)| self.called.contains(*symbol))
            .filter_map(|(symbol, resolved)| {
                Some(clorus::RustCallError { symbol: Some(symbol.clone()), message: resolved.refused.clone()? })
            })
            .collect();
        if !refused.is_empty() {
            for error in &refused {
                if let Some(symbol) = &error.symbol {
                    self.resolved.remove(symbol);
                    self.calls.remove(symbol);
                }
            }
            self.remember();
            return Err(refused);
        }
        self.remember();
        if self.built.as_ref().map(|b| &b.dynamic_lib) != Some(&bridge.dynamic_lib) {
            self.loaded.push(load(&bridge).map_err(|e| vec![e.into()])?);
        }
        self.built = Some(bridge);
        Ok(())
    }

    /// Build the bridge, settling generic calls and dropping what no
    /// longer compiles, until it builds.
    pub(crate) fn build_functions(&mut self) -> Result<Bridge, Vec<clorus::RustCallError>> {
        loop {
            let spec = self.spec();
            let error = match build(&spec, &self.target, self.verbose) {
                Ok(bridge) => return Ok(bridge),
                Err(error) if error.adapters.is_empty() => return Err(vec![error.to_string().into()]),
                Err(error) => error,
            };
            // A trait's enum that does not build is its reifies' error: as
            // if each of their impls did not.
            let mut adapters = error.adapters.clone();
            for (symbol, rejected) in &error.adapters {
                let reifies: Vec<String> = self
                    .settled_reifies()
                    .iter()
                    .filter(|(call, _)| traits::trait_symbol(&call.path) == *symbol)
                    .map(|(call, _)| call.symbol.clone())
                    .collect();
                if !reifies.is_empty() {
                    adapters.remove(symbol);
                    for reify in reifies {
                        adapters.entry(reify).or_insert_with(|| rejected.clone());
                    }
                }
            }
            let error = BuildError { adapters, report: error.report };
            // A method's entry the build rejects is one Clorus cannot call,
            // saying why: never settled again, so this ends.
            for (symbol, rejected) in &error.adapters {
                if !self.calls.contains_key(symbol) {
                    self.methods.refuse(symbol, &self.calls, &rejected.said);
                }
            }
            let mut ours = Vec::new();
            let mut to_probe = Vec::new();
            let generic = self.generic_parameters(&error.adapters);
            // With serde, a call whose caller chooses the type it returns
            // (`from_str::<T>`) is probed with its value as Clorus data.
            let data = Uses::in_target(&self.target).serde;
            for (symbol, rejected) in &error.adapters {
                // A call whose types `rustc` cannot tell, without saying of
                // which argument (a closure's return type, say): its
                // generic parameters are.
                let mut rejected = rejected.clone();
                if rejected.passed().is_empty() {
                    rejected.open.extend(generic.get(symbol).into_iter().flatten());
                }
                let rejected = &rejected;
                let Some(call) = self.calls.get(symbol).cloned() else { continue };
                let mine = self.called.contains(symbol);
                if let Some((argument, ty)) = rejected.pointers.iter().next() {
                    self.calls.remove(symbol);
                    ours.push(clorus::RustCallError { symbol: Some(call.symbol.clone()), message: takes_pointer(&call, *argument, ty) });
                    continue;
                }
                // A reify's impl that does not build: settled again when it
                // was settled before (its crate changed), else an error.
                if call.is_reified() {
                    self.traits.settled.remove(symbol);
                    if !self.settled_now.contains(symbol) {
                        if mine {
                            self.settle_traits()?;
                        }
                        continue;
                    }
                    self.calls.remove(symbol);
                    ours.push(clorus::RustCallError {
                        symbol: Some(call.symbol.clone()),
                        message: format!("this reify cannot implement {}: {}", call.path, rejected.said),
                    });
                    continue;
                }
                // A value that borrows what the call is given is used during
                // the call, once: a future awaited, an iterator's items
                // walked.
                if rejected.borrows() && !call.in_call {
                    self.calls.get_mut(symbol).expect("just found").in_call = true;
                    continue;
                }
                // A function of a type from a trait not in scope (rand's
                // `StdRng::seed_from_u64`, of `SeedableRng`): called
                // through the trait `rustc` names, once.
                if call.via.is_none() && call.method.is_none() && call.of_a_type() {
                    if let Some(via) = rejected.imports.first() {
                        self.calls.get_mut(symbol).expect("just found").via = Some(via.clone());
                        self.resolved.remove(symbol);
                        continue;
                    }
                }
                // Generic arguments `rustc` rejects on a type go on its
                // function instead (`Point::convert::<f64>`), once.
                if !call.types.is_empty() && call.of_a_type() && !call.generics_on_function {
                    self.calls.get_mut(symbol).expect("just found").generics_on_function = true;
                    self.resolved.remove(symbol);
                    continue;
                }
                let typed = self.typed(symbol).cloned();
                if mine && call.source.is_none() && typed.is_none() && (data || !rejected.passed().is_empty()) && !self.resolved.contains_key(symbol) {
                    let Some(call) = self.effective(&call) else { continue };
                    to_probe.push((call, rejected.clone()));
                    continue;
                }
                self.calls.remove(symbol);
                self.resolved.remove(symbol);
                if mine {
                    let message = match (call.inline_name(), &typed) {
                        (Some(name), _) => format!("the Rust of {name} does not compile: {}", rejected.said_with_code),
                        (None, Some(item)) => format!(
                            "{} does not match ({}) in {}: {}",
                            call.path,
                            item.signature(),
                            item.at,
                            rejected.said
                        ),
                        (None, None) if call.in_call => borrowing_refusal(&call.path, true, false),
                        (None, None) => cannot_call(&call, &rejected.said, &self.calls),
                    };
                    ours.push(clorus::RustCallError { symbol: Some(call.symbol.clone()), message });
                }
            }
            if !ours.is_empty() {
                self.remember();
                return Err(ours);
            }
            if !to_probe.is_empty() {
                self.probe(&spec, &to_probe)?;
            }
        }
    }

    /// The generic parameters of each function call `rejected` for types
    /// `rustc` could not tell, without naming an argument: from what
    /// `rustc` says each function is, all in one check.
    pub(crate) fn generic_parameters(&self, rejected: &BTreeMap<String, Rejected>) -> BTreeMap<String, Vec<usize>> {
        let uninferred: Vec<&clorus::RustCall> = rejected
            .iter()
            .filter(|(symbol, r)| {
                r.passed().is_empty()
                    && r.codes.iter().any(|c| c == "E0282" || c == "E0283")
                    && self.called.contains(*symbol)
                    && !self.resolved.contains_key(*symbol)
            })
            .filter_map(|(symbol, _)| self.calls.get(symbol))
            .filter(|call| call.arity > 0 && call.source.is_none() && !call.is_method())
            .collect();
        if uninferred.is_empty() {
            return BTreeMap::new();
        }
        let spec = BridgeSpec { dependencies: self.dependencies.clone(), adapters: BTreeMap::new(), registrations: Vec::new() };
        let probes: BTreeMap<String, String> = uninferred
            .iter()
            .map(|call| {
                let name = format!("{}_generic", call.symbol);
                (name.clone(), format!("#[allow(dead_code)]\nmod {name} {{\n    fn signature() {{ let _: () = ::{}; }}\n}}\n", call.target()))
            })
            .collect();
        let Ok(said) = check(&spec, &probes, &self.target) else { return BTreeMap::new() };
        uninferred
            .iter()
            .map(|call| {
                let open = said.get(&format!("{}_generic", call.symbol)).map(|r| interface::generic_parameters(&r.said)).unwrap_or_default();
                (call.symbol.clone(), open.into_iter().filter(|p| *p <= call.arity).collect())
            })
            .collect()
    }

    pub(crate) fn spec(&self) -> BridgeSpec {
        let mut adapters: BTreeMap<String, String> = self
            .functions()
            .map(|c| {
                let source = match (self.resolved.get(&c.symbol), self.typed(&c.symbol)) {
                    (Some(resolved), _) => resolved.source.clone(),
                    (None, Some(item)) => typed_adapter_source(&c, item),
                    (None, None) => adapter_source(&c),
                };
                (c.symbol.clone(), source)
            })
            .collect();
        // The impls of the program's reifies, and the enum of each trait's,
        // beside the adapters passing them.
        let mut by_trait: BTreeMap<&str, Vec<(&clorus::RustCall, &traits::Settled)>> = BTreeMap::new();
        for (call, settled) in self.settled_reifies() {
            adapters.insert(call.symbol.clone(), traits::impl_source(call, settled));
            by_trait.entry(&call.path).or_default().push((call, settled));
        }
        for (path, reifies) in by_trait {
            adapters.insert(traits::trait_symbol(path), traits::trait_source(path, &reifies));
        }
        let (entries, registrations) = self.methods.entries(&self.calls, &self.contracts);
        if let Some(guard) = self.contracts.guard_source() {
            adapters.insert("clorus_contract_refuses".to_string(), guard);
        }
        adapters.extend(entries);
        BridgeSpec { dependencies: self.dependencies.clone(), adapters, registrations }
    }

    /// The function adapters alone (with the reifies' impls and their
    /// traits' enums, which they pass), for checks of what is not built yet.
    pub(crate) fn function_spec(&self) -> BridgeSpec {
        let mut spec = self.spec();
        let enums: BTreeSet<String> = self.settled_reifies().iter().map(|(call, _)| traits::trait_symbol(&call.path)).collect();
        spec.adapters.retain(|symbol, _| self.calls.contains_key(symbol) || enums.contains(symbol));
        spec.registrations.clear();
        spec
    }

    /// The expressions of the constants the program uses as values: what
    /// names their types, as a call's value names its type.
    pub(crate) fn constant_exprs(&self) -> Vec<String> {
        self.functions()
            .filter(|call| self.resolved.get(&call.symbol).is_some_and(|r| r.constant))
            .map(|call| values::constant_expr(&call))
            .collect()
    }

    /// Each function call, with the types its open arguments are passed as
    /// in each way it is called: what names the types it returns.
    pub(crate) fn function_calls(&self) -> Vec<FunctionCall> {
        self.functions()
            .filter(|call| !self.resolved.get(&call.symbol).is_some_and(|r| r.constant))
            .map(|call| match (self.resolved.get(&call.symbol), self.typed(&call.symbol).and_then(|item| item.params.clone())) {
                // A function used as a value returns what a call of it does.
                (Some(Resolved { value_arity: Some(arity), .. }), _) => (clorus::RustCall::function(&call.path, *arity), Vec::new(), vec![Vec::new()]),
                (Some(resolved), _) => (call.clone(), resolved.open.clone(), resolved.types.clone()),
                // As its contract types it.
                (None, Some(params)) => (call.clone(), (1..=call.arity).collect(), vec![params]),
                (None, None) => (call.clone(), Vec::new(), vec![Vec::new()]),
            })
            .collect()
    }

    /// Settle generic calls by asking `rustc`, once for all of them, which
    /// types each open argument accepts, and generate adapters that pass a
    /// value as the type its kind can be. A call no type settles is an
    /// error.
    pub(crate) fn probe(&mut self, spec: &BridgeSpec, calls: &[(clorus::RustCall, Rejected)]) -> Result<(), Vec<clorus::RustCallError>> {
        let reified = self.reified_ways();
        let data = Uses::in_target(&self.target).serde;
        for (call, rejected) in calls {
            if rejected.open.len() > MOST_PROBED {
                return Err(vec![clorus::RustCallError { symbol: Some(call.symbol.clone()), message: too_generic(&call.path, rejected.open.len()) }]);
            }
        }
        // The adapters that build, beside the probes, so the check sees
        // the same crate.
        let mut beside = spec.clone();
        beside.adapters.retain(|symbol, _| !calls.iter().any(|(c, _)| &c.symbol == symbol));
        clorus::status::status("Checking", format!("Rust calls generic in their arguments ({})", calls.len()));
        // Each argument's ways on their own first, when there are two: a
        // way `rustc` refuses whatever the other argument is is never
        // combined with the other's ways.
        let mut way_probes = BTreeMap::new();
        let mut ways_of = Vec::new();
        for (call, rejected) in calls {
            let ways = ways::way_probes(call, &rejected.passed(), &self.passing_for(call, rejected, &reified, data));
            for (name, i, ty) in &ways {
                way_probes.insert(name.clone(), ways::way_probe_source(name, call, *i, ty));
            }
            ways_of.push(ways);
        }
        let said = if way_probes.is_empty() { BTreeMap::new() } else { check(&beside, &way_probes, &self.target).map_err(|e| vec![e.into()])? };
        let mut probes = BTreeMap::new();
        let mut combined = 0;
        // The probes of ways the program's code says (a closure returning a
        // value it names), by call: why they are refused tells why the call
        // is, where what `rustc` said of the call itself is of types it
        // could not infer.
        let mut told: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for ((call, _), ways) in calls.iter().zip(&ways_of) {
            for (name, _, ty) in ways {
                if returns::says_its_value(ty) {
                    told.entry(call.symbol.as_str()).or_default().push(name.clone());
                }
            }
        }
        for ((call, rejected), ways) in calls.iter().zip(&ways_of) {
            let open = rejected.passed();
            let passing = self.passing_for(call, rejected, &reified, data);
            let ruled_out: BTreeSet<(usize, String)> =
                ways.iter().filter(|(name, _, _)| said.get(name).is_some_and(ways::rules_out)).map(|(_, i, ty)| (*i, ty.clone())).collect();
            let unruled = ways::unruled(&open, &passing, &ruled_out);
            let all = probes_for(call, &open, &passing);
            combined += all.len();
            for (at, (name, _, types)) in all.into_iter().enumerate() {
                if unruled.contains(&at) {
                    if types.iter().any(|ty| returns::says_its_value(ty)) {
                        told.entry(call.symbol.as_str()).or_default().push(name.clone());
                    }
                    probes.insert(name.clone(), probe_source(&name, call, &open, &types));
                }
            }
        }
        if self.verbose {
            eprintln!(
                "   Rust calls: {} ways checked alone, {} of {combined} combinations left to check",
                way_probes.len(),
                probes.len()
            );
        }
        let rejected_probes = check(&beside, &probes, &self.target).map_err(|e| vec![e.into()])?;
        let accepted: BTreeSet<String> = probes.keys().filter(|name| !rejected_probes.contains_key(*name)).cloned().collect();
        // Calls whose literals are of kinds no way passes: settled again as
        // if their kinds were not known, so the call raises when it runs,
        // as one passing such a value from a local does (Clojure's too),
        // saying which kinds the argument takes.
        let mut widened = Vec::new();
        for (call, rejected) in calls {
            let open = rejected.passed();
            let passing = self.passing_for(call, rejected, &reified, data);
            match dispatching_adapter(call, &open, &passing, &accepted) {
                Some((source, types)) => {
                    let sourced = ways::sourced(&passing.likes_at, &open);
                    let resolved = Resolved { source, open, types, reified: reified.clone(), value_arity: None, constant: false, sourced, refused: None };
                    self.resolved.insert(call.symbol.clone(), resolved);
                }
                // No way passes, but probes found more arguments `rustc`
                // could not tell (`from_vec`'s data, once its shape is
                // passed as one it takes): probed again with those too, as
                // a method is (see `methods`).
                None if let Some(wider) = rejected.widened(
                    rejected_probes.iter().filter(|(name, _)| is_probe_of(name, &call.symbol)).map(|(_, r)| r),
                ) =>
                {
                    widened.push((call.clone(), wider));
                }
                // No way passes: probed again passing collections as more
                // types (`Vec<usize>` for candle's `Into<Shape>`), once.
                None if let Some(more) = rejected.with_more_collections(&open, &passing) => {
                    widened.push((call.clone(), more));
                }
                None if call.known.iter().any(|(_, kind)| !kind.starts_with(clorus::RETURNED_KIND)) => {
                    // The kinds forgotten; which Rust call a value came from
                    // is kept, as it widens the ways rather than narrowing them.
                    let literal = |kind: &String| !kind.starts_with(clorus::RETURNED_KIND);
                    let mut call = call.clone();
                    call.known.retain(|(_, kind)| !literal(kind));
                    if let Some(kept) = self.calls.get_mut(&call.symbol) {
                        kept.known.retain(|(_, kind)| !literal(kind));
                    }
                    widened.push((call, rejected.clone()));
                }
                None => {
                    // Why a way the program's code says is refused, when one
                    // is: of the types it names (`Plain` is no `Screen`).
                    let why = told
                        .get(call.symbol.as_str())
                        .into_iter()
                        .flatten()
                        .find_map(|name| rejected_probes.get(name).or_else(|| said.get(name)))
                        .unwrap_or(rejected);
                    let message = cannot_call(call, &why.said, &self.calls);
                    // One given what another Rust call returned: refused for
                    // now, probed again once that call is settled (`connect`
                    // given what the method `local_addr` returns, settled
                    // after functions are), an error if no way passes then.
                    if call.known.iter().any(|(_, kind)| kind.starts_with(clorus::RETURNED_KIND)) {
                        let sourced = ways::sourced(&passing.likes_at, &open);
                        let resolved = Resolved {
                            source: refusing_adapter(call, &message),
                            open,
                            types: Vec::new(),
                            reified: reified.clone(),
                            value_arity: None,
                            constant: false,
                            sourced,
                            refused: Some(message),
                        };
                        self.resolved.insert(call.symbol.clone(), resolved);
                        continue;
                    }
                    self.calls.remove(&call.symbol);
                    self.remember();
                    return Err(vec![clorus::RustCallError { symbol: Some(call.symbol.clone()), message }]);
                }
            }
        }
        if !widened.is_empty() {
            return self.probe(spec, &widened);
        }
        self.remember();
        Ok(())
    }

    pub(crate) fn remember(&self) {
        let calls: Vec<&clorus::RustCall> = self.calls.values().collect();
        let _ = fs::create_dir_all(bridge_dir(&self.target));
        write_json(&calls_file(&self.target), &calls);
        write_json(&resolved_file(&self.target), &self.resolved);
        write_json(&methods::file(&self.target), &self.methods);
        write_json(&traits::file(&self.target), &self.traits);
        let _ = fs::write(settling_file(&self.target), settling_key(&self.dependencies, &self.target));
    }
}

/// What the saved settling was made by: this Clorus (its executable,
/// which a build or install replaces), the crates (`Cargo.lock`) and the
/// sources of every local package the bridge reaches, as the build's key
/// has them (see `local_packages`). Another settles again: a newer Clorus may pass a value
/// another way, a changed crate may take other types.
pub(crate) fn settling_key(dependencies: &BTreeMap<String, RustDependency>, target: &Path) -> String {
    let mut hasher = blake3::Hasher::new();
    let executable = std::env::current_exe().and_then(fs::metadata);
    if let Ok(executable) = executable {
        hasher.update(format!("clorus {} {:?}\n", executable.len(), executable.modified().ok()).as_bytes());
    }
    if let Some(lock) = crate::layout::unlocated_lock(&bridge_dir(target)) {
        hasher.update(lock.as_bytes());
    }
    crate::local_packages::fingerprint(dependencies, &bridge_dir(target), &mut hasher);
    hasher.finalize().to_hex()[..16].to_string()
}

pub(crate) fn settling_file(target: &Path) -> PathBuf {
    bridge_dir(target).join("settled-by")
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

pub(crate) fn write_json<T: serde::Serialize>(path: &Path, value: &T) {
    if let Ok(text) = serde_json::to_string_pretty(value) {
        let _ = fs::write(path, text);
    }
}

/// The crate a function call's path names, unless it is one every Rust
/// program has (`std`, `core`, `alloc`), or the call is a method or of a
/// function the program writes in Rust.
pub(crate) fn crate_of(call: &clorus::RustCall) -> Option<&str> {
    if call.is_method() || call.is_clojure_function() || call.source.is_some() {
        return None;
    }
    let root = call.path.split("::").next()?;
    (!matches!(root, "std" | "core" | "alloc")).then_some(root)
}

pub(crate) fn cannot_call(call: &clorus::RustCall, said: &str, calls: &BTreeMap<String, clorus::RustCall>) -> String {
    let plural = if call.arity == 1 { "" } else { "s" };
    format!("{} cannot be called with {} argument{plural}: {said}{}", call.path, call.arity, untold_hint(call, calls))
}

/// The most arguments of generic type a call's types are probed for: the
/// candidates for each multiply, so more would make one `cargo check` of
/// thousands of probes.
pub(crate) const MOST_PROBED: usize = 2;

/// Why a call with more arguments of generic type than are probed cannot be
/// called, and what to do: `who` is the function (`geo::mix`) or method
/// (`Ui.mix`).
pub(crate) fn too_generic(who: &str, open: usize) -> String {
    format!(
        "{who} takes {open} arguments of generic type, more than the {MOST_PROBED} Clorus works out the types of at a call: \
         call it from Rust code written with rust/defn, which says them"
    )
}

/// What to add to why `call` cannot be called, when a function given to it,
/// or to a call whose value one of its functions returns, does not say what
/// it returns (`RustCall::untold`): the type Rust cannot tell may be that.
pub(crate) fn untold_hint(call: &clorus::RustCall, calls: &BTreeMap<String, clorus::RustCall>) -> String {
    let mut hints = Vec::new();
    let mut seen = BTreeSet::new();
    let mut todo = vec![call];
    while let Some(call) = todo.pop() {
        if !seen.insert(call.symbol.as_str()) {
            continue;
        }
        let name = call.method_name().map_or_else(|| call.path.clone(), |m| format!(".{m}"));
        hints.extend(call.untold.iter().map(|arg| format!("the function given to {name} as argument {arg}")));
        todo.extend(call.returns.iter().filter_map(|r| match &r.returned {
            clorus::Returned::Call(inner) => calls.get(inner),
            _ => None,
        }));
    }
    if hints.is_empty() {
        return String::new();
    }
    format!(
        "; {} does not say what it returns, which Rust may need to know: return a value of a type that says it, \
         or hint it, as (fn ^Type [...] ...)",
        hints.join(" and ")
    )
}

pub(crate) fn calls_file(target: &Path) -> PathBuf {
    bridge_dir(target).join("calls.json")
}

pub(crate) fn resolved_file(target: &Path) -> PathBuf {
    bridge_dir(target).join("adapters.json")
}

/// Whether a probe's name is one of `symbol`'s combinations (see
/// `ways::probes_for`).
fn is_probe_of(name: &str, symbol: &str) -> bool {
    name.strip_prefix(symbol).and_then(|rest| rest.strip_prefix("_probe_")).is_some_and(|i| i.parse::<usize>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method(name: &str, untold: Vec<usize>, returns: Vec<clorus::ClosureReturn>) -> clorus::RustCall {
        let mut call = clorus::RustCall::method(name, 2);
        call.untold = untold;
        call.returns = returns;
        call
    }

    /// The hint names each function not saying what it returns, through
    /// the calls whose values the functions given to a call return.
    #[test]
    fn the_hint_names_the_functions_that_do_not_say_what_they_return() {
        let new = method("new", vec![1], Vec::new());
        let open = method(
            "open-window",
            Vec::new(),
            vec![clorus::ClosureReturn { arg: 2, params: 2, returned: clorus::Returned::Call(new.symbol.clone()) }],
        );
        let calls: BTreeMap<String, clorus::RustCall> = [(new.symbol.clone(), new), (open.symbol.clone(), open.clone())].into();
        let hint = untold_hint(&open, &calls);
        assert!(hint.starts_with("; the function given to .new as argument 1 does not say what it returns"), "{hint}");
        assert!(hint.ends_with("or hint it, as (fn ^Type [...] ...)"), "{hint}");
        // A call whose functions all say what they return gets no hint.
        assert_eq!(untold_hint(&method("flex", Vec::new(), Vec::new()), &calls), "");
    }

    #[test]
    fn a_hint_that_is_no_rust_type_is_an_error_at_its_call() {
        let mut host = BridgeHost::new(BTreeMap::new(), std::env::temp_dir().join("clorus-hint-test"), false);
        let mut zip = clorus::RustCall::function("std::iter::zip", 2);
        zip.hinted = vec![(1, "Vec<i64".to_string())];
        let errors = host.add(&[zip]).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].message, "std::iter::zip: argument 1 is hinted `Vec<i64`, which is not a Rust type");
    }

    #[test]
        fn a_call_too_generic_to_probe_says_to_write_it_in_rust() {
        assert_eq!(
            too_generic("Ui.mix", 3),
            "Ui.mix takes 3 arguments of generic type, more than the 2 Clorus works out the types of at a call: \
             call it from Rust code written with rust/defn, which says them"
        );
    }
}
