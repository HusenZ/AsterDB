//! Tests of the `asterdb` command-line interface, run as a subprocess.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_asterdb"))
}

fn run(args: &[&str]) -> Output {
    bin().args(args).output().expect("run asterdb")
}

fn run_stdin(args: &[&str], input: &str) -> Output {
    let mut child = bin()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn asterdb");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8(o.stdout.clone()).unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8(o.stderr.clone()).unwrap()
}

/// A fresh directory for this test's files.
fn temp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn query_against_sample_data_prints_a_table() {
    let o = run(&[
        "--sample",
        "SELECT name, salary FROM employees WHERE department = 'Sales' AND salary > 90000 ORDER BY salary DESC",
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "+--------------+----------+\n\
         | name         | salary   |\n\
         +--------------+----------+\n\
         | Ivan Petrov  | 149000.0 |\n\
         | Lucia Rossi  | 112000.0 |\n\
         | Kwame Mensah |  91500.0 |\n\
         +--------------+----------+\n\
         (3 rows)\n"
    );
}

#[test]
fn json_and_csv_output() {
    let o = run(&[
        "--sample",
        "--format",
        "json",
        "-c",
        "SELECT name, population FROM cities WHERE population IS NULL OR population > 20000000 ORDER BY population NULLS FIRST",
    ]);
    assert!(o.status.success());
    assert_eq!(
        stdout(&o),
        "{\"columns\":[{\"name\":\"name\",\"type\":\"UTF8\",\"nullable\":false},\
         {\"name\":\"population\",\"type\":\"INT64\",\"nullable\":true}],\
         \"rows\":[[\"Atlantis\",null],[\"Shanghai\",24870895]]}\n"
    );
    let o = run(&[
        "--sample",
        "--format",
        "csv",
        "SELECT name, capital, area_km2 FROM cities WHERE continent = 'Oceania' OR name = 'Atlantis'",
    ]);
    assert!(o.status.success());
    assert_eq!(
        stdout(&o),
        "name:UTF8,capital:BOOLEAN,area_km2:FLOAT64\nSydney,false,12367.7\nAtlantis,,\n"
    );
}

#[test]
fn explain_flag_and_statement() {
    let expected =
        "Projection: name\n  Filter: (population > 10000000)\n    Scan: cities rows=16\n";
    let o = run(&[
        "--sample",
        "--explain",
        "SELECT name FROM cities WHERE population > 10000000",
    ]);
    assert_eq!(stdout(&o), expected);
    let o = run(&[
        "--sample",
        "EXPLAIN SELECT name FROM cities WHERE population > 10000000",
    ]);
    assert_eq!(stdout(&o), expected);
}

#[test]
fn errors_are_reported_with_positions_and_exit_status() {
    let o = run(&["--sample", "SELECT nme FROM employees"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(stdout(&o), "");
    assert_eq!(
        stderr(&o),
        "Error: unknown column at line 1, column 8: column `nme` does not exist in `employees`\n\
         \x20 SELECT nme FROM employees\n\
         \x20        ^\n"
    );
    let o = run(&["--format", "json", "SELECT 1 / 0"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        stdout(&o),
        "{\"error\":{\"code\":\"division_by_zero\",\"message\":\"cannot compute 1 / 0\"}}\n"
    );
    // Statements stop at the first error.
    let o = run(&["SELECT 1 AS a; SELECT x; SELECT 3 AS c"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stdout(&o).contains("| a |"));
    assert!(!stdout(&o).contains("| c |"));
}

#[test]
fn usage_errors_exit_with_status_2() {
    for args in [
        vec!["--bogus"],
        vec!["--format"],
        vec!["--format", "xml", "SELECT 1"],
    ] {
        let o = run(&args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(stderr(&o).contains("Try `asterdb --help`."));
    }
    let o = run(&["--help"]);
    assert!(o.status.success());
    assert!(stdout(&o).starts_with("AsterDB: an analytical SQL query engine"));
    let o = run(&["--version"]);
    assert_eq!(
        stdout(&o),
        format!("asterdb {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn loading_csv_files_and_running_sql_files() {
    let dir = temp_dir("load");
    let csv = dir.join("scores.csv");
    std::fs::write(&csv, "player,points:int64\nann,10\nbo,\ncy,7\n").unwrap();
    let sql = dir.join("q.sql");
    std::fs::write(
        &sql,
        "-- a script\nSELECT player FROM scores WHERE points > 8;\nSELECT p.points * 2 AS d FROM s2 p ORDER BY d DESC NULLS LAST;\n",
    )
    .unwrap();
    let csv_s = csv.to_str().unwrap();
    let o = run(&[
        "--load",
        csv_s,
        "--load",
        &format!("s2={csv_s}"),
        "--format",
        "csv",
        "-f",
        sql.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(stdout(&o), "player:UTF8\nann\nd:INT64\n20\n14\n\n");

    let o = run(&[
        "--load",
        dir.join("missing.csv").to_str().unwrap(),
        "SELECT 1",
    ]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("cannot read"), "{}", stderr(&o));

    let bad = dir.join("bad.csv");
    std::fs::write(&bad, "a:int64\n1\nx\n").unwrap();
    let o = run(&["--load", bad.to_str().unwrap(), "SELECT 1"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        stderr(&o).contains("line 3, column `a`: `x` is not a valid INT64 value"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn batch_mode_runs_every_line_independently() {
    let dir = temp_dir("batch");
    let queries = dir.join("queries.sql");
    std::fs::write(
        &queries,
        "SELECT 1 AS one\n\n-- comment line\nSELECT nope\nSELECT 2 AS two\n",
    )
    .unwrap();
    let o = run(&["--format", "json", "--batch", queries.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "one statement failed");
    let lines: Vec<String> = stdout(&o).lines().map(String::from).collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(
        lines[0],
        "{\"columns\":[{\"name\":\"one\",\"type\":\"INT64\",\"nullable\":false}],\"rows\":[[1]]}"
    );
    assert!(lines[1].starts_with("{\"error\":{\"code\":\"unknown_column\""));
    assert!(lines[2].contains("\"two\""));
}

#[test]
fn shell_reads_piped_input() {
    let o = run_stdin(
        &[],
        ".sample\n.tables\nSELECT name\n  FROM cities -- trailing ; in a comment\n  WHERE population > 16000000\n  ORDER BY 1;\n.format csv\nSELECT 'a;b' AS s\n",
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "registered sample tables: cities, employees\n\
         cities\n\
         employees\n\
         +----------+\n\
         | name     |\n\
         +----------+\n\
         | Delhi    |\n\
         | Shanghai |\n\
         +----------+\n\
         (2 rows)\n\
         s:UTF8\n\
         a;b\n"
    );
    let o = run_stdin(&[], "SELECT 1;\nSELECT x;\nSELECT 2;\n");
    assert_eq!(o.status.code(), Some(1));
    assert!(
        stdout(&o).contains("| 2 |"),
        "the shell continues after errors"
    );
}

#[test]
fn timing_goes_to_stderr() {
    let o = run(&["--sample", "--timing", "SELECT id FROM employees LIMIT 3"]);
    assert!(o.status.success());
    let err = stderr(&o);
    assert!(err.starts_with("Time: parse "), "{err}");
    assert!(err.contains("rows scanned 3, returned 3"), "{err}");
    assert!(!stdout(&o).contains("Time:"));
}
