//! zod's `safeParse` for the schemas this app uses, driven by each action's JSON Schema (what
//! `z.toJSONSchema(schema, { io: "input" })` printed). The TypeScript schemas use no transforms, coercions,
//! refinements or defaults, so the JSON Schema says everything zod checked:
//! object (unknown keys stripped, output in schema order), required, string min/max length (UTF-16), pattern,
//! format email/uri, number/integer with minimum/maximum/exclusiveMinimum, boolean, enum, array items/min/max.
//! `null` is not "missing": an optional string given `null` fails, as in zod.

use crate::js::{js_len, num, JsRegex};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Checks `input` against `schema`. Ok: the parsed arguments (zod's `parsed.data`). Err: the first issue's path
/// joined with "." (zod's `issue.path.join(".")`), "" for the root.
pub fn check(schema: &Value, input: &Value) -> Result<Value, String> {
    let mut path: Vec<String> = Vec::new();
    walk(schema, input, &mut path).map_err(|p| p.join("."))
}

fn walk(s: &Value, v: &Value, path: &mut Vec<String>) -> Result<Value, Vec<String>> {
    let fail = |path: &Vec<String>| Err(path.clone());
    if let Some(choices) = s.get("enum").and_then(Value::as_array) {
        return if choices.contains(v) { Ok(v.clone()) } else { fail(path) };
    }
    match s.get("type").and_then(Value::as_str) {
        Some("object") => {
            let Value::Object(obj) = v else { return fail(path) };
            let empty = Map::new();
            let props = s.get("properties").and_then(Value::as_object).unwrap_or(&empty);
            let required: Vec<&str> = s.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            let mut out = Map::new();
            for (k, ps) in props {
                path.push(k.clone());
                match obj.get(k) {
                    None => {
                        if required.contains(&k.as_str()) {
                            return Err(path.clone());
                        }
                    }
                    Some(x) => {
                        let parsed = walk(ps, x, path)?;
                        out.insert(k.clone(), parsed);
                    }
                }
                path.pop();
            }
            Ok(Value::Object(out))
        }
        Some("string") => {
            let Value::String(st) = v else { return fail(path) };
            let n = js_len(st) as u64;
            if s.get("minLength").and_then(Value::as_u64).is_some_and(|m| n < m) || s.get("maxLength").and_then(Value::as_u64).is_some_and(|m| n > m) {
                return fail(path);
            }
            if let Some(p) = s.get("pattern").and_then(Value::as_str) {
                if !pattern(p).test(st) {
                    return fail(path);
                }
            }
            match s.get("format").and_then(Value::as_str) {
                Some("uri") if url::Url::parse(st.trim()).is_err() => return fail(path),
                _ => {}
            }
            Ok(v.clone())
        }
        Some(t @ ("number" | "integer")) => {
            let Some(f) = v.as_f64() else { return fail(path) };
            if !f.is_finite() || (t == "integer" && (f.fract() != 0.0 || f.abs() > 9_007_199_254_740_991.0)) {
                return fail(path);
            }
            let lo = s.get("minimum").and_then(Value::as_f64);
            let hi = s.get("maximum").and_then(Value::as_f64);
            let xlo = s.get("exclusiveMinimum").and_then(Value::as_f64);
            let xhi = s.get("exclusiveMaximum").and_then(Value::as_f64);
            if lo.is_some_and(|m| f < m) || hi.is_some_and(|m| f > m) || xlo.is_some_and(|m| f <= m) || xhi.is_some_and(|m| f >= m) {
                return fail(path);
            }
            Ok(num(f))
        }
        Some("boolean") => {
            if v.is_boolean() { Ok(v.clone()) } else { fail(path) }
        }
        Some("array") => {
            let Value::Array(items) = v else { return fail(path) };
            let mut out = Vec::with_capacity(items.len());
            let item_schema = s.get("items");
            for (i, x) in items.iter().enumerate() {
                path.push(i.to_string());
                out.push(match item_schema {
                    Some(is) => walk(is, x, path)?,
                    None => x.clone(),
                });
                path.pop();
            }
            let n = items.len() as u64;
            if s.get("minItems").and_then(Value::as_u64).is_some_and(|m| n < m) || s.get("maxItems").and_then(Value::as_u64).is_some_and(|m| n > m) {
                return fail(path);
            }
            Ok(Value::Array(out))
        }
        // no type: anything (z.unknown / z.any)
        _ => Ok(v.clone()),
    }
}

/// JSON Schema patterns are the zod regex sources; compiled once each.
fn pattern(src: &str) -> &'static JsRegex {
    static CACHE: LazyLock<Mutex<HashMap<String, &'static JsRegex>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = g.get(src) {
        return r;
    }
    let leaked: &'static str = Box::leak(src.to_string().into_boxed_str());
    let re: &'static JsRegex = Box::leak(Box::new(JsRegex::new(leaked, "")));
    g.insert(src.to_string(), re);
    re
}
