//! Port of `lifeline-ts/src/modules/features/home/index.ts` (32 lines of TypeScript).
//!
//! Home and the world: utilities and refills, home maintenance, circle outage alerts, sports,
//! faith rhythms, public holidays, flight status and the year wrapped. See docs/features/home.md.
//! Import order is rule order: neighbourhood outages ("power is out in Rumuola") before your own supply.
//! (The imports themselves are `crate::boot::register_all`, which registers each file in that order.)

use super::outages::area_button;
use super::sports::team_button;
use super::upkeep::job_button;
use super::utilities::utility_button;
use crate::base::plugins::{self, ButtonReply};
use crate::policy::engine::{propose, Decision};
use crate::prelude::*;

/// Every "hm:" button: refills, home jobs, outage alerts, teams and the year wrapped.
pub fn register() {
    plugins::add_buttons("hm", |db, mut user, data, now| async move {
        let parts: Vec<String> = data.split(':').skip(1).map(str::to_string).collect();
        if parts.first().map(String::as_str) == Some("wr") && parts.get(1).map(String::as_str) == Some("cmp") {
            let ctx = Ctx::new(db.clone(), user.clone(), now).with_source(format!("[button {data}]"));
            let d = propose(&ctx, "yearwrap.compare", json!({})).await?;
            let text = match d {
                Decision::Ran { reply, .. } | Decision::Ask { reply, .. } | Decision::Refused { reply } | Decision::Error { reply } => reply,
                Decision::Pending { .. } => "That didn't work on my side. Say \"compare my year with the circle\" instead.".to_string(),
            };
            return Ok(ButtonReply::text(text));
        }
        let mut text = utility_button(&db, &mut user, &parts, now).await?;
        if text.is_none() {
            text = job_button(&db, &user, &parts, now).await?;
        }
        if text.is_none() {
            text = area_button(&db, &user, &parts).await?;
        }
        if text.is_none() {
            text = team_button(&db, &user, &parts).await?;
        }
        Ok(ButtonReply::text(text.unwrap_or_else(|| "That button doesn't do anything any more.".to_string())))
    });
}
