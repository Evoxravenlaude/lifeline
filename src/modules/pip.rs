//! Port of `lifeline-ts/src/modules/pip.ts` (65 lines of TypeScript).
//!
//! Pip grows with you (src/core/pipthings.ts): "Pip's things" shows what he carries and what's next, and the
//! morning brief says when he's picked up something new. Nothing is ever taken away for a missed day.

use crate::base::dashboard::{render_section, Section};
use crate::base::pipthings::{carried, catch_up, kept_days, things, things_line};
use crate::base::plugins::{add_brief_section, add_capability, add_examples, add_rules, Card};
use crate::prelude::*;
use base64::Engine as _;

fn tz_of(tz: &str) -> Tz {
    tz.parse::<Tz>().unwrap_or(Tz::UTC)
}

fn s(n: i64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![
        Action::new("pip.things", 1, r#"Show Pip the tortoise and the small things he's gained as the person keeps their habits and doses (a scarf, a lantern, a cap...), and what comes next."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
            .run(|_a, ctx| async move {
                let c = catch_up(&ctx.db, &ctx.user).await?;
                let (days, all) = (c.days, c.all);
                let next = things().iter().find(|t| !all.iter().any(|x| x.key == t.key));
                let lines = [
                    if !all.is_empty() { things_line(&all) } else { "Pip isn't carrying anything yet.".to_string() },
                    if days != 0 {
                        format!("You've kept something up on {days} day{} so far: a habit, a dose, or three good things.", s(days))
                    } else {
                        format!("Every day you keep something up (a habit, a dose, three good things) counts towards his {} thing.", if !all.is_empty() { "next" } else { "first" })
                    },
                    match next {
                        Some(n) => format!("Next: {}, at {} days.{}", n.name, n.at, if n.at > days { format!(" {} to go.", n.at - days) } else { String::new() }),
                        None => "That's everything he can carry. He's very proud of it.".to_string(),
                    },
                    "A missed day never takes anything away.".to_string(),
                ];
                let section = Section {
                    title: "Pip's things".into(),
                    subtitle: Some(if days != 0 { format!("{days} day{} kept", s(days)) } else { "Just starting".into() }),
                    plate: "hack".into(),
                    pose: if !all.is_empty() { "cheers" } else { "hello" }.into(),
                    updated: ctx.now.with_timezone(&tz_of(&ctx.user.tz)).format("%H:%M").to_string(),
                    rows: things()
                        .iter()
                        .map(|t| {
                            let state = if days >= t.at || all.iter().any(|x| x.key == t.key) { "carried".to_string() } else { format!("at {} days", t.at) };
                            (cap_first(t.name), state)
                        })
                        .collect(),
                    things: Some(all.iter().map(|t| t.key.to_string()).collect()),
                };
                let png = render_section(&section).await.ok();
                let mut r = ActionResult::reply(lines.join("\n"));
                if let Some(png) = png {
                    r = r.with_image(Image { data: base64::engine::general_purpose::STANDARD.encode(png), mime: "image/png".into() });
                }
                Ok(r)
            }),
    ]);

    add_rules(vec![rule(js_re!(r"^(?:pip'?s things|what (?:does|has) pip (?:got|have|carry)|what is pip carrying|how(?:'s| is) pip(?: doing)?|show me pip)\??$", "i"), |_| Some(Intent::bare("pip.things")))]);
    add_examples("pip.things", &["pip's things", "what does pip have", "how is pip doing"]);

    // The brief mentions a new thing once. A peek (the Today panel) shows it without counting it as said.
    add_brief_section("pip_things", 88.0, |db, user, _now, opts| async move {
        if opts.peek {
            let days = kept_days(&db, user.id).await?;
            let had: Vec<&str> = carried(&user.prefs).iter().map(|t| t.key).collect();
            let fresh: Vec<_> = things().iter().filter(|t| days >= t.at && !had.contains(&t.key)).collect();
            return Ok(match fresh.last() {
                Some(t) => vec![format!("Pip has picked up {}, for {}.", t.name, t.why)],
                None => vec![],
            });
        }
        let c = catch_up(&db, &user).await?;
        let Some(t) = c.fresh.last() else { return Ok(vec![]) };
        Ok(vec![format!("Pip has picked up {}, for {}. Say \"Pip's things\" to see him.", t.name, t.why)])
    });

    add_capability(
        Card {
            key: "pip".into(),
            name: "Pip grows with you".into(),
            cues: vec!["pip".into(), "tortoise".into(), "streak".into(), "reward".into()],
            what: "Days you keep something up (a habit, a dose, three good things) add up, and Pip picks up small things to carry: a scarf, a lantern, a cap, a satchel. They show on your dashboard. A missed day never takes one away.".into(),
            say: vec!["Pip's things".into()],
            then: "When he gets something new, your morning brief says so.".into(),
            limits: None,
        },
        "Fun",
    );
}
