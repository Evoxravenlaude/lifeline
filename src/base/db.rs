//! Port of `lifeline-ts/src/core/db.ts`: a thin query layer over Postgres (DATABASE_URL, Supabase in production).
//!
//! It behaves like node-pg so the TypeScript SQL can be copied verbatim:
//! * Parameters go as **text with the type left for Postgres to infer** ([`P`]), exactly like node-pg. No
//!   "expected INT4, got i64" surprises: pass numbers, strings, dates, JSON, arrays; Postgres casts.
//! * Rows come back as [`Row`]s with lenient, JS-like getters (`row.i64("n")` reads int4, int8, numeric or text).
//!   [`Row::to_json`] gives node-pg's JSON shape (int8 and numeric as strings, timestamps as ISO strings).
//! * A parameterless string with several statements runs as a batch (node-pg's simple query protocol).
//!
//! The embedded PGlite fallback of the TypeScript app (empty DATABASE_URL) is not ported: Rust needs Postgres.

use crate::js::{iso, js_num_str};
use anyhow::{anyhow, Context, Result};
use bytes::BytesMut;
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use serde_json::{Map, Value};
use std::error::Error as StdError;
use std::sync::atomic::{AtomicI64, Ordering as AtomicOrdering};
use std::sync::Arc;
use tokio::sync::OnceCell;
use tokio_postgres::types::{to_sql_checked, Format, FromSql, IsNull, Kind, ToSql, Type};

// ---------------------------------------------------------------- parameters

/// A query parameter, sent the way node-pg sends one: as text, type inferred by Postgres. Build with `.into()`
/// or the [`params!`](crate::params) macro: `db.query(sql, params![user.id, text, now, P::json(&v)])`.
#[derive(Debug, Clone, PartialEq)]
pub enum P {
    Null,
    Text(String),
}

impl P {
    /// `JSON.stringify(v)`: what TypeScript passed for jsonb columns.
    pub fn json<T: serde::Serialize + ?Sized>(v: &T) -> P {
        P::Text(serde_json::to_string(v).unwrap_or_else(|_| "null".into()))
    }
    /// A Postgres array literal, as node-pg sends a JS array (`'{"a","b"}'`, `'{1,2}'`).
    pub fn array<I: IntoIterator<Item = T>, T: Into<P>>(items: I) -> P {
        let parts: Vec<String> = items
            .into_iter()
            .map(|x| match x.into() {
                P::Null => "NULL".to_string(),
                P::Text(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
            })
            .collect();
        P::Text(format!("{{{}}}", parts.join(",")))
    }
}

impl ToSql for P {
    fn to_sql(&self, _ty: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn StdError + Sync + Send>> {
        match self {
            P::Null => Ok(IsNull::Yes),
            P::Text(s) => {
                out.extend_from_slice(s.as_bytes());
                Ok(IsNull::No)
            }
        }
    }
    fn accepts(_ty: &Type) -> bool {
        true
    }
    fn encode_format(&self, _ty: &Type) -> Format {
        Format::Text
    }
    to_sql_checked!();
}

impl From<&str> for P {
    fn from(v: &str) -> P { P::Text(v.to_string()) }
}
impl From<String> for P {
    fn from(v: String) -> P { P::Text(v) }
}
impl From<&String> for P {
    fn from(v: &String) -> P { P::Text(v.clone()) }
}
impl From<i64> for P {
    fn from(v: i64) -> P { P::Text(v.to_string()) }
}
impl From<&i64> for P {
    fn from(v: &i64) -> P { P::Text(v.to_string()) }
}
impl From<i32> for P {
    fn from(v: i32) -> P { P::Text(v.to_string()) }
}
impl From<u32> for P {
    fn from(v: u32) -> P { P::Text(v.to_string()) }
}
impl From<usize> for P {
    fn from(v: usize) -> P { P::Text(v.to_string()) }
}
impl From<f64> for P {
    /// `String(n)`, so NaN goes as 'NaN' like node-pg.
    fn from(v: f64) -> P { P::Text(js_num_str(v)) }
}
impl From<bool> for P {
    fn from(v: bool) -> P { P::Text(if v { "true" } else { "false" }.into()) }
}
impl From<DateTime<Utc>> for P {
    /// node-pg's dateToString in a UTC process: `2026-03-10T09:00:00.000+00:00`.
    fn from(v: DateTime<Utc>) -> P { P::Text(v.format("%Y-%m-%dT%H:%M:%S%.3f+00:00").to_string()) }
}
impl From<&DateTime<Utc>> for P {
    fn from(v: &DateTime<Utc>) -> P { (*v).into() }
}
impl From<NaiveDate> for P {
    fn from(v: NaiveDate) -> P { P::Text(v.format("%Y-%m-%d").to_string()) }
}
impl From<Value> for P {
    /// node-pg's prepareValue for a JS value: null → NULL, string as is, number/boolean as text, array → Postgres
    /// array literal, object → JSON. For jsonb columns TypeScript called JSON.stringify first: use [`P::json`].
    fn from(v: Value) -> P { P::from(&v) }
}
impl From<&Value> for P {
    fn from(v: &Value) -> P {
        match v {
            Value::Null => P::Null,
            Value::String(s) => P::Text(s.clone()),
            Value::Bool(b) => (*b).into(),
            Value::Number(n) => P::Text(n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string())),
            Value::Array(a) => P::array(a.iter().map(P::from)),
            Value::Object(_) => P::json(v),
        }
    }
}
impl From<Vec<i64>> for P {
    fn from(v: Vec<i64>) -> P { P::Text(format!("{{{}}}", v.iter().map(i64::to_string).collect::<Vec<_>>().join(","))) }
}
impl From<&[i64]> for P {
    fn from(v: &[i64]) -> P { v.to_vec().into() }
}
impl From<Vec<String>> for P {
    fn from(v: Vec<String>) -> P { P::array(v) }
}
impl From<&[String]> for P {
    fn from(v: &[String]) -> P { P::array(v.iter().cloned()) }
}
impl From<Vec<&str>> for P {
    fn from(v: Vec<&str>) -> P { P::array(v) }
}
impl<T: Into<P>> From<Option<T>> for P {
    fn from(v: Option<T>) -> P { v.map(Into::into).unwrap_or(P::Null) }
}

/// `params![a, b, c]` → `Vec<P>` (each through `Into<P>`).
#[macro_export]
macro_rules! params {
    () => { ::std::vec::Vec::<$crate::base::db::P>::new() };
    ($($x:expr),+ $(,)?) => { vec![$($crate::base::db::P::from($x)),+] };
}

// ---------------------------------------------------------------- rows

/// One column value, as node-pg would have parsed it.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Bool(bool),
    /// int2, int4, oid (a JS number in node-pg)
    Int(i64),
    /// int8 (node-pg gives a string)
    BigInt(i64),
    /// float4, float8
    Float(f64),
    /// numeric (node-pg gives a string)
    Numeric(String),
    /// text, varchar, char, name, uuid, citext, inet, time, and anything else Postgres can render as text
    Text(String),
    /// json, jsonb (parsed)
    Json(Value),
    /// timestamptz, and timestamp read as UTC (the server's zone)
    Time(DateTime<Utc>),
    /// date (node-pg gives a Date at UTC midnight)
    Date(NaiveDate),
    Bytes(Vec<u8>),
    Array(Vec<Cell>),
    /// interval
    Interval { months: i32, days: i32, micros: i64 },
}

impl Cell {
    pub fn is_null(&self) -> bool {
        matches!(self, Cell::Null)
    }
    /// node-pg's JSON shape for this value.
    pub fn to_json(&self) -> Value {
        match self {
            Cell::Null => Value::Null,
            Cell::Bool(b) => Value::Bool(*b),
            Cell::Int(i) => Value::from(*i),
            Cell::BigInt(i) => Value::String(i.to_string()),
            Cell::Float(f) => crate::js::num(*f),
            Cell::Numeric(s) | Cell::Text(s) => Value::String(s.clone()),
            Cell::Json(v) => v.clone(),
            Cell::Time(t) => Value::String(iso(t)),
            Cell::Date(d) => Value::String(format!("{}T00:00:00.000Z", d.format("%Y-%m-%d"))),
            Cell::Bytes(b) => Value::Object(Map::from_iter([
                ("type".to_string(), Value::String("Buffer".into())),
                ("data".to_string(), Value::Array(b.iter().map(|x| Value::from(*x)).collect())),
            ])),
            Cell::Array(a) => Value::Array(a.iter().map(Cell::to_json).collect()),
            Cell::Interval { months, days, micros } => {
                let mut m = Map::new();
                let (years, months) = (months / 12, months % 12);
                let secs = micros / 1_000_000;
                let (h, mi, s, ms) = (secs / 3600, (secs % 3600) / 60, secs % 60, (micros % 1_000_000) as f64 / 1000.0);
                for (k, v) in [("years", years as i64), ("months", months as i64), ("days", *days as i64), ("hours", h), ("minutes", mi), ("seconds", s)] {
                    if v != 0 {
                        m.insert(k.into(), Value::from(v));
                    }
                }
                if ms != 0.0 {
                    m.insert("milliseconds".into(), crate::js::num(ms));
                }
                Value::Object(m)
            }
        }
    }
}

/// A result row. Column lookups by name; a missing column reads as `Cell::Null` (JS `undefined`).
#[derive(Debug, Clone)]
pub struct Row {
    cols: Arc<Vec<String>>,
    vals: Vec<Cell>,
}

static NULL_CELL: Cell = Cell::Null;

impl Row {
    pub fn new(cols: Vec<String>, vals: Vec<Cell>) -> Row {
        Row { cols: Arc::new(cols), vals }
    }
    pub fn columns(&self) -> &[String] {
        &self.cols
    }
    pub fn has(&self, col: &str) -> bool {
        self.cols.iter().any(|c| c == col)
    }
    /// The raw cell (`Cell::Null` when the column is missing or NULL).
    pub fn get(&self, col: &str) -> &Cell {
        self.cols.iter().position(|c| c == col).map(|i| &self.vals[i]).unwrap_or(&NULL_CELL)
    }
    pub fn is_null(&self, col: &str) -> bool {
        self.get(col).is_null()
    }
    /// Text-ish value: text, numeric and int8 as written; numbers via `String(n)`; booleans "true"/"false";
    /// a JSON string as its string, other JSON as its JSON text; timestamps as ISO. None for NULL.
    pub fn str(&self, col: &str) -> Option<String> {
        match self.get(col) {
            Cell::Null => None,
            Cell::Text(s) | Cell::Numeric(s) => Some(s.clone()),
            Cell::Int(i) | Cell::BigInt(i) => Some(i.to_string()),
            Cell::Float(f) => Some(js_num_str(*f)),
            Cell::Bool(b) => Some(b.to_string()),
            Cell::Json(Value::String(s)) => Some(s.clone()),
            Cell::Json(v) => Some(v.to_string()),
            Cell::Time(t) => Some(iso(t)),
            Cell::Date(d) => Some(d.format("%Y-%m-%d").to_string()),
            c => Some(c.to_json().to_string()),
        }
    }
    /// `row.col ?? ""` for text.
    pub fn string(&self, col: &str) -> String {
        self.str(col).unwrap_or_default()
    }
    /// `Number(row.col)` as an f64; None for NULL. Text that isn't a number gives NaN, like JS.
    pub fn f64(&self, col: &str) -> Option<f64> {
        match self.get(col) {
            Cell::Null => None,
            Cell::Int(i) | Cell::BigInt(i) => Some(*i as f64),
            Cell::Float(f) => Some(*f),
            Cell::Numeric(s) | Cell::Text(s) => Some(crate::js::js_number(s)),
            Cell::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Cell::Json(Value::Number(n)) => n.as_f64(),
            Cell::Json(Value::String(s)) => Some(crate::js::js_number(s)),
            Cell::Time(t) => Some(t.timestamp_millis() as f64),
            _ => Some(f64::NAN),
        }
    }
    /// Integer view of [`Row::f64`] (truncates); None for NULL or NaN.
    pub fn i64(&self, col: &str) -> Option<i64> {
        self.f64(col).filter(|f| f.is_finite()).map(|f| f as i64)
    }
    /// `Number(row.col ?? 0)`.
    pub fn num(&self, col: &str) -> f64 {
        self.f64(col).unwrap_or(0.0)
    }
    pub fn int(&self, col: &str) -> i64 {
        self.i64(col).unwrap_or(0)
    }
    /// Booleans (and JS truthiness of anything else); None for NULL.
    pub fn bool(&self, col: &str) -> Option<bool> {
        match self.get(col) {
            Cell::Null => None,
            Cell::Bool(b) => Some(*b),
            c => Some(crate::js::truthy(&c.to_json())),
        }
    }
    /// `!!row.col`.
    pub fn flag(&self, col: &str) -> bool {
        self.bool(col).unwrap_or(false)
    }
    /// JSON columns as parsed values; JSON stored as a string column is parsed too (TypeScript did
    /// `typeof x === "string" ? JSON.parse(x) : x`). Everything else in node-pg's JSON shape. NULL → Value::Null.
    pub fn json(&self, col: &str) -> Value {
        match self.get(col) {
            Cell::Json(v) => match v {
                Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| v.clone()),
                _ => v.clone(),
            },
            Cell::Text(s) => serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone())),
            c => c.to_json(),
        }
    }
    /// Timestamps (and dates at UTC midnight, and parseable text).
    pub fn time(&self, col: &str) -> Option<DateTime<Utc>> {
        match self.get(col) {
            Cell::Time(t) => Some(*t),
            Cell::Date(d) => Some(Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0)?)),
            Cell::Text(s) => crate::js::parse_js_date(s),
            Cell::Int(ms) | Cell::BigInt(ms) => Some(crate::js::from_ms(*ms)),
            _ => None,
        }
    }
    pub fn date(&self, col: &str) -> Option<NaiveDate> {
        match self.get(col) {
            Cell::Date(d) => Some(*d),
            Cell::Time(t) => Some(t.date_naive()),
            Cell::Text(s) => NaiveDate::parse_from_str(&s[..s.len().min(10)], "%Y-%m-%d").ok(),
            _ => None,
        }
    }
    /// Text arrays (`text[]`), and JSON arrays of strings.
    pub fn strings(&self, col: &str) -> Vec<String> {
        match self.get(col) {
            Cell::Array(a) => a.iter().filter_map(|c| match c {
                Cell::Text(s) | Cell::Numeric(s) => Some(s.clone()),
                Cell::Int(i) | Cell::BigInt(i) => Some(i.to_string()),
                Cell::Null => None,
                c => Some(c.to_json().to_string()),
            }).collect(),
            Cell::Json(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            _ => Vec::new(),
        }
    }
    /// The whole row as node-pg would serialize it (`c.json(rows)` in the web server).
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        for (c, v) in self.cols.iter().zip(&self.vals) {
            m.insert(c.clone(), v.to_json());
        }
        Value::Object(m)
    }
}

/// Reads any column as raw bytes plus its type; decoded below like node-pg would.
struct Raw(Option<Cell>);

impl<'a> FromSql<'a> for Raw {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn StdError + Sync + Send>> {
        Ok(Raw(Some(decode(ty, raw)?)))
    }
    fn from_sql_null(_ty: &Type) -> Result<Self, Box<dyn StdError + Sync + Send>> {
        Ok(Raw(None))
    }
    fn accepts(_ty: &Type) -> bool {
        true
    }
}

const PG_EPOCH_DAYS: i64 = 10_957; // 2000-01-01 - 1970-01-01

fn be_i64(b: &[u8]) -> Result<i64, Box<dyn StdError + Sync + Send>> {
    Ok(i64::from_be_bytes(b.get(..8).ok_or("short")?.try_into()?))
}
fn be_i32(b: &[u8]) -> Result<i32, Box<dyn StdError + Sync + Send>> {
    Ok(i32::from_be_bytes(b.get(..4).ok_or("short")?.try_into()?))
}

fn decode(ty: &Type, raw: &[u8]) -> Result<Cell, Box<dyn StdError + Sync + Send>> {
    if let Kind::Array(elem) = ty.kind() {
        return decode_array(elem, raw);
    }
    if let Kind::Domain(inner) = ty.kind() {
        return decode(inner, raw);
    }
    if let Kind::Enum(_) = ty.kind() {
        return Ok(Cell::Text(String::from_utf8_lossy(raw).into_owned()));
    }
    Ok(match *ty {
        Type::BOOL => Cell::Bool(raw.first() == Some(&1)),
        Type::INT2 => Cell::Int(i16::from_be_bytes(raw.get(..2).ok_or("short")?.try_into()?) as i64),
        Type::INT4 => Cell::Int(be_i32(raw)? as i64),
        Type::OID => Cell::Int(u32::from_be_bytes(raw.get(..4).ok_or("short")?.try_into()?) as i64),
        Type::INT8 => Cell::BigInt(be_i64(raw)?),
        Type::FLOAT4 => Cell::Float(f32::from_be_bytes(raw.get(..4).ok_or("short")?.try_into()?) as f64),
        Type::FLOAT8 => Cell::Float(f64::from_be_bytes(raw.get(..8).ok_or("short")?.try_into()?)),
        Type::NUMERIC => {
            // NaN numeric has sign 0xC000
            if raw.len() >= 6 && u16::from_be_bytes([raw[4], raw[5]]) == 0xC000 {
                Cell::Numeric("NaN".into())
            } else {
                Cell::Numeric(rust_decimal::Decimal::from_sql(ty, raw)?.to_string())
            }
        }
        Type::JSON => Cell::Json(serde_json::from_slice(raw)?),
        Type::JSONB => Cell::Json(serde_json::from_slice(raw.get(1..).ok_or("short")?)?),
        Type::TIMESTAMPTZ | Type::TIMESTAMP => {
            let us = be_i64(raw)?;
            match us {
                i64::MAX | i64::MIN => Cell::Text(if us == i64::MAX { "infinity".into() } else { "-infinity".into() }),
                _ => Cell::Time(crate::js::from_ms(0) + chrono::Duration::microseconds(us + PG_EPOCH_DAYS * 86_400_000_000)),
            }
        }
        Type::DATE => {
            let d = be_i32(raw)? as i64;
            NaiveDate::from_num_days_from_ce_opt((d + PG_EPOCH_DAYS + 719_163) as i32).map(Cell::Date).unwrap_or(Cell::Null)
        }
        Type::TIME => {
            let us = be_i64(raw)?;
            let (s, frac) = (us / 1_000_000, us % 1_000_000);
            let base = format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60);
            Cell::Text(if frac > 0 { format!("{base}.{}", format!("{frac:06}").trim_end_matches('0')) } else { base })
        }
        Type::INTERVAL => Cell::Interval { micros: be_i64(raw)?, days: be_i32(&raw[8..])?, months: be_i32(&raw[12..])? },
        Type::UUID => {
            let h = hex::encode(raw);
            Cell::Text(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
        }
        Type::BYTEA => Cell::Bytes(raw.to_vec()),
        Type::CHAR => Cell::Text((raw.first().copied().unwrap_or(0) as char).to_string()),
        // text, varchar, bpchar, name, citext, unknown, xml, ... arrive as UTF-8 in binary form too
        _ => Cell::Text(String::from_utf8(raw.to_vec()).map_err(|_| format!("column type {} isn't supported; cast it to ::text", ty.name()))?),
    })
}

fn decode_array(elem: &Type, raw: &[u8]) -> Result<Cell, Box<dyn StdError + Sync + Send>> {
    let ndim = be_i32(raw)? as usize;
    if ndim == 0 {
        return Ok(Cell::Array(vec![]));
    }
    let mut dims = Vec::with_capacity(ndim);
    let mut off = 12;
    for _ in 0..ndim {
        dims.push(be_i32(&raw[off..])? as usize);
        off += 8;
    }
    let total: usize = dims.iter().product();
    let mut flat = Vec::with_capacity(total);
    for _ in 0..total {
        let len = be_i32(&raw[off..])?;
        off += 4;
        if len < 0 {
            flat.push(Cell::Null);
        } else {
            let len = len as usize;
            flat.push(decode(elem, &raw[off..off + len])?);
            off += len;
        }
    }
    // nest for multi-dimensional arrays
    fn nest(flat: &mut std::vec::IntoIter<Cell>, dims: &[usize]) -> Cell {
        if dims.len() == 1 {
            return Cell::Array(flat.take(dims[0]).collect());
        }
        Cell::Array((0..dims[0]).map(|_| nest(flat, &dims[1..])).collect())
    }
    Ok(nest(&mut flat.into_iter(), &dims))
}

fn to_row(r: &tokio_postgres::Row) -> Result<Row> {
    let cols: Vec<String> = r.columns().iter().map(|c| c.name().to_string()).collect();
    let mut vals = Vec::with_capacity(cols.len());
    for (i, col) in cols.iter().enumerate() {
        let Raw(c) = r.try_get::<_, Raw>(i).with_context(|| format!("reading column {col}"))?;
        vals.push(c.unwrap_or(Cell::Null));
    }
    Ok(Row::new(cols, vals))
}

// ---------------------------------------------------------------- the database

/// A handle to the pool. Cheap to clone; pass it around like the TypeScript `db`.
#[derive(Clone)]
pub struct Db {
    pool: Pool,
    /// When idle connections were last swept (ms), see [`Db::sweep_idle`].
    swept: Arc<AtomicI64>,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Db")
    }
}

/// Whether a parameterless SQL string holds more than one statement (a `;` outside quotes, comments and
/// dollar-quoted bodies, with something after it).
fn is_multi_statement(sql: &str) -> bool {
    let b = sql.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\'' | b'"' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 1;
            }
            b'$' => {
                // $tag$ ... $tag$
                if let Some(end) = sql[i + 1..].find('$') {
                    let tag = &sql[i..i + end + 2];
                    if tag[1..tag.len() - 1].chars().all(|c| c.is_alphanumeric() || c == '_')
                        && let Some(close) = sql[i + tag.len()..].find(tag)
                    {
                        i += tag.len() + close + tag.len();
                        continue;
                    }
                }
            }
            b';' => {
                if sql[i + 1..].trim().trim_start_matches(';').trim().is_empty() {
                    return false;
                }
                return true;
            }
            _ => {}
        }
        i += 1;
    }
    false
}

impl Db {
    /// Opens a pool on a Postgres URL. sslmode follows node-pg: none = plain; `require`/`verify-*`/`prefer` = TLS
    /// with certificate checks; `no-verify` = TLS without them. Unknown URL options are ignored, as node-pg does.
    pub async fn connect(url: &str) -> Result<Db> {
        let mut u = url::Url::parse(url).context("DATABASE_URL isn't a valid URL")?;
        let mut ssl = String::new();
        let mut keep: Vec<(String, String)> = Vec::new();
        for (k, v) in u.query_pairs() {
            match k.as_ref() {
                "sslmode" => ssl = v.to_string(),
                "application_name" | "options" | "connect_timeout" | "keepalives" | "keepalives_idle" => keep.push((k.to_string(), v.to_string())),
                _ => {}
            }
        }
        u.set_query(None);
        if !keep.is_empty() {
            u.query_pairs_mut().extend_pairs(keep);
        }
        let mut cfg: tokio_postgres::Config = u.as_str().parse().context("DATABASE_URL couldn't be read as a Postgres URL")?;
        cfg.ssl_mode(tokio_postgres::config::SslMode::Disable);
        let mgr_cfg = ManagerConfig { recycling_method: RecyclingMethod::Fast };
        let mgr = if ssl.is_empty() || ssl == "disable" {
            Manager::from_config(cfg, tokio_postgres::NoTls, mgr_cfg)
        } else {
            cfg.ssl_mode(tokio_postgres::config::SslMode::Require);
            Manager::from_config(cfg, tls_connector(ssl == "no-verify"), mgr_cfg)
        };
        // node-pg's Pool default: 10 connections.
        let pool = Pool::builder(mgr).max_size(10).build().context("building the database pool")?;
        Ok(Db { pool, swept: Arc::new(AtomicI64::new(0)) })
    }

    /// node-pg closes a client after 10 seconds idle (idleTimeoutMillis); deadpool would keep every connection a
    /// busy moment opened, each with its TLS session, read buffer and statement cache. Those are closed here, all but
    /// the freshest: the scheduler asks every 30 seconds, and a new TLS session and login each time would cost more
    /// traffic and CPU than one open connection holds. Runs from `query` (at most every 10 s, and only when more than
    /// one connection sits idle), so an idle process has no timer of its own to wake for.
    fn sweep_idle(&self) {
        const IDLE: std::time::Duration = std::time::Duration::from_secs(10);
        if self.pool.status().available <= 1 {
            return;
        }
        let now = crate::js::now_ms();
        let last = self.swept.load(AtomicOrdering::Relaxed);
        if now - last < 10_000 || self.swept.compare_exchange(last, now, AtomicOrdering::Relaxed, AtomicOrdering::Relaxed).is_err() {
            return;
        }
        let mut freshest = std::time::Duration::MAX;
        self.pool.retain(|_, m| {
            freshest = freshest.min(m.last_used());
            true
        });
        let mut warm = false;
        self.pool.retain(|_, m| {
            let idle = m.last_used();
            let keep = idle < IDLE || (!warm && idle <= freshest + std::time::Duration::from_secs(1));
            warm |= keep;
            keep
        });
    }

    /// `db.query(sql, params)`: every row.
    pub async fn query(&self, sql: &str, params: impl AsRef<[P]>) -> Result<Vec<Row>> {
        let params = params.as_ref();
        self.sweep_idle();
        let client = self.pool.get().await.map_err(|e| anyhow!("database unavailable: {e}"))?;
        if params.is_empty() && is_multi_statement(sql) {
            client.batch_execute(sql).await.map_err(|e| pg_err(e, sql))?;
            return Ok(Vec::new());
        }
        let stmt = client.prepare_cached(sql).await.map_err(|e| pg_err(e, sql))?;
        let refs: Vec<&(dyn ToSql + Sync)> = params.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
        let rows = client.query(&stmt, &refs).await.map_err(|e| pg_err(e, sql))?;
        rows.iter().map(to_row).collect()
    }

    /// `db.one(sql, params)`: the first row, if any.
    pub async fn one(&self, sql: &str, params: impl AsRef<[P]>) -> Result<Option<Row>> {
        Ok(self.query(sql, params).await?.into_iter().next())
    }

    /// Runs statements and ignores rows (same as `query`, for readability).
    pub async fn exec(&self, sql: &str, params: impl AsRef<[P]>) -> Result<()> {
        self.query(sql, params).await.map(|_| ())
    }

    pub async fn close(&self) {
        self.pool.close();
    }
}

/// A failed query. Its message is exactly node-pg's `err.message` (the server's text), because the TypeScript
/// writes `e.message` into audit rows and error replies. `code` is the SQLSTATE (node-pg's `err.code`);
/// the SQL is kept for `{:?}` and debug logs only. Get it back with `err.downcast_ref::<DbError>()`.
pub struct DbError {
    pub message: String,
    pub code: Option<String>,
    pub sql: String,
}
impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::fmt::Debug for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {:?}) [sql: {}]", self.message, self.code, self.sql)
    }
}
impl std::error::Error for DbError {}

fn pg_err(e: tokio_postgres::Error, sql: &str) -> anyhow::Error {
    let short: String = sql.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect();
    let (message, code) = match e.as_db_error() {
        Some(d) => (d.message().to_string(), Some(d.code().code().to_string())),
        None => (e.to_string(), None),
    };
    tracing::debug!(sql = %short, code = ?code, "query failed: {message}");
    anyhow::Error::new(DbError { message, code, sql: short })
}

fn tls_connector(no_verify: bool) -> tokio_postgres_rustls::MakeRustlsConnect {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().expect("tls versions");
    let cfg = if no_verify {
        builder.dangerous().with_custom_certificate_verifier(Arc::new(NoVerify)).with_no_client_auth()
    } else {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        builder.with_root_certificates(roots).with_no_client_auth()
    };
    tokio_postgres_rustls::MakeRustlsConnect::new(cfg)
}

#[derive(Debug)]
struct NoVerify;
impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self, _: &rustls::pki_types::CertificateDer<'_>, _: &[rustls::pki_types::CertificateDer<'_>], _: &rustls::pki_types::ServerName<'_>, _: &[u8], _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &rustls::pki_types::CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(&self, _: &[u8], _: &rustls::pki_types::CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

static INSTANCE: OnceCell<Db> = OnceCell::const_new();

/// `getDb()`: opens the pool once and applies migrations and plugin schemas.
pub async fn get_db() -> Result<Db> {
    INSTANCE
        .get_or_try_init(|| async {
            let url = &crate::base::config::config().database_url;
            if url.is_empty() {
                anyhow::bail!("DATABASE_URL is empty. The Rust build needs Postgres (Supabase in production; for local work run `docker run -e POSTGRES_PASSWORD=pw -p 5432:5432 postgres:17` and set DATABASE_URL=postgres://postgres:pw@localhost:5432/postgres).");
            }
            let db = Db::connect(url).await?;
            migrate(&db).await?;
            Ok(db)
        })
        .await
        .cloned()
}

/// Same steps as the TypeScript `migrate`: numbered migrations once each, then every plugin schema (idempotent).
pub async fn migrate(db: &Db) -> Result<()> {
    db.query("CREATE TABLE IF NOT EXISTS schema_migrations (id INT PRIMARY KEY, applied_at TIMESTAMPTZ DEFAULT now())", []).await?;
    let applied: std::collections::HashSet<i64> = db.query("SELECT id FROM schema_migrations", []).await?.iter().filter_map(|r| r.i64("id")).collect();
    let split = crate::js_re!(r";\s*\n");
    for m in crate::base::migrations::MIGRATIONS {
        if applied.contains(&m.id) {
            continue;
        }
        for stmt in split.split(m.sql).iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            db.query(stmt, []).await?;
        }
        db.query("INSERT INTO schema_migrations (id) VALUES ($1)", crate::params![m.id]).await?;
        tracing::info!(migration = m.id, "migration applied");
    }
    crate::base::plugins::apply_schemas(db).await
}
