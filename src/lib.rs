//! lifeline, in Rust. A carbon-copy port of the TypeScript app now kept in `lifeline-ts/` (frozen, legacy).
//!
//! Layout mirrors `lifeline-ts/src` file for file, with one rename: TypeScript `src/core/*` lives in `src/base/*`
//! (a crate-root module named `core` would shadow Rust's own `core` crate). camelCase names become snake_case.
//!
//! Registration (actions, rules, cues, buttons, schemas, job handlers) happens in each module's `register()`,
//! called by [`boot::register_all`] in the order the TypeScript modules were evaluated. That order is behaviour:
//! the first matching rule wins.

#![allow(clippy::too_many_arguments, clippy::type_complexity)]
// While the port is in flight the stubs leave arguments unused. Remove this line once no `todo!("port:` remains.
#![allow(unused_variables, dead_code, unused_imports)]

pub mod base;
pub mod boot;
pub mod channels;
pub mod cli;
pub mod intent;
pub mod js;
pub mod modules;
pub mod policy;
pub mod pollers;
pub mod telegram;
pub mod web;

/// What nearly every module needs. `use crate::prelude::*;`
pub mod prelude {
    pub use crate::base::config::{config, Config};
    pub use crate::base::db::{Cell, Db, Row, P};
    pub use crate::base::plugins::{rule, Intent, Rule};
    pub use crate::js::*;
    pub use crate::policy::types::*;
    pub use crate::{js_re, obj, params};
    pub use anyhow::{anyhow, bail, Context as _, Result};
    pub use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Timelike, Utc};
    pub use chrono_tz::Tz;
    pub use futures::future::BoxFuture;
    pub use serde::{Deserialize, Serialize};
    pub use serde_json::{json, Map, Value};
    pub use std::sync::Arc;
    pub use tracing::{debug, error, info, warn};
}
