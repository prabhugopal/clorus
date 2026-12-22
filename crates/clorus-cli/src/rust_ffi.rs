use crate::interface::InterfaceFunction;
use crate::manifest::Manifest;
use clorus_ffi_gen::{FfiGenerator, FunctionInfo};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::fs;
/// Automatic Rust FFI processing - Phase 2 Architecture
/// Generates wrapper crates in target/rust-ffi/ instead of polluting library source
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct RustFfiProcessor {
    pub libraries: Vec<ProcessedLibrary>,
}

#[derive(Debug, Clone)]
pub struct ProcessedLibrary {
    pub name: String,
    pub static_lib_path: PathBuf,
    pub dynamic_lib_path: Option<PathBuf>,
    pub functions: Vec<FunctionInfo>,
}

#[derive(Debug, Clone)]
enum RustDepSource {
    Path(PathBuf),
    Version(String),
}

#[derive(Debug, Deserialize)]
struct CargoMetadata {
    packages: Vec<CargoPackage>,
    #[serde(default)]
    resolve: Option<CargoResolve>,
}

#[derive(Debug, Deserialize)]
struct CargoPackage {
    #[serde(default)]
    id: String,
    name: String,
    version: String,
    source: Option<String>,
    targets: Vec<CargoTarget>,
}

#[derive(Debug, Deserialize)]
struct CargoTarget {
    kind: Vec<String>,
    src_path: String,
}

#[derive(Debug, Deserialize)]
struct CargoResolve {
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    nodes: Vec<CargoResolveNode>,
}

#[derive(Debug, Deserialize)]
struct CargoResolveNode {
    id: String,
    #[serde(default)]
    deps: Vec<CargoResolveDep>,
}

#[derive(Debug, Deserialize)]
struct CargoResolveDep {
    name: String,
    pkg: String,
}

#[derive(Debug, Clone)]
struct InterfaceBinding {
    exposed_name: String,
    rust_symbol: String,
    params: Vec<clorus_ffi_gen::ParamInfo>,
    return_type: String,
}

impl RustFfiProcessor {
    fn normalize_symbol_component(raw: &str) -> String {
        raw.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    fn rust_wrapper_export_symbol(dep_name: &str, exposed_name: &str) -> String {
        let dep = Self::normalize_symbol_component(dep_name);
        let func = Self::normalize_symbol_component(exposed_name);
        format!("clorus_{}__{}", dep, func)
    }

    fn with_dependency_context(dep_name: &str, err: String) -> String {
        let dep_label = format!("Rust dependency '{}'", dep_name);
        let prefix = format!("{}:", dep_label);
        let normalized = err.trim_start();
        if normalized.starts_with(&prefix) || normalized.starts_with(&dep_label) {
            normalized.to_string()
        } else {
            if normalized.is_empty() {
                prefix
            } else {
                format!("{} {}", prefix, normalized)
            }
        }
    }

    fn is_valid_export_symbol(name: &str) -> bool {
        let mut chars = name.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !(first == '_' || first.is_ascii_alphabetic()) {
            return false;
        }
        chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
    }

    fn is_valid_rust_symbol_path(symbol: &str) -> bool {
        if symbol.is_empty() || symbol.contains(char::is_whitespace) {
            return false;
        }
        symbol.split("::").all(|segment| {
            let mut chars = segment.chars();
            let Some(first) = chars.next() else {
                return false;
            };
            if !(first == '_' || first.is_ascii_alphabetic()) {
                return false;
            }
            chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
        })
    }

    fn compare_version_like(a: &str, b: &str) -> std::cmp::Ordering {
        fn split_semver(v: &str) -> (&str, Option<&str>) {
            let without_build = v.split_once('+').map_or(v, |(core, _)| core);
            without_build
                .split_once('-')
                .map_or((without_build.trim(), None), |(core, pre)| {
                    (core.trim(), Some(pre.trim()))
                })
        }

        fn parse_parts(v: &str) -> Vec<u64> {
            v.split('.')
                .map(|part| {
                    let numeric = part
                        .trim_start_matches(|c: char| !c.is_ascii_digit())
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .parse::<u64>();
                    numeric.unwrap_or(0)
                })
                .collect()
        }

        fn compare_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
            let a_parts: Vec<&str> = a.split('.').collect();
            let b_parts: Vec<&str> = b.split('.').collect();
            let max_len = a_parts.len().max(b_parts.len());

            for i in 0..max_len {
                let ai = a_parts.get(i);
                let bi = b_parts.get(i);
                match (ai, bi) {
                    (None, None) => return std::cmp::Ordering::Equal,
                    (None, Some(_)) => return std::cmp::Ordering::Less,
                    (Some(_), None) => return std::cmp::Ordering::Greater,
                    (Some(a_seg), Some(b_seg)) => {
                        let a_seg = a_seg.trim();
                        let b_seg = b_seg.trim();
                        let a_num = a_seg.parse::<u64>();
                        let b_num = b_seg.parse::<u64>();
                        let ord = match (a_num, b_num) {
                            (Ok(an), Ok(bn)) => an.cmp(&bn),
                            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                            (Err(_), Err(_)) => a_seg.cmp(b_seg),
                        };
                        if ord != std::cmp::Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
            std::cmp::Ordering::Equal
        }

        let (a_core, a_pre) = split_semver(a.trim());
        let (b_core, b_pre) = split_semver(b.trim());
        let av = parse_parts(a_core);
        let bv = parse_parts(b_core);
        let max_len = av.len().max(bv.len());

        for i in 0..max_len {
            let ai = *av.get(i).unwrap_or(&0);
            let bi = *bv.get(i).unwrap_or(&0);
            match ai.cmp(&bi) {
                std::cmp::Ordering::Equal => {}
                non_eq => return non_eq,
            }
        }

        match (a_pre, b_pre) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(ap), Some(bp)) => compare_prerelease(ap, bp),
        }
    }

    fn should_build_offline(source: &RustDepSource) -> bool {
        matches!(source, RustDepSource::Path(_))
    }

    /// Rust primitive type names. A pointer/reference to one of these is
    /// deliberately NOT treated as an opaque handle: `*mut i32` is a raw
    /// pointer to a machine primitive with no ownership story, unlike a
    /// pointer to a user-defined struct.
    const FFI_PRIMITIVE_TYPE_NAMES: &'static [&'static str] = &[
        "f32", "f64", "i8", "u8", "i16", "u16", "i32", "u32", "i64", "u64", "isize", "usize",
        "bool", "str", "()",
    ];

    /// Recognizes `*mut Name`, `*const Name`, `&Name`, `&mut Name` for an
    /// arbitrary named (non-primitive) type. These all carry a plain pointer
    /// at the C ABI boundary; the wrapper casts/derefs back to the exact
    /// Rust type before calling the original function.
    fn is_opaque_pointer_type_name(type_name: &str) -> bool {
        let pointee = type_name
            .strip_prefix("*mut ")
            .or_else(|| type_name.strip_prefix("*const "))
            .or_else(|| type_name.strip_prefix("&mut "))
            .or_else(|| type_name.strip_prefix('&'));
        match pointee {
            Some(name) => {
                !name.is_empty()
                    && !Self::FFI_PRIMITIVE_TYPE_NAMES.contains(&name)
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && name.chars().next().is_some_and(|c| !c.is_ascii_digit())
            }
            None => false,
        }
    }

    /// A bare Rust reference (`&T` / `&mut T`) is only safe as a parameter:
    /// the caller's value outlives the call. Returning one from an
    /// `extern "C" fn` would create a dangling reference the moment the
    /// call returns, so it is rejected even though it's accepted as a param.
    fn is_borrowed_reference_type_name(type_name: &str) -> bool {
        type_name != "&str" && (type_name.starts_with('&'))
    }

    /// Strips `Wrapper<...>` down to the inner `...`, e.g.
    /// `strip_generic_wrapper("Option<f64>", "Option") == Some("f64")`.
    fn strip_generic_wrapper<'a>(type_name: &'a str, wrapper: &str) -> Option<&'a str> {
        let rest = type_name.strip_prefix(wrapper)?;
        let inner = rest.strip_prefix('<')?;
        let inner = inner.strip_suffix('>')?;
        Some(inner)
    }

    /// Splits `"A, B"` into `("A", "B")` at the top-level comma, respecting
    /// nested `<...>` so `"Vec<f64>, String"` doesn't split inside `Vec<f64>`.
    fn split_top_level_comma(s: &str) -> Option<(String, String)> {
        let mut depth = 0i32;
        for (i, c) in s.char_indices() {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                ',' if depth == 0 => {
                    return Some((s[..i].trim().to_string(), s[i + 1..].trim().to_string()));
                }
                _ => {}
            }
        }
        None
    }

    fn option_inner_type(type_name: &str) -> Option<String> {
        Self::strip_generic_wrapper(type_name, "Option").map(|s| s.trim().to_string())
    }

    fn result_inner_types(type_name: &str) -> Option<(String, String)> {
        Self::strip_generic_wrapper(type_name, "Result").and_then(Self::split_top_level_comma)
    }

    /// A "pointer-shaped" type is one whose own C ABI carrier is already a
    /// pointer (owned String/&str via CString, or a named opaque pointer or
    /// reference). These can serve as the payload of `Option<T>`/`Result<T,E>`
    /// using a null sentinel with zero extra allocation. Primitives
    /// (f32/i64/bool/...) are deliberately not supported as a payload yet:
    /// boxing them would need an explicit free/destructor story to avoid
    /// leaking or mixing allocators across the FFI boundary, which is a
    /// separate, larger piece of work (typed ownership + destructors).
    fn is_pointer_shaped_ffi_payload_type(type_name: &str) -> bool {
        type_name == "String" || type_name == "&str" || Self::is_opaque_pointer_type_name(type_name)
    }

    fn is_supported_ffi_type(type_name: &str) -> bool {
        matches!(
            type_name,
            "f32"
                | "f64"
                | "i8"
                | "u8"
                | "i16"
                | "u16"
                | "i32"
                | "u32"
                | "i64"
                | "u64"
                | "isize"
                | "usize"
                | "bool"
                | "String"
                | "&str"
                | "()"
                | "*mut u8"
                | "*const u8"
        ) || Self::is_opaque_pointer_type_name(type_name)
            || Self::option_inner_type(type_name)
                .is_some_and(|inner| Self::is_pointer_shaped_ffi_payload_type(&inner))
    }

    fn is_supported_ffi_return_type(type_name: &str) -> bool {
        if Self::is_borrowed_reference_type_name(type_name) {
            return false;
        }
        if let Some(inner) = Self::option_inner_type(type_name) {
            return Self::is_pointer_shaped_ffi_payload_type(&inner)
                && !Self::is_borrowed_reference_type_name(&inner);
        }
        if let Some((ok_ty, _err_ty)) = Self::result_inner_types(type_name) {
            return Self::is_pointer_shaped_ffi_payload_type(&ok_ty)
                && !Self::is_borrowed_reference_type_name(&ok_ty);
        }
        Self::is_supported_ffi_type(type_name)
    }

    fn unsupported_signature_reason(function: &FunctionInfo) -> Option<String> {
        for param in &function.params {
            if !Self::is_supported_ffi_type(&param.type_name) {
                return Some(format!(
                    "{}: unsupported param `{}` type `{}`",
                    function.name, param.name, param.type_name
                ));
            }
        }

        if !Self::is_supported_ffi_return_type(&function.return_type) {
            let reason = if Self::is_borrowed_reference_type_name(&function.return_type) {
                " (returning a borrowed reference from an FFI function is unsound; return an owned pointer instead)"
            } else {
                ""
            };
            return Some(format!(
                "{}: unsupported return type `{}`{}",
                function.name, function.return_type, reason
            ));
        }

        None
    }

    fn collect_unsupported_signature_details(functions: &[FunctionInfo]) -> Vec<String> {
        functions
            .iter()
            .filter_map(Self::unsupported_signature_reason)
            .collect()
    }

    fn format_unsupported_examples(details: &[String], max_examples: usize) -> String {
        if details.is_empty() || max_examples == 0 {
            return String::new();
        }
        let shown = details.len().min(max_examples);
        let mut out = String::from("\nUnsupported signature examples:");
        for detail in details.iter().take(max_examples) {
            out.push_str(&format!("\n  - {}", detail));
        }
        let remaining = details.len().saturating_sub(shown);
        if remaining > 0 {
            out.push_str(&format!("\n  ... and {} more", remaining));
        }
        out
    }

    fn format_no_auto_discoverable_pub_fn_error(
        name: &str,
        source_path_display: &str,
        likely_impl_only: bool,
        include_interface_hint: bool,
    ) -> String {
        let mut error = format!(
            "Rust dependency '{}' has no auto-discoverable top-level `pub fn` in {}.",
            name, source_path_display
        );
        if likely_impl_only {
            error.push_str(
                "\nCommon cause: API is primarily impl/associated methods; auto-discovery currently targets top-level pub fn.",
            );
            error.push_str(
                "\nRecommendation: provide bridge free functions and bind them via .clri interface.",
            );
        }
        if include_interface_hint {
            error.push_str(&format!(
                "\nHint: add an interface file (interfaces/{}.clri) or use a local bridge crate.",
                name
            ));
        }
        error
    }

    fn format_registry_no_ffi_compatible_error(
        name: &str,
        source_path_display: &str,
        unsupported_details: &[String],
    ) -> String {
        let mut error = format!(
            "Rust dependency '{}' resolved from registry source {}, but no FFI-compatible functions were discovered in its lib target. Add an interface file (interfaces/{}.clri) or use a local bridge crate.",
            name, source_path_display, name
        );
        error.push_str(
            "\nCommon cause: API is primarily impl/associated methods; auto-discovery currently targets top-level pub fn.",
        );
        error.push_str(
            "\nRecommendation: provide bridge free functions and bind them via .clri interface.",
        );
        if !unsupported_details.is_empty() {
            error.push_str(&Self::format_unsupported_examples(unsupported_details, 5));
            error.push_str(
                "\nHint: auto-discovery supports raw pointers only as `*mut u8` or `*const u8`; string carriers include `String` and `&str`.",
            );
        }
        error
    }

    fn format_registry_metadata_resolution_error(dep_name: &str, stderr: &str) -> String {
        let trimmed = stderr.trim();
        let mut msg = format!(
            "Failed to resolve registry dependency '{}' via cargo metadata:",
            dep_name
        );
        if trimmed.is_empty() {
            msg.push_str("\n<no stderr output>");
            return msg;
        }

        msg.push('\n');
        msg.push_str(trimmed);

        let normalized = trimmed.to_ascii_lowercase();
        if normalized.contains("could not resolve host")
            || normalized.contains("couldn't resolve host")
            || normalized.contains("failed to download from")
            || normalized.contains("spurious network error")
        {
            msg.push_str(
                "\nHint: network access to crates.io appears unavailable; retry online, or use a local bridge crate / explicit interface path.",
            );
        }

        msg
    }

    fn likely_impl_method_only_api(src_path: &Path) -> bool {
        let Ok(source) = fs::read_to_string(src_path) else {
            return false;
        };

        // Heuristic: impl blocks with pub methods are present.
        // Auto-discovery currently focuses on top-level pub fn items.
        source.contains("impl ") && source.contains("pub fn ")
    }

    fn resolve_interface_path(
        dep_name: &str,
        interface_spec: crate::manifest::InterfaceSpec,
    ) -> Result<String, String> {
        match interface_spec {
            crate::manifest::InterfaceSpec::Path(path) => {
                let trimmed = path.trim();
                if trimmed.is_empty() {
                    return Err(format!(
                        "Interface path for '{}' cannot be empty. Use a valid .clri or .clorus-ffi file path.",
                        dep_name
                    ));
                }
                let path_obj = std::path::Path::new(trimmed);
                if path_obj.exists() && path_obj.is_dir() {
                    return Err(format!(
                        "Interface path for '{}' points to a directory, not a file: {}",
                        dep_name, trimmed
                    ));
                }
                let is_supported_ext = matches!(
                    path_obj.extension().and_then(|s| s.to_str()),
                    Some("clri") | Some("clorus-ffi")
                );
                if !is_supported_ext {
                    return Err(format!(
                        "Unsupported interface file extension for '{}': '{}'. Expected a .clri or .clorus-ffi file.",
                        dep_name, trimmed
                    ));
                }
                Ok(trimmed.to_string())
            }
            crate::manifest::InterfaceSpec::Auto => {
                let clri_path = format!("interfaces/{}.clri", dep_name);
                let legacy_path = format!("interfaces/{}.clorus-ffi", dep_name);

                if std::path::Path::new(&clri_path).exists() {
                    return Ok(clri_path);
                }
                if std::path::Path::new(&legacy_path).exists() {
                    return Ok(legacy_path);
                }

                Err(format!(
                    "Interface auto-discovery failed for '{}'. Searched:\n  - {}\n  - {}\nAdd one of these files, or set interface = \"<path>\" explicitly.",
                    dep_name, clri_path, legacy_path
                ))
            }
            crate::manifest::InterfaceSpec::Disabled => Err(format!(
                "Rust dependency '{}': internal interface resolution error (interface=false should be treated as no interface).",
                dep_name
            )),
        }
    }

    fn retain_supported_ffi_functions(
        functions: Vec<FunctionInfo>,
        verbose: bool,
    ) -> Vec<FunctionInfo> {
        let unsupported_details = Self::collect_unsupported_signature_details(&functions);
        let filtered: Vec<FunctionInfo> = functions
            .into_iter()
            .filter(|f| {
                f.params
                    .iter()
                    .all(|p| Self::is_supported_ffi_type(&p.type_name))
                    && Self::is_supported_ffi_return_type(&f.return_type)
            })
            .collect();

        if verbose {
            let skipped = unsupported_details.len();
            if skipped > 0 {
                eprintln!(
                    "      Skipped {} unsupported function(s) (non-FFI-compatible signature)",
                    skipped
                );
                for detail in unsupported_details.iter().take(3) {
                    eprintln!("         - {}", detail);
                }
            }
        }

        filtered
    }

    pub fn new() -> Self {
        Self {
            libraries: Vec::new(),
        }
    }

    /// Process all Rust dependencies from manifest
    pub fn process_dependencies(manifest: &Manifest, verbose: bool) -> Result<Self, String> {
        let mut processor = Self::new();

        if manifest.rust_dependencies.is_empty() {
            return Ok(processor);
        }

        if verbose {
            eprintln!(
                "   Processing {} Rust dependencies...",
                manifest.rust_dependencies.len()
            );
        }

        // Validate that dependency keys map to distinct symbol namespaces.
        // We scope wrapper exports by normalized dependency name; collisions here would
        // produce ambiguous function symbols at compile/link time.
        let mut normalized_dep_names: BTreeMap<String, String> = BTreeMap::new();
        for name in manifest.rust_dependencies.keys() {
            let normalized = Self::normalize_symbol_component(name);
            if let Some(existing) = normalized_dep_names.get(&normalized) {
                if existing != name {
                    return Err(format!(
                        "Rust dependencies '{}' and '{}' normalize to the same symbol namespace '{}'. Rename one dependency key to avoid export collisions.",
                        existing, name, normalized
                    ));
                }
            } else {
                normalized_dep_names.insert(normalized, name.clone());
            }
        }

        // Process in sorted-key order for deterministic wrapper generation and diagnostics.
        let mut dep_names: Vec<&String> = manifest.rust_dependencies.keys().collect();
        dep_names.sort();
        for name in dep_names {
            let dep = manifest
                .rust_dependencies
                .get(name)
                .expect("dependency key collected from manifest should exist");
            if verbose {
                eprintln!("   → {}", name);
            }

            let source = if let Some(path) = dep.get_path() {
                if path.trim().is_empty() {
                    return Err(Self::with_dependency_context(
                        name,
                        "path cannot be empty".to_string(),
                    ));
                }
                let lib_path = PathBuf::from(path);
                if !lib_path.exists() {
                    return Err(Self::with_dependency_context(
                        name,
                        format!("path not found: {}", lib_path.display()),
                    ));
                }
                RustDepSource::Path(lib_path)
            } else if let Some(version) = dep.get_version() {
                if version.trim().is_empty() {
                    return Err(Self::with_dependency_context(
                        name,
                        "version cannot be empty".to_string(),
                    ));
                }
                RustDepSource::Version(version.to_string())
            } else {
                return Err(Self::with_dependency_context(
                    name,
                    "must specify either path or version".to_string(),
                ));
            };

            // Check if interface file is specified
            let processed = if let Some(interface_spec) = dep.get_interface() {
                // Phase 2a: Use interface file
                let interface_path = Self::resolve_interface_path(name, interface_spec)
                    .map_err(|e| Self::with_dependency_context(name, e))?;

                if verbose {
                    eprintln!("      Using interface file: {}", interface_path);
                }
                Self::create_wrapper_from_interface(name, &source, &interface_path, verbose)
                    .map_err(|e| Self::with_dependency_context(name, e))?
            } else {
                match &source {
                    // Phase 1: Auto-parse from source path
                    RustDepSource::Path(lib_path) => {
                        if verbose {
                            eprintln!("      Auto-parsing from source");
                        }
                        Self::create_and_compile_wrapper(name, lib_path, verbose)
                            .map_err(|e| Self::with_dependency_context(name, e))?
                    }
                    RustDepSource::Version(version) => {
                        if verbose {
                            eprintln!("      Auto-discovering from registry source");
                        }
                        Self::create_and_compile_wrapper_from_registry(name, version, verbose)
                            .map_err(|e| Self::with_dependency_context(name, e))?
                    }
                }
            };

            processor.libraries.push(processed);
        }

        Ok(processor)
    }

    /// Create wrapper crate in target/rust-ffi/ and compile it
    fn create_and_compile_wrapper(
        name: &str,
        lib_path: &Path,
        verbose: bool,
    ) -> Result<ProcessedLibrary, String> {
        // Create target/rust-ffi directory
        let rust_ffi_dir = clorus::toolchain::project_target_dir().join("rust-ffi");
        fs::create_dir_all(&rust_ffi_dir)
            .map_err(|e| format!("Failed to create target/rust-ffi: {}", e))?;

        // Wrapper crate name
        let wrapper_name = format!("{}_ffi", name.replace('-', "_"));
        let wrapper_dir = rust_ffi_dir.join(&wrapper_name);

        if verbose {
            eprintln!("      Creating wrapper crate: {}", wrapper_dir.display());
        }

        // Create wrapper crate structure
        fs::create_dir_all(wrapper_dir.join("src"))
            .map_err(|e| format!("Failed to create wrapper crate directory: {}", e))?;

        // Parse the original library to get function signatures
        let lib_src = lib_path.join("src/lib.rs");
        if !lib_src.exists() {
            return Err(format!(
                "Rust library source not found: {}",
                lib_src.display()
            ));
        }

        let mut generator = FfiGenerator::new();
        generator.parse_file(&lib_src)?;
        let discovered = generator.functions.clone();
        let unsupported_details = Self::collect_unsupported_signature_details(&discovered);
        generator.functions = Self::retain_supported_ffi_functions(discovered, verbose);

        if generator.functions.is_empty() && !unsupported_details.is_empty() {
            let mut error = format!(
                "Rust dependency '{}' has public functions in {}, but none are FFI-compatible after signature filtering.",
                name,
                lib_src.display()
            );
            error.push_str(&Self::format_unsupported_examples(&unsupported_details, 5));
            error.push_str(
                "\nHint: auto-discovery supports raw pointers only as `*mut u8` or `*const u8`; string carriers include `String` and `&str`.",
            );
            error.push_str(&format!(
                "\nHint: add an interface file (interfaces/{}.clri) or provide free bridge functions.",
                name
            ));
            return Err(error);
        }

        if generator.functions.is_empty() {
            let likely_impl_only = Self::likely_impl_method_only_api(&lib_src);
            return Err(Self::format_no_auto_discoverable_pub_fn_error(
                name,
                &lib_src.display().to_string(),
                likely_impl_only,
                true,
            ));
        } else if verbose {
            eprintln!("      Found {} public functions", generator.functions.len());
        }

        // Generate Cargo.toml for wrapper crate
        Self::generate_wrapper_cargo_toml(&wrapper_dir, &wrapper_name, name, lib_path)?;

        // Generate lib.rs with FFI wrappers
        let error_slot_fn = Self::generate_wrapper_lib_rs(&wrapper_dir, name, &generator)?;

        if verbose {
            eprintln!("      Generated wrapper crate: {}", wrapper_dir.display());
        }

        // Compile the wrapper crate and return with function info
        let mut processed =
            Self::compile_wrapper_crate(&wrapper_dir, &wrapper_name, verbose, true)?;
        processed.functions = generator.functions.clone();
        processed.functions.extend(error_slot_fn);

        if verbose {
            eprintln!(
                "      Populated with {} function metadata entries",
                processed.functions.len()
            );
        }

        Ok(processed)
    }

    fn create_and_compile_wrapper_from_registry(
        name: &str,
        version_req: &str,
        verbose: bool,
    ) -> Result<ProcessedLibrary, String> {
        let rust_ffi_dir = clorus::toolchain::project_target_dir().join("rust-ffi");
        fs::create_dir_all(&rust_ffi_dir)
            .map_err(|e| format!("Failed to create target/rust-ffi: {}", e))?;

        let wrapper_name = format!("{}_ffi", name.replace('-', "_"));
        let wrapper_dir = rust_ffi_dir.join(&wrapper_name);

        if verbose {
            eprintln!("      Creating wrapper crate: {}", wrapper_dir.display());
        }

        fs::create_dir_all(wrapper_dir.join("src"))
            .map_err(|e| format!("Failed to create wrapper crate directory: {}", e))?;

        // Ensure metadata command has a valid source tree.
        fs::write(wrapper_dir.join("src/lib.rs"), "// metadata probe\n")
            .map_err(|e| format!("Failed to write metadata probe source: {}", e))?;

        Self::generate_wrapper_cargo_toml_for_source(
            &wrapper_dir,
            &wrapper_name,
            name,
            &RustDepSource::Version(version_req.to_string()),
        )?;

        let (resolved_src_path, discovered) =
            Self::discover_registry_functions(&wrapper_dir, name, verbose)?;
        let unsupported_details = Self::collect_unsupported_signature_details(&discovered);
        let functions = Self::retain_supported_ffi_functions(discovered.clone(), verbose);
        if discovered.is_empty() {
            let likely_impl_only = Self::likely_impl_method_only_api(&resolved_src_path);
            return Err(Self::format_no_auto_discoverable_pub_fn_error(
                name,
                &resolved_src_path.display().to_string(),
                likely_impl_only,
                true,
            ));
        }
        if functions.is_empty() {
            return Err(Self::format_registry_no_ffi_compatible_error(
                name,
                &resolved_src_path.display().to_string(),
                &unsupported_details,
            ));
        }

        if verbose {
            eprintln!("      Discovered {} public function(s)", functions.len());
        }

        let mut generator = FfiGenerator::new();
        generator.functions = functions.clone();
        let error_slot_fn = Self::generate_wrapper_lib_rs(&wrapper_dir, name, &generator)?;

        let mut processed =
            Self::compile_wrapper_crate(&wrapper_dir, &wrapper_name, verbose, false)?;
        processed.functions = functions;
        processed.functions.extend(error_slot_fn);
        Ok(processed)
    }

    fn discover_registry_functions(
        wrapper_dir: &Path,
        dep_name: &str,
        verbose: bool,
    ) -> Result<(PathBuf, Vec<FunctionInfo>), String> {
        let output = Command::new("cargo")
            .arg("metadata")
            .arg("--format-version")
            .arg("1")
            .current_dir(wrapper_dir)
            .output()
            .map_err(|e| format!("Failed to run cargo metadata for '{}': {}", dep_name, e))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            return Err(Self::format_registry_metadata_resolution_error(
                dep_name, &stderr,
            ));
        }

        let metadata: CargoMetadata = serde_json::from_slice(&output.stdout)
            .map_err(|e| format!("Failed to parse cargo metadata JSON: {}", e))?;

        let (src_path, version) = Self::resolve_registry_lib_src(&metadata, dep_name)?;
        if !src_path.exists() {
            return Err(format!(
                "Resolved source path for '{}' does not exist: {}",
                dep_name,
                src_path.display()
            ));
        }

        if verbose {
            eprintln!(
                "      Registry source: {} (v{})",
                src_path.display(),
                version
            );
        }

        let mut generator = FfiGenerator::new();
        generator.parse_file(&src_path)?;
        Ok((src_path, generator.functions))
    }

    fn resolve_registry_lib_src(
        metadata: &CargoMetadata,
        dep_name: &str,
    ) -> Result<(PathBuf, String), String> {
        let dep_name = dep_name.trim();
        if dep_name.is_empty() {
            return Err(
                "Registry dependency name was empty. Check Clorus.toml rust dependency keys and cargo metadata graph."
                    .to_string(),
            );
        }
        let is_registry_source = |source: Option<&str>| source.unwrap_or("").trim().starts_with("registry+");
        let has_lib_kind = |target: &CargoTarget| target.kind.iter().any(|k| k.trim() == "lib");
        let normalized_pkg_id = |id: &str| -> String {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                "<unknown>".to_string()
            } else {
                trimmed.to_string()
            }
        };
        let normalized_target_kinds = |package: &CargoPackage| -> String {
            let mut kinds = package
                .targets
                .iter()
                .flat_map(|t| t.kind.iter())
                .map(|k| k.trim())
                .filter(|k| !k.is_empty())
                .map(|k| k.to_string())
                .collect::<Vec<String>>();
            kinds.sort();
            kinds.dedup();
            if kinds.is_empty() {
                "<none>".to_string()
            } else {
                kinds.join(", ")
            }
        };
        let normalized_version = |package: &CargoPackage, dep_name: &str| -> Result<String, String> {
            let version = package.version.trim();
            if version.is_empty() {
                let pkg_id = normalized_pkg_id(&package.id);
                return Err(format!(
                    "Registry dependency '{}' resolved package '{}' had an empty version in cargo metadata. \
Re-run cargo metadata and check dependency graph consistency.",
                    dep_name, pkg_id
                ));
            }
            Ok(version.to_string())
        };
        let resolved_lib_src = |package: &CargoPackage, dep_name: &str| -> Result<PathBuf, String> {
            let resolved_version = {
                let trimmed = package.version.trim();
                if trimmed.is_empty() { "<unknown>" } else { trimmed }
            };
            let resolved_pkg_id = normalized_pkg_id(&package.id);
            let Some(lib_target) = package
                .targets
                .iter()
                .find(|t| has_lib_kind(t))
            else {
                let resolved_kinds = normalized_target_kinds(package);
                return Err(format!(
                    "Registry dependency '{}' (resolved {}) has no lib target. \
Available target kinds for resolved package: [{}]. \
Resolved package id: {}. \
Only library crates can be auto-wrapped from registry sources; use a local bridge crate or provide \
an explicit interface for a bridge exposing extern \"C\" functions.",
                    dep_name,
                    resolved_version,
                    resolved_kinds,
                    resolved_pkg_id
                ));
            };

            let src = lib_target.src_path.trim();
            if src.is_empty() {
                return Err(format!(
                    "Registry dependency '{}' (resolved {}) reported an empty lib src_path in cargo metadata. \
Resolved package id: {}. \
Re-run cargo metadata and check dependency graph consistency.",
                    dep_name, resolved_version, resolved_pkg_id
                ));
            }
            Ok(PathBuf::from(src))
        };
        if let Some(package) = Self::resolve_root_dependency_package(metadata, dep_name)? {
            let resolved_version = normalized_version(package, dep_name)?;
            if !is_registry_source(package.source.as_deref()) {
                let source = package
                    .source
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("<unknown>");
                let pkg_id = normalized_pkg_id(&package.id);
                return Err(format!(
                    "Registry dependency '{}' resolved to non-registry package source '{}' (resolved {}, pkg id {}). \
Check Cargo patch/replace/path overrides or use a local path dependency in Clorus.toml.",
                    dep_name, source, resolved_version, pkg_id
                ));
            }

            return Ok((resolved_lib_src(package, dep_name)?, resolved_version));
        }

        let mut candidates: Vec<&CargoPackage> = metadata
            .packages
            .iter()
            .filter(|p| p.name.trim() == dep_name && is_registry_source(p.source.as_deref()))
            .collect();

        if candidates.is_empty() {
            return Err(format!(
                "Registry dependency '{}' was not found in cargo metadata package set. \
Check the crate name/version in Clorus.toml and ensure cargo metadata can resolve the dependency.",
                dep_name
            ));
        }
        for package in &candidates {
            let _ = normalized_version(package, dep_name)?;
        }

        candidates.sort_by(|a, b| Self::compare_version_like(&b.version, &a.version));

        let lib_candidates: Vec<&CargoPackage> = candidates
            .iter()
            .copied()
            .filter(|p| p.targets.iter().any(&has_lib_kind))
            .collect();
        if let Some(best) = lib_candidates.first().copied() {
            let best_version = best.version.trim();
            let top_candidates: Vec<&CargoPackage> = lib_candidates
                .iter()
                .copied()
                .filter(|p| Self::compare_version_like(p.version.trim(), best_version) == std::cmp::Ordering::Equal)
                .collect();
            let best_ids_raw: Vec<String> = top_candidates
                .iter()
                .copied()
                .map(|p| p.id.trim().to_string())
                .collect();
            if best_ids_raw.iter().any(|id| id.is_empty()) {
                return Err(format!(
                    "Registry dependency '{}' has inconsistent cargo metadata: \
top-version '{}' fallback candidates included an empty package id. \
Re-run cargo metadata and inspect registry resolution consistency.",
                    dep_name, best_version
                ));
            }
            let mut best_ids = best_ids_raw;
            best_ids.sort();
            best_ids.dedup();
            if best_ids.len() > 1 {
                return Err(format!(
                    "Registry dependency '{}' has ambiguous top-version resolution in cargo metadata: \
multiple packages matched version '{}' with distinct package ids [{}]. \
Pin an exact version or inspect cargo metadata/patch overrides.",
                    dep_name,
                    best.version.trim(),
                    best_ids.join(", ")
                ));
            }
            if top_candidates.len() > 1 {
                return Err(format!(
                    "Registry dependency '{}' has inconsistent cargo metadata: \
multiple top-version '{}' entries matched the same package id '{}'. \
Re-run cargo metadata and inspect dependency graph consistency.",
                    dep_name,
                    best.version.trim(),
                    best_ids[0]
                ));
            }
            return Ok((resolved_lib_src(best, dep_name)?, normalized_version(best, dep_name)?));
        }

        let top_version = candidates
            .first()
            .map(|p| p.version.trim())
            .ok_or_else(|| {
                format!(
                    "Registry dependency '{}' was not found in cargo metadata package set. \
Check the crate name/version in Clorus.toml and ensure cargo metadata can resolve the dependency.",
                    dep_name
                )
            })?;
        let top_candidates: Vec<&CargoPackage> = candidates
            .iter()
            .copied()
            .filter(|p| Self::compare_version_like(p.version.trim(), top_version) == std::cmp::Ordering::Equal)
            .collect();
        let top_ids_raw: Vec<String> = top_candidates
            .iter()
            .copied()
            .map(|p| p.id.trim().to_string())
            .collect();
        if top_ids_raw.iter().any(|id| id.is_empty()) {
            return Err(format!(
                "Registry dependency '{}' has inconsistent cargo metadata: \
top-version '{}' no-lib candidates included an empty package id. \
Re-run cargo metadata and inspect registry resolution consistency.",
                dep_name, top_version
            ));
        }
        let mut top_ids = top_ids_raw;
        top_ids.sort();
        top_ids.dedup();
        if top_ids.len() > 1 {
            return Err(format!(
                "Registry dependency '{}' has ambiguous top-version no-lib resolution in cargo metadata: \
multiple packages matched version '{}' with distinct package ids [{}]. \
Pin an exact version or inspect cargo metadata/patch overrides.",
                dep_name,
                top_version,
                top_ids.join(", ")
            ));
        }
        if top_candidates.len() > 1 {
            return Err(format!(
                "Registry dependency '{}' has inconsistent cargo metadata: \
multiple top-version '{}' no-lib entries matched the same package id '{}'. \
Re-run cargo metadata and inspect dependency graph consistency.",
                dep_name, top_version, top_ids[0]
            ));
        }
        let resolved_pkg = top_candidates[0];
        let resolved_kinds = normalized_target_kinds(resolved_pkg);
        let resolved_pkg_id = normalized_pkg_id(&resolved_pkg.id);
        Err(format!(
            "Registry dependency '{}' (resolved {}) has no lib target. \
Available target kinds for resolved package: [{}]. \
Resolved package id: {}. \
Only library crates can be auto-wrapped from registry sources; use a local bridge crate or provide \
an explicit interface for a bridge exposing extern \"C\" functions.",
            dep_name,
            top_version,
            resolved_kinds,
            resolved_pkg_id
        ))
    }

    fn resolve_root_dependency_package<'a>(
        metadata: &'a CargoMetadata,
        dep_name: &str,
    ) -> Result<Option<&'a CargoPackage>, String> {
        let Some(resolve) = metadata.resolve.as_ref() else {
            return Ok(None);
        };
        let dep_pkg_id_for_error: String;
        let dep_pkg_id = if let Some(root_id_raw) = resolve.root.as_ref() {
            let root_id = root_id_raw.trim();
            if root_id.is_empty() {
                return Err(format!(
                    "Registry dependency '{}' could not be resolved from cargo metadata: \
resolve.root was present but empty. Re-run cargo metadata and check dependency graph consistency.",
                    dep_name
                ));
            }
            let mut root_nodes = resolve.nodes.iter().filter(|n| n.id.trim() == root_id);
            let Some(root_node) = root_nodes.next() else {
                return Err(format!(
                    "Registry dependency '{}' could not be resolved from cargo metadata: \
resolve.root '{}' was present but no matching resolve node was found. \
Re-run cargo metadata and check dependency graph consistency.",
                    dep_name, root_id
                ));
            };
            if root_nodes.next().is_some() {
                return Err(format!(
                    "Registry dependency '{}' has inconsistent cargo metadata: \
resolve.root '{}' matched multiple resolve nodes. Re-run cargo metadata and check dependency graph consistency.",
                    dep_name, root_id
                ));
            }
            let mut root_matches = root_node
                .deps
                .iter()
                .find(|d| d.name.trim() == dep_name)
                .map(|_| {
                    root_node
                        .deps
                        .iter()
                        .filter(|d| d.name.trim() == dep_name)
                        .map(|d| d.pkg.trim().to_string())
                        .collect::<Vec<String>>()
                });
            let Some(mut packages) = root_matches.take() else {
                return Err(format!(
                    "Registry dependency '{}' could not be resolved from cargo metadata root '{}': \
no dependency edge was present for '{}'. \
Re-run cargo metadata and check dependency graph consistency.",
                    dep_name, root_id, dep_name
                ));
            };
            if packages.iter().any(|pkg| pkg.is_empty()) {
                return Err(format!(
                    "Registry dependency '{}' resolve graph contained an empty package id for dependency edge '{}'. \
Re-run cargo metadata and check dependency graph consistency.",
                    dep_name, dep_name
                ));
            }
            packages.sort_unstable();
            packages.dedup();
            if packages.len() != 1 {
                return Err(format!(
                    "Registry dependency '{}' has ambiguous root resolution in cargo metadata. \
Root '{}' resolves to package ids: [{}]. Pin the dependency explicitly in Cargo/Clorus.toml or use a path bridge crate.",
                    dep_name,
                    root_id,
                    packages.join(", ")
                ));
            }
            let pkg = packages[0].clone();
            dep_pkg_id_for_error = pkg.clone();
            pkg
        } else {
            // Some metadata shapes omit resolve.root. In that case, use a unique
            // dependency edge match if available; otherwise require an explicit manifest choice.
            let mut pkg_ids = resolve
                .nodes
                .iter()
                .flat_map(|n| n.deps.iter())
                .filter(|d| d.name.trim() == dep_name)
                .map(|d| d.pkg.trim().to_string())
                .collect::<Vec<String>>();
            if pkg_ids.iter().any(|pkg| pkg.is_empty()) {
                return Err(format!(
                    "Registry dependency '{}' resolve graph contained an empty package id for dependency edge '{}'. \
Re-run cargo metadata and check dependency graph consistency.",
                    dep_name, dep_name
                ));
            }
            pkg_ids.sort_unstable();
            pkg_ids.dedup();
            if pkg_ids.is_empty() {
                return Err(format!(
                    "Registry dependency '{}' could not be resolved from cargo metadata (resolve.root missing): \
no dependency edge was found for '{}'. Re-run cargo metadata and check dependency graph consistency.",
                    dep_name, dep_name
                ));
            }
            if pkg_ids.len() != 1 {
                let resolved = pkg_ids.join(", ");
                return Err(format!(
                    "Registry dependency '{}' has ambiguous resolution in cargo metadata (resolve.root missing). \
Resolved package ids: [{}]. Pin the dependency explicitly in Cargo/Clorus.toml or use a path bridge crate.",
                    dep_name, resolved
                ));
            }
            dep_pkg_id_for_error = pkg_ids[0].clone();
            pkg_ids[0].clone()
        };
        if dep_pkg_id.trim().is_empty() {
            return Err(format!(
                "Registry dependency '{}' resolve graph contained an empty package id for dependency edge '{}'. \
Re-run cargo metadata and check dependency graph consistency.",
                dep_name, dep_name
            ));
        }

        let mut packages = metadata
            .packages
            .iter()
            .filter(|p| p.id.trim() == dep_pkg_id);
        let Some(package) = packages.next() else {
            return Err(format!(
                "Registry dependency '{}' resolve graph pointed to package id '{}' but it was missing from cargo metadata packages. \
Re-run cargo metadata and check dependency graph consistency.",
                dep_name, dep_pkg_id_for_error
            ));
        };
        if packages.next().is_some() {
            return Err(format!(
                "Registry dependency '{}' resolve graph pointed to package id '{}' but multiple packages matched that id in cargo metadata packages. \
Re-run cargo metadata and check dependency graph consistency.",
                dep_name, dep_pkg_id_for_error
            ));
        }
        Ok(Some(package))
    }

    /// Generate Cargo.toml for the wrapper crate
    fn generate_wrapper_cargo_toml(
        wrapper_dir: &Path,
        wrapper_name: &str,
        original_name: &str,
        original_path: &Path,
    ) -> Result<(), String> {
        // Convert original path to absolute
        let original_abs = original_path
            .canonicalize()
            .map_err(|e| format!("Failed to canonicalize library path: {}", e))?;

        let cargo_toml_content = format!(
            r#"[package]
name = "{}"
version = "0.1.0"
edition = "2021"

# Generated wrapper crate: stands alone rather than joining whatever cargo
# workspace happens to contain this project, since wrapper_dir may land
# inside a project's own workspace tree (e.g. target/rust-ffi/...).
[workspace]

[lib]
crate-type = ["cdylib", "staticlib", "rlib"]

[dependencies]
{} = {{ path = "{}" }}
"#,
            wrapper_name,
            original_name, // Keep package name with hyphens
            original_abs.display()
        );

        fs::write(wrapper_dir.join("Cargo.toml"), cargo_toml_content)
            .map_err(|e| format!("Failed to write wrapper Cargo.toml: {}", e))
    }

    fn generate_wrapper_cargo_toml_for_source(
        wrapper_dir: &Path,
        wrapper_name: &str,
        original_name: &str,
        source: &RustDepSource,
    ) -> Result<(), String> {
        let dependency_spec = match source {
            RustDepSource::Path(original_path) => {
                let original_abs = original_path
                    .canonicalize()
                    .map_err(|e| format!("Failed to canonicalize library path: {}", e))?;
                format!("{{ path = \"{}\" }}", original_abs.display())
            }
            RustDepSource::Version(version) => format!("\"{}\"", version),
        };

        let cargo_toml_content = format!(
            r#"[package]
name = "{}"
version = "0.1.0"
edition = "2021"

# Generated wrapper crate: stands alone rather than joining whatever cargo
# workspace happens to contain this project, since wrapper_dir may land
# inside a project's own workspace tree (e.g. target/rust-ffi/...).
[workspace]

[lib]
crate-type = ["cdylib", "staticlib", "rlib"]

[dependencies]
{} = {}
"#,
            wrapper_name, original_name, dependency_spec
        );

        fs::write(wrapper_dir.join("Cargo.toml"), cargo_toml_content)
            .map_err(|e| format!("Failed to write wrapper Cargo.toml: {}", e))
    }

    /// Generate lib.rs for the wrapper crate with FFI wrappers
    /// Emitted once per wrapper crate iff at least one function returns a
    /// `Result<T, E>`. A thread-local slot carries the Err message across
    /// the FFI boundary (the errno/GetLastError pattern): the wrapper
    /// stashes `format!("{:?}", e)` and returns null; Clorus codegen checks
    /// for null and, on a Result-typed return, retrieves this message and
    /// raises it as a genuine Clorus exception via the take-last-error
    /// accessor generated below.
    fn generate_error_slot_helper(original_name: &str) -> String {
        let take_fn = Self::rust_wrapper_export_symbol(original_name, "take_last_error");
        format!(
            "thread_local! {{\n    static __CLORUS_FFI_LAST_ERROR: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);\n}}\n\nfn __clorus_ffi_set_last_error(msg: String) {{\n    __CLORUS_FFI_LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(msg));\n}}\n\n/// An Err's text: its Display, as Rust prints an error, else its Debug.\n/// Chosen at compile time by method resolution (the Display impl is on the\n/// more-referenced type, so it is found first when it exists).\nstruct __ClorusErrText<'a, T>(&'a T);\ntrait __ClorusDisplayText {{\n    fn text(&self) -> String;\n}}\nimpl<T: std::fmt::Display> __ClorusDisplayText for &__ClorusErrText<'_, T> {{\n    fn text(&self) -> String {{\n        self.0.to_string()\n    }}\n}}\ntrait __ClorusDebugText {{\n    fn text(&self) -> String;\n}}\nimpl<T: std::fmt::Debug> __ClorusDebugText for __ClorusErrText<'_, T> {{\n    fn text(&self) -> String {{\n        format!(\"{{:?}}\", self.0)\n    }}\n}}\n\n#[no_mangle]\npub extern \"C\" fn {take_fn}() -> *mut c_char {{\n    let msg = __CLORUS_FFI_LAST_ERROR.with(|slot| slot.borrow_mut().take());\n    match msg {{\n        Some(m) => unsafe {{ CString::new(m).unwrap_or_else(|_| CString::new(\"<error message contained a NUL byte>\").unwrap()).into_raw() }},\n        None => std::ptr::null_mut(),\n    }}\n}}\n\n",
            take_fn = take_fn
        )
    }

    /// Generates lib.rs for the wrapper crate with FFI wrappers. Returns
    /// metadata for a synthetic `take_last_error` accessor when the crate
    /// needed an error slot (i.e. at least one function returns
    /// `Result<T, E>`) -- callers must append this to their function-info
    /// list so codegen declares and can call it.
    fn generate_wrapper_lib_rs(
        wrapper_dir: &Path,
        original_name: &str,
        generator: &FfiGenerator,
    ) -> Result<Option<FunctionInfo>, String> {
        let lib_name = original_name.replace('-', "_");

        let mut content = format!(
            "// Auto-generated FFI wrapper crate for {}\n\
             // This crate wraps the original library and provides C-compatible FFI functions\n\
             \n\
             use {}::*;\n\
             use std::ffi::{{CStr, CString}};\n\
             use std::os::raw::c_char;\n\
             \n",
            original_name, lib_name
        );

        let has_result_return = generator
            .functions
            .iter()
            .any(|f| Self::result_inner_types(&f.return_type).is_some());
        if has_result_return {
            content.push_str(&Self::generate_error_slot_helper(original_name));
        }

        for func in &generator.functions {
            let wrapper_name = Self::rust_wrapper_export_symbol(original_name, &func.name);
            let c_params: Vec<String> = func
                .params
                .iter()
                .map(|p| format!("{}: {}", p.name, Self::rust_to_c_type(&p.type_name)))
                .collect();
            let c_return = Self::rust_to_c_type(&func.return_type);
            let param_conversions: Vec<String> = func
                .params
                .iter()
                .map(|p| Self::c_to_rust_conversion(&p.name, &p.type_name))
                .collect();
            let call_params: Vec<String> = func
                .params
                .iter()
                .map(|p| format!("{}_rust", p.name))
                .collect();
            let return_conversion = Self::rust_to_c_conversion("result", &func.return_type);

            content.push_str(&format!(
                "#[no_mangle]\npub extern \"C\" fn {}({}) -> {} {{\n{}\n    let result = {}({});\n{}\n}}\n\n",
                wrapper_name,
                c_params.join(", "),
                c_return,
                param_conversions.join("\n"),
                func.name,
                call_params.join(", "),
                return_conversion
            ));
        }

        fs::write(wrapper_dir.join("src/lib.rs"), content)
            .map_err(|e| format!("Failed to write wrapper lib.rs: {}", e))?;

        Ok(has_result_return.then(|| clorus_ffi_gen::FunctionInfo {
            name: "take_last_error".to_string(),
            params: Vec::new(),
            return_type: "String".to_string(),
        }))
    }

    fn rust_to_c_type(rust_type: &str) -> String {
        match rust_type {
            "f32" => "f32".to_string(),
            "f64" => "f64".to_string(),
            "i8" => "i8".to_string(),
            "u8" => "u8".to_string(),
            "i16" => "i16".to_string(),
            "u16" => "u16".to_string(),
            "i32" => "i32".to_string(),
            "u32" => "u32".to_string(),
            "i64" => "i64".to_string(),
            "u64" => "u64".to_string(),
            // Use fixed-width C ABI carrier types for pointer-sized integers.
            "isize" => "i64".to_string(),
            "usize" => "u64".to_string(),
            "bool" => "bool".to_string(),
            "String" => "*mut c_char".to_string(),
            "&str" => "*mut c_char".to_string(),
            "()" => "()".to_string(),
            // Option<T>/Result<T,E> (T pointer-shaped) reuse T's own carrier:
            // null already means "no value" / "error", so no new C type is
            // needed. The Err payload of a Result never crosses the ABI as a
            // value -- see the thread-local error slot in rust_to_c_conversion.
            _ if Self::option_inner_type(rust_type).is_some() => {
                Self::rust_to_c_type(&Self::option_inner_type(rust_type).unwrap())
            }
            _ if Self::result_inner_types(rust_type).is_some() => {
                let (ok_ty, _err_ty) = Self::result_inner_types(rust_type).unwrap();
                Self::rust_to_c_type(&ok_ty)
            }
            // Typed pointers/references (*mut T, *const T, &T, &mut T) all
            // carry a plain pointer across the C ABI boundary.
            _ => "*mut u8".to_string(),
        }
    }

    /// Extracts `T` from a `*mut T` / `*const T` / `&T` / `&mut T` type name
    /// produced by the analyzer's `type_to_string`.
    fn opaque_pointee_type(rust_type: &str) -> Option<&str> {
        rust_type
            .strip_prefix("*mut ")
            .or_else(|| rust_type.strip_prefix("*const "))
            .or_else(|| rust_type.strip_prefix("&mut "))
            .or_else(|| rust_type.strip_prefix('&'))
    }

    fn c_to_rust_conversion(name: &str, rust_type: &str) -> String {
        match rust_type {
            "f32" | "f64" | "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64"
            | "bool" | "*mut u8" => {
                format!("    let {}_rust = {};", name, name)
            }
            "*const u8" => format!("    let {}_rust = {} as *const u8;", name, name),
            "isize" => format!("    let {}_rust = {} as isize;", name, name),
            "usize" => format!("    let {}_rust = {} as usize;", name, name),
            "String" => format!(
                "    let {}_rust = unsafe {{ CStr::from_ptr({} as *const c_char).to_string_lossy().to_string() }};",
                name, name
            ),
            "&str" => format!(
                "    let {}_rust_owned = unsafe {{ CStr::from_ptr({} as *const c_char).to_string_lossy().to_string() }};\n    let {}_rust = {}_rust_owned.as_str();",
                name, name, name, name
            ),
            _ if rust_type.starts_with("*mut ") => {
                let pointee = Self::opaque_pointee_type(rust_type).unwrap();
                format!("    let {}_rust = {} as *mut {};", name, name, pointee)
            }
            _ if rust_type.starts_with("*const ") => {
                let pointee = Self::opaque_pointee_type(rust_type).unwrap();
                format!("    let {}_rust = {} as *const {};", name, name, pointee)
            }
            _ if rust_type.starts_with("&mut ") => {
                let pointee = Self::opaque_pointee_type(rust_type).unwrap();
                format!(
                    "    let {}_rust: &mut {} = unsafe {{ &mut *({} as *mut {}) }};",
                    name, pointee, name, pointee
                )
            }
            _ if rust_type.starts_with('&') => {
                let pointee = Self::opaque_pointee_type(rust_type).unwrap();
                format!(
                    "    let {}_rust: &{} = unsafe {{ &*({} as *const {}) }};",
                    name, pointee, name, pointee
                )
            }
            _ if Self::option_inner_type(rust_type).is_some() => {
                let inner = Self::option_inner_type(rust_type).unwrap();
                Self::option_param_conversion(name, &inner)
            }
            _ => format!("    let {}_rust = {};", name, name),
        }
    }

    /// Builds the parameter conversion for an `Option<T>` where T is
    /// pointer-shaped (String/&str/opaque pointer or reference). The C
    /// carrier is T's own carrier with null meaning `None`.
    fn option_param_conversion(name: &str, inner: &str) -> String {
        match inner {
            "String" => format!(
                "    let {name}_rust: Option<String> = if {name}.is_null() {{ None }} else {{ Some(unsafe {{ CStr::from_ptr({name} as *const c_char).to_string_lossy().to_string() }}) }};",
                name = name
            ),
            "&str" => format!(
                "    let {name}_rust_owned: Option<String> = if {name}.is_null() {{ None }} else {{ Some(unsafe {{ CStr::from_ptr({name} as *const c_char).to_string_lossy().to_string() }}) }};\n    let {name}_rust: Option<&str> = {name}_rust_owned.as_deref();",
                name = name
            ),
            _ if inner.starts_with("*mut ") => {
                let pointee = Self::opaque_pointee_type(inner).unwrap();
                format!(
                    "    let {name}_rust: Option<*mut {pointee}> = if {name}.is_null() {{ None }} else {{ Some({name} as *mut {pointee}) }};",
                    name = name, pointee = pointee
                )
            }
            _ if inner.starts_with("*const ") => {
                let pointee = Self::opaque_pointee_type(inner).unwrap();
                format!(
                    "    let {name}_rust: Option<*const {pointee}> = if {name}.is_null() {{ None }} else {{ Some({name} as *const {pointee}) }};",
                    name = name, pointee = pointee
                )
            }
            _ if inner.starts_with("&mut ") => {
                let pointee = Self::opaque_pointee_type(inner).unwrap();
                format!(
                    "    let {name}_rust: Option<&mut {pointee}> = if {name}.is_null() {{ None }} else {{ Some(unsafe {{ &mut *({name} as *mut {pointee}) }}) }};",
                    name = name, pointee = pointee
                )
            }
            _ if inner.starts_with('&') => {
                let pointee = Self::opaque_pointee_type(inner).unwrap();
                format!(
                    "    let {name}_rust: Option<&{pointee}> = if {name}.is_null() {{ None }} else {{ Some(unsafe {{ &*({name} as *const {pointee}) }}) }};",
                    name = name, pointee = pointee
                )
            }
            _ => format!("    let {name}_rust = {name}; // unsupported Option payload type", name = name),
        }
    }

    fn rust_to_c_conversion(name: &str, rust_type: &str) -> String {
        match rust_type {
            "f32" | "f64" | "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64"
            | "bool" => {
                format!("    {}", name)
            }
            "*mut u8" => format!("    {} as *mut u8", name),
            "*const u8" => format!("    {} as *mut u8", name),
            "isize" => format!("    {} as i64", name),
            "usize" => format!("    {} as u64", name),
            "String" => format!(
                "    unsafe {{ CString::new({}).unwrap().into_raw() }}",
                name
            ),
            "&str" => format!(
                "    unsafe {{ CString::new({}).unwrap().into_raw() }}",
                name
            ),
            "()" => "".to_string(),
            _ if Self::option_inner_type(rust_type).is_some() => {
                let inner = Self::option_inner_type(rust_type).unwrap();
                let some_expr = Self::rust_to_c_conversion("v", &inner);
                format!(
                    "    match {name} {{\n        Some(v) => {{\n{some_expr}\n        }}\n        None => std::ptr::null_mut(),\n    }}",
                    name = name, some_expr = some_expr
                )
            }
            _ if Self::result_inner_types(rust_type).is_some() => {
                let (ok_ty, _err_ty) = Self::result_inner_types(rust_type).unwrap();
                let ok_expr = Self::rust_to_c_conversion("v", &ok_ty);
                format!(
                    "    match {name} {{\n        Ok(v) => {{\n{ok_expr}\n        }}\n        Err(e) => {{\n            __clorus_ffi_set_last_error((&&__ClorusErrText(&e)).text());\n            std::ptr::null_mut()\n        }}\n    }}",
                    name = name, ok_expr = ok_expr
                )
            }
            // Bare reference return types are rejected upstream by
            // is_supported_ffi_return_type, so only *mut T/*const T reach here.
            _ => format!("    {} as *mut u8", name),
        }
    }

    fn generate_wrapper_lib_rs_from_interface(
        wrapper_dir: &Path,
        original_name: &str,
        bindings: &[InterfaceBinding],
    ) -> Result<(), String> {
        let lib_name = original_name.replace('-', "_");
        let mut content = format!(
            "// Auto-generated interface-based FFI wrapper crate for {}\n\
             use {}::*;\n\
             use std::ffi::{{CStr, CString}};\n\
             use std::os::raw::c_char;\n\n",
            original_name, lib_name
        );

        for binding in bindings {
            let wrapper_name = Self::rust_wrapper_export_symbol(original_name, &binding.exposed_name);
            let c_params: Vec<String> = binding
                .params
                .iter()
                .map(|p| format!("{}: {}", p.name, Self::rust_to_c_type(&p.type_name)))
                .collect();
            let c_return = Self::rust_to_c_type(&binding.return_type);
            let param_conversions: Vec<String> = binding
                .params
                .iter()
                .map(|p| Self::c_to_rust_conversion(&p.name, &p.type_name))
                .collect();
            let call_params: Vec<String> = binding
                .params
                .iter()
                .map(|p| format!("{}_rust", p.name))
                .collect();
            let return_conversion = Self::rust_to_c_conversion("result", &binding.return_type);

            content.push_str(&format!(
                "#[no_mangle]\npub extern \"C\" fn {}({}) -> {} {{\n{}\n    let result = {}({});\n{}\n}}\n\n",
                wrapper_name,
                c_params.join(", "),
                c_return,
                param_conversions.join("\n"),
                binding.rust_symbol,
                call_params.join(", "),
                return_conversion
            ));
        }

        fs::write(wrapper_dir.join("src/lib.rs"), content)
            .map_err(|e| format!("Failed to write interface wrapper lib.rs: {}", e))
    }

    /// Compile the wrapper crate
    fn compile_wrapper_crate(
        wrapper_dir: &Path,
        wrapper_name: &str,
        verbose: bool,
        offline: bool,
    ) -> Result<ProcessedLibrary, String> {
        if verbose {
            if offline {
                eprintln!("      Compiling wrapper crate (offline)...");
            } else {
                eprintln!("      Compiling wrapper crate (network-enabled)...");
            }
        }

        // Path deps can be built offline; version deps may need registry access.
        let mut cmd = Command::new("cargo");
        cmd.arg("build").arg("--release");
        if offline {
            cmd.arg("--offline");
        }
        let output = cmd
            .current_dir(wrapper_dir)
            .output()
            .map_err(|e| format!("Failed to run cargo build on wrapper: {}", e))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let pointer_hint = if stderr.contains("expected `*mut")
                && stderr.contains("found `*mut u8`")
            {
                "\nHint: auto-discovery supports raw pointers only as `*mut u8` or `*const u8`. \
Use an explicit `.clri` interface with supported types or a local bridge crate."
            } else {
                ""
            };
            return Err(format!(
                "Wrapper crate build failed:\n{}{}",
                stderr, pointer_hint
            ));
        }

        // Find compiled libraries
        #[cfg(target_os = "macos")]
        let dylib_name = format!("lib{}.dylib", wrapper_name);

        #[cfg(target_os = "linux")]
        let dylib_name = format!("lib{}.so", wrapper_name);

        #[cfg(target_os = "windows")]
        let dylib_name = format!("{}.dll", wrapper_name);

        let static_name = format!("lib{}.a", wrapper_name);

        let static_lib_path = wrapper_dir.join("target/release").join(&static_name);
        let dynamic_lib_path = wrapper_dir.join("target/release").join(&dylib_name);

        if !static_lib_path.exists() {
            return Err(format!(
                "Wrapper static library not found: {}",
                static_lib_path.display()
            ));
        }

        if verbose {
            eprintln!("      Built wrapper: {}", static_lib_path.display());
            if dynamic_lib_path.exists() {
                eprintln!("      Built wrapper: {}", dynamic_lib_path.display());
            }
        }

        Ok(ProcessedLibrary {
            name: wrapper_name.to_string(),
            static_lib_path,
            dynamic_lib_path: if dynamic_lib_path.exists() {
                Some(dynamic_lib_path)
            } else {
                None
            },
            functions: Vec::new(), // Will be populated by caller
        })
    }

    /// Create wrapper crate from interface file (Phase 2a)
    fn create_wrapper_from_interface(
        name: &str,
        source: &RustDepSource,
        interface_path: &str,
        verbose: bool,
    ) -> Result<ProcessedLibrary, String> {
        // Parse interface file
        let interface_file_path = PathBuf::from(interface_path);
        if !interface_file_path.exists() {
            return Err(format!(
                "Interface file not found: {}",
                interface_file_path.display()
            ));
        }
        if interface_file_path.is_dir() {
            return Err(format!(
                "Interface path points to a directory, not a file: {}",
                interface_file_path.display()
            ));
        }

        use crate::interface::parse_interface_file;
        let interface = parse_interface_file(&interface_file_path)?;

        if verbose {
            eprintln!(
                "      Parsed interface: {} functions",
                interface.functions.len()
            );
        }
        if interface.functions.is_empty() {
            return Err(format!(
                "Interface '{}' contains no function definitions. Add at least one `(fn ...)` entry.",
                interface_path
            ));
        }

        // Convert interface functions to wrapper bindings and exposed symbols.
        let bindings: Vec<InterfaceBinding> = interface
            .functions
            .iter()
            .map(|f: &InterfaceFunction| {
                let exposed_name = f.name.replace('-', "_");
                let rust_symbol = match f.rust_symbol.clone() {
                    Some(symbol) => {
                        let trimmed = symbol.trim();
                        if trimmed.is_empty() {
                            return Err(format!(
                                "Invalid :rust override for function '{}': symbol cannot be empty in {}",
                                f.name, interface_path
                            ));
                        }
                        if !Self::is_valid_rust_symbol_path(trimmed) {
                            return Err(format!(
                                "Invalid :rust override for function '{}': '{}' is not a valid Rust path symbol in {}",
                                f.name, trimmed, interface_path
                            ));
                        }
                        trimmed.to_string()
                    }
                    None => exposed_name.clone(),
                };
                if !Self::is_valid_export_symbol(&exposed_name) {
                    return Err(format!(
                        "Interface '{}' defines function '{}' which normalizes to invalid export symbol '{}'. Use only [A-Za-z0-9_-] and avoid leading digits.",
                        interface_path, f.name, exposed_name
                    ));
                }
                Ok(InterfaceBinding {
                    exposed_name,
                    rust_symbol,
                    params: f
                        .params
                        .iter()
                        .map(|p| clorus_ffi_gen::ParamInfo {
                            name: p.name.clone(),
                            type_name: p.type_name.clone(),
                        })
                        .collect(),
                    return_type: f.return_type.clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        for binding in &bindings {
            for param in &binding.params {
                if !Self::is_supported_ffi_type(&param.type_name) {
                    return Err(format!(
                        "Interface '{}' function '{}' has unsupported param type '{}'. Supported types: f32,f64,i8,u8,i16,u16,i32,u32,i64,u64,isize,usize,bool,String,&str,(),*mut u8,*const u8",
                        interface_path, binding.exposed_name, param.type_name
                    ));
                }
            }
            if !Self::is_supported_ffi_type(&binding.return_type) {
                return Err(format!(
                    "Interface '{}' function '{}' has unsupported return type '{}'. Supported types: f32,f64,i8,u8,i16,u16,i32,u32,i64,u64,isize,usize,bool,String,&str,(),*mut u8,*const u8",
                    interface_path, binding.exposed_name, binding.return_type
                ));
            }
        }
        let mut exposed_names = HashSet::new();
        for binding in &bindings {
            if !exposed_names.insert(binding.exposed_name.clone()) {
                return Err(format!(
                    "Interface '{}' defines duplicate exported function name '{}' after normalization. Rename one function to avoid wrapper symbol collision.",
                    interface_path, binding.exposed_name
                ));
            }
        }

        let functions: Vec<FunctionInfo> = bindings
            .iter()
            .map(|b| FunctionInfo {
                name: b.exposed_name.clone(),
                params: b.params.clone(),
                return_type: b.return_type.clone(),
            })
            .collect();

        // Create wrapper crate (same as auto-parse, but with interface functions)
        let rust_ffi_dir = clorus::toolchain::project_target_dir().join("rust-ffi");
        fs::create_dir_all(&rust_ffi_dir)
            .map_err(|e| format!("Failed to create target/rust-ffi: {}", e))?;

        let wrapper_name = format!("{}_ffi", name.replace('-', "_"));
        let wrapper_dir = rust_ffi_dir.join(&wrapper_name);

        if verbose {
            eprintln!("      Creating wrapper crate: {}", wrapper_dir.display());
        }

        fs::create_dir_all(wrapper_dir.join("src"))
            .map_err(|e| format!("Failed to create wrapper crate directory: {}", e))?;

        // Generate Cargo.toml
        Self::generate_wrapper_cargo_toml_for_source(&wrapper_dir, &wrapper_name, name, source)?;

        // Generate lib.rs using interface functions with optional rust symbol overrides.
        Self::generate_wrapper_lib_rs_from_interface(&wrapper_dir, name, &bindings)?;

        if verbose {
            eprintln!("      Generated wrapper from interface");
        }

        // Compile and return
        let mut processed = Self::compile_wrapper_crate(
            &wrapper_dir,
            &wrapper_name,
            verbose,
            Self::should_build_offline(source),
        )
        .map_err(|e| {
            format!(
                "Failed while compiling wrapper generated from interface '{}': {}",
                interface_path, e
            )
        })?;
        processed.functions = functions;

        Ok(processed)
    }

    /// Get paths to all static libraries for linking
    pub fn get_static_lib_paths(&self) -> Vec<PathBuf> {
        self.libraries
            .iter()
            .map(|lib| lib.static_lib_path.clone())
            .collect()
    }

    /// Get paths to all dynamic libraries for JIT loading
    pub fn get_dynamic_lib_paths(&self) -> Vec<PathBuf> {
        self.libraries
            .iter()
            .filter_map(|lib| lib.dynamic_lib_path.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{cwd_lock, with_cwd};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn generate_wrapper_cargo_toml_for_version_dependency() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let wrapper_dir = std::env::temp_dir().join(format!("clorus_rustffi_test_{}", unique));
        std::fs::create_dir_all(&wrapper_dir).expect("create temp wrapper dir");

        let result = RustFfiProcessor::generate_wrapper_cargo_toml_for_source(
            &wrapper_dir,
            "demo_math_ffi",
            "demo-math",
            &RustDepSource::Version("0.1.0".to_string()),
        );
        assert!(
            result.is_ok(),
            "failed to generate cargo toml: {:?}",
            result.err()
        );

        let cargo_toml =
            std::fs::read_to_string(wrapper_dir.join("Cargo.toml")).expect("read generated cargo");
        assert!(cargo_toml.contains("demo-math = \"0.1.0\""));

        let _ = std::fs::remove_dir_all(wrapper_dir);
    }

    #[test]
    fn path_sources_build_offline_registry_sources_build_online() {
        assert!(RustFfiProcessor::should_build_offline(
            &RustDepSource::Path(PathBuf::from("."))
        ));
        assert!(!RustFfiProcessor::should_build_offline(
            &RustDepSource::Version("1.0".to_string())
        ));
    }

    #[test]
    fn resolve_registry_lib_src_prefers_registry_package_with_lib_target() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/demo-math#0.1.0".to_string(),
                    name: "demo-math".to_string(),
                    version: "0.1.0".to_string(),
                    source: Some("path+file:///tmp/demo-math".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/local/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_prefers_highest_registry_version() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.10.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.10.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_10/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.2"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.2".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_9/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.10.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_10/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_prefers_highest_registry_version_with_lib_target() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.10.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.10.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/v0_10/src/main.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.2"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.2".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_9/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.9.2");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_9/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_on_ambiguous_top_registry_version() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.2".to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.2".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/a/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.2-alt".to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.2".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/b/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail on ambiguous top version");
        assert!(err.contains("ambiguous top-version resolution"));
        assert!(err.contains("version '0.9.2'"));
        assert!(err.contains("demo-math@0.9.2-alt"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_on_top_version_with_empty_package_id() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: String::new(),
                    name: "demo-math".to_string(),
                    version: "0.9.2".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/a/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.1".to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.1".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/b/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when top fallback candidate package id is empty");
        assert!(err.contains("included an empty package id"));
        assert!(err.contains("top-version '0.9.2'"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_on_duplicate_top_version_same_package_id() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.2"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.2".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/a/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.2"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.2".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/b/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when top version has duplicate same-id entries");
        assert!(err.contains("multiple top-version '0.9.2' entries"));
        assert!(err.contains("demo-math@0.9.2"));
    }

    #[test]
    fn resolve_registry_lib_src_prefers_release_over_prerelease_for_same_core() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@1.2.3-alpha.2"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "1.2.3-alpha.2".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v1_2_3_alpha_2/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@1.2.3"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "1.2.3".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v1_2_3/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "1.2.3");
        assert_eq!(src, PathBuf::from("/tmp/registry/v1_2_3/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_prefers_root_dependency_over_higher_transitive_version() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_9_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_whitespace_wrapped_lib_target_kind() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["  lib  ".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_dependency_has_no_lib_even_if_transitive_lib_exists()
    {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/main.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_9_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when direct root dependency has no lib target");
        assert!(err.contains("Registry dependency 'demo-math' (resolved 0.2.0) has no lib target"));
        assert!(err.contains("Available target kinds for resolved package: [bin]"));
        assert!(err.contains(
            "Resolved package id: registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0."
        ));
    }

    #[test]
    fn resolve_registry_lib_src_normalizes_pkg_id_in_root_no_lib_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "  registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0  "
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/main.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when direct root dependency has no lib target");
        assert!(
            err.contains(
                "Resolved package id: registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0."
            )
        );
        assert!(!err.contains("Resolved package id:   registry+https://"));
    }

    #[test]
    fn resolve_registry_lib_src_normalizes_target_kinds_in_root_no_lib_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![
                        CargoTarget {
                            kind: vec![" test ".to_string(), " bin ".to_string()],
                            src_path: "/tmp/registry/v0_2_0/src/test.rs".to_string(),
                        },
                        CargoTarget {
                            kind: vec![" bin ".to_string()],
                            src_path: "/tmp/registry/v0_2_0/src/main.rs".to_string(),
                        },
                    ],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when direct root dependency has no lib target");
        assert!(err.contains("Available target kinds for resolved package: [bin, test]"));
    }

    #[test]
    fn resolve_registry_lib_src_uses_none_target_kinds_in_root_no_lib_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["   ".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/main.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when direct root dependency has no lib target");
        assert!(err.contains("Available target kinds for resolved package: [<none>]"));
    }

    #[test]
    fn resolve_registry_lib_src_trims_version_in_root_no_lib_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "  0.2.0  ".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/main.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when direct root dependency has no lib target");
        assert!(err.contains("resolved 0.2.0"));
        assert!(!err.contains("resolved   0.2.0"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_resolved_lib_target_has_empty_src_path() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "   ".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolved lib target has empty src_path");
        assert!(err.contains("reported an empty lib src_path"));
        assert!(err.contains("resolved 0.2.0"));
        assert!(
            err.contains(
                "Resolved package id: registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0."
            )
        );
    }

    #[test]
    fn resolve_registry_lib_src_normalizes_pkg_id_in_empty_lib_src_path_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "  registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0  "
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "   ".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolved lib target has empty src_path");
        assert!(
            err.contains(
                "Resolved package id: registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0."
            )
        );
        assert!(!err.contains("Resolved package id:   registry+https://"));
    }

    #[test]
    fn resolve_registry_lib_src_trims_version_in_empty_lib_src_path_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "  0.2.0 ".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "   ".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolved lib target has empty src_path");
        assert!(err.contains("resolved 0.2.0"));
        assert!(!err.contains("resolved   0.2.0"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_on_empty_pkg_id_before_empty_lib_src_path() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "   ".to_string(),
                name: "demo-math".to_string(),
                version: "0.2.0".to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["lib".to_string()],
                    src_path: "   ".to_string(),
                }],
            }],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail on empty pkg id before empty src-path validation");
        assert!(err.contains("included an empty package id"));
        assert!(err.contains("top-version '0.2.0'"));
    }

    #[test]
    fn resolve_registry_lib_src_uses_unique_resolve_edge_when_root_missing() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_9_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: None,
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/consumer#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_root_missing_unique_edge_with_whitespace_package_id() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                    .to_string(),
                name: "demo-math".to_string(),
                version: "0.2.0".to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["lib".to_string()],
                    src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                }],
            }],
            resolve: Some(CargoResolve {
                root: None,
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/consumer#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "  registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0 "
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_root_missing_unique_edge_with_whitespace_dep_name() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                    .to_string(),
                name: "demo-math".to_string(),
                version: "0.2.0".to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["lib".to_string()],
                    src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                }],
            }],
            resolve: Some(CargoResolve {
                root: None,
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/consumer#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "  demo-math  ".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_missing_and_resolution_is_ambiguous() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_9_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: None,
                nodes: vec![
                    CargoResolveNode {
                        id: "path+file:///tmp/consumer-a#0.1.0".to_string(),
                        deps: vec![CargoResolveDep {
                            name: "demo-math".to_string(),
                            pkg: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                        }],
                    },
                    CargoResolveNode {
                        id: "path+file:///tmp/consumer-b#0.1.0".to_string(),
                        deps: vec![CargoResolveDep {
                            name: "demo-math".to_string(),
                            pkg: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.0"
                                .to_string(),
                        }],
                    },
                ],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail on ambiguous resolve graph without root");
        assert!(err.contains("ambiguous resolution in cargo metadata"));
        assert!(err.contains("resolve.root missing"));
        assert!(err.contains("demo-math@0.2.0"));
        assert!(err.contains("demo-math@0.9.0"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_missing_and_dependency_edge_absent() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "registry+https://github.com/rust-lang/crates.io-index#other-dep@1.0.0"
                    .to_string(),
                name: "other-dep".to_string(),
                version: "1.0.0".to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["lib".to_string()],
                    src_path: "/tmp/registry/other/src/lib.rs".to_string(),
                }],
            }],
            resolve: Some(CargoResolve {
                root: None,
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/consumer#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "other-dep".to_string(),
                        pkg: "registry+https://github.com/rust-lang/crates.io-index#other-dep@1.0.0"
                            .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolve.root is missing and dependency edge is absent");
        assert!(err.contains("resolve.root missing"));
        assert!(err.contains("no dependency edge was found for 'demo-math'"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_missing_unique_edge_has_empty_package_id() {
        let metadata = CargoMetadata {
            packages: vec![],
            resolve: Some(CargoResolve {
                root: None,
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/consumer#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "".to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when unique root-missing edge has empty package id");
        assert!(err.contains("contained an empty package id"));
        assert!(err.contains("dependency edge 'demo-math'"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_missing_edges_mix_empty_and_non_empty_package_ids() {
        let metadata = CargoMetadata {
            packages: vec![],
            resolve: Some(CargoResolve {
                root: None,
                nodes: vec![
                    CargoResolveNode {
                        id: "path+file:///tmp/consumer-a#0.1.0".to_string(),
                        deps: vec![CargoResolveDep {
                            name: "demo-math".to_string(),
                            pkg: "".to_string(),
                        }],
                    },
                    CargoResolveNode {
                        id: "path+file:///tmp/consumer-b#0.1.0".to_string(),
                        deps: vec![CargoResolveDep {
                            name: "demo-math".to_string(),
                            pkg:
                                "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                    .to_string(),
                        }],
                    },
                ],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root-missing edges contain any empty package id");
        assert!(err.contains("contained an empty package id"));
        assert!(err.contains("dependency edge 'demo-math'"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_resolve_points_to_missing_package_id() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                name: "demo_wrapper".to_string(),
                version: "0.1.0".to_string(),
                source: None,
                targets: vec![],
            }],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolve graph references missing package id");
        assert!(err.contains("resolve graph pointed to package id"));
        assert!(err.contains("demo-math@0.2.0"));
        assert!(err.contains("missing from cargo metadata packages"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_metadata_package_id_with_whitespace() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "  registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0  "
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_package_id_matches_multiple_metadata_packages() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0_a/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "  registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0  "
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0_b/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolved package id matches multiple metadata packages");
        assert!(err.contains("multiple packages matched that id"));
        assert!(err.contains("demo-math@0.2.0"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_edge_package_id_is_empty() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                name: "demo_wrapper".to_string(),
                version: "0.1.0".to_string(),
                source: None,
                targets: vec![],
            }],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "   ".to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolve edge package id is empty");
        assert!(err.contains("contained an empty package id"));
        assert!(err.contains("dependency edge 'demo-math'"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_edge_mix_empty_and_non_empty_package_ids() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                name: "demo_wrapper".to_string(),
                version: "0.1.0".to_string(),
                source: None,
                targets: vec![],
            }],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![
                        CargoResolveDep {
                            name: "demo-math".to_string(),
                            pkg:
                                "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                    .to_string(),
                        },
                        CargoResolveDep {
                            name: "demo-math".to_string(),
                            pkg: " ".to_string(),
                        },
                    ],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root edge package ids include an empty value");
        assert!(err.contains("contained an empty package id"));
        assert!(err.contains("dependency edge 'demo-math'"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_resolve_root_node_is_missing() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                name: "demo_wrapper".to_string(),
                version: "0.1.0".to_string(),
                source: None,
                targets: vec![],
            }],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolve root node is missing");
        assert!(err.contains("resolve.root 'path+file:///tmp/wrapper#0.1.0'"));
        assert!(err.contains("no matching resolve node was found"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_whitespace_wrapped_resolve_root_id() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("  path+file:///tmp/wrapper#0.1.0  ".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_whitespace_wrapped_resolve_node_id() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "  path+file:///tmp/wrapper#0.1.0  ".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_resolve_root_id_is_empty_after_trim() {
        let metadata = CargoMetadata {
            packages: vec![],
            resolve: Some(CargoResolve {
                root: Some("   ".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolve.root is empty after trim");
        assert!(err.contains("resolve.root was present but empty"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_resolve_root_matches_multiple_nodes() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                name: "demo_wrapper".to_string(),
                version: "0.1.0".to_string(),
                source: None,
                targets: vec![],
            }],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![
                    CargoResolveNode {
                        id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                        deps: vec![],
                    },
                    CargoResolveNode {
                        id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                        deps: vec![],
                    },
                ],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when resolve root matches multiple nodes");
        assert!(err.contains("matched multiple resolve nodes"));
        assert!(err.contains("resolve.root 'path+file:///tmp/wrapper#0.1.0'"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_edge_for_dependency_is_missing() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                name: "demo_wrapper".to_string(),
                version: "0.1.0".to_string(),
                source: None,
                targets: vec![],
            }],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "other-dep".to_string(),
                        pkg: "registry+https://github.com/rust-lang/crates.io-index#other-dep@1.0.0"
                            .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root edge for dependency is missing");
        assert!(err.contains("no dependency edge was present for 'demo-math'"));
        assert!(err.contains("root 'path+file:///tmp/wrapper#0.1.0'"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_root_edge_for_renamed_dependency_key() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_root_edge_package_id_with_whitespace() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "  registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0  "
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_root_edge_with_whitespace_dep_name() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: " demo-math ".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_resolution_is_ambiguous() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_9_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![
                        CargoResolveDep {
                            name: "demo-math".to_string(),
                            pkg: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                        },
                        CargoResolveDep {
                            name: "demo-math".to_string(),
                            pkg: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.0"
                                .to_string(),
                        },
                    ],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root resolution is ambiguous");
        assert!(err.contains("ambiguous root resolution"));
        assert!(err.contains("demo-math@0.2.0"));
        assert!(err.contains("demo-math@0.9.0"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_resolution_points_to_non_registry_source() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some("path+file:///tmp/local/demo-math".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/local/demo-math/src/lib.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.9.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.9.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_9_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root points to a non-registry source");
        assert!(err.contains("resolved to non-registry package source"));
        assert!(err.contains("path+file:///tmp/local/demo-math"));
        assert!(err.contains("pkg id path+file:///tmp/local/demo-math#0.2.0"));
        assert!(err.contains("use a local path dependency in Clorus.toml"));
    }

    #[test]
    fn resolve_registry_lib_src_normalizes_pkg_id_in_non_registry_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "  path+file:///tmp/local/demo-math#0.2.0   ".to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some("path+file:///tmp/local/demo-math".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/local/demo-math/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root points to non-registry source");
        assert!(err.contains("pkg id path+file:///tmp/local/demo-math#0.2.0"));
        assert!(!err.contains("pkg id   path+file:///tmp/local/demo-math#0.2.0"));
    }

    #[test]
    fn resolve_registry_lib_src_normalizes_version_in_non_registry_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    name: "demo-math".to_string(),
                    version: "  0.2.0  ".to_string(),
                    source: Some("path+file:///tmp/local/demo-math".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/local/demo-math/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root points to non-registry source");
        assert!(err.contains("resolved 0.2.0"));
        assert!(!err.contains("resolved   0.2.0"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_whitespace_wrapped_registry_source_field() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "  registry+https://github.com/rust-lang/crates.io-index  ".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) =
            RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math").expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_supports_whitespace_wrapped_dep_name_argument() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some(
                        "registry+https://github.com/rust-lang/crates.io-index".to_string(),
                    ),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/v0_2_0/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg:
                            "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                                .to_string(),
                    }],
                }],
            }),
        };

        let (src, version) = RustFfiProcessor::resolve_registry_lib_src(&metadata, "  demo-math  ")
            .expect("resolve");
        assert_eq!(version, "0.2.0");
        assert_eq!(src, PathBuf::from("/tmp/registry/v0_2_0/src/lib.rs"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_dep_name_argument_is_empty_after_trim() {
        let metadata = CargoMetadata {
            packages: vec![],
            resolve: Some(CargoResolve {
                root: None,
                nodes: vec![],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "   ")
            .expect_err("should fail when dependency name argument is empty");
        assert!(err.contains("Registry dependency name was empty"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_resolution_points_to_unknown_source() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: None,
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/local/demo-math/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root points to non-registry source with unknown source field");
        assert!(err.contains("resolved to non-registry package source '<unknown>'"));
        assert!(err.contains("pkg id path+file:///tmp/local/demo-math#0.2.0"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_resolution_points_to_whitespace_source() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some("   ".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/local/demo-math/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root points to non-registry source with whitespace source");
        assert!(err.contains("resolved to non-registry package source '<unknown>'"));
        assert!(err.contains("pkg id path+file:///tmp/local/demo-math#0.2.0"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_missing_unique_edge_points_to_non_registry_source() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                name: "demo-math".to_string(),
                version: "0.2.0".to_string(),
                source: Some("path+file:///tmp/local/demo-math".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["lib".to_string()],
                    src_path: "/tmp/local/demo-math/src/lib.rs".to_string(),
                }],
            }],
            resolve: Some(CargoResolve {
                root: None,
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "path+file:///tmp/local/demo-math#0.2.0".to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when unique root-missing edge points to non-registry source");
        assert!(err.contains("resolved to non-registry package source 'path+file:///tmp/local/demo-math'"));
        assert!(err.contains("pkg id path+file:///tmp/local/demo-math#0.2.0"));
    }

    #[test]
    fn compare_version_like_handles_patch_width() {
        assert_eq!(
            RustFfiProcessor::compare_version_like("1.2.10", "1.2.2"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            RustFfiProcessor::compare_version_like("1.0", "1.0.0"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            RustFfiProcessor::compare_version_like(" 1.2.10 ", "1.2.2"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            RustFfiProcessor::compare_version_like(" 1.0 ", "1.0.0 "),
            std::cmp::Ordering::Equal
        );
    }

    #[test]
    fn compare_version_like_prefers_release_over_prerelease_for_same_core() {
        assert_eq!(
            RustFfiProcessor::compare_version_like("1.2.3", "1.2.3-alpha.1"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            RustFfiProcessor::compare_version_like("1.2.3-beta.1", "1.2.3"),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn compare_version_like_orders_prerelease_identifiers_semver_style() {
        assert_eq!(
            RustFfiProcessor::compare_version_like("1.2.3-alpha.2", "1.2.3-alpha.10"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            RustFfiProcessor::compare_version_like("1.2.3-alpha.1", "1.2.3-alpha.beta"),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn compare_version_like_ignores_build_metadata() {
        assert_eq!(
            RustFfiProcessor::compare_version_like("1.2.3+build.1", "1.2.3+build.99"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            RustFfiProcessor::compare_version_like("1.2.4+build.1", "1.2.3+build.99"),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn compare_version_like_handles_v_prefixed_versions() {
        assert_eq!(
            RustFfiProcessor::compare_version_like("v1.2.10", "1.2.9"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            RustFfiProcessor::compare_version_like("v1.2.3-alpha.1", "1.2.3-alpha.2"),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn compare_version_like_trims_prerelease_and_build_whitespace() {
        assert_eq!(
            RustFfiProcessor::compare_version_like("1.2.3- alpha.2 ", "1.2.3-alpha.10"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            RustFfiProcessor::compare_version_like(" 1.2.3 +build.1 ", "1.2.3+build.99"),
            std::cmp::Ordering::Equal
        );
    }

    #[test]
    fn is_valid_export_symbol_accepts_c_ffi_safe_identifiers() {
        assert!(RustFfiProcessor::is_valid_export_symbol("foo"));
        assert!(RustFfiProcessor::is_valid_export_symbol("_foo_2"));
        assert!(RustFfiProcessor::is_valid_export_symbol("foo_bar"));
        assert!(!RustFfiProcessor::is_valid_export_symbol(""));
        assert!(!RustFfiProcessor::is_valid_export_symbol("2foo"));
        assert!(!RustFfiProcessor::is_valid_export_symbol("foo?"));
    }

    #[test]
    fn is_valid_rust_symbol_path_accepts_simple_and_module_paths() {
        assert!(RustFfiProcessor::is_valid_rust_symbol_path("answer"));
        assert!(RustFfiProcessor::is_valid_rust_symbol_path("math_core::answer"));
        assert!(RustFfiProcessor::is_valid_rust_symbol_path("Math::answer"));
        assert!(!RustFfiProcessor::is_valid_rust_symbol_path(""));
        assert!(!RustFfiProcessor::is_valid_rust_symbol_path("Math::"));
        assert!(!RustFfiProcessor::is_valid_rust_symbol_path("::answer"));
        assert!(!RustFfiProcessor::is_valid_rust_symbol_path("bad symbol"));
        assert!(!RustFfiProcessor::is_valid_rust_symbol_path("2math::answer"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_registry_package_missing() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: String::new(),
                name: "demo-math".to_string(),
                version: "0.1.0".to_string(),
                source: Some("path+file:///tmp/demo-math".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["lib".to_string()],
                    src_path: "/tmp/local/src/lib.rs".to_string(),
                }],
            }],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when only non-registry package exists");
        assert!(err.contains("Registry dependency 'demo-math' was not found"));
        assert!(err.contains("Check the crate name/version in Clorus.toml"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_registry_package_has_no_lib_target() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "demo-math 0.3.0 (registry+https://github.com/rust-lang/crates.io-index)"
                    .to_string(),
                name: "demo-math".to_string(),
                version: "0.3.0".to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["bin".to_string()],
                    src_path: "/tmp/registry/src/main.rs".to_string(),
                }],
            }],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when registry package has no lib target");
        assert!(err.contains("Registry dependency 'demo-math' (resolved 0.3.0) has no lib target"));
        assert!(err.contains("Available target kinds for resolved package: [bin]"));
        assert!(err.contains("Resolved package id: demo-math 0.3.0 (registry+https://github.com/rust-lang/crates.io-index)."));
        assert!(err.contains("Only library crates can be auto-wrapped"));
        assert!(err.contains("use a local bridge crate"));
    }

    #[test]
    fn resolve_registry_lib_src_trims_version_in_no_lib_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "demo-math 0.3.0 (registry+https://github.com/rust-lang/crates.io-index)"
                    .to_string(),
                name: "demo-math".to_string(),
                version: " 0.3.0 ".to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["bin".to_string()],
                    src_path: "/tmp/registry/src/main.rs".to_string(),
                }],
            }],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when registry package has no lib target");
        assert!(err.contains("resolved 0.3.0"));
        assert!(err.contains("Resolved package id: demo-math 0.3.0 (registry+https://github.com/rust-lang/crates.io-index)."));
        assert!(!err.contains("resolved  0.3.0 "));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_no_lib_target_kinds_are_whitespace_wrapped() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "demo-math 0.3.0 (registry+https://github.com/rust-lang/crates.io-index)"
                    .to_string(),
                name: "demo-math".to_string(),
                version: "0.3.0".to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![
                    CargoTarget {
                        kind: vec![" bin ".to_string()],
                        src_path: "/tmp/registry/src/main.rs".to_string(),
                    },
                    CargoTarget {
                        kind: vec![" bin ".to_string(), " test ".to_string()],
                        src_path: "/tmp/registry/src/test.rs".to_string(),
                    },
                ],
            }],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when registry package has no lib target");
        assert!(err.contains("Available target kinds for resolved package: [bin, test]"));
    }

    #[test]
    fn resolve_registry_lib_src_normalizes_pkg_id_in_no_lib_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "  demo-math 0.3.0 (registry+https://github.com/rust-lang/crates.io-index)  "
                    .to_string(),
                name: "demo-math".to_string(),
                version: "0.3.0".to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["bin".to_string()],
                    src_path: "/tmp/registry/src/main.rs".to_string(),
                }],
            }],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when registry package has no lib target");
        assert!(err.contains(
            "Resolved package id: demo-math 0.3.0 (registry+https://github.com/rust-lang/crates.io-index)."
        ));
        assert!(!err.contains("Resolved package id:   demo-math"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_no_lib_target_kinds_are_effectively_empty() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "demo-math 0.3.0 (registry+https://github.com/rust-lang/crates.io-index)"
                    .to_string(),
                name: "demo-math".to_string(),
                version: "0.3.0".to_string(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["   ".to_string()],
                    src_path: "/tmp/registry/src/main.rs".to_string(),
                }],
            }],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when registry package has no effective target kinds");
        assert!(err.contains("Available target kinds for resolved package: [<none>]"));
    }

    #[test]
    fn resolve_registry_lib_src_reports_top_candidate_id_in_fallback_no_lib_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.3.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.3.0".to_string(),
                    source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/a/src/main.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/b/src/main.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail with fallback no-lib diagnostic");
        assert!(err.contains("resolved 0.3.0"));
        assert!(err.contains(
            "Resolved package id: registry+https://github.com/rust-lang/crates.io-index#demo-math@0.3.0."
        ));
    }

    #[test]
    fn resolve_registry_lib_src_errors_on_ambiguous_top_no_lib_candidates() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.3.0-a"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.3.0".to_string(),
                    source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/a/src/main.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.3.0-b"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.3.0".to_string(),
                    source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["bench".to_string()],
                        src_path: "/tmp/registry/b/src/bench.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when top-version no-lib candidates are ambiguous");
        assert!(err.contains("ambiguous top-version no-lib resolution"));
        assert!(err.contains("demo-math@0.3.0-a"));
        assert!(err.contains("demo-math@0.3.0-b"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_on_top_no_lib_candidate_with_empty_id() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: String::new(),
                    name: "demo-math".to_string(),
                    version: "0.3.0".to_string(),
                    source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/a/src/main.rs".to_string(),
                    }],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "0.2.0".to_string(),
                    source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/b/src/main.rs".to_string(),
                    }],
                },
            ],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when top-version no-lib candidate has empty id");
        assert!(err.contains("no-lib candidates included an empty package id"));
        assert!(err.contains("top-version '0.3.0'"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_root_resolved_package_version_is_empty() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "   ".to_string(),
                    source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["lib".to_string()],
                        src_path: "/tmp/registry/src/lib.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                            .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when root-resolved package has empty version");
        assert!(err.contains("empty version"));
        assert!(err.contains("demo-math@0.2.0"));
    }

    #[test]
    fn resolve_registry_lib_src_prioritizes_empty_version_over_root_no_lib_diagnostic() {
        let metadata = CargoMetadata {
            packages: vec![
                CargoPackage {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    name: "demo_wrapper".to_string(),
                    version: "0.1.0".to_string(),
                    source: None,
                    targets: vec![],
                },
                CargoPackage {
                    id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                        .to_string(),
                    name: "demo-math".to_string(),
                    version: "   ".to_string(),
                    source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                    targets: vec![CargoTarget {
                        kind: vec!["bin".to_string()],
                        src_path: "/tmp/registry/src/main.rs".to_string(),
                    }],
                },
            ],
            resolve: Some(CargoResolve {
                root: Some("path+file:///tmp/wrapper#0.1.0".to_string()),
                nodes: vec![CargoResolveNode {
                    id: "path+file:///tmp/wrapper#0.1.0".to_string(),
                    deps: vec![CargoResolveDep {
                        name: "demo-math".to_string(),
                        pkg: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                            .to_string(),
                    }],
                }],
            }),
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail on empty version before no-lib diagnostics");
        assert!(err.contains("empty version"));
        assert!(!err.contains("has no lib target"));
    }

    #[test]
    fn resolve_registry_lib_src_errors_when_fallback_candidate_version_is_empty() {
        let metadata = CargoMetadata {
            packages: vec![CargoPackage {
                id: "registry+https://github.com/rust-lang/crates.io-index#demo-math@0.2.0"
                    .to_string(),
                name: "demo-math".to_string(),
                version: String::new(),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".to_string()),
                targets: vec![CargoTarget {
                    kind: vec!["lib".to_string()],
                    src_path: "/tmp/registry/src/lib.rs".to_string(),
                }],
            }],
            resolve: None,
        };

        let err = RustFfiProcessor::resolve_registry_lib_src(&metadata, "demo-math")
            .expect_err("should fail when fallback candidate has empty version");
        assert!(err.contains("empty version"));
        assert!(err.contains("demo-math@0.2.0"));
    }

    #[test]
    fn retain_supported_ffi_functions_filters_unsupported_signatures() {
        let functions = vec![
            FunctionInfo {
                name: "ok_add".to_string(),
                params: vec![
                    clorus_ffi_gen::ParamInfo {
                        name: "a".to_string(),
                        type_name: "f64".to_string(),
                    },
                    clorus_ffi_gen::ParamInfo {
                        name: "b".to_string(),
                        type_name: "f64".to_string(),
                    },
                ],
                return_type: "f64".to_string(),
            },
            FunctionInfo {
                name: "ok_i64".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "n".to_string(),
                    type_name: "i64".to_string(),
                }],
                return_type: "i64".to_string(),
            },
            FunctionInfo {
                name: "bad_vec".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "items".to_string(),
                    type_name: "Vec<u8>".to_string(),
                }],
                return_type: "Vec<u8>".to_string(),
            },
        ];

        let filtered = RustFfiProcessor::retain_supported_ffi_functions(functions, false);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].name, "ok_add");
        assert_eq!(filtered[1].name, "ok_i64");
    }

    #[test]
    fn retain_supported_ffi_functions_accepts_extended_numeric_types() {
        let functions = vec![
            FunctionInfo {
                name: "ok_f32".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "f32".to_string(),
                }],
                return_type: "f32".to_string(),
            },
            FunctionInfo {
                name: "ok_u32".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "u32".to_string(),
                }],
                return_type: "u32".to_string(),
            },
            FunctionInfo {
                name: "ok_u64".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "u64".to_string(),
                }],
                return_type: "u64".to_string(),
            },
            FunctionInfo {
                name: "ok_usize".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "usize".to_string(),
                }],
                return_type: "usize".to_string(),
            },
            FunctionInfo {
                name: "bad_vec".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "Vec<u8>".to_string(),
                }],
                return_type: "Vec<u8>".to_string(),
            },
        ];

        let filtered = RustFfiProcessor::retain_supported_ffi_functions(functions, false);
        let names: Vec<String> = filtered.into_iter().map(|f| f.name).collect();
        assert_eq!(names, vec!["ok_f32", "ok_u32", "ok_u64", "ok_usize"]);
    }

    #[test]
    fn retain_supported_ffi_functions_accepts_narrow_integer_types() {
        let functions = vec![
            FunctionInfo {
                name: "ok_i8".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "i8".to_string(),
                }],
                return_type: "i8".to_string(),
            },
            FunctionInfo {
                name: "ok_u8".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "u8".to_string(),
                }],
                return_type: "u8".to_string(),
            },
            FunctionInfo {
                name: "ok_i16".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "i16".to_string(),
                }],
                return_type: "i16".to_string(),
            },
            FunctionInfo {
                name: "ok_u16".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "u16".to_string(),
                }],
                return_type: "u16".to_string(),
            },
        ];

        let filtered = RustFfiProcessor::retain_supported_ffi_functions(functions, false);
        let names: Vec<String> = filtered.into_iter().map(|f| f.name).collect();
        assert_eq!(names, vec!["ok_i8", "ok_u8", "ok_i16", "ok_u16"]);
    }

    #[test]
    fn retain_supported_ffi_functions_accepts_core_supported_types() {
        let functions = vec![
            FunctionInfo {
                name: "ok_bool".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "bool".to_string(),
                }],
                return_type: "bool".to_string(),
            },
            FunctionInfo {
                name: "ok_string".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "s".to_string(),
                    type_name: "String".to_string(),
                }],
                return_type: "String".to_string(),
            },
            FunctionInfo {
                name: "ok_borrowed_str".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "s".to_string(),
                    type_name: "&str".to_string(),
                }],
                return_type: "&str".to_string(),
            },
            FunctionInfo {
                name: "ok_ptr".to_string(),
                params: vec![],
                return_type: "*mut u8".to_string(),
            },
            FunctionInfo {
                name: "ok_void".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "p".to_string(),
                    type_name: "*mut u8".to_string(),
                }],
                return_type: "()".to_string(),
            },
        ];

        let filtered = RustFfiProcessor::retain_supported_ffi_functions(functions, false);
        let names: Vec<String> = filtered.into_iter().map(|f| f.name).collect();
        assert_eq!(
            names,
            vec!["ok_bool", "ok_string", "ok_borrowed_str", "ok_ptr", "ok_void"]
        );
    }

    #[test]
    fn collect_unsupported_signature_details_reports_reason() {
        let functions = vec![
            FunctionInfo {
                name: "bad_param".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "bytes".to_string(),
                    type_name: "Vec<u8>".to_string(),
                }],
                return_type: "()".to_string(),
            },
            FunctionInfo {
                name: "bad_ret".to_string(),
                params: vec![],
                return_type: "Vec<u8>".to_string(),
            },
        ];

        let details = RustFfiProcessor::collect_unsupported_signature_details(&functions);
        assert_eq!(details.len(), 2);
        assert!(details[0].contains("unsupported param"));
        assert!(details[1].contains("unsupported return type"));
    }

    #[test]
    fn collect_unsupported_signature_details_reports_concrete_type_names() {
        let functions = vec![
            FunctionInfo {
                name: "bad_opt_param".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "maybe".to_string(),
                    type_name: "Option<i32>".to_string(),
                }],
                return_type: "()".to_string(),
            },
            FunctionInfo {
                name: "bad_result_ret".to_string(),
                params: vec![],
                return_type: "Result<i32, String>".to_string(),
            },
        ];

        let details = RustFfiProcessor::collect_unsupported_signature_details(&functions);
        assert_eq!(details.len(), 2);
        assert!(details.iter().any(|d| d.contains("Option<i32>")));
        assert!(details
            .iter()
            .any(|d| d.contains("Result<i32, String>")));
    }

    #[test]
    fn collect_unsupported_signature_details_reports_first_unsupported_param_per_function() {
        let functions = vec![FunctionInfo {
            name: "multi_bad_params".to_string(),
            params: vec![
                clorus_ffi_gen::ParamInfo {
                    name: "ok".to_string(),
                    type_name: "i32".to_string(),
                },
                clorus_ffi_gen::ParamInfo {
                    name: "first_bad".to_string(),
                    type_name: "Option<i32>".to_string(),
                },
                clorus_ffi_gen::ParamInfo {
                    name: "second_bad".to_string(),
                    type_name: "Vec<u8>".to_string(),
                },
            ],
            return_type: "()".to_string(),
        }];

        let details = RustFfiProcessor::collect_unsupported_signature_details(&functions);
        assert_eq!(details.len(), 1);
        assert!(details[0].contains("unsupported param `first_bad` type `Option<i32>`"));
        assert!(!details[0].contains("second_bad"));
    }

    #[test]
    fn format_unsupported_examples_reports_remaining_count_when_truncated() {
        let details = vec![
            "f0: unsupported param `a` type `Vec<u8>`".to_string(),
            "f1: unsupported param `a` type `Vec<u8>`".to_string(),
            "f2: unsupported param `a` type `Vec<u8>`".to_string(),
            "f3: unsupported param `a` type `Vec<u8>`".to_string(),
            "f4: unsupported param `a` type `Vec<u8>`".to_string(),
            "f5: unsupported param `a` type `Vec<u8>`".to_string(),
            "f6: unsupported param `a` type `Vec<u8>`".to_string(),
        ];

        let rendered = RustFfiProcessor::format_unsupported_examples(&details, 5);
        assert!(rendered.contains("Unsupported signature examples:"));
        assert_eq!(rendered.matches("\n  - ").count(), 5);
        assert!(rendered.contains("... and 2 more"));
    }

    #[test]
    fn format_no_auto_discoverable_pub_fn_error_with_interface_hint() {
        let rendered = RustFfiProcessor::format_no_auto_discoverable_pub_fn_error(
            "demo-lib",
            "/tmp/demo/src/lib.rs",
            true,
            true,
        );

        assert!(rendered.contains("no auto-discoverable top-level `pub fn`"));
        assert!(rendered.contains("Common cause: API is primarily impl/associated methods"));
        assert!(rendered.contains("interfaces/demo-lib.clri"));
    }

    #[test]
    fn format_no_auto_discoverable_pub_fn_error_without_interface_hint() {
        let rendered = RustFfiProcessor::format_no_auto_discoverable_pub_fn_error(
            "demo-lib",
            "/tmp/demo/src/lib.rs",
            false,
            false,
        );

        assert!(rendered.contains("Rust dependency 'demo-lib' has no auto-discoverable top-level `pub fn`"));
        assert!(!rendered.contains("interfaces/demo-lib.clri"));
        assert!(!rendered.contains("Common cause: API is primarily impl/associated methods"));
    }

    #[test]
    fn format_registry_no_ffi_compatible_error_includes_registry_source_path() {
        let rendered = RustFfiProcessor::format_registry_no_ffi_compatible_error(
            "demo-lib",
            "/tmp/registry/demo-lib/src/lib.rs",
            &[],
        );

        assert!(rendered.contains("resolved from registry source /tmp/registry/demo-lib/src/lib.rs"));
        assert!(rendered.contains("interfaces/demo-lib.clri"));
    }

    #[test]
    fn format_registry_no_ffi_compatible_error_includes_unsupported_examples() {
        let details = vec![
            "f0: unsupported param `a` type `Vec<u8>`".to_string(),
            "f1: unsupported return type `Result<i32, String>`".to_string(),
        ];
        let rendered = RustFfiProcessor::format_registry_no_ffi_compatible_error(
            "demo-lib",
            "/tmp/registry/demo-lib/src/lib.rs",
            &details,
        );

        assert!(rendered.contains("Unsupported signature examples:"));
        assert!(rendered.contains("f0: unsupported param"));
        assert!(rendered.contains("f1: unsupported return type"));
        assert!(rendered.contains("`*mut u8` or `*const u8`"));
    }

    #[test]
    fn format_registry_no_ffi_compatible_error_truncates_example_remainder() {
        let details: Vec<String> = (0..7)
            .map(|i| format!("f{}: unsupported param `a` type `Vec<u8>`", i))
            .collect();
        let rendered = RustFfiProcessor::format_registry_no_ffi_compatible_error(
            "demo-lib",
            "/tmp/registry/demo-lib/src/lib.rs",
            &details,
        );

        assert!(rendered.contains("Unsupported signature examples:"));
        assert!(rendered.contains("... and 2 more"));
    }

    #[test]
    fn format_registry_metadata_resolution_error_adds_network_hint() {
        let rendered = RustFfiProcessor::format_registry_metadata_resolution_error(
            "libm",
            "warning: spurious network error (1 try remaining): [6] Couldn't resolve host name\n",
        );
        assert!(rendered.contains(
            "Failed to resolve registry dependency 'libm' via cargo metadata:"
        ));
        assert!(rendered.contains("spurious network error"));
        assert!(rendered.contains("network access to crates.io appears unavailable"));
    }

    #[test]
    fn format_registry_metadata_resolution_error_adds_hint_for_case_variant_resolve_host_error() {
        let rendered = RustFfiProcessor::format_registry_metadata_resolution_error(
            "libm",
            "error: Could Not Resolve Host: index.crates.io\n",
        );
        assert!(rendered.contains("Could Not Resolve Host"));
        assert!(rendered.contains("network access to crates.io appears unavailable"));
    }

    #[test]
    fn format_registry_metadata_resolution_error_adds_hint_for_case_variant_download_error() {
        let rendered = RustFfiProcessor::format_registry_metadata_resolution_error(
            "libm",
            "Caused by:\n  Failed To Download From `https://index.crates.io/config.json`\n",
        );
        assert!(rendered.contains("Failed To Download From"));
        assert!(rendered.contains("network access to crates.io appears unavailable"));
    }

    #[test]
    fn format_registry_metadata_resolution_error_handles_empty_stderr() {
        let rendered = RustFfiProcessor::format_registry_metadata_resolution_error("libm", "  ");
        assert!(rendered.contains(
            "Failed to resolve registry dependency 'libm' via cargo metadata:"
        ));
        assert!(rendered.contains("<no stderr output>"));
    }

    #[test]
    fn format_registry_metadata_resolution_error_does_not_add_network_hint_for_non_network_errors()
    {
        let rendered = RustFfiProcessor::format_registry_metadata_resolution_error(
            "libm",
            "error: failed to parse manifest at `/tmp/Cargo.toml`\n",
        );
        assert!(rendered.contains("failed to parse manifest"));
        assert!(!rendered.contains("network access to crates.io appears unavailable"));
    }

    #[test]
    fn format_registry_metadata_resolution_error_trims_stderr_whitespace() {
        let rendered = RustFfiProcessor::format_registry_metadata_resolution_error(
            "libm",
            "\n   error: failed to select a version for the requirement\n\n",
        );
        assert!(rendered.contains("error: failed to select a version for the requirement"));
        assert!(!rendered.contains("\n\n\n"));
    }

    #[test]
    fn resolve_interface_path_auto_prefers_clri() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_iface_{}", unique));
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");
        std::fs::write(iface_dir.join("libm.clri"), "(interface libm)").expect("write clri");

        let resolved = with_cwd(&root, || {
            RustFfiProcessor::resolve_interface_path("libm", crate::manifest::InterfaceSpec::Auto)
                .expect("auto resolve should find .clri")
        });
        let _ = std::fs::remove_dir_all(root);

        assert_eq!(resolved, "interfaces/libm.clri");
    }

    #[test]
    fn resolve_interface_path_auto_uses_legacy_when_clri_absent() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_iface_legacy_{}", unique));
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");
        std::fs::write(iface_dir.join("libm.clorus-ffi"), "(interface libm)")
            .expect("write legacy interface");

        let resolved = with_cwd(&root, || {
            RustFfiProcessor::resolve_interface_path("libm", crate::manifest::InterfaceSpec::Auto)
                .expect("auto resolve should find legacy interface when clri is absent")
        });
        let _ = std::fs::remove_dir_all(root);

        assert_eq!(resolved, "interfaces/libm.clorus-ffi");
    }

    #[test]
    fn resolve_interface_path_auto_prefers_clri_when_both_exist() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_iface_both_{}", unique));
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");
        std::fs::write(iface_dir.join("libm.clri"), "(interface libm)")
            .expect("write clri interface");
        std::fs::write(iface_dir.join("libm.clorus-ffi"), "(interface libm)")
            .expect("write legacy interface");

        let resolved = with_cwd(&root, || {
            RustFfiProcessor::resolve_interface_path("libm", crate::manifest::InterfaceSpec::Auto)
                .expect("auto resolve should prefer clri when both exist")
        });
        let _ = std::fs::remove_dir_all(root);

        assert_eq!(resolved, "interfaces/libm.clri");
    }

    #[test]
    fn resolve_interface_path_auto_reports_clear_error_when_missing() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_iface_missing_{}", unique));
        std::fs::create_dir_all(&root).expect("create temp root");

        let err = with_cwd(&root, || {
            RustFfiProcessor::resolve_interface_path(
                "missing-lib",
                crate::manifest::InterfaceSpec::Auto,
            )
            .expect_err("auto resolve should fail")
        });
        let _ = std::fs::remove_dir_all(root);

        assert!(err.contains("Interface auto-discovery failed"));
        assert!(err.contains("missing-lib"));
        assert!(err.contains("interfaces/missing-lib.clri"));
        assert!(err.contains("interfaces/missing-lib.clorus-ffi"));
    }

    #[test]
    fn resolve_interface_path_explicit_rejects_unknown_extension() {
        // resolve_interface_path checks `path.is_dir()` (CWD-relative)
        // before checking the extension, so this needs the same cwd_lock
        // serialization as every other test below that touches a relative
        // "interfaces/demo-lib.*" path -- see the comment on
        // `resolve_interface_path_explicit_trims_whitespace`.
        let _guard = cwd_lock().lock().expect("cwd lock poisoned");
        let err = RustFfiProcessor::resolve_interface_path(
            "demo-lib",
            crate::manifest::InterfaceSpec::Path("interfaces/demo-lib.txt".to_string()),
        )
        .expect_err("expected unsupported extension error");
        assert!(err.contains("Unsupported interface file extension"));
        assert!(err.contains(".clri"));
        assert!(err.contains(".clorus-ffi"));
    }

    #[test]
    fn resolve_interface_path_explicit_rejects_unknown_extension_after_trimming() {
        let _guard = cwd_lock().lock().expect("cwd lock poisoned");
        let err = RustFfiProcessor::resolve_interface_path(
            "demo-lib",
            crate::manifest::InterfaceSpec::Path("  interfaces/demo-lib.txt  ".to_string()),
        )
        .expect_err("expected unsupported extension error");
        assert!(err.contains("Unsupported interface file extension"));
        assert!(err.contains("interfaces/demo-lib.txt"));
    }

    #[test]
    fn resolve_interface_path_explicit_rejects_empty_path() {
        // No filesystem/CWD access on this path (empty check returns
        // first) -- no lock needed.
        let err = RustFfiProcessor::resolve_interface_path(
            "demo-lib",
            crate::manifest::InterfaceSpec::Path("   ".to_string()),
        )
        .expect_err("expected empty path error");
        assert!(err.contains("cannot be empty"));
    }

    #[test]
    fn resolve_interface_path_explicit_trims_whitespace() {
        // resolve_interface_path does `Path::new(trimmed).is_dir()`
        // relative to the process's *current working directory* --  a
        // global, per-process (not per-thread) resource. Two other tests
        // in this file (resolve_interface_path_explicit_rejects_directory_*)
        // deliberately create a real directory at this exact relative path
        // ("interfaces/demo-lib.clri") and temporarily chdir into a temp
        // root via `with_cwd` while checking for the directory-rejection
        // error. Without this same `cwd_lock`, cargo test's default
        // parallel execution can interleave this test's call with one of
        // those, making the CWD-relative "interfaces/demo-lib.clri" check
        // here see the *other* test's directory instead of a
        // non-existent path -- causing this test to intermittently and
        // non-deterministically fail with "points to a directory" even
        // though its own working directory was never touched. Reproduced
        // as exactly this failure in CI.
        let _guard = cwd_lock().lock().expect("cwd lock poisoned");
        let resolved = RustFfiProcessor::resolve_interface_path(
            "demo-lib",
            crate::manifest::InterfaceSpec::Path("  interfaces/demo-lib.clri  ".to_string()),
        )
        .expect("trimmed interface path should resolve");
        assert_eq!(resolved, "interfaces/demo-lib.clri");
    }

    #[test]
    fn resolve_interface_path_explicit_accepts_clri_extension() {
        let _guard = cwd_lock().lock().expect("cwd lock poisoned");
        let resolved = RustFfiProcessor::resolve_interface_path(
            "demo-lib",
            crate::manifest::InterfaceSpec::Path("interfaces/demo-lib.clri".to_string()),
        )
        .expect("clri extension should be accepted");
        assert_eq!(resolved, "interfaces/demo-lib.clri");
    }

    #[test]
    fn resolve_interface_path_explicit_accepts_legacy_extension() {
        let _guard = cwd_lock().lock().expect("cwd lock poisoned");
        let resolved = RustFfiProcessor::resolve_interface_path(
            "demo-lib",
            crate::manifest::InterfaceSpec::Path("interfaces/demo-lib.clorus-ffi".to_string()),
        )
        .expect("legacy extension should be accepted");
        assert_eq!(resolved, "interfaces/demo-lib.clorus-ffi");
    }

    #[test]
    fn resolve_interface_path_explicit_accepts_legacy_extension_after_trimming() {
        let _guard = cwd_lock().lock().expect("cwd lock poisoned");
        let resolved = RustFfiProcessor::resolve_interface_path(
            "demo-lib",
            crate::manifest::InterfaceSpec::Path(
                "  interfaces/demo-lib.clorus-ffi  ".to_string(),
            ),
        )
        .expect("trimmed legacy extension should be accepted");
        assert_eq!(resolved, "interfaces/demo-lib.clorus-ffi");
    }

    #[test]
    fn resolve_interface_path_disabled_returns_internal_guard_error() {
        let err = RustFfiProcessor::resolve_interface_path(
            "demo-lib",
            crate::manifest::InterfaceSpec::Disabled,
        )
        .expect_err("disabled interface spec should not be resolved directly");

        assert!(err.contains("demo-lib"));
        assert!(err.contains("interface=false"));
    }

    #[test]
    fn resolve_interface_path_explicit_rejects_directory_with_context() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_iface_dir_{}", unique));
        let iface_dir = root.join("interfaces").join("demo-lib.clri");
        std::fs::create_dir_all(&iface_dir).expect("create interface directory");

        let err = with_cwd(&root, || {
            RustFfiProcessor::resolve_interface_path(
                "demo-lib",
                crate::manifest::InterfaceSpec::Path("interfaces/demo-lib.clri".to_string()),
            )
            .expect_err("expected directory path rejection")
        });
        let _ = std::fs::remove_dir_all(root);

        assert!(err.contains("Interface path for 'demo-lib' points to a directory"));
        assert!(err.contains("interfaces/demo-lib.clri"));
    }

    #[test]
    fn resolve_interface_path_explicit_rejects_directory_after_trimming() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_iface_dir_trim_{}", unique));
        let iface_dir = root.join("interfaces").join("demo-lib.clri");
        std::fs::create_dir_all(&iface_dir).expect("create interface directory");

        let err = with_cwd(&root, || {
            RustFfiProcessor::resolve_interface_path(
                "demo-lib",
                crate::manifest::InterfaceSpec::Path("  interfaces/demo-lib.clri  ".to_string()),
            )
            .expect_err("expected directory path rejection")
        });
        let _ = std::fs::remove_dir_all(root);

        assert!(err.contains("Interface path for 'demo-lib' points to a directory"));
        assert!(err.contains("interfaces/demo-lib.clri"));
    }

    #[test]
    fn with_dependency_context_adds_prefix_when_missing() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "Interface path cannot be empty".to_string(),
        );
        assert_eq!(
            out,
            "Rust dependency 'demo-lib': Interface path cannot be empty"
        );
    }

    #[test]
    fn with_dependency_context_does_not_duplicate_prefix() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "Rust dependency 'demo-lib': already prefixed".to_string(),
        );
        assert_eq!(out, "Rust dependency 'demo-lib': already prefixed");
    }

    #[test]
    fn with_dependency_context_does_not_duplicate_existing_dependency_label() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "Rust dependency 'demo-lib' resolved from registry source /tmp/registry/demo-lib/src/lib.rs, but no FFI-compatible functions were discovered in its lib target.".to_string(),
        );
        assert_eq!(
            out,
            "Rust dependency 'demo-lib' resolved from registry source /tmp/registry/demo-lib/src/lib.rs, but no FFI-compatible functions were discovered in its lib target."
        );
    }

    #[test]
    fn with_dependency_context_does_not_duplicate_no_pub_fn_diagnostic_label() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "Rust dependency 'demo-lib' has no auto-discoverable top-level `pub fn` in /tmp/demo/src/lib.rs.".to_string(),
        );
        assert_eq!(
            out,
            "Rust dependency 'demo-lib' has no auto-discoverable top-level `pub fn` in /tmp/demo/src/lib.rs."
        );
    }

    #[test]
    fn with_dependency_context_prefixes_when_existing_label_is_for_other_dependency() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "Rust dependency 'other-lib': path not found".to_string(),
        );
        assert_eq!(
            out,
            "Rust dependency 'demo-lib': Rust dependency 'other-lib': path not found"
        );
    }

    #[test]
    fn with_dependency_context_prefixes_no_pub_fn_diagnostic_for_other_dependency() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "Rust dependency 'other-lib' has no auto-discoverable top-level `pub fn` in /tmp/other/src/lib.rs.".to_string(),
        );
        assert_eq!(
            out,
            "Rust dependency 'demo-lib': Rust dependency 'other-lib' has no auto-discoverable top-level `pub fn` in /tmp/other/src/lib.rs."
        );
    }

    #[test]
    fn with_dependency_context_trims_leading_error_whitespace() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "   path not found: missing".to_string(),
        );
        assert_eq!(out, "Rust dependency 'demo-lib': path not found: missing");
    }

    #[test]
    fn with_dependency_context_whitespace_prefixed_label_remains_idempotent() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "   Rust dependency 'demo-lib': already prefixed".to_string(),
        );
        assert_eq!(out, "Rust dependency 'demo-lib': already prefixed");
    }

    #[test]
    fn with_dependency_context_whitespace_prefixed_multiline_label_remains_idempotent() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "   Rust dependency 'demo-lib': head\n  - detail one\n  - detail two".to_string(),
        );
        assert_eq!(
            out,
            "Rust dependency 'demo-lib': head\n  - detail one\n  - detail two"
        );
    }

    #[test]
    fn with_dependency_context_whitespace_prefixed_registry_no_ffi_message_is_idempotent() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "   Rust dependency 'demo-lib' resolved from registry source /tmp/registry/demo-lib/src/lib.rs, but no FFI-compatible functions were discovered in its lib target.".to_string(),
        );
        assert_eq!(
            out,
            "Rust dependency 'demo-lib' resolved from registry source /tmp/registry/demo-lib/src/lib.rs, but no FFI-compatible functions were discovered in its lib target."
        );
    }

    #[test]
    fn with_dependency_context_whitespace_prefixed_registry_metadata_error_is_idempotent() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "   Rust dependency 'demo-lib': Failed to resolve registry dependency 'demo-lib' via cargo metadata:\nwarning: spurious network error".to_string(),
        );
        assert_eq!(
            out,
            "Rust dependency 'demo-lib': Failed to resolve registry dependency 'demo-lib' via cargo metadata:\nwarning: spurious network error"
        );
    }

    #[test]
    fn with_dependency_context_prefixes_registry_metadata_error_for_other_dependency() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "Rust dependency 'other-lib': Failed to resolve registry dependency 'other-lib' via cargo metadata:\nerror: Could not resolve host".to_string(),
        );
        assert!(out.starts_with("Rust dependency 'demo-lib': Rust dependency 'other-lib': Failed to resolve registry dependency"));
    }

    #[test]
    fn with_dependency_context_whitespace_prefixed_other_label_is_still_wrapped() {
        let out = RustFfiProcessor::with_dependency_context(
            "demo-lib",
            "   Rust dependency 'other-lib': path not found".to_string(),
        );
        assert_eq!(
            out,
            "Rust dependency 'demo-lib': Rust dependency 'other-lib': path not found"
        );
    }

    #[test]
    fn with_dependency_context_returns_prefix_when_error_is_blank() {
        let out = RustFfiProcessor::with_dependency_context("demo-lib", "   ".to_string());
        assert_eq!(out, "Rust dependency 'demo-lib':");
    }

    #[test]
    fn likely_impl_method_only_api_detects_impl_patterns() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_impl_detect_{}", unique));
        std::fs::create_dir_all(&root).expect("create temp root");
        let src = root.join("lib.rs");
        std::fs::write(
            &src,
            r#"
pub struct Foo;
impl Foo {
    pub fn new() -> Self { Foo }
}
"#,
        )
        .expect("write source");

        let detected = RustFfiProcessor::likely_impl_method_only_api(&src);
        let _ = std::fs::remove_dir_all(&root);
        assert!(detected);
    }

    #[test]
    fn generate_wrapper_lib_rs_from_interface_supports_rust_symbol_override() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_iface_wrap_{}", unique));
        std::fs::create_dir_all(root.join("src")).expect("create temp src");

        let bindings = vec![InterfaceBinding {
            exposed_name: "new_point".to_string(),
            rust_symbol: "Point::new".to_string(),
            params: vec![
                clorus_ffi_gen::ParamInfo {
                    name: "x".to_string(),
                    type_name: "f64".to_string(),
                },
                clorus_ffi_gen::ParamInfo {
                    name: "y".to_string(),
                    type_name: "f64".to_string(),
                },
            ],
            return_type: "()".to_string(),
        }];

        RustFfiProcessor::generate_wrapper_lib_rs_from_interface(&root, "demo-lib", &bindings)
            .expect("generate wrapper");

        let generated =
            std::fs::read_to_string(root.join("src/lib.rs")).expect("read generated wrapper");
        let _ = std::fs::remove_dir_all(&root);

        assert!(generated.contains("clorus_demo_lib__new_point"));
        assert!(generated.contains("Point::new"));
    }

    #[test]
    fn generate_wrapper_lib_rs_from_interface_handles_pointer_sized_ints() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_iface_wrap_ints_{}", unique));
        std::fs::create_dir_all(root.join("src")).expect("create temp src");

        let bindings = vec![
            InterfaceBinding {
                exposed_name: "take_isize".to_string(),
                rust_symbol: "take_isize".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "n".to_string(),
                    type_name: "isize".to_string(),
                }],
                return_type: "isize".to_string(),
            },
            InterfaceBinding {
                exposed_name: "take_usize".to_string(),
                rust_symbol: "take_usize".to_string(),
                params: vec![clorus_ffi_gen::ParamInfo {
                    name: "n".to_string(),
                    type_name: "usize".to_string(),
                }],
                return_type: "usize".to_string(),
            },
        ];

        RustFfiProcessor::generate_wrapper_lib_rs_from_interface(&root, "demo-lib", &bindings)
            .expect("generate wrapper");

        let generated =
            std::fs::read_to_string(root.join("src/lib.rs")).expect("read generated wrapper");
        let _ = std::fs::remove_dir_all(&root);

        // ABI carrier types
        assert!(generated.contains("fn clorus_demo_lib__take_isize(n: i64) -> i64"));
        assert!(generated.contains("fn clorus_demo_lib__take_usize(n: u64) -> u64"));
        // Rust-side conversions
        assert!(generated.contains("let n_rust = n as isize;"));
        assert!(generated.contains("let n_rust = n as usize;"));
    }

    #[test]
    fn generate_wrapper_lib_rs_uses_dependency_scoped_export_symbols() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_iface_wrap_dep_scoped_{}", unique));
        std::fs::create_dir_all(root.join("src")).expect("create temp src");

        let mut generator = FfiGenerator::new();
        generator.functions = vec![FunctionInfo {
            name: "add".to_string(),
            params: vec![
                clorus_ffi_gen::ParamInfo {
                    name: "a".to_string(),
                    type_name: "f64".to_string(),
                },
                clorus_ffi_gen::ParamInfo {
                    name: "b".to_string(),
                    type_name: "f64".to_string(),
                },
            ],
            return_type: "f64".to_string(),
        }];

        RustFfiProcessor::generate_wrapper_lib_rs(&root, "example-rust-lib", &generator)
            .expect("generate wrapper");

        let generated =
            std::fs::read_to_string(root.join("src/lib.rs")).expect("read generated wrapper");
        let _ = std::fs::remove_dir_all(&root);

        assert!(generated.contains("fn clorus_example_rust_lib__add("));
        assert!(!generated.contains("fn clorus_add("));
    }

    #[test]
    fn rust_wrapper_export_symbol_normalizes_dependency_and_function_names() {
        let symbol = RustFfiProcessor::rust_wrapper_export_symbol(
            "demo.lib-name",
            "foo-bar?",
        );
        assert_eq!(symbol, "clorus_demo_lib_name__foo_bar_");
    }

    #[test]
    fn process_dependencies_e2e_local_path_interface_extended_numeric_types() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_{}", unique));
        let dep_dir = root.join("demo-math");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "demo-math"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn id_f32(x: f32) -> f32 { x }
pub fn id_u64(x: u64) -> u64 { x }
pub fn id_usize(x: usize) -> usize { x }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("demo-math.clri"),
            r#"(interface demo-math
  (fn id-f32 [x :f32] :f32)
  (fn id-u64 [x :u64] :u64)
  (fn id-usize [x :usize] :usize)
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
demo-math = { path = "demo-math", interface = true }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "demo_math_ffi");
        let static_lib = if lib.static_lib_path.is_absolute() {
            lib.static_lib_path.clone()
        } else {
            root.join(&lib.static_lib_path)
        };
        assert!(static_lib.exists(), "expected static library at {}", static_lib.display());
        assert_eq!(lib.functions.len(), 3);
        assert_eq!(lib.functions[0].return_type, "f32");
        assert_eq!(lib.functions[1].return_type, "u64");
        assert_eq!(lib.functions[2].return_type, "usize");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_interface_narrow_integer_types() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_narrow_{}", unique));
        let dep_dir = root.join("demo-narrow");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "demo-narrow"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn id_i8(x: i8) -> i8 { x }
pub fn id_u8(x: u8) -> u8 { x }
pub fn id_i16(x: i16) -> i16 { x }
pub fn id_u16(x: u16) -> u16 { x }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("demo-narrow.clri"),
            r#"(interface demo-narrow
  (fn id-i8 [x :i8] :i8)
  (fn id-u8 [x :u8] :u8)
  (fn id-i16 [x :i16] :i16)
  (fn id-u16 [x :u16] :u16)
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
demo-narrow = { path = "demo-narrow", interface = true }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "demo_narrow_ffi");
        let static_lib = if lib.static_lib_path.is_absolute() {
            lib.static_lib_path.clone()
        } else {
            root.join(&lib.static_lib_path)
        };
        assert!(static_lib.exists(), "expected static library at {}", static_lib.display());
        assert_eq!(lib.functions.len(), 4);
        assert_eq!(lib.functions[0].return_type, "i8");
        assert_eq!(lib.functions[1].return_type, "u8");
        assert_eq!(lib.functions[2].return_type, "i16");
        assert_eq!(lib.functions[3].return_type, "u16");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_interface_bool_and_string_types() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_bool_string_{}", unique));
        let dep_dir = root.join("demo-text");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "demo-text"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn flip_bool(x: bool) -> bool { !x }
pub fn echo_string(s: String) -> String { s }
pub fn echo_str(s: &str) -> &str { s }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("demo-text.clri"),
            r#"(interface demo-text
  (fn flip-bool [x :bool] :bool)
  (fn echo-string [s :string] :string)
  (fn echo-str [s :str] :str)
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
demo-text = { path = "demo-text", interface = true }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "demo_text_ffi");
        assert_eq!(lib.functions.len(), 3);
        assert_eq!(lib.functions[0].return_type, "bool");
        assert_eq!(lib.functions[1].return_type, "String");
        assert_eq!(lib.functions[1].params[0].type_name, "String");
        assert_eq!(lib.functions[2].return_type, "&str");
        assert_eq!(lib.functions[2].params[0].type_name, "&str");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("demo_text_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src)
            .unwrap_or_else(|e| panic!("read generated wrapper {}: {}", wrapper_src.display(), e));
        assert!(
            generated.contains("let s_rust_owned = unsafe { CStr::from_ptr(s as *const c_char).to_string_lossy().to_string() };"),
            "expected :str/&str param conversion in interface wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("let s_rust = s_rust_owned.as_str();"),
            "expected :str/&str borrowed binding handoff in interface wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("let result = echo_str(s_rust);"),
            "expected :rust default symbol call for echo-str in interface wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("unsafe { CString::new(result).unwrap().into_raw() }"),
            "expected :str/&str return conversion in interface wrapper:\n{}",
            generated
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_interface_supports_const_pointer() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("clorus_rustffi_e2e_iface_const_ptr_{}", unique));
        let dep_dir = root.join("iface-const-ptr-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "iface-const-ptr-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn id_const_ptr(p: *const u8) -> *const u8 { p }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("iface-const-ptr-lib.clri"),
            r#"(interface iface-const-ptr-lib
  (fn id-const-ptr [p :*const u8] :*const u8 :rust "id_const_ptr"))
"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
iface-const-ptr-lib = { path = "iface-const-ptr-lib", interface = true }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "iface_const_ptr_lib_ffi");

        let ptr_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "id_const_ptr")
            .expect("id_const_ptr function should exist");
        assert_eq!(ptr_fn.params[0].type_name, "*const u8");
        assert_eq!(ptr_fn.return_type, "*const u8");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("iface_const_ptr_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_iface_const_ptr_lib__id_const_ptr("));
        assert!(generated.contains("let p_rust = p as *const u8;"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_interface_with_rust_symbol_override() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_override_{}", unique));
        let dep_dir = root.join("impl-only-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "impl-only-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Math;
impl Math {
    pub fn forty_two() -> u64 { 42 }
}
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("impl-only-lib.clri"),
            r#"(interface impl-only-lib
  (fn forty-two [] :u64 :rust "Math::forty_two")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
impl-only-lib = { path = "impl-only-lib", interface = true }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "impl_only_lib_ffi");
        let static_lib = if lib.static_lib_path.is_absolute() {
            lib.static_lib_path.clone()
        } else {
            root.join(&lib.static_lib_path)
        };
        assert!(static_lib.exists(), "expected static library at {}", static_lib.display());
        assert_eq!(lib.functions.len(), 1);
        assert_eq!(lib.functions[0].name, "forty_two");
        assert_eq!(lib.functions[0].return_type, "u64");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_interface_auto_missing_reports_clear_paths() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_missing_iface_{}", unique));
        let dep_dir = root.join("missing-iface-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "missing-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 1 }\n")
            .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
missing-iface-lib = { path = "missing-iface-lib", interface = true }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected interface auto-discovery failure"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'missing-iface-lib':"));
        assert!(err.contains("Interface auto-discovery failed"));
        assert!(err.contains("interfaces/missing-iface-lib.clri"));
        assert!(err.contains("interfaces/missing-iface-lib.clorus-ffi"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_interface_auto_directory_path_reports_clear_error() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_auto_interface_dir_path_{}",
            unique
        ));
        let dep_dir = root.join("auto-dir-iface-lib");
        let iface_path_dir = root.join("interfaces").join("auto-dir-iface-lib.clri");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_path_dir).expect("create auto interface directory");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "auto-dir-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 1 }\n")
            .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
auto-dir-iface-lib = { path = "auto-dir-iface-lib", interface = true }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected auto interface directory-path rejection"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'auto-dir-iface-lib':"));
        assert!(err.contains("points to a directory, not a file"));
        assert!(err.contains("interfaces/auto-dir-iface-lib.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_interface_missing_reports_path() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_missing_explicit_iface_{}", unique));
        let dep_dir = root.join("missing-explicit-iface-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "missing-explicit-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 1 }\n")
            .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
missing-explicit-iface-lib = { path = "missing-explicit-iface-lib", interface = "interfaces/not-there.clri" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected explicit interface missing failure"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'missing-explicit-iface-lib':"));
        assert!(err.contains("Interface file not found"));
        assert!(err.contains("interfaces/not-there.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_interface_directory_path_reports_clear_error() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_interface_dir_{}",
            unique
        ));
        let dep_dir = root.join("dir-iface-lib");
        let iface_dir = root.join("interfaces");
        let bad_iface_dir = iface_dir.join("dir-iface-lib.clri");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&bad_iface_dir).expect("create bad interface dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "dir-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 1 }\n")
            .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
dir-iface-lib = { path = "dir-iface-lib", interface = "interfaces/dir-iface-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected explicit interface directory-path failure"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'dir-iface-lib':"));
        assert!(err.contains("points to a directory, not a file"));
        assert!(err.contains("interfaces/dir-iface-lib.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_filters_unsupported_signatures() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_autoparse_{}", unique));
        let dep_dir = root.join("auto-parse-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "auto-parse-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn id_u64(x: u64) -> u64 { x }
pub fn id_usize(x: usize) -> usize { x }
pub fn id_f32(x: f32) -> f32 { x }
pub fn unsupported_vec(xs: Vec<u8>) -> Vec<u8> { xs }
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
auto-parse-lib = { path = "auto-parse-lib" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "auto_parse_lib_ffi");
        let static_lib = if lib.static_lib_path.is_absolute() {
            lib.static_lib_path.clone()
        } else {
            root.join(&lib.static_lib_path)
        };
        assert!(static_lib.exists(), "expected static library at {}", static_lib.display());

        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"id_u64"));
        assert!(names.contains(&"id_usize"));
        assert!(names.contains(&"id_f32"));
        assert!(!names.contains(&"unsupported_vec"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_rejects_when_no_supported_functions() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_autoparse_none_supported_{}",
            unique
        ));
        let dep_dir = root.join("auto-parse-none-supported-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "auto-parse-none-supported-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn unsupported_vec(xs: Vec<u8>) -> Vec<u8> { xs }
pub fn unsupported_ptr(p: *mut i32) -> *mut i32 { p }
pub fn unsupported_return_only() -> Vec<u8> { Vec::new() }
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
auto-parse-none-supported-lib = { path = "auto-parse-none-supported-lib" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected no-supported-functions rejection"),
            Err(e) => e,
        };

        assert!(err.contains("Rust dependency 'auto-parse-none-supported-lib'"));
        assert!(err.contains("none are FFI-compatible after signature filtering"));
        assert!(err.contains("auto-parse-none-supported-lib/src/lib.rs"));
        assert!(err.contains("unsupported param"));
        assert!(err.contains("unsupported return type"));
        assert!(err.contains("*mut i32"));
        assert!(err.contains("`*mut u8` or `*const u8`"));
        assert!(
            err.contains("interfaces/auto-parse-none-supported-lib.clri"),
            "expected interface-path hint, got: {}",
            err
        );
        assert!(
            !err.contains("Rust dependency 'auto-parse-none-supported-lib': Rust dependency 'auto-parse-none-supported-lib'"),
            "expected no duplicated dependency prefix, got: {}",
            err
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_rejects_impl_only_api() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_autoparse_impl_only_{}",
            unique
        ));
        let dep_dir = root.join("auto-parse-impl-only-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "auto-parse-impl-only-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        // Both methods are filtered out at analysis time, before signature
        // filtering even runs: `inc` takes `self` by value (consuming
        // methods are rejected -- Clorus has no ownership tracking yet to
        // prevent reuse of a moved-from handle) and `generic` has a type
        // parameter (can't be called across an extern "C" boundary without
        // picking one instantiation). So the whole crate should still have
        // nothing discoverable at all, even though `&self`/`&mut self`
        // methods with a supported signature now auto-discover in general.
        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Counter(i32);
impl Counter {
    pub fn inc(self) -> Counter { Counter(self.0 + 1) }
    pub fn generic<T>(&self, _x: T) -> i32 { self.0 }
}
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
auto-parse-impl-only-lib = { path = "auto-parse-impl-only-lib" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected impl-only API rejection"),
            Err(e) => e,
        };

        assert!(err.contains("Rust dependency 'auto-parse-impl-only-lib'"));
        assert!(err.contains("no auto-discoverable top-level `pub fn`"));
        assert!(err.contains("auto-parse-impl-only-lib/src/lib.rs"));
        assert!(err.contains("Common cause: API is primarily impl/associated methods"));
        assert!(err.contains("Recommendation: provide bridge free functions"));
        assert!(err.contains("interfaces/auto-parse-impl-only-lib.clri"));
        assert!(
            !err.contains("Rust dependency 'auto-parse-impl-only-lib': Rust dependency 'auto-parse-impl-only-lib'"),
            "expected no duplicated dependency prefix, got: {}",
            err
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_rejects_no_pub_fn_without_impl_hint() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_autoparse_no_pub_fn_{}",
            unique
        ));
        let dep_dir = root.join("auto-parse-no-pub-fn-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "auto-parse-no-pub-fn-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
const ANSWER: i32 = 42;
fn hidden_add(a: i32, b: i32) -> i32 { a + b }
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
auto-parse-no-pub-fn-lib = { path = "auto-parse-no-pub-fn-lib" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected no-pub-fn rejection"),
            Err(e) => e,
        };

        assert!(err.contains("Rust dependency 'auto-parse-no-pub-fn-lib'"));
        assert!(err.contains("no auto-discoverable top-level `pub fn`"));
        assert!(err.contains("auto-parse-no-pub-fn-lib/src/lib.rs"));
        assert!(err.contains("interfaces/auto-parse-no-pub-fn-lib.clri"));
        assert!(!err.contains("Common cause: API is primarily impl/associated methods"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_limits_unsupported_examples_to_five() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_autoparse_example_limit_{}",
            unique
        ));
        let dep_dir = root.join("auto-parse-example-limit-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "auto-parse-example-limit-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn bad0(v: Vec<u8>) -> Vec<u8> { v }
pub fn bad1(v: Vec<u8>) -> Vec<u8> { v }
pub fn bad2(v: Vec<u8>) -> Vec<u8> { v }
pub fn bad3(v: Vec<u8>) -> Vec<u8> { v }
pub fn bad4(v: Vec<u8>) -> Vec<u8> { v }
pub fn bad5(v: Vec<u8>) -> Vec<u8> { v }
pub fn bad6(v: Vec<u8>) -> Vec<u8> { v }
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
auto-parse-example-limit-lib = { path = "auto-parse-example-limit-lib" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected no-supported-functions rejection"),
            Err(e) => e,
        };

        assert!(err.contains("Unsupported signature examples:"));
        let bullet_count = err.matches("\n  - ").count();
        assert_eq!(
            bullet_count, 5,
            "expected exactly 5 unsupported-signature examples, got {}\n{}",
            bullet_count, err
        );
        assert!(err.contains("... and 2 more"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_supports_bool_string_and_pointer() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("clorus_rustffi_e2e_autoparse_mixed_{}", unique));
        let dep_dir = root.join("auto-parse-mixed-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "auto-parse-mixed-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn flip_bool(x: bool) -> bool { !x }
pub fn id_string(s: String) -> String { s }
pub fn id_borrowed_str(s: &str) -> &str { s }
pub fn id_ptr(p: *mut u8) -> *mut u8 { p }
pub fn id_const_ptr(p: *const u8) -> *const u8 { p }
pub fn unsupported_vec(xs: Vec<u8>) -> Vec<u8> { xs }
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
auto-parse-mixed-lib = { path = "auto-parse-mixed-lib" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "auto_parse_mixed_lib_ffi");

        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"flip_bool"));
        assert!(names.contains(&"id_string"));
        assert!(names.contains(&"id_borrowed_str"));
        assert!(names.contains(&"id_ptr"));
        assert!(names.contains(&"id_const_ptr"));
        assert!(!names.contains(&"unsupported_vec"));

        let id_string = lib
            .functions
            .iter()
            .find(|f| f.name == "id_string")
            .expect("id_string function should exist");
        assert_eq!(id_string.params[0].type_name, "String");
        assert_eq!(id_string.return_type, "String");

        let id_borrowed_str = lib
            .functions
            .iter()
            .find(|f| f.name == "id_borrowed_str")
            .expect("id_borrowed_str function should exist");
        assert_eq!(id_borrowed_str.params[0].type_name, "&str");
        assert_eq!(id_borrowed_str.return_type, "&str");

        let id_ptr = lib
            .functions
            .iter()
            .find(|f| f.name == "id_ptr")
            .expect("id_ptr function should exist");
        assert_eq!(id_ptr.params[0].type_name, "*mut u8");
        assert_eq!(id_ptr.return_type, "*mut u8");

        let id_const_ptr = lib
            .functions
            .iter()
            .find(|f| f.name == "id_const_ptr")
            .expect("id_const_ptr function should exist");
        assert_eq!(id_const_ptr.params[0].type_name, "*const u8");
        assert_eq!(id_const_ptr.return_type, "*const u8");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("auto_parse_mixed_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src)
            .unwrap_or_else(|e| panic!("read generated wrapper {}: {}", wrapper_src.display(), e));
        assert!(
            generated.contains(
                "let s_rust_owned = unsafe { CStr::from_ptr(s as *const c_char).to_string_lossy().to_string() };"
            ),
            "expected borrowed-str param conversion in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("let s_rust = s_rust_owned.as_str();"),
            "expected borrowed-str binding handoff in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("unsafe { CString::new(result).unwrap().into_raw() }"),
            "expected borrowed-str return conversion in generated wrapper:\n{}",
            generated
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_supports_typed_pointers_and_references() {
        // Regression coverage: idiomatic Rust APIs pass typed pointers/references
        // to named structs (not just raw *mut u8 blobs), e.g. `&mut Counter`,
        // `&Counter`, `*mut Counter`. These must auto-wrap as opaque handles, and
        // a bare reference RETURN type must stay rejected (it would dangle the
        // instant an extern "C" fn returns).
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("clorus_rustffi_e2e_autoparse_typed_ptr_{}", unique));
        let dep_dir = root.join("typed-ptr-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "typed-ptr-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Counter { pub value: i64 }
pub fn make_counter() -> *mut Counter { Box::into_raw(Box::new(Counter { value: 0 })) }
pub fn bump(c: &mut Counter) -> f64 { c.value += 1; c.value as f64 }
pub fn peek(c: &Counter) -> f64 { c.value as f64 }
pub fn dangling_ref(c: &mut Counter) -> &Counter { c }
pub fn only_bad_ptr(p: *mut i32) -> *mut i32 { p }
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
typed-ptr-lib = { path = "typed-ptr-lib" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];

        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"make_counter"));
        assert!(names.contains(&"bump"));
        assert!(names.contains(&"peek"));
        // A bare reference return type is unsound across FFI; must be filtered out.
        assert!(!names.contains(&"dangling_ref"));
        // A pointer to a primitive is not an opaque handle; must stay rejected too.
        assert!(!names.contains(&"only_bad_ptr"));

        let make_counter = lib
            .functions
            .iter()
            .find(|f| f.name == "make_counter")
            .expect("make_counter function should exist");
        assert_eq!(make_counter.return_type, "*mut Counter");

        let bump = lib
            .functions
            .iter()
            .find(|f| f.name == "bump")
            .expect("bump function should exist");
        assert_eq!(bump.params[0].type_name, "&mut Counter");

        let peek = lib
            .functions
            .iter()
            .find(|f| f.name == "peek")
            .expect("peek function should exist");
        assert_eq!(peek.params[0].type_name, "&Counter");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("typed_ptr_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src)
            .unwrap_or_else(|e| panic!("read generated wrapper {}: {}", wrapper_src.display(), e));
        assert!(
            generated.contains("unsafe { &mut *(c as *mut Counter) }"),
            "expected &mut T param deref in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("unsafe { &*(c as *const Counter) }"),
            "expected &T param deref in generated wrapper:\n{}",
            generated
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_supports_option_and_result() {
        // Regression coverage: Option<T>/Result<T,E> for pointer-shaped T
        // (String/&str/opaque pointer) auto-wrap using a null sentinel with
        // zero extra allocation. Option<i64> (primitive payload) must stay
        // rejected -- boxing primitives needs an explicit free/destructor
        // story this pass deliberately does not build. Result<T,E> as a
        // PARAMETER type must also stay rejected (no defined Clorus-side
        // representation for "this is an Err with this payload").
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("clorus_rustffi_e2e_autoparse_opt_result_{}", unique));
        let dep_dir = root.join("opt-result-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "opt-result-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Widget { pub id: i64 }
pub fn find_widget(id: i64) -> Option<*mut Widget> {
    if id == 42 { Some(Box::into_raw(Box::new(Widget { id }))) } else { None }
}
pub fn maybe_greeting(name: String) -> Option<String> {
    if name.is_empty() { None } else { Some(format!("Hello, {}!", name)) }
}
pub fn make_widget_or_fail(fail: bool) -> Result<*mut Widget, String> {
    if fail { Err("refused".to_string()) } else { Ok(Box::into_raw(Box::new(Widget { id: 7 }))) }
}
pub fn accept_maybe_id(id: Option<i64>) -> f64 {
    match id { Some(v) => v as f64, None => -1.0 }
}
pub fn accept_result(r: Result<f64, String>) -> f64 {
    match r { Ok(v) => v, Err(_) => -1.0 }
}
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
opt-result-lib = { path = "opt-result-lib" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];

        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"find_widget"));
        assert!(names.contains(&"maybe_greeting"));
        assert!(names.contains(&"make_widget_or_fail"));
        // Synthetic error-slot accessor, generated because a Result-returning
        // function is present.
        assert!(names.contains(&"take_last_error"));
        // Primitive Option/Result payloads stay rejected in this pass.
        assert!(!names.contains(&"accept_maybe_id"));
        // Result<T,E> as a PARAMETER type stays rejected (return-only).
        assert!(!names.contains(&"accept_result"));

        let find_widget = lib
            .functions
            .iter()
            .find(|f| f.name == "find_widget")
            .expect("find_widget function should exist");
        assert_eq!(find_widget.return_type, "Option<*mut Widget>");

        let make_widget_or_fail = lib
            .functions
            .iter()
            .find(|f| f.name == "make_widget_or_fail")
            .expect("make_widget_or_fail function should exist");
        assert_eq!(
            make_widget_or_fail.return_type,
            "Result<*mut Widget, String>"
        );

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("opt_result_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src)
            .unwrap_or_else(|e| panic!("read generated wrapper {}: {}", wrapper_src.display(), e));
        assert!(
            generated.contains("thread_local!"),
            "expected an error-slot thread_local in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("fn clorus_opt_result_lib__take_last_error() -> *mut c_char"),
            "expected a take_last_error accessor in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("Some(v) =>") && generated.contains("None => std::ptr::null_mut()"),
            "expected Option<T> match arms in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("Ok(v) =>") && generated.contains("__clorus_ffi_set_last_error"),
            "expected Result<T,E> match arms in generated wrapper:\n{}",
            generated
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_supports_impl_methods() {
        // Regression coverage: instance methods (&self/&mut self) and
        // associated functions inside `impl TypeName { ... }` blocks now
        // auto-discover, using `TypeName::method_name` as the function's
        // name -- itself a valid Rust UFCS call expression, so wrapper
        // generation needs no special-casing beyond the analyzer producing
        // the receiver as an ordinary "&TypeName"/"&mut TypeName" parameter.
        //
        // Also verifies the deliberate rejections: by-value `self`
        // (consuming methods -- no ownership tracking to prevent reuse of a
        // moved-from handle yet) and generic methods (no single
        // monomorphization to pick across an extern "C" boundary) must be
        // cleanly excluded, not miscompiled.
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("clorus_rustffi_e2e_autoparse_methods_{}", unique));
        let dep_dir = root.join("method-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "method-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Counter { value: i64 }
impl Counter {
    pub fn new(start: i64) -> *mut Counter {
        Box::into_raw(Box::new(Counter { value: start }))
    }
    pub fn bump(&mut self) -> f64 { self.value += 1; self.value as f64 }
    pub fn peek(&self) -> f64 { self.value as f64 }
    pub fn consuming(self) -> f64 { self.value as f64 }
    pub fn generic<T>(&self, _x: T) -> f64 { self.value as f64 }
}
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
method-lib = { path = "method-lib" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];

        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"Counter::new"));
        assert!(names.contains(&"Counter::bump"));
        assert!(names.contains(&"Counter::peek"));
        assert!(!names.contains(&"Counter::consuming"));
        assert!(!names.contains(&"Counter::generic"));

        let bump = lib
            .functions
            .iter()
            .find(|f| f.name == "Counter::bump")
            .expect("Counter::bump should exist");
        assert_eq!(bump.params[0].type_name, "&mut Counter");

        let peek = lib
            .functions
            .iter()
            .find(|f| f.name == "Counter::peek")
            .expect("Counter::peek should exist");
        assert_eq!(peek.params[0].type_name, "&Counter");

        let new_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "Counter::new")
            .expect("Counter::new should exist");
        assert!(new_fn.params.iter().all(|p| p.name != "self_recv"));

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("method_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src)
            .unwrap_or_else(|e| panic!("read generated wrapper {}: {}", wrapper_src.display(), e));
        assert!(
            generated.contains("let result = Counter::new(start_rust);"),
            "expected associated-function UFCS call in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains(
                "let self_recv_rust: &mut Counter = unsafe { &mut *(self_recv as *mut Counter) };"
            ),
            "expected &mut self receiver deref in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("let result = Counter::bump(self_recv_rust);"),
            "expected instance-method UFCS call in generated wrapper:\n{}",
            generated
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_generates_dependency_scoped_symbols() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_autoparse_scoped_symbols_{}",
            unique
        ));
        let dep_dir = root.join("scoped-symbol-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "scoped-symbol-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn add(a: f64, b: f64) -> f64 { a + b }
pub fn multiply(a: f64, b: f64) -> f64 { a * b }
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
scoped-symbol-lib = { path = "scoped-symbol-lib" }
"#,
        )
        .expect("parse manifest");

        let _processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("scoped_symbol_lib_ffi")
            .join("src")
            .join("lib.rs");
        assert!(
            wrapper_src.exists(),
            "wrapper source should exist at {}",
            wrapper_src.display()
        );
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_scoped_symbol_lib__add("));
        assert!(generated.contains("fn clorus_scoped_symbol_lib__multiply("));
        assert!(!generated.contains("fn clorus_add("));
        assert!(!generated.contains("fn clorus_multiply("));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_interface_generates_dependency_scoped_symbols() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_iface_scoped_symbols_{}",
            unique
        ));
        let dep_dir = root.join("iface-scoped-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "iface-scoped-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn add(a: f64, b: f64) -> f64 { a + b }
pub fn multiply(a: f64, b: f64) -> f64 { a * b }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("iface-scoped-lib.clri"),
            r#"(interface iface-scoped-lib
  (fn add [a :f64 b :f64] :f64)
  (fn multiply [a :f64 b :f64] :f64))
"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
iface-scoped-lib = { path = "iface-scoped-lib", interface = true }
"#,
        )
        .expect("parse manifest");

        let _processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("iface_scoped_lib_ffi")
            .join("src")
            .join("lib.rs");
        assert!(
            wrapper_src.exists(),
            "wrapper source should exist at {}",
            wrapper_src.display()
        );
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_iface_scoped_lib__add("));
        assert!(generated.contains("fn clorus_iface_scoped_lib__multiply("));
        assert!(!generated.contains("fn clorus_add("));
        assert!(!generated.contains("fn clorus_multiply("));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_interface_with_rust_override_generates_scoped_symbols() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_iface_override_scoped_symbols_{}",
            unique
        ));
        let dep_dir = root.join("iface-override-scoped-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "iface-override-scoped-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Math;
impl Math {
    pub fn add(a: f64, b: f64) -> f64 { a + b }
}
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("iface-override-scoped-lib.clri"),
            r#"(interface iface-override-scoped-lib
  (fn add [a :f64 b :f64] :f64 :rust "Math::add"))
"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
iface-override-scoped-lib = { path = "iface-override-scoped-lib", interface = true }
"#,
        )
        .expect("parse manifest");

        let _processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("iface_override_scoped_lib_ffi")
            .join("src")
            .join("lib.rs");
        assert!(
            wrapper_src.exists(),
            "wrapper source should exist at {}",
            wrapper_src.display()
        );
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_iface_override_scoped_lib__add("));
        assert!(generated.contains("Math::add"));
        assert!(!generated.contains("fn clorus_add("));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_interface_false_uses_auto_parse_flow() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("clorus_rustffi_e2e_interface_false_{}", unique));
        let dep_dir = root.join("iface-false-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interface dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "iface-false-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn plus_one(x: i32) -> i32 { x + 1 }
"#,
        )
        .expect("write dep lib");

        // If `interface = false` were ignored, this interface would be auto-loaded and wrapper
        // compilation would fail because `missing_fn` does not exist in the Rust dependency.
        std::fs::write(
            iface_dir.join("iface-false-lib.clri"),
            r#"(interface iface-false-lib
  (fn missing-fn [x :i32] :i32 :rust "missing_fn")
)"#,
        )
        .expect("write interface file");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
iface-false-lib = { path = "iface-false-lib", interface = false }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "iface_false_lib_ffi");
        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"plus_one"));
        assert!(!names.contains(&"missing_fn"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_parse_rejects_unsupported_pointer_signatures() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("clorus_rustffi_e2e_autoparse_bad_ptr_{}", unique));
        let dep_dir = root.join("auto-parse-bad-ptr-lib");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "auto-parse-bad-ptr-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn only_bad_ptr(p: *mut i32) -> *mut i32 { p }
"#,
        )
        .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
auto-parse-bad-ptr-lib = { path = "auto-parse-bad-ptr-lib" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false)
        {
            Ok(_) => panic!("expected unsupported pointer signature rejection"),
            Err(e) => e,
        });
        assert!(err.contains("Rust dependency 'auto-parse-bad-ptr-lib'"));
        assert!(
            err.contains("none are FFI-compatible after signature filtering"),
            "expected unsupported-signature filtering failure, got: {}",
            err
        );
        assert!(err.contains("auto-parse-bad-ptr-lib/src/lib.rs"));
        assert!(
            err.contains("unsupported param `p` type `*mut i32`"),
            "expected concrete unsupported pointer signature detail, got: {}",
            err
        );
        assert!(
            err.contains("supports raw pointers only as `*mut u8` or `*const u8`"),
            "expected pointer support hint, got: {}",
            err
        );
        assert!(
            err.contains("interfaces/auto-parse-bad-ptr-lib.clri"),
            "expected interface-path hint, got: {}",
            err
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_explicit_legacy_interface_path() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_legacy_iface_{}", unique));
        let dep_dir = root.join("legacy-iface-lib");
        let custom_iface_dir = root.join("custom-ifaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&custom_iface_dir).expect("create custom interface dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "legacy-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn ping() -> i32 { 7 }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            custom_iface_dir.join("legacy-iface-lib.clorus-ffi"),
            r#"(interface legacy-iface-lib
  (fn ping [] :i32)
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
legacy-iface-lib = { path = "legacy-iface-lib", interface = "custom-ifaces/legacy-iface-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "legacy_iface_lib_ffi");
        let static_lib = if lib.static_lib_path.is_absolute() {
            lib.static_lib_path.clone()
        } else {
            root.join(&lib.static_lib_path)
        };
        assert!(static_lib.exists(), "expected static library at {}", static_lib.display());
        assert_eq!(lib.functions.len(), 1);
        assert_eq!(lib.functions[0].name, "ping");
        assert_eq!(lib.functions[0].return_type, "i32");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_legacy_interface_with_rust_symbol_override() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_legacy_override_{}",
            unique
        ));
        let dep_dir = root.join("legacy-override-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "legacy-override-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Math;
impl Math {
    pub fn answer() -> u64 { 42 }
}
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("legacy-override-lib.clorus-ffi"),
            r#"(interface legacy-override-lib
  (fn forty-two [] :u64 :rust "Math::answer")
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
legacy-override-lib = { path = "legacy-override-lib", interface = "interfaces/legacy-override-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "legacy_override_lib_ffi");
        assert_eq!(lib.functions.len(), 1);
        assert_eq!(lib.functions[0].name, "forty_two");
        assert_eq!(lib.functions[0].return_type, "u64");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_legacy_interface_supports_split_pointer_syntax() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_legacy_ptr_{}",
            unique
        ));
        let dep_dir = root.join("legacy-ptr-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "legacy-ptr-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn id_const_ptr(p: *const u8) -> *const u8 { p }
pub fn id_mut_ptr(p: *mut u8) -> *mut u8 { p }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("legacy-ptr-lib.clorus-ffi"),
            r#"(interface legacy-ptr-lib
  (fn id-const-ptr [p :*const u8] :*const u8 :rust "id_const_ptr")
  (fn id-mut-ptr [p :*mut u8] :*mut u8 :rust "id_mut_ptr")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
legacy-ptr-lib = { path = "legacy-ptr-lib", interface = "interfaces/legacy-ptr-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false).expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "legacy_ptr_lib_ffi");
        assert_eq!(lib.functions.len(), 2);

        let const_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "id_const_ptr")
            .expect("id_const_ptr function should exist");
        assert_eq!(const_fn.params[0].type_name, "*const u8");
        assert_eq!(const_fn.return_type, "*const u8");

        let mut_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "id_mut_ptr")
            .expect("id_mut_ptr function should exist");
        assert_eq!(mut_fn.params[0].type_name, "*mut u8");
        assert_eq!(mut_fn.return_type, "*mut u8");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("legacy_ptr_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_legacy_ptr_lib__id_const_ptr("));
        assert!(generated.contains("fn clorus_legacy_ptr_lib__id_mut_ptr("));
        assert!(generated.contains("let p_rust = p as *const u8;"));
        assert!(generated.contains("let p_rust = p;"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_legacy_interface_supports_compact_pointer_syntax() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_legacy_compact_ptr_{}",
            unique
        ));
        let dep_dir = root.join("legacy-compact-ptr-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "legacy-compact-ptr-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn id_const_ptr(p: *const u8) -> *const u8 { p }
pub fn id_mut_ptr(p: *mut u8) -> *mut u8 { p }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("legacy-compact-ptr-lib.clorus-ffi"),
            r#"(interface legacy-compact-ptr-lib
  (fn id-const-ptr [p :*const-u8] :*const-u8 :rust "id_const_ptr")
  (fn id-mut-ptr [p :*mut-u8] :*mut-u8 :rust "id_mut_ptr")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
legacy-compact-ptr-lib = { path = "legacy-compact-ptr-lib", interface = "interfaces/legacy-compact-ptr-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false).expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "legacy_compact_ptr_lib_ffi");
        assert_eq!(lib.functions.len(), 2);

        let const_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "id_const_ptr")
            .expect("id_const_ptr function should exist");
        assert_eq!(const_fn.params[0].type_name, "*const u8");
        assert_eq!(const_fn.return_type, "*const u8");

        let mut_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "id_mut_ptr")
            .expect("id_mut_ptr function should exist");
        assert_eq!(mut_fn.params[0].type_name, "*mut u8");
        assert_eq!(mut_fn.return_type, "*mut u8");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("legacy_compact_ptr_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_legacy_compact_ptr_lib__id_const_ptr("));
        assert!(generated.contains("fn clorus_legacy_compact_ptr_lib__id_mut_ptr("));
        assert!(generated.contains("let p_rust = p as *const u8;"));
        assert!(generated.contains("let p_rust = p;"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_legacy_interface_supports_str_keyword() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_legacy_str_{}",
            unique
        ));
        let dep_dir = root.join("legacy-str-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "legacy-str-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn echo_str(s: &str) -> &str { s }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("legacy-str-lib.clorus-ffi"),
            r#"(interface legacy-str-lib
  (fn echo-str [s :str] :str :rust "echo_str")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
legacy-str-lib = { path = "legacy-str-lib", interface = "interfaces/legacy-str-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false).expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        let f = lib
            .functions
            .iter()
            .find(|f| f.name == "echo_str")
            .expect("echo_str function should exist");
        assert_eq!(f.params[0].type_name, "&str");
        assert_eq!(f.return_type, "&str");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("legacy_str_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("let s_rust_owned = unsafe { CStr::from_ptr(s as *const c_char).to_string_lossy().to_string() };"));
        assert!(generated.contains("let s_rust = s_rust_owned.as_str();"));
        assert!(generated.contains("let result = echo_str(s_rust);"));
        assert!(generated.contains("unsafe { CString::new(result).unwrap().into_raw() }"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_legacy_supports_string_and_str_keywords_distinctly() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_legacy_string_and_str_{}",
            unique
        ));
        let dep_dir = root.join("explicit-legacy-string-str-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "explicit-legacy-string-str-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn echo_string(s: String) -> String { s }
pub fn echo_str(s: &str) -> &str { s }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("explicit-legacy-string-str-lib.clorus-ffi"),
            r#"(interface explicit-legacy-string-str-lib
  (fn echo-string [s :string] :string :rust "echo_string")
  (fn echo-str [s :str] :str :rust "echo_str")
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
explicit-legacy-string-str-lib = { path = "explicit-legacy-string-str-lib", interface = "interfaces/explicit-legacy-string-str-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        let echo_string = lib
            .functions
            .iter()
            .find(|f| f.name == "echo_string")
            .expect("echo_string function should exist");
        assert_eq!(echo_string.params[0].type_name, "String");
        assert_eq!(echo_string.return_type, "String");

        let echo_str = lib
            .functions
            .iter()
            .find(|f| f.name == "echo_str")
            .expect("echo_str function should exist");
        assert_eq!(echo_str.params[0].type_name, "&str");
        assert_eq!(echo_str.return_type, "&str");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("explicit_legacy_string_str_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(
            generated.contains("let result = echo_string(s_rust);"),
            "expected :string wrapper callsite in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("let s_rust = s_rust_owned.as_str();"),
            "expected :str borrowed handoff in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("let result = echo_str(s_rust);"),
            "expected :str wrapper callsite in generated wrapper:\n{}",
            generated
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_legacy_str_with_rust_symbol_override() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_legacy_str_override_{}",
            unique
        ));
        let dep_dir = root.join("legacy-str-override-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "legacy-str-override-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn greet_impl(s: &str) -> &str { s }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("legacy-str-override-lib.clorus-ffi"),
            r#"(interface legacy-str-override-lib
  (fn greet [s :str] :str :rust "greet_impl")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
legacy-str-override-lib = { path = "legacy-str-override-lib", interface = "interfaces/legacy-str-override-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false).expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "legacy_str_override_lib_ffi");
        let f = lib
            .functions
            .iter()
            .find(|f| f.name == "greet")
            .expect("greet function should exist");
        assert_eq!(f.params[0].type_name, "&str");
        assert_eq!(f.return_type, "&str");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("legacy_str_override_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("let s_rust_owned = unsafe { CStr::from_ptr(s as *const c_char).to_string_lossy().to_string() };"));
        assert!(generated.contains("let s_rust = s_rust_owned.as_str();"));
        assert!(generated.contains("let result = greet_impl(s_rust);"));
        assert!(generated.contains("fn clorus_legacy_str_override_lib__greet("));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_legacy_interface_generates_scoped_symbols() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_legacy_iface_scoped_symbols_{}",
            unique
        ));
        let dep_dir = root.join("legacy-scoped-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "legacy-scoped-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn add(a: f64, b: f64) -> f64 { a + b }
pub fn multiply(a: f64, b: f64) -> f64 { a * b }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("legacy-scoped-lib.clorus-ffi"),
            r#"(interface legacy-scoped-lib
  (fn add [a :f64 b :f64] :f64)
  (fn multiply [a :f64 b :f64] :f64))
"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
legacy-scoped-lib = { path = "legacy-scoped-lib", interface = "interfaces/legacy-scoped-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let _processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("legacy_scoped_lib_ffi")
            .join("src")
            .join("lib.rs");
        assert!(
            wrapper_src.exists(),
            "wrapper source should exist at {}",
            wrapper_src.display()
        );
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_legacy_scoped_lib__add("));
        assert!(generated.contains("fn clorus_legacy_scoped_lib__multiply("));
        assert!(!generated.contains("fn clorus_add("));
        assert!(!generated.contains("fn clorus_multiply("));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_explicit_clri_interface_path() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_explicit_clri_{}", unique));
        let dep_dir = root.join("explicit-clri-lib");
        let custom_iface_dir = root.join("custom-ifaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&custom_iface_dir).expect("create custom interface dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "explicit-clri-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn ping() -> i32 { 13 }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            custom_iface_dir.join("explicit-clri-lib.clri"),
            r#"(interface explicit-clri-lib
  (fn ping [] :i32)
)"#,
        )
        .expect("write clri interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
explicit-clri-lib = { path = "explicit-clri-lib", interface = "custom-ifaces/explicit-clri-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "explicit_clri_lib_ffi");
        let static_lib = if lib.static_lib_path.is_absolute() {
            lib.static_lib_path.clone()
        } else {
            root.join(&lib.static_lib_path)
        };
        assert!(static_lib.exists(), "expected static library at {}", static_lib.display());
        assert_eq!(lib.functions.len(), 1);
        assert_eq!(lib.functions[0].name, "ping");
        assert_eq!(lib.functions[0].return_type, "i32");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_clri_supports_str_keyword() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_clri_str_{}",
            unique
        ));
        let dep_dir = root.join("explicit-clri-str-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "explicit-clri-str-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn echo_str(s: &str) -> &str { s }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("explicit-clri-str-lib.clri"),
            r#"(interface explicit-clri-str-lib
  (fn echo-str [s :str] :str :rust "echo_str")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
explicit-clri-str-lib = { path = "explicit-clri-str-lib", interface = "interfaces/explicit-clri-str-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        let f = lib
            .functions
            .iter()
            .find(|f| f.name == "echo_str")
            .expect("echo_str function should exist");
        assert_eq!(f.params[0].type_name, "&str");
        assert_eq!(f.return_type, "&str");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("explicit_clri_str_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("let s_rust_owned = unsafe { CStr::from_ptr(s as *const c_char).to_string_lossy().to_string() };"));
        assert!(generated.contains("let s_rust = s_rust_owned.as_str();"));
        assert!(generated.contains("let result = echo_str(s_rust);"));
        assert!(generated.contains("unsafe { CString::new(result).unwrap().into_raw() }"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_clri_supports_string_and_str_keywords_distinctly() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_clri_string_and_str_{}",
            unique
        ));
        let dep_dir = root.join("explicit-clri-string-str-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "explicit-clri-string-str-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn echo_string(s: String) -> String { s }
pub fn echo_str(s: &str) -> &str { s }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("explicit-clri-string-str-lib.clri"),
            r#"(interface explicit-clri-string-str-lib
  (fn echo-string [s :string] :string :rust "echo_string")
  (fn echo-str [s :str] :str :rust "echo_str")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
explicit-clri-string-str-lib = { path = "explicit-clri-string-str-lib", interface = "interfaces/explicit-clri-string-str-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        let echo_string = lib
            .functions
            .iter()
            .find(|f| f.name == "echo_string")
            .expect("echo_string function should exist");
        assert_eq!(echo_string.params[0].type_name, "String");
        assert_eq!(echo_string.return_type, "String");

        let echo_str = lib
            .functions
            .iter()
            .find(|f| f.name == "echo_str")
            .expect("echo_str function should exist");
        assert_eq!(echo_str.params[0].type_name, "&str");
        assert_eq!(echo_str.return_type, "&str");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("explicit_clri_string_str_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(
            generated.contains("let result = echo_string(s_rust);"),
            "expected :string wrapper callsite in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("let s_rust = s_rust_owned.as_str();"),
            "expected :str borrowed handoff in generated wrapper:\n{}",
            generated
        );
        assert!(
            generated.contains("let result = echo_str(s_rust);"),
            "expected :str wrapper callsite in generated wrapper:\n{}",
            generated
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_interface_path_trims_whitespace() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("clorus_rustffi_e2e_explicit_iface_trim_{}", unique));
        let dep_dir = root.join("trimmed-iface-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "trimmed-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 99 }\n")
            .expect("write dep lib");

        std::fs::write(
            iface_dir.join("trimmed-iface-lib.clri"),
            r#"(interface trimmed-iface-lib
  (fn ping [] :i32)
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
trimmed-iface-lib = { path = "trimmed-iface-lib", interface = "   interfaces/trimmed-iface-lib.clri   " }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "trimmed_iface_lib_ffi");
        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"ping"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_legacy_interface_path_trims_whitespace() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_legacy_iface_trim_{}",
            unique
        ));
        let dep_dir = root.join("trimmed-legacy-iface-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "trimmed-legacy-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 99 }\n")
            .expect("write dep lib");

        std::fs::write(
            iface_dir.join("trimmed-legacy-iface-lib.clorus-ffi"),
            r#"(interface trimmed-legacy-iface-lib
  (fn ping [] :i32)
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
trimmed-legacy-iface-lib = { path = "trimmed-legacy-iface-lib", interface = "   interfaces/trimmed-legacy-iface-lib.clorus-ffi   " }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "trimmed_legacy_iface_lib_ffi");
        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"ping"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_trimmed_legacy_interface_with_rust_symbol_override() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_trimmed_legacy_override_{}",
            unique
        ));
        let dep_dir = root.join("trimmed-legacy-override-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "trimmed-legacy-override-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Math;
impl Math {
    pub fn answer() -> u64 { 42 }
}
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("trimmed-legacy-override-lib.clorus-ffi"),
            r#"(interface trimmed-legacy-override-lib
  (fn answer [] :u64 :rust "Math::answer")
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
trimmed-legacy-override-lib = { path = "trimmed-legacy-override-lib", interface = "  interfaces/trimmed-legacy-override-lib.clorus-ffi  " }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "trimmed_legacy_override_lib_ffi");
        let answer_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "answer")
            .expect("answer function should exist");
        assert_eq!(answer_fn.return_type, "u64");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("trimmed_legacy_override_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(
            generated.contains("let result = Math::answer();"),
            "expected trimmed legacy interface :rust override callsite in generated wrapper:\n{}",
            generated
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_trimmed_clri_interface_with_rust_symbol_override() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_trimmed_clri_override_{}",
            unique
        ));
        let dep_dir = root.join("trimmed-clri-override-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "trimmed-clri-override-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Math;
impl Math {
    pub fn answer() -> u64 { 42 }
}
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("trimmed-clri-override-lib.clri"),
            r#"(interface trimmed-clri-override-lib
  (fn answer [] :u64 :rust "Math::answer")
)"#,
        )
        .expect("write clri interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
trimmed-clri-override-lib = { path = "trimmed-clri-override-lib", interface = "  interfaces/trimmed-clri-override-lib.clri  " }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "trimmed_clri_override_lib_ffi");
        let answer_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "answer")
            .expect("answer function should exist");
        assert_eq!(answer_fn.return_type, "u64");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("trimmed_clri_override_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(
            generated.contains("let result = Math::answer();"),
            "expected trimmed clri interface :rust override callsite in generated wrapper:\n{}",
            generated
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_clri_with_rust_symbol_override() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_explicit_clri_override_{}", unique));
        let dep_dir = root.join("explicit-override-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "explicit-override-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Math;
impl Math {
    pub fn answer() -> u64 { 42 }
}
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("explicit-override-lib.clri"),
            r#"(interface explicit-override-lib
  (fn forty-two [] :u64 :rust "Math::answer")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
explicit-override-lib = { path = "explicit-override-lib", interface = "interfaces/explicit-override-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "explicit_override_lib_ffi");
        assert_eq!(lib.functions.len(), 1);
        assert_eq!(lib.functions[0].name, "forty_two");
        assert_eq!(lib.functions[0].return_type, "u64");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_clri_str_with_rust_symbol_override() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_clri_str_override_{}",
            unique
        ));
        let dep_dir = root.join("explicit-str-override-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "explicit-str-override-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn greet_impl(s: &str) -> &str { s }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("explicit-str-override-lib.clri"),
            r#"(interface explicit-str-override-lib
  (fn greet [s :str] :str :rust "greet_impl")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
explicit-str-override-lib = { path = "explicit-str-override-lib", interface = "interfaces/explicit-str-override-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "explicit_str_override_lib_ffi");
        let f = lib
            .functions
            .iter()
            .find(|f| f.name == "greet")
            .expect("greet function should exist");
        assert_eq!(f.params[0].type_name, "&str");
        assert_eq!(f.return_type, "&str");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("explicit_str_override_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("let s_rust_owned = unsafe { CStr::from_ptr(s as *const c_char).to_string_lossy().to_string() };"));
        assert!(generated.contains("let s_rust = s_rust_owned.as_str();"));
        assert!(generated.contains("let result = greet_impl(s_rust);"));
        assert!(generated.contains("fn clorus_explicit_str_override_lib__greet("));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_clri_supports_split_pointer_syntax() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("clorus_rustffi_e2e_explicit_clri_ptr_{}", unique));
        let dep_dir = root.join("explicit-ptr-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "explicit-ptr-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn id_const_ptr(p: *const u8) -> *const u8 { p }
pub fn id_mut_ptr(p: *mut u8) -> *mut u8 { p }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("explicit-ptr-lib.clri"),
            r#"(interface explicit-ptr-lib
  (fn id-const-ptr [p :*const u8] :*const u8 :rust "id_const_ptr")
  (fn id-mut-ptr [p :*mut u8] :*mut u8 :rust "id_mut_ptr")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
explicit-ptr-lib = { path = "explicit-ptr-lib", interface = "interfaces/explicit-ptr-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false).expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "explicit_ptr_lib_ffi");
        assert_eq!(lib.functions.len(), 2);

        let const_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "id_const_ptr")
            .expect("id_const_ptr function should exist");
        assert_eq!(const_fn.params[0].type_name, "*const u8");
        assert_eq!(const_fn.return_type, "*const u8");

        let mut_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "id_mut_ptr")
            .expect("id_mut_ptr function should exist");
        assert_eq!(mut_fn.params[0].type_name, "*mut u8");
        assert_eq!(mut_fn.return_type, "*mut u8");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("explicit_ptr_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_explicit_ptr_lib__id_const_ptr("));
        assert!(generated.contains("fn clorus_explicit_ptr_lib__id_mut_ptr("));
        assert!(generated.contains("let p_rust = p as *const u8;"));
        assert!(generated.contains("let p_rust = p;"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_explicit_clri_supports_compact_pointer_syntax() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_explicit_clri_compact_ptr_{}",
            unique
        ));
        let dep_dir = root.join("explicit-compact-ptr-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "explicit-compact-ptr-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn id_const_ptr(p: *const u8) -> *const u8 { p }
pub fn id_mut_ptr(p: *mut u8) -> *mut u8 { p }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("explicit-compact-ptr-lib.clri"),
            r#"(interface explicit-compact-ptr-lib
  (fn id-const-ptr [p :*const-u8] :*const-u8 :rust "id_const_ptr")
  (fn id-mut-ptr [p :*mut-u8] :*mut-u8 :rust "id_mut_ptr")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
explicit-compact-ptr-lib = { path = "explicit-compact-ptr-lib", interface = "interfaces/explicit-compact-ptr-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "explicit_compact_ptr_lib_ffi");
        assert_eq!(lib.functions.len(), 2);

        let const_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "id_const_ptr")
            .expect("id_const_ptr function should exist");
        assert_eq!(const_fn.params[0].type_name, "*const u8");
        assert_eq!(const_fn.return_type, "*const u8");

        let mut_fn = lib
            .functions
            .iter()
            .find(|f| f.name == "id_mut_ptr")
            .expect("id_mut_ptr function should exist");
        assert_eq!(mut_fn.params[0].type_name, "*mut u8");
        assert_eq!(mut_fn.return_type, "*mut u8");

        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("explicit_compact_ptr_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_explicit_compact_ptr_lib__id_const_ptr("));
        assert!(generated.contains("fn clorus_explicit_compact_ptr_lib__id_mut_ptr("));
        assert!(generated.contains("let p_rust = p as *const u8;"));
        assert!(generated.contains("let p_rust = p;"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_empty_rust_symbol_override() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_empty_rust_symbol_{}",
            unique
        ));
        let dep_dir = root.join("invalid-override-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "invalid-override-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn answer() -> u64 { 42 }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("invalid-override-lib.clri"),
            r#"(interface invalid-override-lib
  (fn forty-two [] :u64 :rust "   ")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
invalid-override-lib = { path = "invalid-override-lib", interface = "interfaces/invalid-override-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected invalid rust symbol override error"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'invalid-override-lib':"));
        assert!(err.contains("Invalid :rust override for function 'forty-two'"));
        assert!(err.contains("interfaces/invalid-override-lib.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_duplicate_normalized_interface_names() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_dup_iface_names_{}",
            unique
        ));
        let dep_dir = root.join("dup-iface-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "dup-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn foo_bar() -> u64 { 1 }
pub fn foo_bar_alt() -> u64 { 2 }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("dup-iface-lib.clri"),
            r#"(interface dup-iface-lib
  (fn foo-bar [] :u64 :rust "foo_bar")
  (fn foo_bar [] :u64 :rust "foo_bar_alt")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
dup-iface-lib = { path = "dup-iface-lib", interface = "interfaces/dup-iface-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected duplicate normalized function-name error"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'dup-iface-lib':"));
        assert!(err.contains(
            "defines duplicate exported function name 'foo_bar' after normalization"
        ));
        assert!(err.contains("interfaces/dup-iface-lib.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_invalid_normalized_export_symbol() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_invalid_export_symbol_{}",
            unique
        ));
        let dep_dir = root.join("invalid-export-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "invalid-export-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn answer() -> u64 { 42 }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("invalid-export-lib.clri"),
            r#"(interface invalid-export-lib
  (fn answer? [] :u64 :rust "answer")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
invalid-export-lib = { path = "invalid-export-lib", interface = "interfaces/invalid-export-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected invalid normalized export symbol error"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'invalid-export-lib':"));
        assert!(err.contains("normalizes to invalid export symbol 'answer?'"));
        assert!(err.contains("interfaces/invalid-export-lib.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_empty_interface_definition() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_empty_interface_definition_{}",
            unique
        ));
        let dep_dir = root.join("empty-iface-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "empty-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn answer() -> u64 { 42 }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("empty-iface-lib.clri"),
            r#"(interface empty-iface-lib)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
empty-iface-lib = { path = "empty-iface-lib", interface = "interfaces/empty-iface-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected empty interface rejection"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'empty-iface-lib':"));
        assert!(err.contains("contains no function definitions"));
        assert!(err.contains("interfaces/empty-iface-lib.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_invalid_rust_symbol_override_path() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_invalid_rust_symbol_path_{}",
            unique
        ));
        let dep_dir = root.join("invalid-rust-symbol-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "invalid-rust-symbol-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub struct Math;
impl Math {
    pub fn answer() -> u64 { 42 }
}
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("invalid-rust-symbol-lib.clri"),
            r#"(interface invalid-rust-symbol-lib
  (fn forty-two [] :u64 :rust "Math::")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
invalid-rust-symbol-lib = { path = "invalid-rust-symbol-lib", interface = "interfaces/invalid-rust-symbol-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected invalid rust symbol override path rejection"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'invalid-rust-symbol-lib':"));
        assert!(err.contains("is not a valid Rust path symbol"));
        assert!(err.contains("Math::"));
        assert!(err.contains("interfaces/invalid-rust-symbol-lib.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_unsupported_interface_types() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_unsupported_interface_types_{}",
            unique
        ));
        let dep_dir = root.join("unsupported-types-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "unsupported-types-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn bytes_len(v: Vec<u8>) -> usize { v.len() }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("unsupported-types-lib.clri"),
            r#"(interface unsupported-types-lib
  (fn bytes-len [v :Vec<u8>] :usize :rust "bytes_len")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
unsupported-types-lib = { path = "unsupported-types-lib", interface = "interfaces/unsupported-types-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected unsupported interface type rejection"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'unsupported-types-lib':"));
        assert!(err.contains("unsupported param type 'Vec<u8>'"));
        assert!(err.contains("interfaces/unsupported-types-lib.clri"));
        assert!(
            err.contains("Supported types:") && err.contains("String,&str"),
            "expected supported-type list to include borrowed string support, got: {}",
            err
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_unsupported_interface_return_type() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_unsupported_interface_return_type_{}",
            unique
        ));
        let dep_dir = root.join("unsupported-return-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "unsupported-return-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn make_bytes() -> Vec<u8> { vec![1, 2, 3] }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("unsupported-return-lib.clri"),
            r#"(interface unsupported-return-lib
  (fn make-bytes [] :Vec<u8> :rust "make_bytes")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
unsupported-return-lib = { path = "unsupported-return-lib", interface = "interfaces/unsupported-return-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let result = with_cwd(&root, || RustFfiProcessor::process_dependencies(&manifest, false));
        let err = match result {
            Ok(_) => panic!("expected unsupported interface return type rejection"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'unsupported-return-lib':"));
        assert!(err.contains("unsupported return type 'Vec<u8>'"));
        assert!(err.contains("interfaces/unsupported-return-lib.clri"));
        assert!(
            err.contains("Supported types:") && err.contains("String,&str"),
            "expected supported-type list to include borrowed string support, got: {}",
            err
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_unsupported_interface_pointer_type() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_unsupported_interface_pointer_type_{}",
            unique
        ));
        let dep_dir = root.join("unsupported-pointer-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "unsupported-pointer-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn ptr_roundtrip(p: *mut i32) -> *mut i32 { p }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("unsupported-pointer-lib.clri"),
            r#"(interface unsupported-pointer-lib
  (fn ptr-roundtrip [p :ptr-i32] :ptr-i32)
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
unsupported-pointer-lib = { path = "unsupported-pointer-lib", interface = "interfaces/unsupported-pointer-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected unsupported interface pointer-type rejection"),
            Err(e) => e,
        });
        assert!(err.contains("Rust dependency 'unsupported-pointer-lib':"));
        assert!(
            err.contains("unsupported param type"),
            "expected unsupported param-type rejection, got: {}",
            err
        );
        assert!(
            err.contains("Supported types:") && err.contains("*mut u8") && err.contains("*const u8"),
            "expected supported-type list to include pointer carrier types, got: {}",
            err
        );
        assert!(
            err.contains("ptr-i32"),
            "expected unsupported pointer-ish type context, got: {}",
            err
        );
        assert!(
            err.contains("unsupported-pointer-lib.clri"),
            "expected interface path context, got: {}",
            err
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_unsupported_legacy_interface_pointer_type() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_unsupported_legacy_pointer_type_{}",
            unique
        ));
        let dep_dir = root.join("unsupported-legacy-pointer-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "unsupported-legacy-pointer-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn ptr_roundtrip(p: *mut i32) -> *mut i32 { p }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("unsupported-legacy-pointer-lib.clorus-ffi"),
            r#"(interface unsupported-legacy-pointer-lib
  (fn ptr-roundtrip [p :ptr-i32] :ptr-i32)
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
unsupported-legacy-pointer-lib = { path = "unsupported-legacy-pointer-lib", interface = "interfaces/unsupported-legacy-pointer-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected unsupported legacy interface pointer-type rejection"),
            Err(e) => e,
        });
        assert!(err.contains("Rust dependency 'unsupported-legacy-pointer-lib':"));
        assert!(
            err.contains("unsupported param type"),
            "expected unsupported param-type rejection, got: {}",
            err
        );
        assert!(
            err.contains("ptr-i32"),
            "expected unsupported pointer-ish type context, got: {}",
            err
        );
        assert!(
            err.contains("unsupported-legacy-pointer-lib.clorus-ffi"),
            "expected legacy interface path context, got: {}",
            err
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_unsupported_legacy_interface_return_type() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_unsupported_legacy_return_type_{}",
            unique
        ));
        let dep_dir = root.join("unsupported-legacy-return-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "unsupported-legacy-return-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn make_bytes() -> Vec<u8> { vec![1, 2, 3] }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("unsupported-legacy-return-lib.clorus-ffi"),
            r#"(interface unsupported-legacy-return-lib
  (fn make-bytes [] :Vec<u8> :rust "make_bytes")
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
unsupported-legacy-return-lib = { path = "unsupported-legacy-return-lib", interface = "interfaces/unsupported-legacy-return-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected unsupported legacy interface return-type rejection"),
            Err(e) => e,
        });
        assert!(err.contains("Rust dependency 'unsupported-legacy-return-lib':"));
        assert!(
            err.contains("unsupported return type 'Vec<u8>'"),
            "expected unsupported return-type rejection, got: {}",
            err
        );
        assert!(
            err.contains("unsupported-legacy-return-lib.clorus-ffi"),
            "expected legacy interface path context, got: {}",
            err
        );
        assert!(
            err.contains("Supported types:") && err.contains("String,&str"),
            "expected supported-type list to include borrowed string support, got: {}",
            err
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_rejects_unsupported_legacy_interface_param_type() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_reject_unsupported_legacy_param_type_{}",
            unique
        ));
        let dep_dir = root.join("unsupported-legacy-param-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "unsupported-legacy-param-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn bytes_len(v: Vec<u8>) -> usize { v.len() }
"#,
        )
        .expect("write dep lib");

        std::fs::write(
            iface_dir.join("unsupported-legacy-param-lib.clorus-ffi"),
            r#"(interface unsupported-legacy-param-lib
  (fn bytes-len [v :Vec<u8>] :usize :rust "bytes_len")
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
unsupported-legacy-param-lib = { path = "unsupported-legacy-param-lib", interface = "interfaces/unsupported-legacy-param-lib.clorus-ffi" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected unsupported legacy interface param-type rejection"),
            Err(e) => e,
        });
        assert!(err.contains("Rust dependency 'unsupported-legacy-param-lib':"));
        assert!(
            err.contains("unsupported param type 'Vec<u8>'"),
            "expected unsupported param-type rejection, got: {}",
            err
        );
        assert!(
            err.contains("unsupported-legacy-param-lib.clorus-ffi"),
            "expected legacy interface path context, got: {}",
            err
        );
        assert!(
            err.contains("Supported types:") && err.contains("String,&str"),
            "expected supported-type list to include borrowed string support, got: {}",
            err
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_reports_interface_context_on_wrapper_compile_failure() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_interface_compile_context_{}",
            unique
        ));
        let dep_dir = root.join("bad-rust-symbol-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "bad-rust-symbol-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping(x: i32) -> i32 { x }\n")
            .expect("write dep lib");

        // Valid Rust symbol syntax, but unresolved in dependency crate.
        std::fs::write(
            iface_dir.join("bad-rust-symbol-lib.clri"),
            r#"(interface bad-rust-symbol-lib
  (fn ping [x :i32] :i32 :rust "missing_symbol")
)"#,
        )
        .expect("write interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
bad-rust-symbol-lib = { path = "bad-rust-symbol-lib", interface = "interfaces/bad-rust-symbol-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected compile failure from unresolved :rust symbol"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'bad-rust-symbol-lib':"));
        assert!(err.contains("Failed while compiling wrapper generated from interface"));
        assert!(err.contains("interfaces/bad-rust-symbol-lib.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_reports_interface_tokenize_context() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_interface_tokenize_context_{}",
            unique
        ));
        let dep_dir = root.join("bad-token-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "bad-token-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 1 }\n")
            .expect("write dep lib");

        // Deliberately malformed tokenizer input: unterminated string.
        std::fs::write(
            iface_dir.join("bad-token-lib.clri"),
            r#"(interface bad-token-lib
  (fn ping [] :i32 :rust "unterminated)
)"#,
        )
        .expect("write malformed interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
bad-token-lib = { path = "bad-token-lib", interface = "interfaces/bad-token-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected tokenize failure"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'bad-token-lib':"));
        assert!(err.contains("Failed to tokenize interface file"));
        assert!(err.contains("interfaces/bad-token-lib.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_missing_path() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
missing-lib = { path = "definitely-not-here-lib" }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected missing dependency path failure"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'missing-lib': path not found"));
        assert!(err.contains("definitely-not-here-lib"));
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_empty_path() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
empty-path-lib = { path = "   " }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected empty dependency path failure"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'empty-path-lib': path cannot be empty"));
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_empty_version() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
empty-version-lib = ""
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected empty dependency version failure"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'empty-version-lib': version cannot be empty"));
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_empty_version_with_interface_auto() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
empty-version-iface-lib = { version = "   ", interface = true }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected empty dependency version failure"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'empty-version-iface-lib': version cannot be empty"));
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_empty_version_with_interface_path() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
empty-version-iface-path-lib = { version = "   ", interface = "interfaces/empty-version-iface-path-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected empty dependency version failure"),
            Err(e) => e,
        };
        assert!(
            err.contains(
                "Rust dependency 'empty-version-iface-path-lib': version cannot be empty"
            )
        );
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_empty_version_with_interface_false() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
empty-version-false-iface-lib = { version = "   ", interface = false }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected empty dependency version failure"),
            Err(e) => e,
        };
        assert!(
            err.contains(
                "Rust dependency 'empty-version-false-iface-lib': version cannot be empty"
            )
        );
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_empty_path_with_interface() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
empty-path-iface-lib = { path = "   ", interface = "interfaces/empty-path-iface-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected empty dependency path failure"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'empty-path-iface-lib': path cannot be empty"));
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_missing_path_with_interface() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
missing-path-iface-lib = { path = "definitely-not-here-iface-lib", interface = "interfaces/missing-path-iface-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected missing dependency path failure"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'missing-path-iface-lib': path not found"));
        assert!(err.contains("definitely-not-here-iface-lib"));
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_missing_path_with_interface_auto() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
missing-path-auto-iface-lib = { path = "definitely-not-here-auto-iface-lib", interface = true }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected missing dependency path failure"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'missing-path-auto-iface-lib': path not found"));
        assert!(err.contains("definitely-not-here-auto-iface-lib"));
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_missing_path_with_interface_false() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
missing-path-false-iface-lib = { path = "definitely-not-here-false-iface-lib", interface = false }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected missing dependency path failure"),
            Err(e) => e,
        };
        assert!(err.contains("Rust dependency 'missing-path-false-iface-lib': path not found"));
        assert!(err.contains("definitely-not-here-false-iface-lib"));
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_missing_interface_file() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_missing_interface_dep_context_{}",
            unique
        ));
        let dep_dir = root.join("dep-with-missing-iface");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "dep-with-missing-iface"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");
        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 1 }\n")
            .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
dep-with-missing-iface = { path = "dep-with-missing-iface", interface = "interfaces/does-not-exist.clri" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected missing interface failure"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'dep-with-missing-iface':"));
        assert!(err.contains("Interface file not found"));
        assert!(err.contains("interfaces/does-not-exist.clri"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_version_auto_interface_missing() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_version_auto_interface_missing_{}",
            unique
        ));
        std::fs::create_dir_all(&root).expect("create root");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
libm = { version = "0.2", interface = true }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected interface auto-discovery failure"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'libm':"));
        assert!(err.contains("Interface auto-discovery failed for 'libm'"));
        assert!(err.contains("interfaces/libm.clri"));
        assert!(err.contains("interfaces/libm.clorus-ffi"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_registry_interface_false_ignores_interface_file() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_registry_interface_false_ignores_iface_{}",
            unique
        ));
        let interfaces_dir = root.join("interfaces");
        std::fs::create_dir_all(&interfaces_dir).expect("create interfaces dir");
        std::fs::write(
            interfaces_dir.join("libm.clri"),
            "(interface libm\n  (fn bad [] :void))\nINTENTIONAL_INTERFACE_SHOULD_BE_IGNORED\n",
        )
        .expect("write ignored interface file");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
libm = { version = "0.2", interface = false }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected registry auto-parse rejection for libm"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'libm'"));
        assert!(
            err.contains("resolved from registry source")
                || err.contains("Failed to resolve registry dependency 'libm' via cargo metadata")
                || err.contains("Only library crates can be auto-wrapped from registry sources")
                || err.contains("no FFI-compatible functions were discovered")
                || err.contains("has no auto-discoverable top-level `pub fn`")
        );
        assert!(!err.contains("INTENTIONAL_INTERFACE_SHOULD_BE_IGNORED"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_unsupported_interface_extension() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_bad_interface_ext_dep_context_{}",
            unique
        ));
        let dep_dir = root.join("dep-bad-interface-ext");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "dep-bad-interface-ext"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");
        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 1 }\n")
            .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
dep-bad-interface-ext = { path = "dep-bad-interface-ext", interface = "interfaces/not-supported.ext" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected unsupported extension failure"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'dep-bad-interface-ext':"));
        assert!(err.contains("Unsupported interface file extension"));
        assert!(err.contains("interfaces/not-supported.ext"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_interface_directory_path() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_interface_dir_path_dep_context_{}",
            unique
        ));
        let dep_dir = root.join("dep-interface-dir");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "dep-interface-dir"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");
        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 1 }\n")
            .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
dep-interface-dir = { path = "dep-interface-dir", interface = "interfaces" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected interface directory-path rejection"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'dep-interface-dir':"));
        assert!(err.contains("points to a directory, not a file"));
        assert!(err.contains("interfaces"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_reports_dependency_name_for_empty_interface_path() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_empty_interface_path_dep_context_{}",
            unique
        ));
        let dep_dir = root.join("dep-empty-interface-path");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "dep-empty-interface-path"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");
        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping() -> i32 { 1 }\n")
            .expect("write dep lib");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
dep-empty-interface-path = { path = "dep-empty-interface-path", interface = "" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected empty interface-path rejection"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'dep-empty-interface-path':"));
        assert!(err.contains("Interface path for 'dep-empty-interface-path' cannot be empty"));
        assert!(err.contains(".clri"));
        assert!(err.contains(".clorus-ffi"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_rejects_normalized_dependency_name_collisions() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
foo-bar = { path = "foo-bar" }
foo_bar = { path = "foo_bar" }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected dependency-name collision rejection"),
            Err(e) => e,
        };

        assert!(err.contains("normalize to the same symbol namespace"));
        assert!(err.contains("foo-bar"));
        assert!(err.contains("foo_bar"));
        assert!(err.contains("Rename one dependency key"));
    }

    #[test]
    fn process_dependencies_reports_errors_in_sorted_dependency_order() {
        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
z-last = { path = "missing-z" }
a-first = { path = "missing-a" }
"#,
        )
        .expect("parse manifest");

        let err = match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected missing-path failure"),
            Err(e) => e,
        };

        assert!(err.contains("Rust dependency 'a-first':"));
        assert!(err.contains("missing-a"));
    }

    #[test]
    fn process_dependencies_e2e_reports_interface_parse_location_context() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "clorus_rustffi_e2e_interface_parse_location_{}",
            unique
        ));
        let dep_dir = root.join("bad-iface-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "bad-iface-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn ping(x: i32) -> i32 { x }\n")
            .expect("write dep lib");

        // Deliberately malformed: param type must be keyword (`:i32`), not symbol (`i32`).
        std::fs::write(
            iface_dir.join("bad-iface-lib.clri"),
            r#"(interface bad-iface-lib
  (fn ping [x i32] :i32)
)"#,
        )
        .expect("write malformed interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
bad-iface-lib = { path = "bad-iface-lib", interface = "interfaces/bad-iface-lib.clri" }
"#,
        )
        .expect("parse manifest");

        let err = with_cwd(&root, || match RustFfiProcessor::process_dependencies(&manifest, false) {
            Ok(_) => panic!("expected malformed interface parse failure"),
            Err(e) => e,
        });

        assert!(err.contains("Rust dependency 'bad-iface-lib':"));
        assert!(err.contains("Failed to parse interface file"));
        assert!(err.contains("interfaces/bad-iface-lib.clri"));
        assert!(err.contains("Expected keyword"));
        assert!(err.contains("line"));
        assert!(err.contains("column"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_interface_uses_legacy_when_clri_absent() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_auto_legacy_{}", unique));
        let dep_dir = root.join("auto-legacy-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "auto-legacy-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(dep_dir.join("src/lib.rs"), "pub fn pong() -> i32 { 9 }\n")
            .expect("write dep lib");

        // Intentionally only legacy interface file present.
        std::fs::write(
            iface_dir.join("auto-legacy-lib.clorus-ffi"),
            r#"(interface auto-legacy-lib
  (fn pong [] :i32)
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
auto-legacy-lib = { path = "auto-legacy-lib", interface = true }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "auto_legacy_lib_ffi");
        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["pong"]);
        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("auto_legacy_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_auto_legacy_lib__pong("));
        assert!(!generated.contains("fn clorus_pong("));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_dependencies_e2e_local_path_auto_interface_prefers_clri_over_legacy() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("clorus_rustffi_e2e_auto_prefers_clri_{}", unique));
        let dep_dir = root.join("prefer-clri-lib");
        let iface_dir = root.join("interfaces");
        std::fs::create_dir_all(dep_dir.join("src")).expect("create dep src");
        std::fs::create_dir_all(&iface_dir).expect("create interfaces dir");

        std::fs::write(
            dep_dir.join("Cargo.toml"),
            r#"[package]
name = "prefer-clri-lib"
version = "0.1.0"
edition = "2021"
"#,
        )
        .expect("write dep cargo");

        std::fs::write(
            dep_dir.join("src/lib.rs"),
            r#"
pub fn ping() -> i32 { 11 }
pub fn pong() -> i32 { 12 }
"#,
        )
        .expect("write dep lib");

        // Both interfaces are present; auto-resolution should prefer .clri.
        std::fs::write(
            iface_dir.join("prefer-clri-lib.clri"),
            r#"(interface prefer-clri-lib
  (fn ping [] :i32)
)"#,
        )
        .expect("write clri interface");
        std::fs::write(
            iface_dir.join("prefer-clri-lib.clorus-ffi"),
            r#"(interface prefer-clri-lib
  (fn pong [] :i32)
)"#,
        )
        .expect("write legacy interface");

        let manifest: Manifest = toml::from_str(
            r#"[package]
name = "demo"
version = "0.1.0"

[build]
entry = "src/main.clrs"

[rust-dependencies]
prefer-clri-lib = { path = "prefer-clri-lib", interface = true }
"#,
        )
        .expect("parse manifest");

        let processed = with_cwd(&root, || {
            RustFfiProcessor::process_dependencies(&manifest, false)
                .expect("process dependencies")
        });

        assert_eq!(processed.libraries.len(), 1);
        let lib = &processed.libraries[0];
        assert_eq!(lib.name, "prefer_clri_lib_ffi");
        let names: Vec<&str> = lib.functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["ping"]);
        let wrapper_src = root
            .join("target")
            .join("rust-ffi")
            .join("prefer_clri_lib_ffi")
            .join("src")
            .join("lib.rs");
        let generated = std::fs::read_to_string(&wrapper_src).expect("read wrapper source");
        assert!(generated.contains("fn clorus_prefer_clri_lib__ping("));
        assert!(!generated.contains("fn clorus_ping("));

        let _ = std::fs::remove_dir_all(&root);
    }
}
