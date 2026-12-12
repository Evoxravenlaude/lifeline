//! Port of `lifeline-ts/src/modules/features/creative/index.ts` (12 lines of TypeScript).
//!
//! Creative and NFTs (see docs/features/creative.md). Import order is rule order:
//! the mint calendar before the mint log (so "free mint for X opens Friday" is a date, not a mint),
//! then client work, releases and practice, then ideas and links.
//! The TypeScript file only imports shared, drops, nft, work, release and ideas in that order;
//! `crate::boot::register_all` calls their `register()` functions in the same order, so there is nothing to do here.

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}
