//! Port of `lifeline-ts/src/modules/features/tech/shared.ts` (242 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvmChain { pub key: &'static str, pub id: i64, pub name: &'static str, pub rpc: String, pub native: &'static str, pub explorer: &'static str, pub coingecko: &'static str }
/// `EVM`, keyed by chain key, in TypeScript order (RPC URLs can come from RPC_<CHAIN> env vars).
pub fn evm() -> &'static [EvmChain] { todo!("port: tech") }
pub fn is_evm_hash(s: &str) -> bool { js_re!(r"^0x[0-9a-fA-F]{64}$").test(s) }
pub fn is_sol_signature(s: &str) -> bool { js_re!(r"^[1-9A-HJ-NP-Za-km-z]{64,90}$").test(s) }
/// JSON-RPC call; errors carry the RPC error message.
pub async fn rpc(url: &str, method: &str, params: Vec<Value>) -> Result<Value> { todo!("port: tech") }
