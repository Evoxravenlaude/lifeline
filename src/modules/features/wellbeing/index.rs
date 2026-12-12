//! Port of `lifeline-ts/src/modules/features/wellbeing/index.ts` (19 lines of TypeScript).
//!
//! Wellbeing and people. Loaded automatically (src/modules/index.ts). Every feature here is opt-in,
//! private, calm and kind; see docs/features/wellbeing.md.
//!
//! The TypeScript imported the area's files here (mind first, so the crisis rule is checked before this
//! area's other sentences); in Rust `crate::boot::register_all` calls each file's `register()` in that order.

use super::shared::wb_button;
use crate::base::plugins::add_buttons;

pub use super::people::handle_care_sms;

/// Top-level side effects of the TypeScript module, in source order.
pub fn register() {
    add_buttons("wb", wb_button);
}
