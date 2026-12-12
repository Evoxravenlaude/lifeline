//! Port of `lifeline-ts/src/modules/features/safety/index.ts` (7 lines of TypeScript).
//!
//! Safety: scam checks, check-ins with safety contacts, the emergency card, the legacy plan and the incident log.
//! See docs/features/safety.md. The TypeScript file only imports scam, checkin, card, legacy and incident for their
//! side effects; crate::boot already registers those modules in that order, so there is nothing left to do here.

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}
