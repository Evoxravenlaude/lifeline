//! Port of `lifeline-ts/src/core/safefetch.ts` (86 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// The address isn't on the public internet. Display is the TypeScript PRIVATE message.
#[derive(Debug, thiserror::Error)]
#[error("That address isn't on the public internet (it points to a private or local address), so I won't open it. I only check public websites.")]
pub struct BlockedAddress;
/// `fetch` options: method (default GET), headers, body, per-request timeout.
#[derive(Debug, Clone, Default)]
pub struct FetchInit { pub method: Option<String>, pub headers: Vec<(String, String)>, pub body: Option<Vec<u8>>, pub timeout: Option<std::time::Duration> }
pub fn is_public_ip(ip: &std::net::IpAddr) -> bool { todo!("port: core") }
/// Resolves a host and refuses private or local addresses (BlockedAddress).
pub async fn safe_lookup(host: &str) -> Result<Vec<std::net::IpAddr>> { todo!("port: core") }
pub async fn check_public(raw: &str) -> Result<url::Url> { todo!("port: core") }
/// Fetches only public addresses, following up to `max_redirects` (TypeScript default 5) and checking each hop.
pub async fn public_fetch(url: &str, init: FetchInit, max_redirects: usize) -> Result<reqwest::Response> { todo!("port: core") }
