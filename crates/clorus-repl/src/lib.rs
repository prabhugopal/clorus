//! The Clorus REPL, as Clojure's: read a form, evaluate it in the program's
//! JIT session, print its value, loop. Every form is compiled and run once;
//! what it defines stays defined for the rest of the session.

pub mod tools;

use std::borrow::Cow;
use std::io::{self, IsTerminal, Write};

use clorus::load::Owned;
use clorus::program::Program;
use clorus_syntax::reader::needs_more_input;
use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::{Hinter, HistoryHinter};
use rustyline::history::DefaultHistory;
use rustyline::validate::Validator;
use rustyline::{Context, Editor, Helper};

mod gui;

#[derive(Debug, Clone, Default)]
pub struct ReplConfig {
    /// The history file (default: ~/.clorus_history).
    pub history_file: Option<String>,
    /// Don't print the banner.
    pub no_banner: bool,
    /// Run the platform's event loop on the main thread, as a GUI program
    /// does, and evaluate there; read input on another thread. Code the
    /// REPL evaluates can then open windows, and the prompt comes back
    /// while they are open (see `gui`).
    pub gui: bool,
    /// An input evaluated before the first prompt, as if typed
    /// (`clorus run --repl`'s call of `-main`). Only with `gui`.
    pub first_input: Option<String>,
}

/// Run the REPL on `program` until `:quit` or the end of input: with line
/// editing, history and completion on a terminal, else reading stdin.
pub fn run(program: &Program, config: &ReplConfig) -> Result<(), String> {
    let mut reader = Reader::open(config)?;
    if reader.is_terminal() && !config.no_banner {
        println!("Clorus {} REPL", env!("CARGO_PKG_VERSION"));
        println!("Type :help for help, :quit to exit.");
        println!();
    }
    if config.gui {
        return gui::run(program, reader, config.first_input.clone());
    }
    while let Some(source) = reader.next(&program.repl_namespace(), program.var_names())? {
        eval(program, &source);
    }
    Ok(())
}

/// Evaluate `input`, printing each form's value readably, or the error that
/// stopped it.
fn eval(program: &Program, input: &str) {
    let result = program.eval(input, |value: &Owned| println!("{}", value.printed()));
    if let Err(e) = result {
        eprintln!("{}", clorus::diagnostic::shown(&e.to_string()));
    }
    let _ = io::stdout().flush();
}

/// Where the REPL's input comes from: a terminal, with line editing,
/// history and completion, or stdin read line by line.
enum Reader {
    Terminal { editor: Box<Editor<ReplHelper, DefaultHistory>>, history: String },
    Piped { done: bool },
}

impl Reader {
    fn open(config: &ReplConfig) -> Result<Self, String> {
        if !io::stdin().is_terminal() {
            return Ok(Reader::Piped { done: false });
        }
        let mut editor = Editor::<ReplHelper, DefaultHistory>::new().map_err(|e| e.to_string())?;
        editor.set_helper(Some(ReplHelper { names: Vec::new(), hinter: HistoryHinter::new() }));
        let history = config.history_file.clone().unwrap_or_else(default_history_file);
        let _ = editor.load_history(&history);
        Ok(Reader::Terminal { editor: Box::new(editor), history })
    }

    fn is_terminal(&self) -> bool {
        matches!(self, Reader::Terminal { .. })
    }

    /// The next input to evaluate, one or more complete forms, read in
    /// `namespace` (the prompt names it) with `names` to complete. `:help`
    /// is answered here. None at `:quit` or the end of input.
    fn next(&mut self, namespace: &str, names: Vec<String>) -> Result<Option<String>, String> {
        match self {
            Reader::Terminal { editor, .. } => {
                if let Some(helper) = editor.helper_mut() {
                    helper.names = names;
                }
                read_terminal(editor, namespace)
            }
            Reader::Piped { done } => Ok(read_piped(done)),
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Reader::Terminal { editor, history } = self {
            let _ = editor.save_history(history);
        }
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

fn read_terminal(editor: &mut Editor<ReplHelper, DefaultHistory>, namespace: &str) -> Result<Option<String>, String> {
    let mut input = String::new();
    loop {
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
                    Input::Quit => return Ok(None),
                    Input::Help => print_help(),
                    Input::Eval(source) => return Ok(Some(source)),
                }
                input.clear();
            }
            // Ctrl-C drops the form being typed, as in Clojure's REPL.
            Err(ReadlineError::Interrupted) => input.clear(),
            Err(ReadlineError::Eof) => return Ok(None),
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn read_piped(done: &mut bool) -> Option<String> {
    let mut input = String::new();
    let mut line = String::new();
    while !*done {
        line.clear();
        if !matches!(io::stdin().read_line(&mut line), Ok(n) if n > 0) {
            *done = true;
            break;
        }
        input.push_str(line.strip_suffix('\n').unwrap_or(&line));
        input.push('\n');
        if input.trim().is_empty() || needs_more_input(&input) {
            continue;
        }
        match classify(&input) {
            Input::Quit => {
                *done = true;
                return None;
            }
            Input::Help => print_help(),
            Input::Eval(source) => return Some(source),
        }
        input.clear();
    }
    // An unfinished form at the end of input is reported, not dropped.
    (!input.trim().is_empty()).then_some(input)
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
