//! Compiles the JIT's object cache (native/object_cache.cpp), which uses
//! LLVM's C++ API, against the LLVM that llvm-sys links: the llvm-config it
//! found is published to dependents as DEP_LLVM_18_CONFIG_PATH.

use std::process::Command;

fn main() {
    let source = "native/object_cache.cpp";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-env-changed=DEP_LLVM_18_CONFIG_PATH");
    let llvm_config = std::env::var("DEP_LLVM_18_CONFIG_PATH")
        .expect("llvm-sys did not publish the llvm-config it links against");
    let output = Command::new(&llvm_config)
        .arg("--cxxflags")
        .output()
        .unwrap_or_else(|e| panic!("running {llvm_config} --cxxflags: {e}"));
    assert!(output.status.success(), "{llvm_config} --cxxflags failed");
    let flags = String::from_utf8(output.stdout).expect("llvm-config printed non-UTF-8");

    let mut build = cc::Build::new();
    build.cpp(true).file(source).warnings(false);
    for flag in flags.split_whitespace() {
        // The standard and the optimization level are the build's to choose.
        if !flag.starts_with("-O") && !flag.starts_with("-g") {
            build.flag(flag);
        }
    }
    build.compile("clorus_object_cache");
}
