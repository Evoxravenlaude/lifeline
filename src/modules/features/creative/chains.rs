//! Port of `lifeline-ts/src/modules/features/creative/chains.ts` (58 lines of TypeScript).
//!
//! The chains and tokens NFT people talk about, and how a collection name becomes a key. No rules here.

use super::shared::cap;
use crate::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NftChain {
    pub name: &'static str,
    pub native: &'static str,
    pub os: Option<&'static str>,
    pub me: bool,
}

const fn ch(name: &'static str, native: &'static str, os: Option<&'static str>, me: bool) -> NftChain {
    NftChain { name, native, os, me }
}

/// `NFT_CHAINS`, keyed by chain, in TypeScript order.
pub const NFT_CHAINS: [(&str, NftChain); 15] = [
    ("ethereum", ch("Ethereum", "ETH", Some("ethereum"), false)),
    ("base", ch("Base", "ETH", Some("base"), false)),
    ("arbitrum", ch("Arbitrum", "ETH", Some("arbitrum"), false)),
    ("optimism", ch("Optimism", "ETH", Some("optimism"), false)),
    ("polygon", ch("Polygon", "POL", Some("matic"), false)),
    ("zora", ch("Zora", "ETH", Some("zora"), false)),
    ("blast", ch("Blast", "ETH", Some("blast"), false)),
    ("apechain", ch("ApeChain", "APE", Some("ape_chain"), false)),
    ("abstract", ch("Abstract", "ETH", Some("abstract"), false)),
    ("avalanche", ch("Avalanche", "AVAX", Some("avalanche"), false)),
    ("bsc", ch("BNB Chain", "BNB", Some("bsc"), false)),
    ("ronin", ch("Ronin", "RON", Some("ronin"), false)),
    ("solana", ch("Solana", "SOL", None, true)),
    ("tezos", ch("Tezos", "XTZ", None, false)),
    ("bitcoin", ch("Bitcoin", "BTC", None, false)),
];

/// `NFT_CHAINS[c]`
pub fn nft_chain_info(c: &str) -> Option<&'static NftChain> {
    NFT_CHAINS.iter().find(|(k, _)| *k == c).map(|(_, v)| v)
}

pub const NFT_CHAIN_WORDS: &str = "eth|ethereum|mainnet|base|arb|arbitrum|op|optimism|polygon|matic|zora|blast|apechain|ape chain|abstract|avalanche|avax|bsc|bnb chain|bnb|sol|solana|tezos|tez|bitcoin|btc|ordinals|ronin";
pub const TOKEN_WORDS: &str = "eth|weth|sol|pol|matic|ape|avax|bnb|xtz|tez|btc|ron|usdc|usdt|degen";

pub fn nft_chain(word: Option<&str>) -> Option<String> {
    let w = js_re!(r"\s+(?:chain|network|mainnet)$").replace(js_trim(&word.unwrap_or("").to_lowercase()), "");
    if w.is_empty() {
        return None;
    }
    let pick = |re: &JsRegex, out: &str| re.test(&w).then(|| out.to_string());
    pick(js_re!(r"^(?:eth|ethereum|mainnet|l1)$"), "ethereum")
        .or_else(|| pick(js_re!(r"^(?:arb|arbitrum)$"), "arbitrum"))
        .or_else(|| pick(js_re!(r"^(?:op|optimism)$"), "optimism"))
        .or_else(|| pick(js_re!(r"^(?:polygon|matic)$"), "polygon"))
        .or_else(|| pick(js_re!(r"^ape ?chain$"), "apechain"))
        .or_else(|| pick(js_re!(r"^(?:avalanche|avax)$"), "avalanche"))
        .or_else(|| pick(js_re!(r"^(?:bsc|bnb|bnb chain)$"), "bsc"))
        .or_else(|| pick(js_re!(r"^(?:sol|solana)$"), "solana"))
        .or_else(|| pick(js_re!(r"^(?:tezos|tez)$"), "tezos"))
        .or_else(|| pick(js_re!(r"^(?:bitcoin|btc|ordinals)$"), "bitcoin"))
        .or_else(|| nft_chain_info(&w).map(|_| w.clone()))
}

pub fn token_of(word: Option<&str>) -> Option<String> {
    let w = js_trim(&word.unwrap_or("").to_uppercase()).to_string();
    if w.is_empty() {
        return None;
    }
    Some(match w.as_str() {
        "WETH" => "ETH".into(),
        "MATIC" => "POL".into(),
        "TEZ" => "XTZ".into(),
        _ => w,
    })
}

pub const CHAIN_FOR_TOKEN: [(&str, &str); 8] = [("SOL", "solana"), ("POL", "polygon"), ("APE", "apechain"), ("AVAX", "avalanche"), ("BNB", "bsc"), ("XTZ", "tezos"), ("BTC", "bitcoin"), ("RON", "ronin")];

/// `CHAIN_FOR_TOKEN[t]`
pub fn chain_for_token(t: &str) -> Option<&'static str> {
    CHAIN_FOR_TOKEN.iter().find(|(k, _)| *k == t).map(|(_, v)| *v)
}

pub fn chain_label(c: &str) -> String {
    nft_chain_info(c).map(|x| x.name.to_string()).unwrap_or_else(|| cap(c))
}

/// "Pudgy Penguins" and "pudgy penguin" are the same collection.
pub fn ckey_of(name: &str) -> String {
    let t = js_re!(r"#\s?\d+", "g").replace(&name.to_lowercase(), " ");
    let t = js_re!(r"[^\p{L}\p{N}]+", "gu").replace(&t, " ");
    let mut words: Vec<String> = js_re!(r"\s+").split(js_trim(&t)).into_iter().filter(|w| !w.is_empty()).collect();
    if let Some(last) = words.last_mut()
        && js_len(last) > 3 {
            *last = js_re!(r"(?<!s)s$").replace(last, "");
        }
    words.join(" ")
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}
