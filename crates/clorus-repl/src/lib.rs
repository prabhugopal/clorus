//! The Clorus REPL, as Clojure's: read a form, evaluate it in the program's
//! JIT session, print its value, loop. Every form is compiled and run once;
//! what it defines stays defined for the rest of the session.

use std::borrow::Cow;
use std::io::{self, BufRead, IsTerminal, Write};

use clorus::load::{printed, Owned};
use clorus::program::Program;
use clorus_syntax::reader::needs_more_input;
use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::{Hinter, HistoryHinter};
use rustyline::history::DefaultHistory;
use rustyline::validate::Validator;
use rustyline::{Context, Editor, Helper};

#[derive(Debug, Clone, Default)]
pub struct ReplConfig {
    /// The history file (default: ~/.clorus_history).
    pub history_file: Option<String>,
    /// Don't print the banner.
    pub no_banner: bool,
}

/// Rewrites a complete input before it is evaluated (replx's adaptive
/// execution uses this).
pub type Transform<'a> = &'a dyn Fn(&str) -> String;

/// Run the REPL on `program` until `:quit` or the end of input: with line
/// editing, history and completion on a terminal, else reading stdin.
pub fn run(program: &mut Program, config: &ReplConfig, transform: Option<Transform>) -> Result<(), String> {
    if io::stdin().is_terminal() {
        if !config.no_banner {
            println!("Clorus {} REPL", env!("CARGO_PKG_VERSION"));
            println!("Type :help for help, :quit to exit.");
            println!();
        }
        run_interactive(program, config, transform)
    } else {
        run_piped(program, transform);
        Ok(())
    }
}

/// What to do with a complete input.
enum Input {
    Quit,
    Help,
    Eval(String),
}

fn classify(input: &str) -> Input {
    match input.trim() {
        ":quit" | ":q" => Input::Quit,
        ":help" => Input::Help,
        _ => Input::Eval(input.to_string()),
    }
}

/// Evaluate `input`, printing each form's value readably, or the error that
/// stopped it.
fn eval(program: &mut Program, input: &str, transform: Option<Transform>) {
    let input = match transform {
        Some(transform) => transform(input),
        None => input.to_string(),
    };
    let result = program.eval(&input, |value: &Owned| println!("{}", printed(value.as_ptr())));
    if let Err(e) = result {
        eprintln!("{}", clorus::diagnostic::shown(&e.to_string()));
    }
    let _ = io::stdout().flush();
}

fn run_interactive(program: &mut Program, config: &ReplConfig, transform: Option<Transform>) -> Result<(), String> {
    let mut editor = Editor::<ReplHelper, DefaultHistory>::new().map_err(|e| e.to_string())?;
    editor.set_helper(Some(ReplHelper { names: program.var_names(), hinter: HistoryHinter::new() }));
    let history = config.history_file.clone().unwrap_or_else(default_history_file);
    let _ = editor.load_history(&history);

    let mut input = String::new();
    loop {
        let namespace = program.repl_namespace();
        // Clojure's prompts: `ns=> `, and `#_=> ` aligned under it within a form.
        let prompt = if input.is_empty() {
            format!("{namespace}=> ")
        } else {
            format!("{}#_=> ", " ".repeat(namespace.len().saturating_sub(1)))
        };
        match editor.readline(&prompt) {
            Ok(line) => {
                input.push_str(&line);
                input.push('\n');
                if input.trim().is_empty() {
                    input.clear();
                    continue;
                }
                if needs_more_input(&input) {
                    continue;
                }
                let _ = editor.add_history_entry(input.trim_end());
                match classify(&input) {
                    Input::Quit => break,
                    Input::Help => print_help(),
                    Input::Eval(source) => eval(program, &source, transform),
                }
                input.clear();
                if let Some(helper) = editor.helper_mut() {
                    helper.names = program.var_names();
                }
            }
            // Ctrl-C drops the form being typed, as in Clojure's REPL.
            Err(ReadlineError::Interrupted) => input.clear(),
            Err(ReadlineError::Eof) => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    let _ = editor.save_history(&history);
    Ok(())
}

fn run_piped(program: &mut Program, transform: Option<Transform>) {
    let mut input = String::new();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        input.push_str(&line);
        input.push('\n');
        if input.trim().is_empty() || needs_more_input(&input) {
            continue;
        }
        match classify(&input) {
            Input::Quit => return,
            Input::Help => print_help(),
            Input::Eval(source) => eval(program, &source, transform),
        }
        input.clear();
    }
    // An unfinished form at the end of input is reported, not dropped.
    if !input.trim().is_empty() {
        eval(program, &input, transform);
    }
}

fn default_history_file() -> String {
    std::env::var("HOME").map(|home| format!("{home}/.clorus_history")).unwrap_or_else(|_| ".clorus_history".to_string())
}

fn print_help() {
    println!("Enter Clorus forms to evaluate them; a form may span several lines.");
    println!();
    println!("  :help          this help");
    println!("  :quit, :q      leave the REPL (or Ctrl-D)");
    println!();
    println!("  (ns my.app)    switch to a namespace, creating it");
    println!("  (require '[my.lib :as l])");
    println!("                 load a namespace from the project's sources");
    println!();
    println!("TAB completes names, Up/Down walk the history, Ctrl-C drops the current form.");
}

/// Completion of the names the program defines, and history hints.
struct ReplHelper {
    names: Vec<String>,
    hinter: HistoryHinter,
}

impl Completer for ReplHelper {
    type Candidate = Pair;

    fn complete(&self, line: &str, pos: usize, _: &Context<'_>) -> rustyline::Result<(usize, Vec<Pair>)> {
        // The symbol being typed: back to the nearest delimiter.
        let start = line[..pos]
            .rfind(|c: char| c.is_whitespace() || "()[]{}'`~@^\"".contains(c))
            .map_or(0, |i| i + 1);
        let prefix = &line[start..pos];
        if prefix.is_empty() {
            return Ok((pos, Vec::new()));
        }
        let candidates = self
            .names
            .iter()
            .filter(|name| name.starts_with(prefix))
            .map(|name| Pair { display: name.clone(), replacement: name.clone() })
            .collect();
        Ok((start, candidates))
    }
}

impl Hinter for ReplHelper {
    type Hint = String;

    fn hint(&self, line: &str, pos: usize, ctx: &Context<'_>) -> Option<String> {
        self.hinter.hint(line, pos, ctx)
    }
}

impl Highlighter for ReplHelper {
    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(format!("\x1b[90m{hint}\x1b[0m"))
    }
}

impl Validator for ReplHelper {}
impl Helper for ReplHelper {}
