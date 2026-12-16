//! Data types, values, fields and schemas.
//!
//! Phase 1 supports four column types and NULL:
//!
//! | Type | Values | Notes |
//! |---|---|---|
//! | `BOOLEAN` | `true`, `false` | `false < true` |
//! | `INT64` | signed 64-bit integers | arithmetic is checked |
//! | `FLOAT64` | finite IEEE-754 doubles | NaN and ±infinity never occur |
//! | `UTF8` | UTF-8 strings | ordered by code point |
//! | `NULL` | only `NULL` | the type of an expression that is always NULL; not allowed for table columns |
//!
//! Every type is nullable unless a field says otherwise. The full rules
//! (type compatibility, NULL propagation, comparison) are in
//! `docs/TYPES_AND_NULLS.md`.

use crate::error::{Error, ErrorKind, Result};
use std::cmp::Ordering;
use std::fmt;

/// A logical data type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataType {
    Boolean,
    Int64,
    Float64,
    Utf8,
    /// The type of the `NULL` literal and of expressions that can only
    /// produce NULL. It is compatible with every other type.
    Null,
}

impl DataType {
    pub fn name(self) -> &'static str {
        match self {
            DataType::Boolean => "BOOLEAN",
            DataType::Int64 => "INT64",
            DataType::Float64 => "FLOAT64",
            DataType::Utf8 => "UTF8",
            DataType::Null => "NULL",
        }
    }

    /// Parses a type name as used in CSV headers and the CLI. Accepts the
    /// canonical names and common SQL synonyms, case-insensitively.
    pub fn parse(name: &str) -> Option<DataType> {
        Some(match name.to_ascii_lowercase().as_str() {
            "boolean" | "bool" => DataType::Boolean,
            "int64" | "bigint" | "int" | "integer" => DataType::Int64,
            "float64" | "double" | "float" | "real" => DataType::Float64,
            "utf8" | "string" | "text" | "varchar" => DataType::Utf8,
            _ => return None,
        })
    }

    pub fn is_numeric(self) -> bool {
        matches!(self, DataType::Int64 | DataType::Float64)
    }

    /// The result type of `+ - * /` on operands of these types, or `None`
    /// if arithmetic is not defined for them. INT64 with INT64 stays INT64;
    /// any FLOAT64 operand makes the result FLOAT64; NULL takes the other
    /// operand's type.
    pub fn arithmetic_result(a: DataType, b: DataType) -> Option<DataType> {
        use DataType::*;
        match (a, b) {
            (Int64, Int64) => Some(Int64),
            (Int64 | Float64, Int64 | Float64) => Some(Float64),
            (Null, Null) => Some(Null),
            (Null, t) | (t, Null) if t.is_numeric() => Some(t),
            _ => None,
        }
    }

    /// Whether values of the two types can be compared with `= <> < <= > >=`
    /// and sorted together: the same type, two numeric types, or NULL with
    /// anything.
    pub fn comparable(a: DataType, b: DataType) -> bool {
        a == b || (a.is_numeric() && b.is_numeric()) || a == DataType::Null || b == DataType::Null
    }
}

impl fmt::Display for DataType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A single value.
///
/// `Float64` values are always finite: the engine rejects NaN and infinity
/// on input and turns non-finite arithmetic results into errors. That makes
/// the derived `PartialEq` a true equality on values.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Boolean(bool),
    Int64(i64),
    Float64(f64),
    Utf8(String),
}

impl Value {
    pub fn data_type(&self) -> DataType {
        match self {
            Value::Null => DataType::Null,
            Value::Boolean(_) => DataType::Boolean,
            Value::Int64(_) => DataType::Int64,
            Value::Float64(_) => DataType::Float64,
            Value::Utf8(_) => DataType::Utf8,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Whether this value may be stored in a column of type `t`. NULL fits
    /// every type (nullability is checked separately); otherwise the types
    /// must match exactly.
    pub fn fits(&self, t: DataType) -> bool {
        self.is_null() || self.data_type() == t
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Value {
        Value::Boolean(v)
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Value {
        Value::Int64(v)
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Value {
        Value::Float64(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Value {
        Value::Utf8(v.to_string())
    }
}
impl From<String> for Value {
    fn from(v: String) -> Value {
        Value::Utf8(v)
    }
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(v: Option<T>) -> Value {
        v.map_or(Value::Null, Into::into)
    }
}

/// Formats a float for display: the shortest text that reads back as the
/// same value, always with a `.` or an exponent (`2.0`, `0.1`, `1e20`).
pub fn format_float(v: f64) -> String {
    crate::ast::format_float(v)
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("NULL"),
            Value::Boolean(b) => write!(f, "{b}"),
            Value::Int64(v) => write!(f, "{v}"),
            Value::Float64(v) => f.write_str(&format_float(*v)),
            Value::Utf8(s) => f.write_str(s),
        }
    }
}

/// Compares an integer with a float exactly, without rounding the integer
/// to a float first. (`i as f64` would make 2^53 + 1 equal to 2^53.)
pub fn compare_int_float(i: i64, f: f64) -> Ordering {
    // 2^63 as f64 is exact.
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    if f >= TWO_63 {
        return Ordering::Less;
    }
    if f < -TWO_63 {
        return Ordering::Greater;
    }
    let t = f.trunc();
    // `t` is in [-2^63, 2^63), so the conversion is exact.
    let ti = t as i64;
    match i.cmp(&ti) {
        Ordering::Equal => {
            // Same integer part: the fraction decides.
            let frac = f - t;
            if frac > 0.0 {
                Ordering::Less
            } else if frac < 0.0 {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        }
        other => other,
    }
}

/// Compares two non-NULL values of comparable types (see
/// [`DataType::comparable`]). Returns `None` if either value is NULL or the
/// types cannot be compared; the binder rules out the latter before
/// execution.
///
/// Numbers compare by exact mathematical value, so `-0.0 = 0.0`,
/// `1 = 1.0`, and `9007199254740993 > 9007199254740992.0`. Strings compare
/// by Unicode code point (equivalently, by UTF-8 bytes). `false < true`.
pub fn compare_values(a: &Value, b: &Value) -> Option<Ordering> {
    use Value::*;
    match (a, b) {
        (Boolean(x), Boolean(y)) => Some(x.cmp(y)),
        (Int64(x), Int64(y)) => Some(x.cmp(y)),
        (Float64(x), Float64(y)) => x.partial_cmp(y),
        (Int64(x), Float64(y)) => Some(compare_int_float(*x, *y)),
        (Float64(x), Int64(y)) => Some(compare_int_float(*y, *x).reverse()),
        (Utf8(x), Utf8(y)) => Some(x.as_bytes().cmp(y.as_bytes())),
        _ => None,
    }
}

/// A named, typed column.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Field {
    pub name: String,
    pub data_type: DataType,
    /// Whether the column may contain NULL.
    pub nullable: bool,
}

impl Field {
    pub fn new(name: impl Into<String>, data_type: DataType, nullable: bool) -> Field {
        Field {
            name: name.into(),
            data_type,
            nullable,
        }
    }

    /// A nullable field.
    pub fn nullable(name: impl Into<String>, data_type: DataType) -> Field {
        Field::new(name, data_type, true)
    }
}

/// An ordered list of fields.
///
/// A query result's schema may contain duplicate names (`SELECT a, a`);
/// a table's schema may not, which [`Schema::validate_for_table`] checks.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Schema {
    pub fields: Vec<Field>,
}

impl Schema {
    pub fn new(fields: Vec<Field>) -> Schema {
        Schema { fields }
    }

    pub fn len(&self) -> usize {
        self.fields.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    pub fn field(&self, i: usize) -> &Field {
        &self.fields[i]
    }

    /// Index of the column with exactly this name (names are case-sensitive).
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    pub fn names(&self) -> Vec<&str> {
        self.fields.iter().map(|f| f.name.as_str()).collect()
    }

    /// Checks the rules for a table schema: at least one column, non-empty
    /// and unique column names, and no column of type NULL.
    pub fn validate_for_table(&self) -> Result<()> {
        if self.fields.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "a table must have at least one column",
            ));
        }
        for (i, f) in self.fields.iter().enumerate() {
            if f.name.is_empty() {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("column {} has an empty name", i + 1),
                ));
            }
            if f.data_type == DataType::Null {
                return Err(Error::new(
                    ErrorKind::Type,
                    format!("column `{}` cannot have type NULL", f.name),
                ));
            }
            if self.fields[..i].iter().any(|g| g.name == f.name) {
                return Err(Error::new(
                    ErrorKind::DuplicateColumn,
                    format!("column `{}` is defined more than once", f.name),
                ));
            }
        }
        Ok(())
    }
}

impl fmt::Display for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(")?;
        for (i, field) in self.fields.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            crate::ast::write_identifier(f, &field.name)?;
            write!(f, " {}", field.data_type)?;
            if !field.nullable {
                f.write_str(" NOT NULL")?;
            }
        }
        f.write_str(")")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DataType::*;

    #[test]
    fn type_names_and_synonyms() {
        for t in [Boolean, Int64, Float64, Utf8] {
            assert_eq!(DataType::parse(t.name()), Some(t));
        }
        assert_eq!(DataType::parse("BIGINT"), Some(Int64));
        assert_eq!(DataType::parse("double"), Some(Float64));
        assert_eq!(DataType::parse("Text"), Some(Utf8));
        assert_eq!(DataType::parse("bool"), Some(Boolean));
        assert_eq!(DataType::parse("null"), None);
        assert_eq!(DataType::parse("decimal"), None);
    }

    #[test]
    fn arithmetic_and_comparison_compatibility() {
        assert_eq!(DataType::arithmetic_result(Int64, Int64), Some(Int64));
        assert_eq!(DataType::arithmetic_result(Int64, Float64), Some(Float64));
        assert_eq!(DataType::arithmetic_result(Float64, Int64), Some(Float64));
        assert_eq!(DataType::arithmetic_result(Null, Int64), Some(Int64));
        assert_eq!(DataType::arithmetic_result(Float64, Null), Some(Float64));
        assert_eq!(DataType::arithmetic_result(Null, Null), Some(Null));
        assert_eq!(DataType::arithmetic_result(Utf8, Int64), None);
        assert_eq!(DataType::arithmetic_result(Boolean, Boolean), None);
        assert_eq!(DataType::arithmetic_result(Null, Utf8), None);

        assert!(DataType::comparable(Int64, Float64));
        assert!(DataType::comparable(Utf8, Utf8));
        assert!(DataType::comparable(Boolean, Null));
        assert!(DataType::comparable(Null, Null));
        assert!(!DataType::comparable(Utf8, Int64));
        assert!(!DataType::comparable(Boolean, Int64));
    }

    #[test]
    fn values_fit_and_null() {
        assert!(Value::Null.fits(Int64));
        assert!(Value::Int64(1).fits(Int64));
        assert!(
            !Value::Int64(1).fits(Float64),
            "no implicit widening on storage"
        );
        assert!(!Value::Utf8("1".into()).fits(Int64));
        assert_eq!(Value::from(Some(3i64)), Value::Int64(3));
        assert_eq!(Value::from(None::<i64>), Value::Null);
        assert_eq!(Value::Null.data_type(), Null);
    }

    #[test]
    fn display() {
        assert_eq!(Value::Float64(2.0).to_string(), "2.0");
        assert_eq!(Value::Float64(0.1).to_string(), "0.1");
        assert_eq!(Value::Float64(1e20).to_string(), "1e20");
        assert_eq!(Value::Float64(-0.0).to_string(), "-0.0");
        assert_eq!(Value::Boolean(true).to_string(), "true");
        assert_eq!(Value::Null.to_string(), "NULL");
        let s = Schema::new(vec![
            Field::new("id", Int64, false),
            Field::nullable("Name", Utf8),
        ]);
        assert_eq!(s.to_string(), "(id INT64 NOT NULL, \"Name\" UTF8)");
    }

    #[test]
    fn exact_numeric_comparison() {
        let two53 = 9_007_199_254_740_992i64;
        assert_eq!(
            compare_int_float(two53 + 1, two53 as f64),
            Ordering::Greater
        );
        assert_eq!(compare_int_float(two53, two53 as f64), Ordering::Equal);
        assert_eq!(compare_int_float(1, 1.5), Ordering::Less);
        assert_eq!(compare_int_float(2, 1.5), Ordering::Greater);
        assert_eq!(compare_int_float(-1, -1.5), Ordering::Greater);
        assert_eq!(compare_int_float(-2, -1.5), Ordering::Less);
        assert_eq!(compare_int_float(0, -0.0), Ordering::Equal);
        assert_eq!(compare_int_float(i64::MAX, i64::MAX as f64), Ordering::Less);
        assert_eq!(
            compare_int_float(i64::MIN, i64::MIN as f64),
            Ordering::Equal
        );
        assert_eq!(compare_int_float(i64::MIN, -1e19), Ordering::Greater);
        assert_eq!(compare_int_float(i64::MAX, 1e300), Ordering::Less);
        assert_eq!(
            compare_values(&Value::Float64(0.5), &Value::Int64(0)),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_values(&Value::Float64(-0.0), &Value::Float64(0.0)),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_values(&Value::Utf8("B".into()), &Value::Utf8("a".into())),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_values(&Value::Utf8("z".into()), &Value::Utf8("é".into())),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_values(&Value::Boolean(false), &Value::Boolean(true)),
            Some(Ordering::Less)
        );
        assert_eq!(compare_values(&Value::Null, &Value::Int64(1)), None);
        assert_eq!(
            compare_values(&Value::Utf8("1".into()), &Value::Int64(1)),
            None
        );
    }

    #[test]
    fn table_schema_validation() {
        let ok = Schema::new(vec![
            Field::nullable("a", Int64),
            Field::nullable("A", Utf8),
        ]);
        assert!(ok.validate_for_table().is_ok(), "names are case-sensitive");
        let dup = Schema::new(vec![
            Field::nullable("a", Int64),
            Field::nullable("a", Utf8),
        ]);
        assert_eq!(
            dup.validate_for_table().unwrap_err().kind,
            ErrorKind::DuplicateColumn
        );
        let empty = Schema::new(vec![]);
        assert_eq!(
            empty.validate_for_table().unwrap_err().kind,
            ErrorKind::InvalidData
        );
        let null = Schema::new(vec![Field::nullable("a", Null)]);
        assert_eq!(null.validate_for_table().unwrap_err().kind, ErrorKind::Type);
        let unnamed = Schema::new(vec![Field::nullable("", Int64)]);
        assert_eq!(
            unnamed.validate_for_table().unwrap_err().kind,
            ErrorKind::InvalidData
        );
        assert_eq!(ok.index_of("A"), Some(1));
        assert_eq!(ok.index_of("b"), None);
    }
}
