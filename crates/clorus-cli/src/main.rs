use clorus_cli::{commands, pack};

use clap::{Parser, Subcommand, ValueEnum};
use std::process::ExitCode;

// Import Value FFI types from runtime
use clorus_runtime::value::Value;

// Force inclusion of runtime FFI symbols for JIT execution
// This prevents the linker from stripping them, making them visible to LLVM JIT
#[used]
static FORCE_LINK_AGENT: unsafe extern "C" fn(*mut Value) -> *mut Value = clorus_runtime::agent::clorus_agent;
#[used]
static FORCE_LINK_CHAN: unsafe extern "C" fn(i64) -> *mut Value = clorus_runtime::channel::clorus_chan;
#[used]
static FORCE_LINK_CHAN_PUT: unsafe extern "C" fn(*mut Value, *mut Value) -> *mut Value = clorus_runtime::channel::clorus_chan_put;
#[used]
static FORCE_LINK_CHAN_TAKE: unsafe extern "C" fn(*mut Value) -> *mut Value = clorus_runtime::channel::clorus_chan_take;
#[used]
static FORCE_LINK_CHAN_CLOSE: unsafe extern "C" fn(*mut Value) -> *mut Value = clorus_runtime::channel::clorus_chan_close;
#[used]
static FORCE_LINK_GO: unsafe extern "C" fn(*mut Value, *mut Value) -> *mut Value = clorus_runtime::go_block::clorus_go;
#[used]
static FORCE_LINK_PROTOCOL_INVOKE: unsafe extern "C" fn(*mut Value, *mut Value) -> *mut Value =
    clorus_runtime::protocols::clorus_protocol_invoke;
#[used]
static FORCE_LINK_GENSYM: unsafe extern "C" fn(*const std::ffi::c_char) -> *mut Value =
    clorus_runtime::value::clorus_gensym;

#[derive(Parser)]
#[command(
    name = "clorus",
    version,
    about = "A Clojure-inspired systems programming language",
    after_help = "See https://github.com/prabhugopal/clorus for more information"
)]
struct Cli {
    /// Print no status lines (Compiling, Running, ...), only the
    /// program's output and errors
    #[arg(short, long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Clone, Copy, ValueEnum)]
enum TemplateArg {
    Basic,
    RustInterop,
}

#[derive(Subcommand)]
enum CacheCommand {
    /// Show what each part of the cache holds, and the limit it keeps to
    Stats,
    /// Remove now what each part's limit would remove the next time it is used
    Prune {
        /// List what would be removed, and remove nothing
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum Command {
    /// Create a new Clorus project
    #[command(after_help = "EXAMPLES:\n    clorus new my-project\n    clorus new my-app --rust-interop\n    clorus new my-app --template rust-interop")]
    New {
        /// Project name
        name: String,
        /// Project template
        #[arg(long, value_enum)]
        template: Option<TemplateArg>,
        /// Shortcut for --template rust-interop
        #[arg(long = "rust-interop")]
        rust_interop: bool,
    },
    /// Compile the current project
    Build {
        /// Build all workspace members
        #[arg(long)]
        workspace: bool,
        /// Print what the build does: the Rust libraries it links, the
        /// forms it compiles
        #[arg(short, long)]
        verbose: bool,
    },
    /// Run the current project, compiled by the JIT
    #[command(after_help = "EXAMPLES:\n    clorus run                  Run with the JIT\n    clorus run --aot            Build a native executable, then run it\n    clorus run arg1 arg2        Run with arguments passed to -main\n    clorus run src/other.clrs    Run another entry file\n    clorus run -- --port 80     Pass flags to -main")]
    Run {
        /// Print what the run does: the Rust libraries it loads, the
        /// entry point it calls
        #[arg(short, long)]
        verbose: bool,
        /// Build a native executable, as `clorus build` does, and run it
        #[arg(long)]
        aot: bool,
        /// Attach a REPL to the running program: -main runs on the main
        /// thread with the event loop, as `clorus repl --gui` evaluates,
        /// and the prompt comes back while it runs (macOS)
        #[arg(long, conflicts_with = "aot")]
        repl: bool,
        /// Entry file override and/or arguments passed to -main: after
        /// the first, flags pass through too; after `--`, anything does
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },
    /// Check syntax without building
    Check,
    /// Run the project's tests (clojure.test)
    #[command(after_help = "EXAMPLES:\n    clorus test                  Run every namespace ending in -test under test/\n    clorus test app.core-test    Run the given namespaces")]
    Test {
        /// Namespaces to test (default: every one ending in -test)
        namespaces: Vec<String>,
    },
    /// Remove build artifacts (target/)
    Clean {
        /// Clean all workspace members
        #[arg(long)]
        workspace: bool,
    },
    /// Show Clorus's cache, or trim it now
    #[command(subcommand, after_help = "EXAMPLES:\n    clorus cache stats            What each part holds, and its limit\n    clorus cache prune --dry-run  What each part's limit would remove now\n    clorus cache prune            Remove it")]
    Cache(CacheCommand),
    /// Start an interactive REPL
    Repl {
        /// Run the platform's event loop on the main thread, so code can open
        /// windows and the prompt comes back while they are open (macOS)
        #[arg(long)]
        gui: bool,
    },
    /// Package project as a .clip library
    #[command(after_help = "WORKSPACE EXAMPLES:\n    clorus pack --workspace     Package all libraries to dist/")]
    Pack {
        /// Package all workspace libraries
        #[arg(long)]
        workspace: bool,
        /// Output directory (workspace only)
        #[arg(long)]
        output: Option<String>,
    },
    /// Install a .clip package
    Install {
        /// Path to the .clip file
        path: String,
        /// Install to project (default: global)
        #[arg(long)]
        local: bool,
    },
    /// Add a Rust crate to [rust-dependencies], as `cargo add` adds one
    #[command(
        after_help = "Takes what `cargo add` takes; Cargo picks the version and checks the features.\n\nEXAMPLES:\n    clorus add uuid --features v4\n    clorus add serde_json\n    clorus add tokio --features full\n    clorus add mylib --path native/mylib\n    clorus add web --git https://github.com/me/web --branch main",
        disable_help_flag = false
    )]
    Add {
        /// The crate and `cargo add`'s options
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        args: Vec<String>,
    },
    /// Remove Rust crates from [rust-dependencies]
    Remove {
        /// The crates to remove
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// Write a Rust crate's contract (interfaces/NAME.clri) from what the
    /// program calls of it
    Interface {
        /// The Rust dependency
        name: String,
    },
    /// Print version information
    Version,
}

fn main() -> ExitCode {
    // Cargo runs this executable as `rustc` to check a batch of Rust
    // probes in parts at once (see `clorus_bridge::check_in_parallel_with`).
    if let Some(code) = clorus_bridge::as_rustc_wrapper() {
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    if let Ok(executable) = std::env::current_exe() {
        clorus_bridge::check_in_parallel_with(executable);
    }
    let cli = Cli::parse();
    clorus_cli::status::set_quiet(cli.quiet);
    // The process ends once the command returns: a command that succeeded
    // leaves its compiler and JIT to that (see `session::UntilExit`).
    clorus_cli::session::end_process_after_command();

    let command = match cli.command {
        Some(command) => command,
        None => {
            let _ = <Cli as clap::CommandFactory>::command().print_help();
            println!();
            return ExitCode::SUCCESS;
        }
    };

    let result = match command {
        Command::New {
            name,
            template,
            rust_interop,
        } => {
            let resolved_template = match template {
                Some(TemplateArg::Basic) => commands::NewTemplate::Basic,
                Some(TemplateArg::RustInterop) => commands::NewTemplate::RustInterop,
                None if rust_interop => commands::NewTemplate::RustInterop,
                None => commands::NewTemplate::Basic,
            };
            commands::new_with_template(&name, resolved_template)
        }
        Command::Build { workspace, verbose } => {
            if workspace {
                commands::build_workspace(verbose)
            } else {
                commands::build_with_verbose(verbose)
            }
        }
        Command::Run { verbose, aot, repl, args } => commands::run(verbose, !aot, repl, args),
        Command::Check => commands::check(),
        Command::Test { namespaces } => commands::test(namespaces),
        Command::Clean { workspace } => {
            if workspace {
                commands::clean_workspace()
            } else {
                commands::clean()
            }
        }
        Command::Cache(CacheCommand::Stats) => clorus_cli::cache::stats(),
        Command::Cache(CacheCommand::Prune { dry_run }) => clorus_cli::cache::prune(dry_run),
        Command::Repl { gui } => commands::repl(gui),
        Command::Pack { workspace, output } => {
            if workspace {
                commands::pack_workspace(output)
            } else {
                pack::pack(output)
            }
        }
        Command::Install { path, local } => pack::install(&path, local),
        Command::Add { args } => clorus_cli::add::add(&args),
        Command::Remove { names } => clorus_cli::add::remove(&names),
        Command::Interface { name } => clorus_cli::add::interface(&name),
        Command::Version => {
            println!("clorus {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
    };

    if let Err(e) = result {
        eprintln!("{}", clorus::diagnostic::shown(&e.to_string()));
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
