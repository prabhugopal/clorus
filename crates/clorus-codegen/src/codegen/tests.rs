    use super::*;
    use clorus_syntax::parse;

    /// The functions the module defines for lambdas (their bodies, not
    /// their call-frame adapters).
    fn defined_lambdas(codegen: &CodeGen<'_>) -> usize {
        codegen
            .module
            .get_functions()
            .filter(|f| f.count_basic_blocks() > 0)
            .map(|f| f.get_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("lambda") && !name.ends_with("_call_frame"))
            .count()
    }

    #[test]
    fn test_go_graph_nested_control_flow_verifies() {
        for body in [
            "(let [x 1 y (__clorus-park-take ch) z (__clorus-park-take ch)] (+ x y z))",
            "(if (__clorus-park-take ch) (let [x (__clorus-park-take ch)] (+ x 1)) 9)",
            "(+ 1 (__clorus-park-take ch))",
            "(let [x 1] [(let [x 2] (__clorus-park-take ch) x) x])",
            "(loop [i 0 sum 0] (if (< i 5) (recur (+ i 1) (+ sum (__clorus-park-take ch))) sum))",
            "(loop [[x y] [1 2]] (if (__clorus-park-take ch) (recur [y x]) x))",
            "(let [[value source] (__clorus-park-alts [ch])] value)",
            "[{:value (__clorus-park-take ch)} (__clorus-park-take ch)]",
            "(:value (__clorus-park-take ch))",
            "((fn [x] (+ x 1)) (__clorus-park-take ch))",
            "(let [x 1] (set! x (__clorus-park-take ch)) x)",
            "(let [nested (__clorus-go (__clorus-park-take ch))] (__clorus-park-take nested))",
        ] {
            let source = format!("(let [ch (__clorus_chan_new nil :fixed nil nil)] (__clorus-go {body}))");
            let context = Context::create();
            let mut codegen = CodeGen::new(&context, "go_graph");
            // The code generator takes expanded forms, with destructuring
            // already lowered, as every compile path provides them.
            let expressions = clorus_syntax::parse_and_expand(&source).unwrap();
            codegen.wrap_in_function(&expressions[0], "entry").unwrap_or_else(|error| panic!("{source}: {error}"));
            codegen.module.verify().unwrap_or_else(|error| panic!("{source}: {error}"));
            let ir = codegen.module.print_to_string().to_string();
            assert!(ir.contains("switch i64"), "missing state dispatch: {source}");
            assert!(ir.contains("@clorus_go_start("), "missing asynchronous startup: {source}");
        }
    }

    #[test]
    fn test_go_graph_rejects_cleanup_crossing_and_invalid_recur() {
        for (body, expected) in [
            ("(try (__clorus-park-take ch) (finally nil))", "not implemented yet"),
            ("(binding [*x* 1] (__clorus-park-take ch))", "not implemented yet"),
            // A function body is not the go block's own code, as in
            // core.async: this is what (dosync (__clorus-park-take ch)) expands to.
            ("((fn [] (__clorus-park-take ch)))", "only valid as a parking operation inside a go block"),
            ("(loop [x 1] (+ (recur x) 1))", "tail position"),
            ("(recur 1)", "enclosing loop"),
        ] {
            let source = format!("(let [ch (__clorus_chan_new nil :fixed nil nil)] (__clorus-go {body}))");
            let context = Context::create();
            let mut codegen = CodeGen::new(&context, "go_graph_invalid");
            let expressions = parse(&source).unwrap();
            let error = codegen.wrap_in_function(&expressions[0], "entry").unwrap_err();
            assert!(error.contains(expected), "{source}: {error}");
        }
    }

    #[test]
    fn test_parking_select_uses_continuations_for_supported_shapes() {
        for source in [
            "(let [a (__clorus_chan_new nil :fixed nil nil) b (__clorus_chan_new nil :fixed nil nil)] (__clorus-go (__clorus-park-alts [a b])))",
            "(let [a (__clorus_chan_new nil :fixed nil nil) b (__clorus_chan_new nil :fixed nil nil)] (__clorus-go (let [choice (__clorus-park-alts [a [b 3]])] (nth choice 0))))",
            "(let [a (__clorus_chan_new nil :fixed nil nil) b (__clorus_chan_new nil :fixed nil nil)] (__clorus-go (__clorus-park-take a) (__clorus-park-alts [a b]) (__clorus-park-put b 4) 5))",
            "(let [a (__clorus_chan_new nil :fixed nil nil) b (__clorus_chan_new nil :fixed nil nil)] (__clorus-go (if false (__clorus-park-alts [a b]) (__clorus-park-take b))))",
        ] {
            let context = Context::create();
            let mut codegen = CodeGen::new(&context, "parking_select");
            let expressions = parse(source).unwrap();
            codegen.wrap_in_function(&expressions[0], "entry").unwrap_or_else(|e| panic!("{source}: {e}"));
            codegen.module.verify().unwrap();
            let ir = codegen.module.print_to_string().to_string();
            let calls: Vec<_> = ir.lines().filter(|line| line.contains("call ")).collect();
            assert!(calls.iter().any(|line| line.contains("@clorus_chan_park_alts(")), "{source}: {ir}");
            assert!(!calls.iter().any(|line| line.contains("@clorus_alts(") || line.contains("@clorus_go(")),
                "select must register a continuation, not dispatch a blocking worker: {source}");
        }
    }

    #[test]
    fn test_parking_select_rejects_unsupported_options_and_outside_go() {
        for (source, error) in [
            ("(__clorus-go (__clorus-park-alts [] :priority true))", "alts! requires 1 argument"),
            ("(__clorus-go (__clorus-park-alts))", "alts! requires 1 argument"),
            ("(__clorus-park-alts [])", "alts!"),
        ] {
            let context = Context::create();
            let mut codegen = CodeGen::new(&context, "invalid_select");
            let expressions = parse(source).unwrap();
            let result = codegen.wrap_in_function(&expressions[0], "entry");
            assert!(result.unwrap_err().contains(error), "{source}");
        }
    }

    #[test]
    fn test_compile_number() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");

        let expr = Expr::Double(42.0);

        // Wrap in function to provide basic block context
        let result = codegen.wrap_in_function(&expr, "test_number");
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_add() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");

        let exprs = parse("(+ 1 2)").unwrap();

        // Wrap in function to provide basic block context
        let result = codegen.wrap_in_function(&exprs[0], "test_add");
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_nested() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");

        let exprs = parse("(+ (* 2 3) 4)").unwrap();

        // Wrap in function to provide basic block context
        let result = codegen.wrap_in_function(&exprs[0], "test_nested");
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_fn_basic() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");

        // Parse: (fn [x] x)
        let exprs = parse("(fn [x] x)").unwrap();

        // Wrap in function to provide basic block context
        let result = codegen.wrap_in_function(&exprs[0], "test_fn_basic");
        assert!(result.is_ok());

        assert_eq!(defined_lambdas(&codegen), 1);
    }

    #[test]
    fn test_compile_fn_with_body() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");

        // Parse: (fn [x y] (+ x y))
        let exprs = parse("(fn [x y] (+ x y))").unwrap();

        // Wrap in function to provide basic block context
        let result = codegen.wrap_in_function(&exprs[0], "test_fn_body");
        assert!(result.is_ok());

        assert_eq!(defined_lambdas(&codegen), 1);
    }

    #[test]
    fn test_compile_fn_no_params() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");

        // Parse: (fn [] 42)
        let exprs = parse("(fn [] 42)").unwrap();

        // Wrap in function to provide basic block context
        let result = codegen.wrap_in_function(&exprs[0], "test_fn_no_params");
        assert!(result.is_ok());

        assert_eq!(defined_lambdas(&codegen), 1);
    }

    #[test]
    fn test_compile_multiple_fn() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");

        // Parse multiple lambda functions
        let exprs1 = parse("(fn [x] (* x 2))").unwrap();
        let exprs2 = parse("(fn [y] (+ y 1))").unwrap();

        // Compile both
        let result1 = codegen.wrap_in_function(&exprs1[0], "test_fn1");
        assert!(result1.is_ok());

        let result2 = codegen.wrap_in_function(&exprs2[0], "test_fn2");
        assert!(result2.is_ok());

        assert_eq!(defined_lambdas(&codegen), 2);
    }

    #[test]
    fn test_namespace_alias_conflict_errors() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");

        let exprs = parse(
            "(ns tests.alias-conflict
               (:require [clorus.set :as s]
                         [clorus.string :as s]))",
        )
        .unwrap();

        let result = codegen.wrap_in_function(&exprs[0], "test_ns_alias_conflict");
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("Namespace alias conflict"),
            "unexpected error: {}",
            err
        );
    }

    #[test]
    fn test_namespace_import_conflict_errors() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "test");

        let exprs = parse(
            "(ns tests.import-conflict
               (:require [clorus.set :rename {union shared}]
                         [clorus.string :rename {join shared}]))",
        )
        .unwrap();

        let result = codegen.wrap_in_function(&exprs[0], "test_ns_import_conflict");
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("Namespace import conflict"),
            "unexpected error: {}",
            err
        );
    }


    /// The runtime functions `function` calls, in its blocks that can run
    /// (the entry and those branched to: code after a `recur` is never
    /// reached, and LLVM deletes it).
    fn runtime_calls(function: FunctionValue<'_>) -> std::collections::BTreeSet<String> {
        let mut called = std::collections::BTreeSet::new();
        let entry = function.get_first_basic_block();
        for block in function.get_basic_block_iter() {
            if Some(block) != entry && block.get_first_use().is_none() {
                continue;
            }
            for instruction in block.get_instructions() {
                if instruction.get_opcode() != inkwell::values::InstructionOpcode::Call {
                    continue;
                }
                let operands = instruction.get_num_operands();
                let callee = instruction.get_operand(operands - 1).and_then(|operand| operand.left());
                if let Some(inkwell::values::BasicValueEnum::PointerValue(callee)) = callee {
                    let name = callee.get_name().to_string_lossy().into_owned();
                    if name.starts_with("clorus_") {
                        called.insert(name);
                    }
                }
            }
        }
        called
    }

    /// A numeric inner loop over primitive arrays (a matrix multiply's) runs
    /// without the runtime: no boxing, no nil for an unused value, no
    /// release. Only its error paths call it.
    #[test]
    fn test_matmul_inner_loop_calls_no_runtime() {
        // Core's macros are not loaded here: `if` and `do`, not `when`.
        let source = "(defn mm [^doubles a ^doubles b ^doubles c ^long n]
                        (loop [i 0]
                          (if (< i n)
                            (do (loop [k 0]
                                  (if (< k n)
                                    (do (let [aik (aget a (+ (* i n) k))]
                                          (loop [j 0]
                                            (if (< j n)
                                              (do (let [ij (+ (* i n) j)]
                                                    (aset c ij (+ (aget c ij) (* aik (aget b (+ (* k n) j))))))
                                                  (if (even? j) (aset c 0 (aget c 0)) (aset c 0 (+ 0.0 (aget c 0))))
                                                  (recur (inc j)))
                                              nil)))
                                        (recur (inc k)))
                                    nil))
                                (recur (inc i)))
                            nil))
                        (aget c 0))";
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "matmul");
        let expressions = clorus_syntax::parse_and_expand(source).unwrap();
        codegen.wrap_in_function(&expressions[0], "entry").unwrap();
        codegen.module.verify().unwrap();
        let raw = codegen
            .module
            .get_functions()
            .find(|f| f.count_basic_blocks() > 0 && f.get_name().to_string_lossy().ends_with("mm__raw"))
            .expect("mm has a raw entry point");
        let errors_only = |name: &String| {
            name.ends_with("_error")
                || ["clorus_trace", "clorus_long_overflow", "clorus_int_overflow", "clorus_int_out_of_range", "clorus_divide_by_zero", "clorus_stack_check"]
                    .contains(&name.as_str())
        };
        let called = runtime_calls(raw);
        let other: Vec<_> = called.iter().filter(|name| !errors_only(name)).collect();
        // The function's value, a double, is boxed once where it returns.
        assert_eq!(other, ["clorus_value_double"], "{raw}");
    }

    /// The functions `function` calls, by name: the runtime's and compiled
    /// code's alike.
    /// How many calls of `name` `function` makes in the blocks it reaches
    /// when every inlined call's var check (see `inlining`) finds its var
    /// unchanged.
    fn calls_while_unchanged(function: FunctionValue<'_>, name: &str) -> usize {
        let mut reached = std::collections::HashSet::new();
        let mut todo = vec![function.get_first_basic_block().unwrap()];
        while let Some(block) = todo.pop() {
            if !reached.insert(block) {
                continue;
            }
            let Some(end) = block.get_terminator() else { continue };
            let successors: Vec<_> = (0..end.get_num_operands()).filter_map(|i| end.get_operand(i).and_then(|o| o.right())).collect();
            let unchanged_check = end.get_num_operands() == 3
                && end.get_operand(0).and_then(|o| o.left()).is_some_and(|c| c.get_name().to_string_lossy().starts_with("is_direct"));
            if unchanged_check {
                // `br %is_direct, %inline_direct, %inline_through_var`.
                todo.extend(successors.iter().filter(|b| b.get_name().to_string_lossy().starts_with("inline_direct")));
            } else {
                todo.extend(successors);
            }
        }
        reached
            .iter()
            .flat_map(|block| block.get_instructions())
            .filter(|i| i.get_opcode() == inkwell::values::InstructionOpcode::Call)
            .filter(|i| {
                let callee = i.get_operand(i.get_num_operands() - 1).and_then(|o| o.left());
                matches!(callee, Some(inkwell::values::BasicValueEnum::PointerValue(c)) if c.get_name().to_string_lossy() == name)
            })
            .count()
    }

    /// A loop whose bindings are records each `recur` passes another of,
    /// made by inlined functions: with no var replaced, the only record it
    /// builds is the one it returns, where it ends.
    #[test]
    fn test_loop_record_is_built_only_where_the_loop_ends() {
        // Core is not loaded here: stand-ins for what `defrecord` calls.
        let source = "(defn symbol [x] x)
                      (defn str [a b] a)
                      (defn name [x] x)
                      (defrecord V3 [^double x ^double y ^double z])
                      (defn v+ [^V3 a ^V3 b] (->V3 (+ (.-x a) (.-x b)) (+ (.-y a) (.-y b)) (+ (.-z a) (.-z b))))
                      (defn v* [^V3 a ^double s] (->V3 (* (.-x a) s) (* (.-y a) s) (* (.-z a) s)))
                      (defn integrate [^long n]
                        (loop [i 0 pos (->V3 0 0 0) vel (->V3 1 0 0)]
                          (if (< i n) (recur (inc i) (v+ pos (v* vel 0.5)) (v+ vel (->V3 0 -1 0))) pos)))";
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "loop_records");
        let expressions = clorus_syntax::parse_and_expand(source).unwrap();
        for (i, expression) in expressions.iter().enumerate() {
            codegen.wrap_in_function(expression, &format!("entry{i}")).unwrap();
        }
        codegen.module.verify().unwrap();
        let integrate = codegen
            .module
            .get_functions()
            .find(|f| f.count_basic_blocks() > 0 && f.get_name().to_string_lossy().ends_with("integrate__raw"))
            .expect("integrate is compiled");
        assert_eq!(calls_while_unchanged(integrate, "clorus_record_from_slots"), 1, "{integrate}");
        assert_eq!(calls_while_unchanged(integrate, "clorus_function_call"), 0, "{integrate}");
    }

    fn all_calls(function: FunctionValue<'_>) -> std::collections::BTreeSet<String> {
        let mut called = std::collections::BTreeSet::new();
        for block in function.get_basic_block_iter() {
            for instruction in block.get_instructions() {
                if instruction.get_opcode() != inkwell::values::InstructionOpcode::Call {
                    continue;
                }
                let operands = instruction.get_num_operands();
                let callee = instruction.get_operand(operands - 1).and_then(|operand| operand.left());
                if let Some(inkwell::values::BasicValueEnum::PointerValue(callee)) = callee {
                    called.insert(callee.get_name().to_string_lossy().into_owned());
                }
            }
        }
        called
    }

    /// An array made in a `let` and only read and written there reaches no
    /// other thread: its elements are plain loads and stores. One given as
    /// an argument, or returned, may be shared: `unordered` atomics.
    #[test]
    fn test_only_shared_arrays_are_accessed_atomically() {
        // Core is not loaded here: a stand-in `long-array`, enough to
        // compile its calls (nothing here runs).
        let source = "(ns clojure.core) (defn long-array [n] n) (ns user)
                      (defn private-sum ^long [^long n]
                        (let [a (clojure.core/long-array n)]
                          (loop [i 0] (if (< i n) (do (aset a i i) (recur (inc i))) nil))
                          (loop [i 0 s 0] (if (< i n) (recur (inc i) (+ s (aget a i))) s))))
                      (defn shared ^long [^longs a] (aset a 1 (aget a 0)))
                      (defn returned [^long n] (let [a (clojure.core/long-array n)] (aset a 0 1) a))
                      (defn stored [^long n] (let [a (clojure.core/long-array n) b (clojure.core/long-array 1)] (aset a 0 1) [a b]))";
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "arrays");
        let expressions = clorus_syntax::parse_and_expand(source).unwrap();
        for (i, expression) in expressions.iter().enumerate() {
            codegen.wrap_in_function(expression, &format!("entry{i}")).unwrap();
        }
        codegen.module.verify().unwrap();
        // Each element load and store in `name`'s compiled body, by whether
        // it is atomic.
        let accesses = |name: &str| -> (usize, usize) {
            // Its raw entry point where it has one (a hinted function's
            // body is there), else the function itself.
            let named = |suffix: String| {
                codegen.module.get_functions().find(|f| f.count_basic_blocks() > 0 && f.get_name().to_string_lossy().ends_with(&suffix))
            };
            let function = named(format!("user_{name}__raw"))
                .or_else(|| named(format!("user_{name}")))
                .unwrap_or_else(|| panic!("no function {name}"));
            let (mut atomic, mut plain) = (0, 0);
            for block in function.get_basic_block_iter() {
                for instruction in block.get_instructions() {
                    use inkwell::values::InstructionOpcode::{Load, Store};
                    let element = match instruction.get_opcode() {
                        Load => instruction.get_name().is_some_and(|n| n.to_string_lossy().starts_with("element")),
                        // A store to an element's address.
                        Store => instruction.get_operand(1).and_then(|o| o.left()).is_some_and(|at| {
                            at.into_pointer_value().get_name().to_string_lossy().starts_with("element_ptr")
                        }),
                        _ => false,
                    };
                    if element {
                        match instruction.get_atomic_ordering() {
                            Ok(inkwell::AtomicOrdering::Unordered) => atomic += 1,
                            _ => plain += 1,
                        }
                    }
                }
            }
            (atomic, plain)
        };
        // Its two counted loops each compiled twice (see `bounds`).
        assert_eq!(accesses("private_sum"), (0, 4));
        assert_eq!(accesses("shared"), (2, 0));
        assert_eq!(accesses("returned"), (1, 0));
        assert_eq!(accesses("stored"), (1, 0));
    }

    /// A counted loop over an array checks its accesses' bounds once,
    /// before it runs: its copy without checks has none, and the copy that
    /// runs where a range does not hold checks each, as before. A loop of
    /// another shape is compiled once, checked.
    #[test]
    fn test_counted_loops_check_bounds_once() {
        let source = "(defn sum-row ^long [^longs a ^long base ^long n]
                        (loop [j 0 s 0] (if (< j n) (recur (inc j) (+ s (aget a (+ base j)))) s)))
                      (defn sum-all ^long [^longs a]
                        (loop [j 0 s 0] (if (< j (alength a)) (recur (inc j) (+ s (aget a j))) s)))
                      (defn stepped ^long [^longs a ^long n]
                        (loop [j 0 s 0] (if (< j n) (recur (+ j 2) (+ s (aget a j))) s)))";
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "bounds");
        let expressions = clorus_syntax::parse_and_expand(source).unwrap();
        for (i, expression) in expressions.iter().enumerate() {
            codegen.wrap_in_function(expression, &format!("entry{i}")).unwrap();
        }
        codegen.module.verify().unwrap();
        // Whether `name`'s raw body is versioned, and how many bounds
        // checks it makes.
        let shape = |name: &str| -> (bool, usize) {
            let function = codegen
                .module
                .get_functions()
                .find(|f| f.count_basic_blocks() > 0 && f.get_name().to_string_lossy().ends_with(&format!("user_{name}__raw")))
                .unwrap_or_else(|| panic!("no function {name}"));
            let versioned = function.get_basic_block_iter().any(|b| b.get_name().to_string_lossy().starts_with("loop_in_bounds"));
            let checks = function
                .get_basic_block_iter()
                .flat_map(|b| b.get_instructions())
                .filter(|i| i.get_opcode() == inkwell::values::InstructionOpcode::Call)
                .filter(|i| inkwell::values::AnyValue::print_to_string(i).to_string().contains("@clorus_array_index_error("))
                .count();
            (versioned, checks)
        };
        assert_eq!(shape("sum_row"), (true, 1));
        assert_eq!(shape("sum_all"), (true, 1));
        assert_eq!(shape("stepped"), (false, 1));
    }

    /// Arrays of floats and ints are read and written in place, as 32-bit
    /// elements (no runtime call per element), and their counted loops are
    /// versioned like those over longs and doubles.
    #[test]
    fn test_float_and_int_arrays_compile_in_place() {
        let source = "(defn dot ^double [^floats a ^floats b]
                        (loop [i 0 acc 0.0] (if (< i (alength a)) (recur (inc i) (+ acc (* (aget a i) (aget b i)))) acc)))
                      (defn fill [^ints a ^long v]
                        (loop [i 0] (if (< i (alength a)) (do (aset a i v) (recur (inc i))) a)))";
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "elements");
        let expressions = clorus_syntax::parse_and_expand(source).unwrap();
        for (i, expression) in expressions.iter().enumerate() {
            codegen.wrap_in_function(expression, &format!("entry{i}")).unwrap();
        }
        codegen.module.verify().unwrap();
        let body = |name: &str| -> String {
            let function = codegen
                .module
                .get_functions()
                .find(|f| f.count_basic_blocks() > 0 && f.get_name().to_string_lossy().ends_with(&format!("user_{name}__raw")))
                .unwrap_or_else(|| panic!("no function {name}"));
            inkwell::values::AnyValue::print_to_string(&function).to_string()
        };
        let dot = body("dot");
        assert!(dot.contains("load atomic float") || dot.contains("load float"), "floats loaded as f32:\n{dot}");
        assert!(dot.contains("fpext float"), "floats widened exactly:\n{dot}");
        assert!(dot.contains("loop_in_bounds"), "versioned:\n{dot}");
        assert!(!dot.contains("@clorus_aget("), "no runtime aget:\n{dot}");
        let fill = body("fill");
        assert!(fill.contains("store atomic i32") || fill.contains("store i32"), "ints stored as i32:\n{fill}");
        assert!(fill.contains("@clorus_int_overflow("), "a long checked to fit:\n{fill}");
        assert!(!fill.contains("@clorus_aset("), "no runtime aset:\n{fill}");
    }

    /// A loop marked `^{:simd true :reassoc true}` may regroup its own
    /// floating-point `+ - *` (LLVM's `reassoc`, no other fast-math flag);
    /// one marked `^:simd` alone and an unmarked one may not. An array the
    /// function makes and only indexes, also through a macro's qualified
    /// `clojure.core/alength`, is read plainly, so the loop can vectorize.
    #[test]
    fn test_simd_loop_marks() {
        let sum = |mark: &str, name: &str| {
            format!(
                "(defn {name} ^double [^long n]
                   (let [a (clojure.core/double-array n)]
                     {mark}(loop [i 0 acc 0.0]
                       (if (< i (clojure.core/alength a)) (recur (inc i) (+ acc (* 2.0 (aget a i)))) acc))))"
            )
        };
        // Core is not loaded here: a stand-in `double-array`, enough to
        // compile its calls (nothing here runs).
        let source = ["(ns clojure.core) (defn double-array [n] n) (ns user)".to_string(), sum("", "plain"), sum("^:simd ", "simd"), sum("^{:simd true :reassoc true} ", "regrouped")].join("\n");
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "simd");
        let expressions = clorus_syntax::parse_and_expand(&source).unwrap();
        for (i, expression) in expressions.iter().enumerate() {
            codegen.wrap_in_function(expression, &format!("entry{i}")).unwrap();
        }
        codegen.module.verify().unwrap();
        let body = |name: &str| -> String {
            let function = codegen
                .module
                .get_functions()
                .find(|f| f.count_basic_blocks() > 0 && f.get_name().to_string_lossy().ends_with(&format!("user_{name}__raw")))
                .unwrap_or_else(|| panic!("no function {name}"));
            inkwell::values::AnyValue::print_to_string(&function).to_string()
        };
        for name in ["plain", "simd"] {
            let code = body(name);
            assert!(!code.contains("reassoc") && !code.contains("fast"), "{name} keeps its order:\n{code}");
            assert!(!code.contains("llvm.loop"), "{name} has no loop hint:\n{code}");
            assert!(!code.contains("load atomic double"), "{name}'s private array read plainly:\n{code}");
        }
        let regrouped = body("regrouped");
        assert!(regrouped.contains("fadd reassoc double"), "the sum may be regrouped:\n{regrouped}");
        assert!(regrouped.contains("fmul reassoc double"), "the product may be regrouped:\n{regrouped}");
        assert!(!regrouped.contains(" fast ") && !regrouped.contains("nnan") && !regrouped.contains("contract"), "only reassoc:\n{regrouped}");
    }

    /// A record bound by `let` whose fields are only read is never built:
    /// its fields are locals. One that is passed on is built.
    #[test]
    fn test_virtual_record_is_never_built() {
        // Core is not loaded here: stand-ins for what `defrecord` calls,
        // enough to compile it (nothing here runs).
        let source = "(defn symbol [x] x)
                      (defn str [a b] a)
                      (defn name [x] x)
                      (defrecord V3 [^double x ^double y ^double z])
                      (defn norm2 ^double [^double a ^double b ^double c]
                        (let [v (->V3 a b c)]
                          (+ (* (.-x v) (.-x v)) (+ (* (.-y v) (.-y v)) (* (.-z v) (.-z v))))))
                      (defn kept [^double a]
                        (let [v (->V3 a 0.0 0.0)]
                          v))";
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "virtual");
        let expressions = clorus_syntax::parse_and_expand(source).unwrap();
        for (i, expression) in expressions.iter().enumerate() {
            codegen.wrap_in_function(expression, &format!("entry{i}")).unwrap();
        }
        codegen.module.verify().unwrap();
        let function = |suffix: &str| {
            codegen
                .module
                .get_functions()
                .find(|f| f.count_basic_blocks() > 0 && f.get_name().to_string_lossy().ends_with(suffix))
                .unwrap_or_else(|| panic!("no function {suffix}"))
        };
        let builds = |called: &std::collections::BTreeSet<String>| called.iter().any(|name| name.contains(">V3") || name.contains("record"));
        let norm2 = function("norm2__raw");
        let called = all_calls(norm2);
        assert!(!builds(&called), "norm2 builds a record: {called:?}\n{norm2}");
        let kept = all_calls(function("kept__raw"));
        assert!(builds(&kept), "kept builds no record: {kept:?}");
    }

    /// `(v+ v (v* g dt))`, both functions inlined: on the path where neither
    /// var was replaced, the only record built is the result; `v*`'s stays
    /// its fields. The paths where a var was replaced call through it.
    #[test]
    fn test_inlined_calls_build_no_intermediate_record() {
        // Core is not loaded here: stand-ins for what `defrecord` calls.
        let source = "(defn symbol [x] x)
                      (defn str [a b] a)
                      (defn name [x] x)
                      (defrecord V3 [^double x ^double y ^double z])
                      (defn v+ [^V3 a ^V3 b] (->V3 (+ (.-x a) (.-x b)) (+ (.-y a) (.-y b)) (+ (.-z a) (.-z b))))
                      (defn v* [^V3 a ^double s] (->V3 (* (.-x a) s) (* (.-y a) s) (* (.-z a) s)))
                      (defn step [v g dt] (v+ v (v* g dt)))";
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "inlined");
        let expressions = clorus_syntax::parse_and_expand(source).unwrap();
        for (i, expression) in expressions.iter().enumerate() {
            codegen.wrap_in_function(expression, &format!("entry{i}")).unwrap();
        }
        codegen.module.verify().unwrap();
        let step = codegen
            .module
            .get_functions()
            .find(|f| f.count_basic_blocks() > 0 && f.get_name().to_string_lossy().ends_with("user_step"))
            .expect("step is compiled");
        let built = |name: &str| calls_while_unchanged(step, name);
        assert_eq!(built("clorus_record_from_slots"), 1, "{step}");
        assert_eq!(built("clorus_function_call"), 0, "the unchanged path calls no var: {step}");
        // A replaced var is called through.
        let all = all_calls(step);
        assert!(all.contains("clorus_function_call"), "{all:?}");
    }

    /// A runtime function declared again in the next module keeps its
    /// parameter attributes: the `zeroext` a `bool` is passed with.
    #[test]
    fn test_declarations_keep_attributes_across_modules() {
        let context = Context::create();
        let mut codegen = CodeGen::new(&context, "first");
        let _first = codegen.take_module("second");
        let ir = codegen.module.print_to_string().to_string();
        assert!(ir.contains("declare ptr @clorus_value_boolean(i1 zeroext)"), "{ir}");
    }
