//! CSV loading.
//!
//! Format (RFC 4180 with a typed header):
//!
//! * Fields are separated by `,`; records end with `\n` or `\r\n`.
//! * A field may be enclosed in `"`; inside it, `""` is one `"`, and commas
//!   and line breaks are literal.
//! * The first record is the header. Each header field is `name` or
//!   `name:TYPE`, optionally followed by ` NOT NULL`, e.g.
//!   `id:INT64 NOT NULL,name:UTF8,score`. Type names are those of
//!   [`DataType::parse`]. Names are case-sensitive and kept exactly.
//! * Columns without a type are inferred from their values: BOOLEAN if
//!   every non-NULL value is a boolean, else INT64 if every one is an
//!   integer, else FLOAT64 if every one is a number, else UTF8. A column
//!   whose values are all NULL is UTF8.
//! * An empty **unquoted** field is NULL. A quoted empty field (`""`) is
//!   the empty string (valid only in UTF8 columns).
//! * Values: BOOLEAN is `true` or `false` (any case); INT64 is an optional
//!   sign and digits; FLOAT64 is an optional sign, digits with an optional
//!   fraction, and an optional exponent (`1`, `-2.5`, `.5`, `3.`, `1e-3`).
//!   `NaN` and `inf` are rejected. UTF8 is taken verbatim, including
//!   surrounding spaces.
//! * Every record must have as many fields as the header. An empty line is
//!   a record with one empty field: a NULL row in a one-column table, and a
//!   field-count error otherwise. Empty lines at the end of the file are
//!   ignored.

use crate::error::{Error, ErrorKind, Result};
use crate::storage::{Row, Table};
use crate::types::{DataType, Field, Schema, Value};

/// A raw CSV field: its text and whether it was quoted.
#[derive(Debug, Clone, PartialEq)]
struct RawField {
    text: String,
    quoted: bool,
}

fn invalid(msg: String) -> Error {
    Error::new(ErrorKind::InvalidData, msg)
}

/// Splits CSV text into records of raw fields.
fn parse_records(text: &str) -> Result<Vec<(usize, Vec<RawField>)>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut records = Vec::new();
    let mut chars = text.chars().peekable();
    let mut line = 1usize;
    while chars.peek().is_some() {
        let start_line = line;
        let mut fields = Vec::new();
        let mut field = RawField {
            text: String::new(),
            quoted: false,
        };
        loop {
            // Start of a field.
            if chars.peek() == Some(&'"') {
                chars.next();
                field.quoted = true;
                loop {
                    match chars.next() {
                        None => {
                            return Err(invalid(format!(
                                "line {start_line}: unterminated quoted field"
                            )));
                        }
                        Some('"') => {
                            if chars.peek() == Some(&'"') {
                                chars.next();
                                field.text.push('"');
                            } else {
                                break;
                            }
                        }
                        Some(c) => {
                            if c == '\n' {
                                line += 1;
                            }
                            field.text.push(c);
                        }
                    }
                }
                match chars.peek() {
                    None | Some(',') | Some('\n') | Some('\r') => {}
                    Some(c) => {
                        return Err(invalid(format!(
                            "line {line}: unexpected character `{c}` after a closing quote"
                        )));
                    }
                }
            } else {
                while let Some(&c) = chars.peek() {
                    if c == ',' || c == '\n' || c == '\r' {
                        break;
                    }
                    if c == '"' {
                        return Err(invalid(format!(
                            "line {line}: `\"` inside an unquoted field (quote the whole field and write `\"\"`)"
                        )));
                    }
                    field.text.push(c);
                    chars.next();
                }
            }
            fields.push(std::mem::replace(
                &mut field,
                RawField {
                    text: String::new(),
                    quoted: false,
                },
            ));
            match chars.next() {
                Some(',') => continue,
                Some('\r') => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    line += 1;
                    break;
                }
                Some('\n') => {
                    line += 1;
                    break;
                }
                None => break,
                Some(_) => unreachable!("field loops stop only at delimiters"),
            }
        }
        records.push((start_line, fields));
    }
    // Trailing empty lines.
    while records
        .last()
        .is_some_and(|(_, f)| f.len() == 1 && f[0].text.is_empty() && !f[0].quoted)
    {
        records.pop();
    }
    Ok(records)
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn parse_bool(s: &str) -> Option<bool> {
    if s.eq_ignore_ascii_case("true") {
        Some(true)
    } else if s.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

pub(crate) fn parse_int(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if !is_digits(digits) {
        return None;
    }
    s.parse().ok()
}

pub(crate) fn parse_float(s: &str) -> Option<f64> {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (mantissa, None),
    };
    let int_ok = int_part.is_empty() || is_digits(int_part);
    let frac_ok = frac_part.is_none_or(|f| f.is_empty() || is_digits(f));
    let has_digits = !int_part.is_empty() || frac_part.is_some_and(|f| !f.is_empty());
    let exp_ok = exponent.is_none_or(|e| is_digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    if !(int_ok && frac_ok && has_digits && exp_ok) {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_value(field: &RawField, t: DataType) -> Option<Value> {
    if field.text.is_empty() && !field.quoted {
        return Some(Value::Null);
    }
    let s = field.text.as_str();
    Some(match t {
        DataType::Boolean => Value::Boolean(parse_bool(s)?),
        DataType::Int64 => Value::Int64(parse_int(s)?),
        DataType::Float64 => Value::Float64(parse_float(s)?),
        DataType::Utf8 => Value::Utf8(s.to_string()),
        DataType::Null => return None,
    })
}

struct HeaderColumn {
    name: String,
    data_type: Option<DataType>,
    nullable: bool,
}

fn parse_header(fields: &[RawField]) -> Result<Vec<HeaderColumn>> {
    fields
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut spec = f.text.as_str();
            let mut nullable = true;
            let upper = spec.to_ascii_uppercase();
            if upper.ends_with(" NOT NULL") {
                spec = spec[..spec.len() - " NOT NULL".len()].trim_end();
                nullable = false;
            }
            let (name, data_type) = match spec.rsplit_once(':') {
                Some((name, ty)) => {
                    let t = DataType::parse(ty.trim()).ok_or_else(|| {
                        invalid(format!(
                            "header column {}: unknown type `{}` (expected BOOLEAN, INT64, FLOAT64 or UTF8)",
                            i + 1,
                            ty.trim()
                        ))
                    })?;
                    (name, Some(t))
                }
                None => (spec, None),
            };
            if name.is_empty() {
                return Err(invalid(format!("header column {} has no name", i + 1)));
            }
            Ok(HeaderColumn {
                name: name.to_string(),
                data_type,
                nullable,
            })
        })
        .collect()
}

fn infer_type(records: &[(usize, Vec<RawField>)], col: usize) -> DataType {
    let values = || {
        records
            .iter()
            .map(move |(_, r)| &r[col])
            .filter(|f| !(f.text.is_empty() && !f.quoted))
    };
    if values().next().is_none() {
        return DataType::Utf8;
    }
    for t in [DataType::Boolean, DataType::Int64, DataType::Float64] {
        if values().all(|f| parse_value(f, t).is_some()) {
            return t;
        }
    }
    DataType::Utf8
}

/// Parses CSV text into a table named `name`.
pub fn read_csv(name: &str, text: &str) -> Result<Table> {
    let mut records = parse_records(text)?;
    if records.is_empty() {
        return Err(invalid(format!(
            "CSV for table `{name}` is empty: a header line is required"
        )));
    }
    let (_, header_fields) = records.remove(0);
    let header = parse_header(&header_fields)?;
    for (line, r) in &records {
        if r.len() != header.len() {
            return Err(invalid(format!(
                "line {line}: expected {} fields, found {}",
                header.len(),
                r.len()
            )));
        }
    }
    let fields: Vec<Field> = header
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let t = h.data_type.unwrap_or_else(|| infer_type(&records, i));
            Field::new(h.name.clone(), t, h.nullable)
        })
        .collect();
    let mut rows: Vec<Row> = Vec::with_capacity(records.len());
    for (line, r) in &records {
        let row = r
            .iter()
            .zip(&fields)
            .map(|(raw, f)| {
                let v = parse_value(raw, f.data_type).ok_or_else(|| {
                    invalid(format!(
                        "line {line}, column `{}`: `{}` is not a valid {} value",
                        f.name, raw.text, f.data_type
                    ))
                })?;
                if v.is_null() && !f.nullable {
                    return Err(invalid(format!(
                        "line {line}, column `{}`: NULL in a NOT NULL column",
                        f.name
                    )));
                }
                Ok(v)
            })
            .collect::<Result<Row>>()?;
        rows.push(row);
    }
    Table::new(name, Schema::new(fields), rows)
}

/// Reads a CSV file into a table named `name`.
pub fn read_csv_file(name: &str, path: &std::path::Path) -> Result<Table> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        Error::new(
            ErrorKind::Io,
            format!("cannot read `{}`: {e}", path.display()),
        )
    })?;
    read_csv(name, &text)
        .map_err(|e| Error::new(e.kind, format!("{}: {}", path.display(), e.message)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(t: &Table) -> Vec<Vec<Value>> {
        t.rows().to_vec()
    }

    #[test]
    fn typed_header_nulls_and_quotes() {
        let t = read_csv(
            "t",
            "id:INT64 NOT NULL,name:utf8,score:float64,ok:bool\r\n\
             1,\"Smith, J\",2.5,true\r\n\
             2,,,FALSE\r\n\
             3,\"\",-1e3,\r\n\
             4,\"say \"\"hi\"\"\nthere\", .5 ,True\n",
        );
        let e = t.unwrap_err();
        assert!(
            e.message.contains("` .5 ` is not a valid FLOAT64 value"),
            "{}",
            e.message
        );

        let t = read_csv(
            "t",
            "id:INT64 NOT NULL,name:utf8,score:float64,ok:bool\r\n\
             1,\"Smith, J\",2.5,true\r\n\
             2,,,FALSE\r\n\
             3,\"\",-1e3,\r\n\
             4,\"say \"\"hi\"\"\nthere\",.5,True\n\n\n",
        )
        .unwrap();
        assert_eq!(
            t.schema().to_string(),
            "(id INT64 NOT NULL, name UTF8, score FLOAT64, ok BOOLEAN)"
        );
        assert_eq!(
            rows(&t),
            vec![
                vec![1.into(), "Smith, J".into(), 2.5.into(), true.into()],
                vec![2.into(), Value::Null, Value::Null, false.into()],
                vec![3.into(), "".into(), (-1000.0).into(), Value::Null],
                vec![
                    4.into(),
                    "say \"hi\"\nthere".into(),
                    0.5.into(),
                    true.into()
                ],
            ]
        );
    }

    #[test]
    fn type_inference() {
        let t = read_csv(
            "t",
            "b,i,f,s,n,mixed\ntrue,1,1,x,,1\nFALSE,-2,2.5,y,,true\n,,,,,\n",
        )
        .unwrap();
        let types: Vec<DataType> = t.schema().fields.iter().map(|f| f.data_type).collect();
        assert_eq!(
            types,
            vec![
                DataType::Boolean,
                DataType::Int64,
                DataType::Float64,
                DataType::Utf8,
                DataType::Utf8,
                DataType::Utf8
            ]
        );
        assert_eq!(t.rows()[1][2], Value::Float64(2.5));
        assert_eq!(t.rows()[0][2], Value::Float64(1.0));
        assert_eq!(t.rows()[2], vec![Value::Null; 6]);
        // Header-only file: an empty table with inferred UTF8 columns.
        let t = read_csv("t", "a,b:int64\n").unwrap();
        assert_eq!(t.num_rows(), 0);
        assert_eq!(t.schema().to_string(), "(a UTF8, b INT64)");
    }

    #[test]
    fn number_parsing_is_strict() {
        for s in [
            "1", "-1", "+1", "1.5", ".5", "5.", "1e3", "1E-3", "-2.5e+10",
        ] {
            assert!(parse_float(s).is_some(), "{s}");
        }
        for s in [
            "",
            ".",
            "e3",
            "1e",
            "nan",
            "NaN",
            "inf",
            "-infinity",
            "1e999",
            "1_0",
            " 1",
            "0x10",
            "1.2.3",
        ] {
            assert!(parse_float(s).is_none(), "{s}");
        }
        for s in ["0", "-9223372036854775808", "+42"] {
            assert!(parse_int(s).is_some(), "{s}");
        }
        for s in ["", "-", "1.0", "9223372036854775808", " 1", "1e3"] {
            assert!(parse_int(s).is_none(), "{s}");
        }
        assert_eq!(parse_bool("TrUe"), Some(true));
        assert_eq!(parse_bool("1"), None);
    }

    #[test]
    fn malformed_csv_is_rejected() {
        for (text, needle) in [
            ("", "a header line is required"),
            ("a,b\n1\n", "line 2: expected 2 fields, found 1"),
            ("a,b\n1,2,3\n", "line 2: expected 2 fields, found 3"),
            ("a\n\"open\n", "unterminated quoted field"),
            ("a\n\"x\"y\n", "after a closing quote"),
            ("a\nx\"y\n", "inside an unquoted field"),
            (
                "a:int64\nx\n",
                "line 2, column `a`: `x` is not a valid INT64 value",
            ),
            ("a:int64\n\"\"\n", "`` is not a valid INT64 value"),
            ("a:decimal\n1\n", "unknown type `decimal`"),
            (":int64\n1\n", "header column 1 has no name"),
            (
                "a:int64 NOT NULL\n\n1\n",
                "line 2, column `a`: NULL in a NOT NULL column",
            ),
            ("a,a\n1,2\n", "defined more than once"),
            ("a:float64\nnan\n", "not a valid FLOAT64 value"),
        ] {
            let e = read_csv("t", text).unwrap_err();
            assert!(e.message.contains(needle), "{text:?}: {}", e.message);
        }
    }
}
