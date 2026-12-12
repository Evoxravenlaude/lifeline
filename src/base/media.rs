//! Port of `lifeline-ts/src/core/media.ts` (454 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// kind: "image" | "speak" | "see" | "search" | "hear"
pub fn allow(kind: &str, user_id: i64) -> bool { todo!("port: ai") }
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct MediaAbilities { pub hear: bool, pub speak: bool, pub see: bool, pub draw: bool, pub search: bool }
pub fn media_abilities() -> MediaAbilities { todo!("port: ai") }
pub fn ability_lines() -> Vec<String> { todo!("port: ai") }
pub async fn transcribe(audio: Vec<u8>, filename: &str, mime: &str) -> Option<String> { todo!("port: ai") }
pub const VOICES: [(&str, &str); 8] = [("warm", "Sulafat"), ("upbeat", "Puck"), ("calm", "Achernar"), ("deep", "Charon"), ("lively", "Sadachbia"), ("gentle", "Vindemiatrix"), ("bright", "Zephyr"), ("easy", "Callirrhoe")];
pub fn speakable(text: &str) -> String { todo!("port: ai") }
#[derive(Debug, Clone)]
pub struct Speech { pub ogg: Option<Vec<u8>>, pub wav: Vec<u8>, pub seconds: f64 }
#[derive(Debug, Clone, Default)]
pub struct SpeakOpts { pub voice: Option<String>, pub persona: Option<String>, pub ogg: bool }
pub fn wants_voice(prefs: &Map<String, Value>, reply: &Reply, spoken: bool) -> bool { todo!("port: ai") }
pub async fn speak(text: &str, opts: SpeakOpts) -> Option<Speech> { todo!("port: ai") }
pub async fn probe_voice() -> String { todo!("port: ai") }
#[derive(Debug, Clone, PartialEq)]
pub struct Seen { pub reply: String, pub suggestion: Option<String>, pub label: Option<String> }
pub async fn see(image: Vec<u8>, mime: &str, question: &str) -> Option<Seen> { todo!("port: ai") }
#[derive(Debug, Clone)]
pub struct Picture { pub data: Vec<u8>, pub mime: String, pub via: String }
pub fn refuse_drawing(prompt: &str) -> Option<String> { todo!("port: ai") }
pub async fn draw(prompt: &str) -> Option<Picture> { todo!("port: ai") }
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source { pub uri: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub title: Option<String> }
#[derive(Debug, Clone, PartialEq)]
pub struct Found { pub answer: String, pub sources: Vec<Source> }
pub async fn search(question: &str, tz: &str) -> Option<Found> { todo!("port: ai") }
/// Lenient JSON from model text (code fences, trailing prose). Value::Null when nothing parses.
pub fn parse_json(s: &str) -> Value { todo!("port: ai") }
