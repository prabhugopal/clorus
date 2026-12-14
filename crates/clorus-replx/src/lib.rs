//! Clorus REPL Extended (replx)
//!
//! Enhanced REPL with smart, adaptive execution that prevents blocking
//! and auto-detects execution contexts (GUI, compute, I/O, etc.)

mod detector;
mod strategy;
mod wrapper;

pub use detector::{FunctionDetector, FunctionMetadata, ExecutionPattern};
pub use strategy::{ExecutionStrategy, AdaptiveConfig, AdaptationLevel};
pub use wrapper::AdaptiveWrapper;

use clorus::program::Program;

/// Run the REPL on `program`, each input first rewritten by the adaptive
/// wrapper (which runs operations that would block the REPL apart from it).
pub fn run(program: &mut Program, config: AdaptiveConfig) -> Result<(), String> {
    let wrapper = AdaptiveWrapper::new(config.clone());
    let transform = |input: &str| {
        let (expr, adapted) = wrapper.transform_expr(input);
        if adapted && config.level == AdaptationLevel::AutoAdapt {
            eprintln!("→ adapted: {expr}");
        }
        expr
    };
    clorus_repl::run(program, &clorus_repl::ReplConfig::default(), Some(&transform))
}
