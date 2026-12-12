//! Port of `lifeline-ts/src/modules/features/money/index.ts` (14 lines of TypeScript).
//!
//! Money and paperwork (see docs/features/money.md). Import order is rule order:
//! people (IOUs, invoices, savings circles), then paperwork (warranties before documents),
//! then recurring (rent before subscriptions, then tax), then spending (cool-off, debt).
//! The imports themselves are `crate::boot::register_all` calling each module's `register` in that order.

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    // "Netflix renews on the 3rd" only after the documents rules have had "car insurance renews 1 Jan".
    super::recurring::sub_renew_rule();
}
