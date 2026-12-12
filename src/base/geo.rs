//! Port of `lifeline-ts/src/core/geo.ts` (19 lines of TypeScript).
//!
//! Places to clocks: any city name, or a shared location, to a time zone and country. Open-Meteo, free, no key.

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub name: String, pub country: Option<String>,
    #[serde(rename = "countryName")] pub country_name: Option<String>,
    pub tz: String, pub lat: f64, pub lon: f64,
}

/// JS `encodeURIComponent`.
fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `fetch(url, { signal: AbortSignal.timeout(8000) })` then `r.ok ? await r.json() : null`.
async fn get_json(url: &str) -> Result<Value> {
    let r = crate::base::http::client().get(url).timeout(std::time::Duration::from_millis(8000)).send().await?;
    if !r.status().is_success() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_str(&r.text().await?)?)
}

fn str_of(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        o => Some(o.to_string()),
    }
}

pub async fn find_city(name: &str) -> Option<Place> {
    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=en",
        encode_uri_component(&js_slice(js_trim(name), 0, Some(80)))
    );
    let j = get_json(&url).await.ok()?;
    let g = j.get("results").and_then(|r| r.get(0))?;
    let tz = g.get("timezone").filter(|t| truthy(t)).and_then(str_of)?;
    Some(Place {
        name: g.get("name").and_then(str_of).unwrap_or_default(),
        country: g.get("country_code").and_then(str_of),
        country_name: g.get("country").and_then(str_of),
        tz,
        lat: g.get("latitude").and_then(Value::as_f64).unwrap_or(f64::NAN),
        lon: g.get("longitude").and_then(Value::as_f64).unwrap_or(f64::NAN),
    })
}

pub async fn place_at(lat: f64, lon: f64) -> Option<Place> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&current=temperature_2m&timezone=auto",
        js_num_str(lat),
        js_num_str(lon)
    );
    let j = get_json(&url).await.ok()?;
    let tz = j.get("timezone").filter(|t| truthy(t)).and_then(Value::as_str)?.to_string();
    let last = tz.split('/').next_back().unwrap_or("");
    Some(Place { name: last.replace('_', " "), country: None, country_name: None, tz, lat, lon })
}
