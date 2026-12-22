/// Commands for the Clorus CLI tool
use std::time::Instant;
use std::fs;
use std::path::{Path, PathBuf};
use crate::manifest::Manifest;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewTemplate {
    Basic,
    RustInterop,
}

pub fn new(name: &str) -> Result<(), String> {
    new_with_template(name, NewTemplate::Basic)
}

pub fn new_with_template(name: &str, template: NewTemplate) -> Result<(), String> {
    let project_path = Path::new(name);

    if project_path.exists() {
        return Err(format!("Directory '{}' already exists", name));
    }

    // Create project structure
    fs::create_dir_all(project_path.join("src"))
        .map_err(|e| format!("Failed to create directories: {}", e))?;
    if template == NewTemplate::RustInterop {
        fs::create_dir_all(project_path.join("interfaces"))
            .map_err(|e| format!("Failed to create interfaces directory: {}", e))?;
    }

    // Create Clorus.toml
    let manifest_content = match template {
        NewTemplate::Basic => format!(
            r#"[package]
name = "{}"
version = "0.1.0"
authors = []

[build]
entry = "src/main.clrs"
"#,
            name
        ),
        NewTemplate::RustInterop => format!(
            r#"[package]
name = "{}"
version = "0.1.0"
authors = []

[build]
entry = "src/main.clrs"

[rust-dependencies]
libm = {{ version = "0.2", interface = "interfaces/libm.clri" }}
"#,
            name
        ),
    };

    fs::write(project_path.join("Clorus.toml"), manifest_content)
        .map_err(|e| format!("Failed to create Clorus.toml: {}", e))?;

    // Create src/main.clrs with modern namespace + -main entrypoint template.
    let main_content = match template {
        NewTemplate::Basic => format!(
            r#"; {} entrypoint
(ns main)

(defn -main [& _args]
  (println "Hello from {}!"))
"#,
            name, name
        ),
        NewTemplate::RustInterop => r#"; Rust interop starter template
; Canonical import style: ns :rust clause.
(ns main
  (:rust [libm :as m]))

(defn -main [& _args]
  (do
    (println "Rust interop starter")
    (println "sin(0.0) =" (m/sin 0.0))
    (println "cos(0.0) =" (m/cos 0.0))))
"#
        .to_string(),
    };

    fs::write(project_path.join("src/main.clrs"), main_content)
        .map_err(|e| format!("Failed to create main.clrs: {}", e))?;

    if template == NewTemplate::RustInterop {
        let interface_content = r#"(interface libm
  (fn sin [x :f64] :f64)
  (fn cos [x :f64] :f64))
"#;
        fs::write(
            project_path.join("interfaces").join("libm.clri"),
            interface_content,
        )
        .map_err(|e| format!("Failed to create interfaces/libm.clri: {}", e))?;
    }

    // Create .gitignore
    let gitignore_content = r#"target/
*.clrs.tmp
"#;

    fs::write(project_path.join(".gitignore"), gitignore_content)
        .map_err(|e| format!("Failed to create .gitignore: {}", e))?;

    println!("     Created binary (application) `{}` package", name);
    println!();
    println!("To get started:");
    println!("  cd {}", name);
    println!("  clorus run");

    Ok(())
}

/// Module loader for :require statements
/// Recursively loads all required modules and returns expressions in dependency order
/// Report a completed phase with its measured duration.
/// The name of the module a build compiles the forms of the file `origin`
/// into: the same for the same file, so its object is reused (clorus::aot).
fn aot_module_name(origin: &Path) -> String {
    let stem = origin.file_stem().map(|s| s.to_string_lossy().replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
    format!("clorus_{}_{}", stem.unwrap_or_default(), &blake3::hash(origin.as_os_str().as_encoded_bytes()).to_hex()[..12])
}

/// The function a top-level form was compiled into, in the module being
/// built: declared there when it is defined in an earlier one.
fn form_function<'ctx>(codegen: &clorus::CodeGen<'ctx>, name: &str) -> inkwell::values::FunctionValue<'ctx> {
    let module = codegen.get_module();
    module.get_function(name).unwrap_or_else(|| {
        let ptr = module.get_context().ptr_type(inkwell::AddressSpace::default());
        module.add_function(name, ptr.fn_type(&[], false), None)
    })
}

/// With CLORUS_TIMING set, how long a build has taken by the end of each
/// phase, on stderr.
fn phase(name: &str, started: Instant) {
    if std::env::var_os("CLORUS_TIMING").is_some() {
        eprintln!("   [timing] {name}: {:.2}s", started.elapsed().as_secs_f64());
    }
}

fn print_finished(what: &str, started: Instant) {
    println!("    Finished {} in {:.2}s", what, started.elapsed().as_secs_f64());
}

pub fn check() -> Result<(), String> {
    let started = Instant::now();
    let manifest = Manifest::find_in_current_dir()?;

    // Determine entry point: explicit entry, src/lib.clrs, lib.clrs, src/lib.clr, lib.clr, or skip
    let entry: String = match &manifest.build.entry {
        Some(e) => e.clone(),
        None => {
            // No explicit entry - check for library entry points
            (if Path::new("src/lib.clrs").exists() {
                "src/lib.clrs"
            } else if Path::new("lib.clrs").exists() {
                "lib.clrs"
            } else if Path::new("src/lib.clr").exists() {
                "src/lib.clr"
            } else if Path::new("lib.clr").exists() {
                "lib.clr"
            } else {
                // No entry and no lib file - nothing to check
                println!("   Skipping check for library package {} v{}",
                    manifest.package.name, manifest.package.version);
                println!("   (No entry point or src/lib.clrs found)");
                return Ok(());
            })
            .to_string()
        }
    };

    let entry_path = Path::new(&entry);

    if !entry_path.exists() {
        return Err(format!("Entry file '{}' not found", entry));
    }

    println!("   Checking {} v{}", manifest.package.name, manifest.package.version);

    // Check it by loading it, as Clojure compiles code: macros run and every
    // form is analyzed and compiled.
    let mut manifest = manifest;
    let dependency_dirs = crate::deps::resolve(&mut manifest)?;
    let rust_ffi = crate::rust_ffi::RustFfiProcessor::process_dependencies(&manifest, false)?;
    let context = inkwell::context::Context::create();
    let session = crate::session::Session::start(&context, Some(&manifest), &dependency_dirs, Some(&rust_ffi), false)?;
    session.program.load_file(entry_path)?;
    session.program.flush()?;

    print_finished(&format!("checking {}", manifest.package.name), started);

    Ok(())
}

/// Run the project's tests, as Clojure's test runners do: require each
/// test namespace and run its tests with `clojure.test/run-tests`, with
/// the test directories on the source path. Without `namespaces`, every
/// namespace under a test directory whose name ends in `-test`. Fails
/// when a test fails or errors.
pub fn test(namespaces: Vec<String>) -> Result<(), String> {
    let started = std::time::Instant::now();
    let mut manifest = Manifest::find_in_current_dir()?;
    let root = std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
    let test_dirs: Vec<PathBuf> = manifest.test_dirs().iter().map(|dir| root.join(dir)).collect();

    let namespaces = if namespaces.is_empty() {
        let mut found = Vec::new();
        for dir in &test_dirs {
            test_namespaces_in(dir, dir, &mut found)?;
        }
        found.sort();
        found.dedup();
        found
    } else {
        namespaces
    };
    println!("   Testing {} v{}", manifest.package.name, manifest.package.version);
    if namespaces.is_empty() {
        let shown: Vec<String> = manifest.test_dirs();
        println!("   No test namespaces (names ending in -test) under {}", shown.join(", "));
        return Ok(());
    }

    let mut source_dirs: Vec<String> =
        test_dirs.iter().filter(|dir| dir.is_dir()).map(|dir| dir.to_string_lossy().into_owned()).collect();
    source_dirs.extend(crate::deps::resolve(&mut manifest)?);
    let rust_ffi = crate::rust_ffi::RustFfiProcessor::process_dependencies(&manifest, false)?;
    let context = inkwell::context::Context::create();
    let session = crate::session::Session::start(&context, Some(&manifest), &source_dirs, Some(&rust_ffi), false)?;

    let quoted: Vec<String> = namespaces.iter().map(|ns| format!("'{ns}")).collect();
    let quoted = quoted.join(" ");
    let source = format!(
        "(require 'clojure.test {quoted}) \
         (let [s (clojure.test/run-tests {quoted})] [(:test s) (:fail s) (:error s)])"
    );
    let mut counts = String::new();
    let outcome = session.program.eval(&source, |value| counts = clorus::load::printed(value.as_ptr()));
    clorus_runtime::value::clorus_release(clorus_runtime::io::clorus_flush());
    outcome?;

    let numbers: Vec<u64> =
        counts.trim_matches(|c| c == '[' || c == ']').split_whitespace().filter_map(|n| n.parse().ok()).collect();
    let [_tests, failures, errors] = numbers[..] else {
        return Err(format!("clojure.test/run-tests returned {counts}"));
    };
    print_finished(&format!("testing {}", manifest.package.name), started);
    if failures + errors > 0 {
        return Err(format!("tests failed: {failures} failures, {errors} errors"));
    }
    Ok(())
}

/// The namespaces of the files under `dir` whose names end in `-test`,
/// named from their paths relative to `root`, as `require` finds them.
fn test_namespaces_in(root: &Path, dir: &Path, found: &mut Vec<String>) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(dir) else { return Ok(()) };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            test_namespaces_in(root, &path, found)?;
            continue;
        }
        let is_source = matches!(path.extension().and_then(|e| e.to_str()), Some("clr" | "clrs"));
        if !is_source {
            continue;
        }
        let relative = path.strip_prefix(root).map_err(|e| format!("{}: {e}", path.display()))?.with_extension("");
        let namespace = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().replace('_', "-"))
            .collect::<Vec<_>>()
            .join(".");
        if namespace.ends_with("-test") {
            found.push(namespace);
        }
    }
    Ok(())
}

pub fn clean() -> Result<(), String> {
    let manifest = Manifest::find_in_current_dir()?;

    println!("   Cleaning {} v{}", manifest.package.name, manifest.package.version);

    let mut cleaned_items = Vec::new();

    // Remove target directory
    let target_dir = clorus::toolchain::project_target_dir();
    if target_dir.exists() {
        fs::remove_dir_all(&target_dir)
            .map_err(|e| format!("Failed to remove target directory: {}", e))?;
        cleaned_items.push(format!("{}/", target_dir.display()));
    }

    // Remove .clip files (packaged artifacts)
    if let Ok(entries) = fs::read_dir(".") {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            if let Some(name) = file_name.to_str() {
                if name.starts_with(&manifest.package.name) && name.ends_with(".clip") {
                    fs::remove_file(entry.path())
                        .map_err(|e| format!("Failed to remove .clip file: {}", e))?;
                    cleaned_items.push(name.to_string());
                }
            }
        }
    }

    if cleaned_items.is_empty() {
        println!("      Nothing to clean");
    } else {
        for item in &cleaned_items {
            println!("      Removed {}", item);
        }
    }

    println!("    Finished cleaning");

    Ok(())
}

pub fn build() -> Result<(), String> {
    build_internal(false, None)
}

pub fn build_with_debug(debug: bool) -> Result<(), String> {
    build_internal(debug, None)
}

fn get_entry_override() -> Option<String> {
    std::env::var("CLORUS_ENTRY_FILE")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn build_internal(debug: bool, explicit_entry: Option<String>) -> Result<(), String> {
    let started = Instant::now();
    // A library (no entry, or a lib.clrs one) builds to an object file
    // without a main function.
    let mut lib_mode = false;
    let manifest = Manifest::find_in_current_dir()?;

    // Determine entry point: explicit entry, src/lib.clrs, lib.clrs, src/lib.clr, lib.clr, or skip
    let entry = if let Some(override_entry) = explicit_entry.or_else(get_entry_override) {
        // Explicit test/runner override always targets an executable entry.
        lib_mode = false;
        override_entry
    } else {
        match &manifest.build.entry {
            Some(e) => {
                // Check if explicitly specified entry is a library entry point
                if e == "src/lib.clrs" || e == "lib.clrs" || e == "src/lib.clr" || e == "lib.clr" {
                    lib_mode = true;
                }
                e.clone()
            },
            None => {
                // No explicit entry - check for library entry points
                // When using implicit lib.clrs, this is a library package
                lib_mode = true;

                if Path::new("src/lib.clrs").exists() {
                    "src/lib.clrs".to_string()
                } else if Path::new("lib.clrs").exists() {
                    "lib.clrs".to_string()
                } else if Path::new("src/lib.clr").exists() {
                    "src/lib.clr".to_string()
                } else if Path::new("lib.clr").exists() {
                    "lib.clr".to_string()
                } else {
                    // No entry and no lib file - this is a library with no code to compile
                    println!("   Skipping build for library package {} v{}",
                        manifest.package.name, manifest.package.version);
                    println!("   (No entry point or src/lib.clrs found)");
                    return Ok(());
                }
            }
        }
    };

    let entry_path = Path::new(&entry);

    if !entry_path.exists() {
        return Err(format!("Entry file '{}' not found", entry));
    }

    // Clorus dependencies, then Rust ones (theirs included).
    let mut manifest = manifest;
    let dependency_dirs = crate::deps::resolve(&mut manifest)?;
    let rust_ffi = crate::rust_ffi::RustFfiProcessor::process_dependencies(&manifest, true)?;

    println!("   Compiling {} v{}", manifest.package.name, manifest.package.version);

    // Load the program as Clojure compiles a namespace: in a JIT session, so
    // its macros run and its top-level forms take effect.
    let session_context = inkwell::context::Context::create();
    let session = crate::session::Session::start(&session_context, Some(&manifest), &dependency_dirs, Some(&rust_ffi), debug)?;
    let entry_namespace = session.program.load_file(entry_path)?;
    warn_if_namespace_differs_from_path(entry_path, &entry_namespace, &manifest.source_dirs());
    session.program.flush()?;
    let forms = session.program.forms();
    phase("loaded", started);
    if debug {
        println!("   [DEBUG] Total expressions to compile: {}", forms.len());
    }
    if forms.is_empty() {
        return Err("No expressions to compile".to_string());
    }

    // Then compile the loaded forms, their macros expanded, ahead of time.
    use inkwell::context::Context;
    use inkwell::targets::{Target, InitializationConfig, TargetMachine, RelocMode, CodeModel};
    use inkwell::OptimizationLevel;
    use clorus::CodeGen;

    let context = Context::create();
    let mut codegen = CodeGen::new(&context, &manifest.package.name);
    crate::session::register_rust_libraries(&mut codegen, &rust_ffi, debug);

    // Each source file's forms are a module of their own, whose object a
    // later build reuses while the module is unchanged (clorus::aot): the
    // standard library's and the dependencies' are then generated once.
    let mut modules = Vec::new();
    let mut module_origin: Option<&std::path::Path> = None;
    let mut function_names = Vec::new();
    for (i, form) in forms.iter().enumerate() {
        if module_origin != Some(form.origin.as_path()) {
            if let Some(origin) = module_origin {
                modules.push(codegen.take_module(&aot_module_name(origin)));
            }
            module_origin = Some(form.origin.as_path());
        }
        // A library's are prefixed with its name, apart from other libraries'.
        let fn_name = if lib_mode {
            format!("{}__expr_{}", manifest.package.name.replace('-', "_"), i)
        } else {
            format!("expr_{}", i)
        };
        codegen.set_namespace(form.namespace.clone());
        codegen.set_source_file(clorus::diagnostic::file_of(&form.location));
        codegen
            .wrap_in_function(&form.expr, &fn_name)
            .map_err(|e| clorus::diagnostic::compiling(&form.location, None, &e, codegen.take_error_place(), Vec::new()).report)?;
        function_names.push(fn_name);
    }
    // `-main` is the entry file's.
    codegen.set_namespace(clorus_codegen::namespace_context::NamespaceContext::new(&entry_namespace));

    // For libraries, create an initialization function that calls all expr functions
    // This ensures protocol registrations and other top-level code executes
    if lib_mode {
        let init_fn_name = format!("clorus_{}_init", manifest.package.name.replace('-', "_"));
        let value_ptr_type = context.ptr_type(inkwell::AddressSpace::default());
        let init_fn_type = value_ptr_type.fn_type(&[], false);
        let init_fn = codegen.get_module().add_function(&init_fn_name, init_fn_type, None);

        let entry_block = context.append_basic_block(init_fn, "entry");
        let builder = codegen.get_builder();
        builder.position_at_end(entry_block);

        // Call each expr function to execute top-level forms
        for fn_name in &function_names {
            let func = form_function(&codegen, fn_name);
            builder.build_call(func, &[], "init_call").unwrap();
        }

        // Return nil
        let nil_fn = codegen.get_module().get_function("clorus_value_nil")
            .expect("clorus_value_nil should be declared");
        let nil_val = builder.build_call(nil_fn, &[], "init_nil").unwrap()
            .try_as_basic_value().left().unwrap().into_pointer_value();
        builder.build_return(Some(&nil_val)).unwrap();
    }

    // Only create main() for executables, not for libraries
    if !lib_mode {
        let has_main = codegen.emit_entry_point()?;

        // The C entry point: run the top-level forms, then `-main` with the
        // command-line arguments.
        let c_main_type = context.i32_type().fn_type(
            &[context.i32_type().into(), context.ptr_type(inkwell::AddressSpace::default()).into()],
            false,
        );
        let main_fn = codegen.get_module().add_function("main", c_main_type, None);

    let entry_block = context.append_basic_block(main_fn, "entry");
    let builder = codegen.get_builder();
    builder.position_at_end(entry_block);


    let is_exception_fn = codegen.get_module()
        .get_function("clorus_is_exception_i32")
        .expect("clorus_is_exception_i32 should be declared by runtime");
    let report_exception_fn = codegen.get_module()
        .get_function("clorus_report_uncaught_exception")
        .expect("clorus_report_uncaught_exception should be declared by runtime");

    // Run the top-level forms in order. An exception no form caught ends the
    // program, as in Clojure.
    let mut last_result: Option<inkwell::values::PointerValue> = None;
    for fn_name in &function_names {
        let func = form_function(&codegen, fn_name);
        let result_ptr = builder.build_call(func, &[], "call").unwrap()
            .try_as_basic_value().left().unwrap().into_pointer_value();
        let is_exception = builder
            .build_call(is_exception_fn, &[result_ptr.into()], "form_is_exception")
            .unwrap().try_as_basic_value().left().unwrap().into_int_value();
        let is_exception = builder
            .build_int_compare(inkwell::IntPredicate::NE, is_exception, context.i32_type().const_zero(), "form_threw")
            .unwrap();
        let uncaught_bb = context.append_basic_block(main_fn, "form_uncaught_exception");
        let next_bb = context.append_basic_block(main_fn, "form_done");
        builder.build_conditional_branch(is_exception, uncaught_bb, next_bb).unwrap();
        builder.position_at_end(uncaught_bb);
        let exit_code = builder
            .build_call(report_exception_fn, &[result_ptr.into()], "report_uncaught")
            .unwrap().try_as_basic_value().left().unwrap().into_int_value();
        builder.build_return(Some(&exit_code)).unwrap();
        builder.position_at_end(next_bb);
        last_result = Some(result_ptr);
    }

    // Call -main if it exists (its result replaces the last form's).
    if has_main {
        let args_fn = codegen.get_module()
            .get_function("clorus_command_line_args")
            .expect("clorus_command_line_args should be declared by runtime");
        let entry_fn = codegen.get_module()
            .get_function(clorus_codegen::CodeGen::ENTRY_POINT)
            .expect("entry point was just emitted");
        let argc = main_fn.get_nth_param(0).unwrap();
        let argv = main_fn.get_nth_param(1).unwrap();
        let args = builder
            .build_call(args_fn, &[argc.into(), argv.into()], "command_line_args")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap();
        let main_result = builder.build_call(entry_fn, &[args.into()], "call_main").unwrap();
        last_result = main_result.try_as_basic_value().left().map(|v| v.into_pointer_value());
    }

    // As clojure.main: the result of -main (or of the last form) is not
    // printed; *out* is flushed as the program ends. An uncaught exception
    // (nothing in the whole call chain had a matching try/catch) is
    // reported and exits with a non-zero code.
    let flush_fn = codegen.get_module()
        .get_function("clorus_flush")
        .expect("clorus_flush should be declared by runtime");
    if let Some(result_ptr) = last_result {

        let is_exception = builder
            .build_call(is_exception_fn, &[result_ptr.into()], "main_is_exception")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_int_value();
        let is_exception_bool = builder
            .build_int_compare(
                inkwell::IntPredicate::NE,
                is_exception,
                context.i32_type().const_zero(),
                "main_is_exception_bool",
            )
            .unwrap();

        let current_fn = builder.get_insert_block().unwrap().get_parent().unwrap();
        let exception_bb = context.append_basic_block(current_fn, "main_uncaught_exception");
        let normal_bb = context.append_basic_block(current_fn, "main_normal_result");
        builder
            .build_conditional_branch(is_exception_bool, exception_bb, normal_bb)
            .unwrap();

        builder.position_at_end(exception_bb);
        builder.build_call(flush_fn, &[], "flush_out").unwrap();
        let exit_code = builder
            .build_call(report_exception_fn, &[result_ptr.into()], "report_uncaught")
            .unwrap()
            .try_as_basic_value()
            .left()
            .unwrap()
            .into_int_value();
        builder.build_return(Some(&exit_code)).unwrap();

        builder.position_at_end(normal_bb);
        builder.build_call(flush_fn, &[], "flush_out").unwrap();
        let zero = context.i32_type().const_int(0, false);
        builder.build_return(Some(&zero)).unwrap();
    } else {
        builder.build_call(flush_fn, &[], "flush_out").unwrap();
        let zero = context.i32_type().const_int(0, false);
        builder.build_return(Some(&zero)).unwrap();
    }
    } // end if !lib_mode

    // Create target directory if it doesn't exist
    let target_dir = clorus::toolchain::project_target_dir();
    let target_dir = target_dir.as_path();
    fs::create_dir_all(target_dir)
        .map_err(|e| format!("Failed to create target directory: {}", e))?;

    // Initialize LLVM targets
    Target::initialize_native(&InitializationConfig::default())
        .map_err(|e| format!("Failed to initialize LLVM target: {}", e))?;

    let target_triple = TargetMachine::get_default_triple();
    let target = Target::from_triple(&target_triple)
        .map_err(|e| format!("Failed to get target: {}", e))?;

    let target_machine = target
        .create_target_machine(
            &target_triple,
            "generic",
            "",
            OptimizationLevel::Default,
            // Every modern Linux distro (Ubuntu, Fedora, Debian, Arch) links
            // executables as PIE by default, which requires PIC object code;
            // `RelocMode::Default` resolves to static/non-PIC on the x86_64
            // Linux target triple, so `cc`'s linker rejected the object file
            // outright: "relocation R_X86_64_32 against `.rodata.str1.1'
            // can not be used when making a PIE object". PIC object code
            // links cleanly into both PIE and non-PIE executables (and is
            // mandatory for the `-shared` library builds this same object
            // file also feeds, in pack.rs and the REPL's dylib cache), so
            // this is strictly more portable than the default, not just a
            // Linux-only patch.
            RelocMode::PIC,
            CodeModel::Default,
        )
        .ok_or("Failed to create target machine")?;

    phase("generated", started);
    codegen.verify()?;
    codegen.finalize_global_init();

    // An ahead-of-time build is made once and run many times, so it gets
    // LLVM's full optimizations (the JIT keeps to the cheap ones); each
    // module's object is reused while the module is unchanged.
    let compiler = clorus::aot::ObjectCompiler::new(&target_machine, "default<O2>");
    let mut objects = Vec::new();
    let mut reused = 0;
    for (i, module) in modules.iter().enumerate() {
        let (object, cached) = compiler.object(module, &target_dir.join(format!("{}.{i}.o", manifest.package.name)))?;
        reused += usize::from(cached);
        objects.push(object);
    }
    let obj_path = target_dir.join(format!("{}.o", manifest.package.name));
    let (last, cached) = compiler.object(codegen.get_module(), &obj_path)?;
    reused += usize::from(cached);
    objects.push(last);
    phase(&format!("optimized and emitted ({reused} of {} objects reused)", objects.len()), started);

    // A library is shared as source (`clorus pack`) and compiled by each
    // program that uses it: building one checks that it compiles.
    if lib_mode {
        print_finished("lib build", started);
        return Ok(());
    }

    // Link the object file into an executable
    let exe_path = target_dir.join(&manifest.package.name);

    // The runtime archive must come from the same build as this compiler.
    let runtime_lib = clorus::toolchain::runtime_archive()?;

    // Link using clang/cc
    let mut link_cmd = std::process::Command::new("cc");
    link_cmd.args(&objects).arg(runtime_lib);

    // Add Rust FFI libraries
    for lib_path in rust_ffi.get_static_lib_paths() {
        link_cmd.arg(lib_path);
    }

    // Add output path
    link_cmd.arg("-o").arg(&exe_path);

    // Link C++ standard library (for LLVM runtime). macOS/BSD ship libc++
    // as the system default; Linux ships libstdc++ and doesn't have libc++
    // installed unless a caller explicitly added it (e.g. `libc++-18-dev`),
    // so `-lc++` there fails with "cannot find -lc++" even though the
    // system has a perfectly good C++ runtime under a different name.
    #[cfg(target_os = "macos")]
    link_cmd.arg("-lc++");
    #[cfg(not(target_os = "macos"))]
    link_cmd.arg("-lstdc++");

    // Add system libraries from manifest
    for lib in &manifest.link.libraries {
        link_cmd.arg(format!("-l{}", lib));
    }

    // Add macOS frameworks (required for GUI libraries like egui)
    #[cfg(target_os = "macos")]
    {
        // Default frameworks always needed for LLVM/Clorus
        let mut frameworks = vec![
            "CoreFoundation".to_string(),
            "Security".to_string(),
        ];

        // Add user-specified frameworks from Clorus.toml
        frameworks.extend(manifest.link.frameworks.clone());

        // Remove duplicates
        frameworks.sort();
        frameworks.dedup();

        for framework in frameworks {
            link_cmd.arg("-framework").arg(framework);
        }
    }

    let link_status = link_cmd
        .status()
        .map_err(|e| format!("Failed to link: {}", e))?;

    if !link_status.success() {
        return Err("Linking failed".to_string());
    }
    phase("linked", started);

    print_finished("build", started);
    println!();
    println!("   Executable: {}", exe_path.display());

    Ok(())
}

/// Warn when the entry file's namespace is not the one its path names, as
/// Clojure names a file's namespace from its path under a source root
/// (`src/a/b_c.clr` is `a.b-c`). Files outside the project aren't checked.
fn warn_if_namespace_differs_from_path(entry_path: &Path, namespace: &str, source_dirs: &[String]) {
    if namespace == "user" {
        return;
    }
    let Ok(root) = std::env::current_dir() else { return };
    let absolute = if entry_path.is_absolute() { entry_path.to_path_buf() } else { root.join(entry_path) };
    let Ok(in_project) = absolute.strip_prefix(&root) else { return };
    let relative = source_dirs
        .iter()
        .find_map(|dir| in_project.strip_prefix(dir).ok())
        .unwrap_or(in_project);
    let expected = relative
        .with_extension("")
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(".");
    if namespace != expected && namespace != expected.replace('_', "-") {
        eprintln!(
            "Warning: Namespace mismatch in {}:\n\n  \
             Expected: (ns {})\n  \
             Found:    (ns {})\n\n  \
             Clorus follows Clojure conventions, but does not require namespace/path equality.",
            entry_path.display(),
            expected.replace('_', "-"),
            namespace
        );
    }
}

fn split_run_entry_override(extra_args: Vec<String>) -> (Option<String>, Vec<String>) {
    if let Some(first) = extra_args.first() {
        if first.ends_with(".clr") || first.ends_with(".clrs") {
            let mut remaining = extra_args;
            let entry = remaining.remove(0);
            return (Some(entry), remaining);
        }
    }

    (None, extra_args)
}

pub fn run(debug: bool, use_jit: bool, extra_args: Vec<String>) -> Result<(), String> {
    let (entry_override, extra_args) = split_run_entry_override(extra_args);

    if use_jit {
        // Default path: JIT execution.
        if debug {
            println!("   Mode: JIT execution (default)");
            println!();
        }
        run_jit_internal(debug, entry_override, extra_args)
    } else {
        // Legacy fallback path: compile + run executable
        if debug {
            println!("   Mode: Legacy compile+run (--legacy-run)");
            println!();
        }

        // Build the project first
        build_internal(debug, entry_override.clone())?;

        // Get the manifest to know the executable name
        let manifest = Manifest::find_in_current_dir()?;
        let exe_path = clorus::toolchain::project_target_dir()
            .join(&manifest.package.name)
            .display()
            .to_string();

        println!();
        println!("     Running `{}`", exe_path);
        println!();

        // Execute the binary with any extra arguments
        let status = std::process::Command::new(&exe_path)
            .args(&extra_args)
            .status()
            .map_err(|e| format!("Failed to execute {}: {}", exe_path, e))?;

        if !status.success() {
            return Err(format!("Process exited with status: {}", status));
        }

        Ok(())
    }
}

/// JIT execution mode used by `clorus run` default and REPL flows.
fn run_jit_internal(debug: bool, explicit_entry: Option<String>, extra_args: Vec<String>) -> Result<(), String> {
    let started = Instant::now();
    let manifest = Manifest::find_in_current_dir()?;

    // For run, we need an explicit entry point (not src/lib.clrs)
    // Libraries with src/lib.clrs shouldn't be run directly
    let entry = if let Some(override_entry) = explicit_entry.or_else(get_entry_override) {
        override_entry
    } else {
        match &manifest.build.entry {
            Some(e) => e.clone(),
            None => {
                return Err("Cannot run library package (no entry point specified)\nLibraries use src/lib.clrs and cannot be run directly. Specify entry in Clorus.toml or create a test/example file.".to_string());
            }
        }
    };

    let entry_path = Path::new(&entry);

    if !entry_path.exists() {
        return Err(format!("Entry file '{}' not found", entry));
    }

    // Clorus dependencies, then Rust ones (theirs included).
    let mut manifest = manifest;
    let dependency_dirs = crate::deps::resolve(&mut manifest)?;
    // Process Rust dependencies (auto-generate FFI and compile)
    let rust_ffi = crate::rust_ffi::RustFfiProcessor::process_dependencies(&manifest, debug)?;

    if debug {
        println!("   [DEBUG] Processed {} Rust libraries", rust_ffi.libraries.len());
        for lib in &rust_ffi.libraries {
            println!("   [DEBUG]   - {} with {} functions", lib.name, lib.functions.len());
        }
    }

    if debug {
        println!("   Debug mode: enabled");
        println!("   Note: Memory tracking requires runtime Value* types");
        println!("   Currently using f64 - full tracking coming soon!");
        println!();
    }

    println!("   Compiling {} v{}", manifest.package.name, manifest.package.version);

    print_finished("parsing", started);
    println!("     Running `{}`", entry);
    println!();

    let context = inkwell::context::Context::create();
    let session = crate::session::Session::start(&context, Some(&manifest), &dependency_dirs, Some(&rust_ffi), debug)?;
    let program = &session.program;
    let entry_namespace = program.load_file(entry_path)?;
    warn_if_namespace_differs_from_path(entry_path, &entry_namespace, &manifest.source_dirs());

    // As clojure.main: *out* is flushed as the program ends, however it ends.
    struct FlushOut;
    impl Drop for FlushOut {
        fn drop(&mut self) {
            clorus_runtime::value::clorus_release(clorus_runtime::io::clorus_flush());
        }
    }
    let _flush_out = FlushOut;

    let mut result = program.flush()?;

    // -main is looked up in the entry file's namespace.
    let has_main = {
        let mut codegen = program.codegen.borrow_mut();
        codegen.set_namespace(clorus_codegen::namespace_context::NamespaceContext::new(&entry_namespace));
        codegen.emit_entry_point()?
    };
    if has_main {
        if debug {
            println!("   [DEBUG] Found -main function, calling with {} args", extra_args.len());
        }
        // `__clorus_entry(args)` is `(apply -main args)`; see emit_entry_point.
        let args_vec = {
            use clorus_runtime::vector::{clorus_vector_empty, clorus_vector_conj};
            use clorus_runtime::value::clorus_value_string;
            let mut args_vec = clorus_vector_empty();
            for arg in &extra_args {
                let c_str = std::ffi::CString::new(arg.as_str())
                    .map_err(|_| "Invalid argument string".to_string())?;
                args_vec = clorus_vector_conj(args_vec, clorus_value_string(c_str.as_ptr()));
            }
            args_vec
        };
        type EntryFunc = unsafe extern "C" fn(*mut u8) -> *mut u8;
        let returned = program.run(clorus_codegen::CodeGen::ENTRY_POINT, |entry: EntryFunc| unsafe {
            entry(args_vec as *mut u8)
        })?;
        result = clorus::load::Owned::new(returned as *mut clorus_runtime::value::Value).into_result()?;
        if debug {
            println!("   [DEBUG] -main returned successfully");
        }
    } else if !extra_args.is_empty() {
        eprintln!("Warning: Command line arguments provided but no -main function found");
        eprintln!("         Define (defn -main [& args] ...) to accept arguments");
    }

    // As clojure.main, the result of -main (or of the last form) is not printed.
    drop(result);
    Ok(())
}

/// Start a REPL session: in a project, with its dependencies, and (unless
/// CLORUS_REPL_NO_AUTO_LOAD is set) its entry namespace loaded and current,
/// as `lein repl` starts in the main namespace. The REPL runs on the main
/// thread, so code it runs can open GUI windows on macOS.
fn with_repl_session(run: impl FnOnce(&clorus::program::Program) -> Result<(), String>) -> Result<(), String> {
    let mut manifest = Manifest::find_in_current_dir().ok();
    let (dependency_dirs, rust_ffi) = match &mut manifest {
        Some(manifest) => {
            let dirs = crate::deps::resolve(manifest)?;
            (dirs, Some(crate::rust_ffi::RustFfiProcessor::process_dependencies(manifest, false)?))
        }
        None => (Vec::new(), None),
    };
    let context = inkwell::context::Context::create();
    let session =
        crate::session::Session::start(&context, manifest.as_ref(), &dependency_dirs, rust_ffi.as_ref(), false)?;
    let auto_load = std::env::var("CLORUS_REPL_NO_AUTO_LOAD").map_or(true, |v| matches!(v.as_str(), "" | "0" | "false"));
    if let Some(entry) = manifest.as_ref().and_then(|m| m.build.entry.clone()).filter(|_| auto_load) {
        let program = &session.program;
        let loaded = program.load_file(Path::new(&entry)).and_then(|namespace| {
            program.flush()?;
            Ok(namespace)
        });
        match loaded {
            Ok(namespace) => program.enter_namespace(&namespace),
            Err(e) => eprintln!("Error loading {entry}: {e}"),
        }
    }
    run(&session.program)
}

pub fn repl() -> Result<(), String> {
    with_repl_session(|program| clorus_repl::run(program, &clorus_repl::ReplConfig::default(), None))
}

pub fn replx(args: &[String]) -> Result<(), String> {
    // Parse replx-specific arguments
    let mut config = clorus_replx::AdaptiveConfig::default();

    for arg in args {
        match arg.as_str() {
            "--no-adapt" => config.enabled = false,
            "--warn" => config.level = clorus_replx::AdaptationLevel::Warn,
            "--silent" => config.level = clorus_replx::AdaptationLevel::Silent,
            "--no-gui-detach" => config.auto_detach_gui = false,
            other => {
                eprintln!("Unknown replx option: {}", other);
                eprintln!("Run 'clorus help' for usage");
                return Err(format!("Unknown option: {}", other));
            }
        }
    }

    with_repl_session(|program| clorus_replx::run(program, config))
}




// ============================================================================
// Workspace Commands
// ============================================================================

/// Build all members in a workspace
pub fn build_workspace(debug: bool) -> Result<(), String> {
    let (workspace_manifest, workspace_root) = Manifest::load_workspace()?;
    let workspace_config = workspace_manifest.workspace
        .ok_or("Not a workspace (no [workspace] section found)")?;

    let members = workspace_config.resolve_members(&workspace_root)?;

    println!("📦 Building workspace with {} member(s)", members.len());
    println!();

    let mut succeeded = Vec::new();
    let mut failed = Vec::new();

    for member_path in members {
        let member_name = member_path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown");

        println!("   Building {}...", member_name);

        // Change to member directory
        std::env::set_current_dir(&member_path)
            .map_err(|e| format!("Failed to cd to {}: {}", member_path.display(), e))?;

        // Build member
        match build_with_debug(debug) {
            Ok(_) => {
                succeeded.push(member_name.to_string());
            }
            Err(e) => {
                eprintln!("   ❌ Failed to build {}: {}", member_name, e);
                failed.push(member_name.to_string());
            }
        }

        // Return to workspace root
        std::env::set_current_dir(&workspace_root)
            .map_err(|e| format!("Failed to cd back to workspace root: {}", e))?;
    }

    println!();
    if failed.is_empty() {
        println!("✅ Workspace build complete - {} member(s) built", succeeded.len());
        Ok(())
    } else {
        println!("⚠️  Workspace build completed with errors:");
        println!("   ✓ Succeeded: {}", succeeded.join(", "));
        println!("   ❌ Failed: {}", failed.join(", "));
        Err(format!("{} member(s) failed to build", failed.len()))
    }
}

/// Clean all members in a workspace
pub fn clean_workspace() -> Result<(), String> {
    let (workspace_manifest, workspace_root) = Manifest::load_workspace()?;
    let workspace_config = workspace_manifest.workspace
        .ok_or("Not a workspace (no [workspace] section found)")?;

    let members = workspace_config.resolve_members(&workspace_root)?;

    println!("🧹 Cleaning workspace with {} member(s)", members.len());
    println!();

    for member_path in members {
        let member_name = member_path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown");

        println!("   Cleaning {}...", member_name);

        std::env::set_current_dir(&member_path)
            .map_err(|e| format!("Failed to cd to {}: {}", member_path.display(), e))?;

        // Clean member (ignore errors)
        let _ = clean();

        std::env::set_current_dir(&workspace_root)
            .map_err(|e| format!("Failed to cd back to workspace root: {}", e))?;
    }

    // Clean workspace-level target directory
    let workspace_target = workspace_root.join("target");
    if workspace_target.exists() {
        println!("   Cleaning workspace target/...");
        fs::remove_dir_all(&workspace_target)
            .map_err(|e| format!("Failed to clean workspace target: {}", e))?;
    }

    println!();
    println!("✅ Workspace cleaned");
    Ok(())
}

/// Package all members in a workspace to output directory
pub fn pack_workspace(output_dir: Option<String>) -> Result<(), String> {
    let (workspace_manifest, workspace_root) = Manifest::load_workspace()?;
    let workspace_config = workspace_manifest.workspace
        .ok_or("Not a workspace (no [workspace] section found)")?;

    let members = workspace_config.resolve_members(&workspace_root)?;

    // Determine output directory
    let output_dir = output_dir.unwrap_or_else(|| "dist".to_string());
    let output_path = workspace_root.join(&output_dir);
    fs::create_dir_all(&output_path)
        .map_err(|e| format!("Failed to create output dir: {}", e))?;

    println!("📦 Packaging workspace to {}", output_path.display());
    println!();

    let mut packaged = Vec::new();
    let mut skipped = Vec::new();

    for member_path in members {
        let member_name = member_path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown");

        println!("   Packaging {}...", member_name);

        std::env::set_current_dir(&member_path)
            .map_err(|e| format!("Failed to cd to {}: {}", member_path.display(), e))?;

        // Load member manifest to check if it's a library
        match Manifest::find_in_current_dir() {
            Ok(member_manifest) => {
                // Only package libraries (no entry point or explicit lib.clrs)
                let is_library = member_manifest.build.entry.is_none()
                    || member_manifest.build.entry.as_deref() == Some("src/lib.clrs")
                    || member_manifest.build.entry.as_deref() == Some("lib.clrs");

                if is_library {
                    let clip_name = format!("{}-{}.clip",
                        member_manifest.package.name,
                        member_manifest.package.version);

                    // Pack member (it checks that the member compiles)
                    match crate::pack::pack(Some(clip_name.clone())) {
                        Ok(_) => {
                            // Move .clip to workspace output directory
                            let clip_path = PathBuf::from(&clip_name);
                            if clip_path.exists() {
                                let dest = output_path.join(&clip_name);
                                fs::copy(&clip_path, &dest)
                                    .map_err(|e| format!("Failed to copy .clip: {}", e))?;
                                fs::remove_file(&clip_path)
                                    .map_err(|e| format!("Failed to remove .clip: {}", e))?;

                                packaged.push(clip_name);
                            }
                        }
                        Err(e) => {
                            eprintln!("      ⚠️  Failed to pack {}: {}", member_name, e);
                        }
                    }
                } else {
                    println!("      Skipped (not a library)");
                    skipped.push(member_name.to_string());
                }
            }
            Err(e) => {
                eprintln!("      ⚠️  Failed to load manifest: {}", e);
            }
        }

        std::env::set_current_dir(&workspace_root)
            .map_err(|e| format!("Failed to cd back to workspace root: {}", e))?;
    }

    println!();
    if !packaged.is_empty() {
        println!("✅ Packaged {} member(s):", packaged.len());
        for clip in &packaged {
            println!("   📦 {}", clip);
        }
    }

    if !skipped.is_empty() {
        println!();
        println!("ℹ️  Skipped {} member(s) (applications):", skipped.len());
        for name in &skipped {
            println!("   → {}", name);
        }
    }

    println!();
    println!("Output directory: {}", output_path.display());

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{new, new_with_template, split_run_entry_override, NewTemplate};
    use clorus::parse_and_expand;
    use crate::test_support::with_cwd;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn split_run_entry_override_detects_clr_entry() {
        let (entry, args) = split_run_entry_override(vec![
            "examples/demo.clr".to_string(),
            "alpha".to_string(),
            "beta".to_string(),
        ]);

        assert_eq!(entry.as_deref(), Some("examples/demo.clr"));
        assert_eq!(args, vec!["alpha", "beta"]);
    }

    #[test]
    fn split_run_entry_override_leaves_plain_args_untouched() {
        let (entry, args) = split_run_entry_override(vec!["alpha".to_string(), "beta".to_string()]);

        assert!(entry.is_none());
        assert_eq!(args, vec!["alpha", "beta"]);
    }

    #[test]
    fn new_project_generates_modern_main_template() {
        let tmp = tempdir().expect("failed to create tempdir");
        with_cwd(tmp.path(), || {
            let project_name = "sample-app";
            new(project_name).expect("clorus new failed");

            let main_path = tmp.path().join(project_name).join("src/main.clrs");
            let main_content = fs::read_to_string(&main_path).expect("failed to read generated main.clrs");

            assert!(
                main_content.contains("(ns main)"),
                "generated template should include namespace declaration"
            );
            assert!(
                main_content.contains("(defn -main [& _args]"),
                "generated template should include -main entrypoint"
            );
            assert!(
                !main_content.contains("\n    0))"),
                "generated basic template should not require explicit numeric exit literal"
            );

            parse_and_expand(&main_content).expect("generated basic template should parse");
        });

    }

    #[test]
    fn new_project_rust_interop_template_includes_rust_dependency_and_ns_rust_clause() {
        let tmp = tempdir().expect("failed to create tempdir");
        with_cwd(tmp.path(), || {
            let project_name = "interop-app";
            new_with_template(project_name, NewTemplate::RustInterop).expect("clorus new failed");

            let manifest_path = tmp.path().join(project_name).join("Clorus.toml");
            let manifest = fs::read_to_string(&manifest_path).expect("failed to read manifest");
            assert!(
                manifest.contains("[rust-dependencies]"),
                "rust interop template should include rust-dependencies section"
            );
            assert!(
                manifest.contains("libm = { version = \"0.2\", interface = \"interfaces/libm.clri\" }"),
                "rust interop template should include libm version+interface dependency"
            );

            let main_path = tmp.path().join(project_name).join("src/main.clrs");
            let main_content =
                fs::read_to_string(&main_path).expect("failed to read generated main.clrs");
            assert!(
                main_content.contains("(:rust [libm :as m])"),
                "rust interop template should include :rust ns import"
            );
            assert!(
                !main_content.contains("(use rust.libm)"),
                "rust interop template should avoid redundant use rust import"
            );
            assert!(
                !main_content.contains("\n    0))"),
                "rust interop template should not include explicit numeric exit literal"
            );

            parse_and_expand(&main_content).expect("generated rust interop template should parse");

            let interface_path = tmp.path().join(project_name).join("interfaces/libm.clri");
            let interface_content =
                fs::read_to_string(&interface_path).expect("failed to read generated libm.clri");
            assert!(
                interface_content.contains("(interface libm"),
                "rust interop template should generate libm.clri interface file"
            );
        });
    }
}
