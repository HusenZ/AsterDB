//! Rendering query results as text tables, CSV and JSON.

use crate::error::Error;
use crate::storage::RecordBatch;
use crate::types::{DataType, Value, format_float};
use std::fmt::Write as _;

/// Output format of the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    /// A boxed text table followed by a row count.
    Table,
    /// RFC 4180 CSV with a header line. NULL is an empty unquoted field.
    Csv,
    /// One JSON object per result: `{"columns": [...], "rows": [[...]]}`.
    Json,
}

impl OutputFormat {
    pub fn parse(s: &str) -> Option<OutputFormat> {
        Some(match s.to_ascii_lowercase().as_str() {
            "table" => OutputFormat::Table,
            "csv" => OutputFormat::Csv,
            "json" => OutputFormat::Json,
            _ => return None,
        })
    }
}

/// How a value is shown in a text table: like [`Value`]'s `Display`, with
/// control characters escaped so that each row stays on one line.
fn table_cell(v: &Value) -> String {
    match v {
        Value::Utf8(s) => s
            .chars()
            .flat_map(|c| match c {
                '\n' => "\\n".chars().collect::<Vec<_>>(),
                '\r' => "\\r".chars().collect(),
                '\t' => "\\t".chars().collect(),
                c if c.is_control() => format!("\\u{{{:x}}}", c as u32).chars().collect(),
                c => vec![c],
            })
            .collect(),
        other => other.to_string(),
    }
}

/// Renders a boxed text table. Numeric columns are right-aligned.
///
/// ```text
/// +----+-------+
/// | id | name  |
/// +----+-------+
/// |  1 | alice |
/// |  2 | NULL  |
/// +----+-------+
/// (2 rows)
/// ```
pub fn to_table(batch: &RecordBatch) -> String {
    let headers: Vec<String> = batch.schema.fields.iter().map(|f| f.name.clone()).collect();
    let cells: Vec<Vec<String>> = batch
        .rows
        .iter()
        .map(|r| r.iter().map(table_cell).collect())
        .collect();
    let width = |s: &str| s.chars().count();
    let mut widths: Vec<usize> = headers.iter().map(|h| width(h)).collect();
    for row in &cells {
        for (w, c) in widths.iter_mut().zip(row) {
            *w = (*w).max(width(c));
        }
    }
    let numeric: Vec<bool> = batch
        .schema
        .fields
        .iter()
        .map(|f| f.data_type.is_numeric())
        .collect();
    let mut out = String::new();
    let rule = |out: &mut String| {
        out.push('+');
        for w in &widths {
            out.push_str(&"-".repeat(w + 2));
            out.push('+');
        }
        out.push('\n');
    };
    let line = |out: &mut String, values: &[String], align_right: &[bool]| {
        out.push('|');
        for ((v, w), right) in values.iter().zip(&widths).zip(align_right) {
            let pad = " ".repeat(w - width(v));
            if *right {
                let _ = write!(out, " {pad}{v} |");
            } else {
                let _ = write!(out, " {v}{pad} |");
            }
        }
        out.push('\n');
    };
    if !headers.is_empty() {
        rule(&mut out);
        line(&mut out, &headers, &vec![false; headers.len()]);
        rule(&mut out);
        for row in &cells {
            line(&mut out, row, &numeric);
        }
        rule(&mut out);
    }
    let n = batch.rows.len();
    let _ = write!(out, "({n} row{})", if n == 1 { "" } else { "s" });
    out
}

fn csv_field(out: &mut String, s: &str, force_quotes: bool) {
    let needs = force_quotes
        || s.is_empty()
        || s.contains([',', '"', '\n', '\r'])
        || s.starts_with(char::is_whitespace)
        || s.ends_with(char::is_whitespace);
    if needs {
        out.push('"');
        out.push_str(&s.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(s);
    }
}

/// Renders RFC 4180 CSV. The header is `name:TYPE`, so the output loads
/// back into AsterDB with the same schema. NULL is an empty unquoted
/// field; the empty string is `""`.
pub fn to_csv(batch: &RecordBatch) -> String {
    let mut out = String::new();
    for (i, f) in batch.schema.fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let spec = if f.data_type == DataType::Null {
            f.name.clone()
        } else {
            format!("{}:{}", f.name, f.data_type)
        };
        csv_field(&mut out, &spec, false);
    }
    out.push('\n');
    for row in &batch.rows {
        for (i, v) in row.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            match v {
                Value::Null => {}
                Value::Utf8(s) => csv_field(&mut out, s, false),
                other => out.push_str(&other.to_string()),
            }
        }
        out.push('\n');
    }
    out
}

/// Writes `s` as a JSON string literal.
pub fn write_json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Writes a value as JSON. FLOAT64 values always contain `.` or an
/// exponent, so readers can tell them apart from INT64 values.
pub fn write_json_value(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int64(i) => {
            let _ = write!(out, "{i}");
        }
        Value::Float64(f) => out.push_str(&format_float(*f)),
        Value::Utf8(s) => write_json_string(out, s),
    }
}

/// Renders a result as one line of JSON:
/// `{"columns":[{"name":"a","type":"INT64","nullable":true}],"rows":[[1]]}`.
pub fn to_json(batch: &RecordBatch) -> String {
    let mut out = String::from("{\"columns\":[");
    for (i, f) in batch.schema.fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":");
        write_json_string(&mut out, &f.name);
        let _ = write!(
            out,
            ",\"type\":\"{}\",\"nullable\":{}}}",
            f.data_type, f.nullable
        );
    }
    out.push_str("],\"rows\":[");
    for (i, row) in batch.rows.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('[');
        for (j, v) in row.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            write_json_value(&mut out, v);
        }
        out.push(']');
    }
    out.push_str("]}");
    out
}

/// Renders an error as one line of JSON:
/// `{"error":{"code":"...","message":"...","line":1,"column":8}}`.
pub fn error_to_json(e: &Error) -> String {
    let mut out = String::from("{\"error\":{\"code\":");
    write_json_string(&mut out, e.code());
    out.push_str(",\"message\":");
    write_json_string(&mut out, &e.message);
    if let Some(p) = e.position {
        let _ = write!(out, ",\"line\":{},\"column\":{}", p.line, p.column);
    }
    out.push_str("}}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{ErrorKind, Position};
    use crate::types::{Field, Schema};
    use std::sync::Arc;

    fn batch() -> RecordBatch {
        RecordBatch::new(
            Arc::new(Schema::new(vec![
                Field::new("id", DataType::Int64, false),
                Field::nullable("name", DataType::Utf8),
                Field::nullable("x", DataType::Float64),
            ])),
            vec![
                vec![1.into(), "alice".into(), 2.5.into()],
                vec![22.into(), Value::Null, 3.0.into()],
                vec![3.into(), "a,\"b\"\nc".into(), Value::Null],
                vec![4.into(), "".into(), (-0.0).into()],
            ],
        )
    }

    #[test]
    fn text_table() {
        assert_eq!(
            to_table(&batch()),
            "+----+----------+------+\n\
             | id | name     | x    |\n\
             +----+----------+------+\n\
             |  1 | alice    |  2.5 |\n\
             | 22 | NULL     |  3.0 |\n\
             |  3 | a,\"b\"\\nc | NULL |\n\
             |  4 |          | -0.0 |\n\
             +----+----------+------+\n\
             (4 rows)"
        );
        let empty = RecordBatch::new(batch().schema, vec![]);
        assert!(to_table(&empty).ends_with("+\n(0 rows)"));
    }

    #[test]
    fn csv_output_round_trips() {
        let csv = to_csv(&batch());
        assert_eq!(
            csv,
            "id:INT64,name:UTF8,x:FLOAT64\n1,alice,2.5\n22,,3.0\n3,\"a,\"\"b\"\"\nc\",\n4,\"\",-0.0\n"
        );
        let t = crate::engine::csv::read_csv("t", &csv).unwrap();
        assert_eq!(t.rows(), batch().rows.as_slice());
    }

    #[test]
    fn json_output() {
        assert_eq!(
            to_json(&batch()),
            "{\"columns\":[{\"name\":\"id\",\"type\":\"INT64\",\"nullable\":false},\
             {\"name\":\"name\",\"type\":\"UTF8\",\"nullable\":true},\
             {\"name\":\"x\",\"type\":\"FLOAT64\",\"nullable\":true}],\
             \"rows\":[[1,\"alice\",2.5],[22,null,3.0],[3,\"a,\\\"b\\\"\\nc\",null],[4,\"\",-0.0]]}"
        );
        let mut s = String::new();
        write_json_string(&mut s, "\u{1}\\\t☃");
        assert_eq!(s, "\"\\u0001\\\\\\t☃\"");
        let mut s = String::new();
        write_json_value(&mut s, &Value::Float64(1e20));
        assert_eq!(s, "1e20");
        let e = Error::at(
            ErrorKind::Syntax,
            Position {
                offset: 0,
                line: 1,
                column: 2,
            },
            "bad \"x\"",
        );
        assert_eq!(
            error_to_json(&e),
            "{\"error\":{\"code\":\"syntax_error\",\"message\":\"bad \\\"x\\\"\",\"line\":1,\"column\":2}}"
        );
    }
}
