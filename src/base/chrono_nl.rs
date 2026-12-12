//! A port of the parts of chrono-node (casual English, v2) this app relies on: `chrono.parse(text, ref, opts)`.
//! Results must match chrono-node for the phrases in parity/fixtures (time.json, rules.json). Owner: time-nlp agent.
#![allow(unused_imports)]
use crate::prelude::*;

/// `{ instant, timezone }`: the reference instant and the zone offset in minutes to read wall-clock words in.
/// `timezone: None` is chrono's default, the host zone (UTC on the server).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParsingReference { pub instant: DateTime<Utc>, pub timezone: Option<i32> }
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ParsingOption { pub forward_date: bool }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Component { Year, Month, Day, Weekday, Hour, Minute, Second, Millisecond, Meridiem, TimezoneOffset }

/// chrono's ParsingComponents: known (certain) values, implied values, and the reference they came from.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedComponents {
    pub known: Vec<(Component, i32)>,
    pub implied: Vec<(Component, i32)>,
    pub reference: ParsingReference,
}
impl ParsedComponents {
    /// `get(c)`: the known value, else the implied one.
    pub fn get(&self, c: Component) -> Option<i32> {
        self.known.iter().chain(self.implied.iter()).find(|(k, _)| *k == c).map(|(_, v)| *v)
    }
    pub fn is_certain(&self, c: Component) -> bool { self.known.iter().any(|(k, _)| *k == c) }
    /// `date()`: the instant these components describe (applying the timezone offset).
    pub fn date(&self) -> DateTime<Utc> { todo!("port: time-nlp") }
}
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedResult {
    /// Byte offset of the match in the input.
    pub index: usize,
    pub text: String,
    pub start: ParsedComponents,
    pub end: Option<ParsedComponents>,
}
/// `chrono.parse(text, ref, opts)`: every date/time expression found, in order.
pub fn parse(text: &str, reference: ParsingReference, opts: ParsingOption) -> Vec<ParsedResult> { todo!("port: time-nlp") }
