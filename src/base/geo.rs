//! Port of `lifeline-ts/src/core/geo.ts` (19 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub name: String, pub country: Option<String>,
    #[serde(rename = "countryName")] pub country_name: Option<String>,
    pub tz: String, pub lat: f64, pub lon: f64,
}
pub async fn find_city(name: &str) -> Option<Place> { todo!("port: core") }
pub async fn place_at(lat: f64, lon: f64) -> Option<Place> { todo!("port: core") }
