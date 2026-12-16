//! `asterdb`: command-line interface to the AsterDB engine.
//!
//! Run `asterdb --help` for usage.

use asterdb::ast::Statement;
use asterdb::engine::format::{self, OutputFormat};
use asterdb::engine::sample::register_samples;
use asterdb::sql::{TokenKind, parse_statements, tokenize};
use asterdb::{Engine, Error, QueryResult, ResultKind};
use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;

const HELP: &str = "\
AsterDB: an analytical SQL query engine (Phase 1)

Usage: asterdb [OPTIONS] [SQL]...

Options:
  -l, --load [NAME=]PATH  Load a CSV file as a table. Without NAME, the table
                          is named after the file (data/x.csv -> x).
                          May be repeated.
      --sample            Register the built-in sample tables
                          (employees, cities).
  -c, --command SQL       Run SQL. May be repeated; runs in order.
  -f, --file PATH         Run the statements in a SQL file.
      --batch PATH        Run each non-empty line of PATH as a separate
                          statement, continuing after errors.
      --format FORMAT     Output format: table (default), csv or json.
      --explain           Show the logical plan of each query instead of
                          running it.
      --timing            Print timings and row counts (to stderr).
  -h, --help              Print this help.
  -V, --version           Print the version.

SQL given as arguments runs like -c. With no SQL, asterdb starts the
interactive shell. When standard input is not a terminal, the same shell
reads it without prompts (statements and .commands, continuing after
errors).

Supported SQL: SELECT [*|t.*|expr [AS alias], ...] [FROM table [AS alias]]
[WHERE expr] [ORDER BY expr [ASC|DESC] [NULLS FIRST|LAST], ...]
[LIMIT n|ALL] [OFFSET n], and EXPLAIN SELECT ... (see docs/SQL.md).

Exit status: 0 on success, 1 if a statement or data load failed,
2 on invalid command-line arguments.
";

const SHELL_HELP: &str = "\
Enter SQL statements ending with `;`. Commands:
  .tables                 List tables
  .schema [TABLE]         Show the schema of one or all tables
  .load [NAME=]PATH       Load a CSV file as a table
  .sample                 Register the sample tables (employees, cities)
  .format table|csv|json  Set the output format
  .timing on|off          Show timings after each statement
  .explain on|off         Show plans instead of running queries
  .help                   Show this help
  .quit                   Exit (or press Ctrl-D)";

/// What to run, in command-line order.
enum Action {
    Sql(String),
    File(String),
    Batch(String),
}

struct Options {
    loads: Vec<String>,
    sample: bool,
    actions: Vec<Action>,
    format: OutputFormat,
    explain: bool,
    timing: bool,
}

struct Cli {
    engine: Engine,
    format: OutputFormat,
    explain: bool,
    timing: bool,
}

fn usage_error(msg: &str) -> ExitCode {
    eprintln!("asterdb: {msg}\nTry `asterdb --help`.");
    ExitCode::from(2)
}

fn parse_args(args: Vec<String>) -> Result<Option<Options>, String> {
    let mut o = Options {
        loads: Vec::new(),
        sample: false,
        actions: Vec::new(),
        format: OutputFormat::Table,
        explain: false,
        timing: false,
    };
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .ok_or_else(|| format!("option {name} needs a value"))
        };
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("asterdb {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "-l" | "--load" => o.loads.push(value(&arg)?),
            "--sample" => o.sample = true,
            "-c" | "--command" => o.actions.push(Action::Sql(value(&arg)?)),
            "-f" | "--file" => o.actions.push(Action::File(value(&arg)?)),
            "--batch" => o.actions.push(Action::Batch(value(&arg)?)),
            "--format" => {
                let v = value(&arg)?;
                o.format = OutputFormat::parse(&v)
                    .ok_or_else(|| format!("unknown format `{v}` (expected table, csv or json)"))?;
            }
            "--explain" => o.explain = true,
            "--timing" => o.timing = true,
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(format!("unknown option `{s}`"));
            }
            _ => o.actions.push(Action::Sql(arg)),
        }
    }
    Ok(Some(o))
}

impl Cli {
    /// Loads `[NAME=]PATH` as a table, replacing a table of the same name.
    fn load(&mut self, spec: &str) -> Result<String, Error> {
        let (name, path) = match spec.split_once('=') {
            Some((n, p)) if !n.is_empty() => (n.to_string(), p.to_string()),
            _ => {
                let stem = Path::new(spec)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                (stem, spec.to_string())
            }
        };
        if name.is_empty() {
            return Err(Error::new(
                asterdb::ErrorKind::InvalidData,
                format!("cannot derive a table name from `{spec}`; use NAME=PATH"),
            ));
        }
        let table = asterdb::engine::csv::read_csv_file(&name, Path::new(&path))?;
        let rows = table.num_rows();
        self.engine.register_or_replace(table);
        Ok(format!("loaded table `{name}` ({rows} rows) from {path}"))
    }

    fn print_result(&self, r: &QueryResult) {
        let mut out = std::io::stdout().lock();
        let text = match (self.format, r.kind) {
            (OutputFormat::Table, ResultKind::Explain) => r
                .rows
                .iter()
                .map(|row| row[0].to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            (OutputFormat::Table, _) => r.to_table_string(),
            (OutputFormat::Csv, _) => {
                let s = format::to_csv(&r.to_batch());
                s.strip_suffix('\n').unwrap_or(&s).to_string()
            }
            (OutputFormat::Json, _) => format::to_json(&r.to_batch()),
        };
        let _ = writeln!(out, "{text}");
        if self.timing {
            let m = &r.metrics;
            eprintln!(
                "Time: parse {:.3} ms, plan {:.3} ms, execute {:.3} ms; rows scanned {}, returned {}",
                m.parse.as_secs_f64() * 1e3,
                m.plan.as_secs_f64() * 1e3,
                m.execute.as_secs_f64() * 1e3,
                m.rows_scanned,
                m.rows_returned
            );
        }
    }

    fn print_error(&self, e: &Error, source: &str) {
        if self.format == OutputFormat::Json {
            println!("{}", format::error_to_json(e));
        } else {
            eprintln!("Error: {}", e.render(source));
        }
    }

    fn run_statement(&self, statement: Statement) -> Result<QueryResult, Error> {
        let statement = match statement {
            Statement::Select(s) if self.explain => Statement::Explain(s),
            other => other,
        };
        self.engine.execute_statement(&statement)
    }

    /// Runs `;`-separated statements, stopping at the first error.
    fn run_script(&self, sql: &str) -> bool {
        let start = std::time::Instant::now();
        let statements = match parse_statements(sql) {
            Ok(s) => s,
            Err(e) => {
                self.print_error(&e, sql);
                return false;
            }
        };
        let parse_time = start.elapsed() / statements.len().max(1) as u32;
        for s in statements {
            match self.run_statement(s) {
                Ok(mut r) => {
                    r.metrics.parse = parse_time;
                    self.print_result(&r);
                }
                Err(e) => {
                    self.print_error(&e, sql);
                    return false;
                }
            }
        }
        true
    }

    /// Runs each non-empty, non-comment line as its own statement.
    fn run_batch(&self, text: &str) -> bool {
        let mut ok = true;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("--") {
                continue;
            }
            let start = std::time::Instant::now();
            let result = asterdb::sql::parse_statement(line).and_then(|s| {
                let parse = start.elapsed();
                self.run_statement(s).map(|mut r| {
                    r.metrics.parse = parse;
                    r
                })
            });
            match result {
                Ok(r) => self.print_result(&r),
                Err(e) => {
                    self.print_error(&e, line);
                    ok = false;
                }
            }
        }
        ok
    }

    fn read_file(&self, path: &str) -> Option<String> {
        match std::fs::read_to_string(path) {
            Ok(s) => Some(s),
            Err(e) => {
                let err = Error::new(asterdb::ErrorKind::Io, format!("cannot read `{path}`: {e}"));
                self.print_error(&err, "");
                None
            }
        }
    }

    fn describe(&self, name: &str) -> Result<String, Error> {
        let info = self.engine.describe_table(name)?;
        let mut s = format!("{} ({} rows)", name, info.num_rows);
        for (f, nulls) in info.schema.fields.iter().zip(&info.null_counts) {
            s.push_str(&format!(
                "\n  {:<20} {:<8}{} nulls={}",
                f.name,
                f.data_type.name(),
                if f.nullable { "" } else { " NOT NULL" },
                nulls
            ));
        }
        Ok(s)
    }

    /// Handles a `.command` in the shell. Returns false to exit.
    fn meta_command(&mut self, line: &str) -> bool {
        let mut parts = line.split_whitespace();
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next();
        let on_off = |a: Option<&str>| match a {
            Some("on") => Some(true),
            Some("off") => Some(false),
            _ => None,
        };
        match cmd {
            ".quit" | ".exit" => return false,
            ".help" => println!("{SHELL_HELP}"),
            ".tables" => {
                let names = self.engine.table_names();
                if names.is_empty() {
                    println!("(no tables; try .sample or .load)");
                }
                for n in names {
                    println!("{n}");
                }
            }
            ".schema" => {
                let names = match arg {
                    Some(n) => vec![n.to_string()],
                    None => self.engine.table_names(),
                };
                for n in names {
                    match self.describe(&n) {
                        Ok(s) => println!("{s}"),
                        Err(e) => eprintln!("Error: {e}"),
                    }
                }
            }
            ".load" => match arg {
                Some(spec) => match self.load(spec) {
                    Ok(msg) => println!("{msg}"),
                    Err(e) => eprintln!("Error: {e}"),
                },
                None => eprintln!("usage: .load [NAME=]PATH"),
            },
            ".sample" => match register_samples(&mut self.engine) {
                Ok(()) => println!("registered sample tables: cities, employees"),
                Err(e) => eprintln!("Error: {e}"),
            },
            ".format" => match arg.and_then(OutputFormat::parse) {
                Some(f) => self.format = f,
                None => eprintln!("usage: .format table|csv|json"),
            },
            ".timing" => match on_off(arg) {
                Some(b) => self.timing = b,
                None => eprintln!("usage: .timing on|off"),
            },
            ".explain" => match on_off(arg) {
                Some(b) => self.explain = b,
                None => eprintln!("usage: .explain on|off"),
            },
            other => eprintln!("unknown command `{other}`; type .help"),
        }
        true
    }

    /// The shell: statements may span lines and end with `;`; lines that
    /// start with `.` are commands. When `interactive` is false (standard
    /// input is a pipe or file), no banner or prompts are printed. Returns
    /// false if any statement failed.
    fn shell(&mut self, interactive: bool) -> bool {
        if interactive {
            println!(
                "AsterDB {} (Phase 1). Type .help for help, .quit to exit.",
                env!("CARGO_PKG_VERSION")
            );
        }
        let stdin = std::io::stdin();
        let mut buffer = String::new();
        let mut ok = true;
        loop {
            if interactive {
                let prompt = if buffer.is_empty() {
                    "asterdb> "
                } else {
                    "    ...> "
                };
                print!("{prompt}");
                let _ = std::io::stdout().flush();
            }
            let mut line = String::new();
            match stdin.lock().read_line(&mut line) {
                Ok(0) => {
                    // A final statement without `;`.
                    if !buffer.trim().is_empty() {
                        ok &= self.run_script(&buffer);
                    }
                    if interactive {
                        println!();
                    }
                    break;
                }
                Ok(_) => {}
                Err(e) => {
                    eprintln!("Error: {e}");
                    return false;
                }
            }
            if buffer.is_empty() && line.trim_start().starts_with('.') {
                if !self.meta_command(line.trim()) {
                    break;
                }
                continue;
            }
            buffer.push_str(&line);
            if buffer.trim().is_empty() {
                buffer.clear();
                continue;
            }
            if statement_complete(&buffer) {
                ok &= self.run_script(&buffer);
                buffer.clear();
            }
        }
        ok
    }
}

/// Whether `sql` ends a statement: its last token is `;`, or it cannot be
/// tokenised for a reason more input will not fix.
fn statement_complete(sql: &str) -> bool {
    match tokenize(sql) {
        Ok(tokens) => tokens
            .iter()
            .rev()
            .nth(1)
            .is_some_and(|t| t.kind == TokenKind::Semicolon),
        Err(e) => !e.message.starts_with("unterminated"),
    }
}

fn main() -> ExitCode {
    let options = match parse_args(std::env::args().skip(1).collect()) {
        Ok(Some(o)) => o,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => return usage_error(&msg),
    };
    let mut cli = Cli {
        engine: Engine::new(),
        format: options.format,
        explain: options.explain,
        timing: options.timing,
    };
    if options.sample
        && let Err(e) = register_samples(&mut cli.engine)
    {
        eprintln!("Error: {e}");
        return ExitCode::from(1);
    }
    for spec in &options.loads {
        if let Err(e) = cli.load(spec) {
            cli.print_error(&e, "");
            return ExitCode::from(1);
        }
    }
    if options.actions.is_empty() {
        let interactive = std::io::stdin().is_terminal();
        return if cli.shell(interactive) {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        };
    }
    let mut ok = true;
    for action in &options.actions {
        let success = match action {
            Action::Sql(sql) => cli.run_script(sql),
            Action::File(path) => cli.read_file(path).is_some_and(|s| cli.run_script(&s)),
            Action::Batch(path) => cli.read_file(path).is_some_and(|s| cli.run_batch(&s)),
        };
        if !success {
            ok = false;
            if !matches!(action, Action::Batch(_)) {
                break;
            }
        }
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
