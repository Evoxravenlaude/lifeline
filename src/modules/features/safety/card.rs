//! Port of `lifeline-ts/src/modules/features/safety/card.ts` (183 lines of TypeScript).
//!
//! Emergency card (ICE): only what the person chooses to put on it, shown as a clean card to screenshot
//! or copy into their phone's medical ID, or drawn as a lock-screen picture when they ask for one.
//! Never in the brief. No government ID numbers.

use super::lockscreen::{lock_drops_something, lock_screen_png, LockCard, LockField};
use super::shared::{fmt_in, gov_id, looks_secret};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, Card};
use crate::intent::rules::parse_by_rules;
use crate::policy::registry::register as register_actions;
use crate::prelude::*;
use base64::Engine as _;

const FIELDS: [&str; 6] = ["blood", "allergies", "conditions", "meds", "contacts", "plan"];

fn label(f: &str) -> &'static str {
    match f {
        "blood" => "Blood group",
        "allergies" => "Allergies",
        "conditions" => "Conditions",
        "meds" => "Medications",
        "contacts" => "Emergency contacts",
        _ => "Health plan",
    }
}

const FROM_LIST: &str = "@list";

async fn med_names(db: &Db, user_id: i64) -> Result<Vec<String>> {
    Ok(db.query("SELECT name FROM medications WHERE user_id=$1 AND active ORDER BY name", params![user_id]).await?.iter().map(|r| r.string("name")).collect())
}

fn ask(f: &str) -> &'static str {
    match f {
        "blood" => "Let's make your emergency card. Only what you choose goes on it, and you can say next to leave anything off, or skip to stop.\n\nBlood group? Like O+ or AB-.",
        "allergies" => "Any allergies? Type them, or say \"no known allergies\". Next to leave it off.",
        "conditions" => "Any conditions a medic should know about, like asthma, diabetes or epilepsy? Only if you want them on it. Next to leave it off.",
        "meds" => "Medications you take now? Type them, or next to leave it off.",
        "contacts" => "Who should be called in an emergency? Like \"Tunde (brother) +234 803 000 0000\".",
        _ => "Health plan or insurance? The name and member number are fine, like \"Bupa, member 1234567\". No passport or national ID numbers. Next to leave it off.",
    }
}

fn next_re() -> &'static crate::js::JsRegex {
    js_re!(r"^(?:next|pass|leave (?:it|that) (?:off|out|blank)|-|blank)[.!]*$", "i")
}

/// `args[f]` as a string (undefined → None).
fn field_arg<'a>(args: &'a Value, f: &str) -> Option<&'a str> {
    args.get(f).and_then(Value::as_str)
}

fn card_setup() -> Action {
    Action::new("emergency.card_setup", 1, r#"Walk the person through making their emergency card (ICE): blood group, allergies, conditions, current medications, emergency contacts, health plan. One question at a time; each is optional."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"blood":{"type":"string"},"allergies":{"type":"string"},"conditions":{"type":"string"},"meds":{"type":"string"},"contacts":{"type":"string"},"plan":{"type":"string"}}}"#)
        .needs(|args, ctx| async move {
            for f in FIELDS {
                if args.get(f).is_none() {
                    if f == "meds" {
                        let list = med_names(&ctx.db, ctx.user.id).await?;
                        if !list.is_empty() {
                            return Ok(Some(Ask::new(
                                f,
                                format!("Medications you take now? Say \"from my list\" to use the ones you track with me ({}), type them, or next to leave it off.", list.iter().take(4).cloned().collect::<Vec<_>>().join(", ")),
                            )));
                        }
                    }
                    return Ok(Some(Ask::new(f, ask(f))));
                }
            }
            Ok(None)
        })
        .fill(|need, answer, _args, _ctx| {
            let a = js_trim(answer);
            if !FIELDS.contains(&need) || js_len(a) > 300 {
                return None;
            }
            if next_re().test(a) {
                return Some(obj! { need => "" });
            }
            if js_re!(r"\?\s*$").test(a) || parse_by_rules(a).is_some() {
                return None; // a question or a new request, not an answer
            }
            if need == "meds" && js_re!(r"^(?:from|use) (?:my|the) (?:list|meds|medications)|^(?:use )?(?:those|them|the same)$", "i").test(a) {
                return Some(obj! { "meds" => FROM_LIST });
            }
            Some(obj! { need => a.to_string() })
        })
        .run(|args, ctx| async move { save(&ctx.db, ctx.user.id, &args, ctx.now, true).await })
        .undo(|p, ctx| async move {
            restore(&ctx.db, ctx.user.id, p.get("prev").unwrap_or(&Value::Null)).await?;
            Ok("Emergency card put back as it was.".to_string())
        })
}

async fn save(db: &Db, user_id: i64, args: &Value, now: DateTime<Utc>, guided: bool) -> Result<ActionResult> {
    let mut notes: Vec<String> = Vec::new();
    let mut keep: Vec<(&str, String)> = Vec::new();
    for f in FIELDS {
        let Some(mut v) = field_arg(args, f).map(|s| js_trim(s).to_string()) else { continue };
        if v.is_empty() {
            continue;
        }
        if v == FROM_LIST {
            v = med_names(db, user_id).await?.join(", ");
            if v.is_empty() {
                continue;
            }
        }
        if gov_id().test(&v) {
            notes.push(format!("I left the {} off because it looked like a government ID number. Those don't go on the card.", label(f).to_lowercase()));
            continue;
        }
        if looks_secret(&v).is_some() {
            notes.push(format!("I left the {} off because it looked like a password or key.", label(f).to_lowercase()));
            continue;
        }
        keep.push((f, js_slice(&v, 0, Some(300))));
    }
    let prev = db.one("SELECT blood, allergies, conditions, meds, contacts, plan FROM safety_ice WHERE user_id=$1", params![user_id]).await?.map(|r| r.to_json());
    if keep.is_empty() && prev.is_none() {
        let text = format!(
            "{}{}Nothing's on your emergency card yet. Say \"set up my emergency card\" whenever you're ready.",
            notes.join(" "),
            if notes.is_empty() { "" } else { " " }
        );
        return Ok(ActionResult::reply(js_trim(&text)));
    }
    let col = |f: &str| -> Value {
        if let Some((_, v)) = keep.iter().find(|(k, _)| *k == f) {
            return Value::String(v.clone());
        }
        prev.as_ref().and_then(|p| p.get(f)).cloned().unwrap_or(Value::Null)
    };
    db.query(
        "INSERT INTO safety_ice (user_id, blood, allergies, conditions, meds, contacts, plan, updated_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)\n    ON CONFLICT (user_id) DO UPDATE SET blood=$2, allergies=$3, conditions=$4, meds=$5, contacts=$6, plan=$7, updated_at=$8",
        params![user_id, col("blood"), col("allergies"), col("conditions"), col("meds"), col("contacts"), col("plan"), now],
    )
    .await?;
    let head = if guided {
        "Your emergency card is saved.".to_string()
    } else {
        let saved = keep.iter().map(|(k, _)| label(k)).collect::<Vec<_>>().join(" and ");
        format!("{} saved on your emergency card.", if saved.is_empty() { "Nothing" } else { &saved })
    };
    let note_text = if notes.is_empty() { String::new() } else { format!(" {}", notes.join(" ")) };
    Ok(ActionResult::reply(format!("{head}{note_text} Say \"show my emergency card\" to see it.")).with_undo(match prev {
        // `{ prev }` with prev undefined (no card yet) is stored as {}
        Some(p) => json!({ "prev": p }),
        None => json!({}),
    }))
}

async fn restore(db: &Db, user_id: i64, prev: &Value) -> Result<()> {
    if !truthy(prev) {
        db.query("DELETE FROM safety_ice WHERE user_id=$1", params![user_id]).await?;
    } else {
        let g = |k: &str| prev.get(k).cloned().unwrap_or(Value::Null);
        db.query(
            "UPDATE safety_ice SET blood=$2, allergies=$3, conditions=$4, meds=$5, contacts=$6, plan=$7 WHERE user_id=$1",
            params![user_id, g("blood"), g("allergies"), g("conditions"), g("meds"), g("contacts"), g("plan")],
        )
        .await?;
    }
    Ok(())
}

fn card_set() -> Action {
    Action::new("emergency.card_set", 1, r#"Put one thing on the emergency card: 'field' is blood, allergies, conditions, meds, contacts or plan (health plan or insurance name and member number; never government ID numbers). 'value' is what to write; for meds, 'from my list' uses their tracked medications."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"field":{"type":"string","enum":["blood","allergies","conditions","meds","contacts","plan"]},"value":{"type":"string","minLength":1}},"required":["field","value"]}"#)
        .run(|args, ctx| async move {
            let field = args.get("field").and_then(Value::as_str).unwrap_or("").to_string();
            let value = args.get("value").and_then(Value::as_str).unwrap_or("").to_string();
            let v = if field == "meds" && js_re!(r"^(?:from|use) (?:my|the) (?:list|meds|medications)$", "i").test(js_trim(&value)) { FROM_LIST.to_string() } else { value };
            save(&ctx.db, ctx.user.id, &Value::Object(obj! { field => v }), ctx.now, false).await
        })
        .undo(|p, ctx| async move {
            restore(&ctx.db, ctx.user.id, p.get("prev").unwrap_or(&Value::Null)).await?;
            Ok("Taken back.".to_string())
        })
}

/// The card's row, when it has anything on it.
async fn card_row(db: &Db, user_id: i64) -> Result<Option<Row>> {
    let r = db.one("SELECT * FROM safety_ice WHERE user_id=$1", params![user_id]).await?;
    Ok(r.filter(|r| FIELDS.iter().any(|f| r.str(f).is_some_and(|v| !v.is_empty()))))
}

fn updated(r: &Row, tz: &str) -> String {
    fmt_in(r.time("updated_at").unwrap_or_default(), tz, "%-d %b %Y")
}

fn card_show() -> Action {
    Action::new("emergency.card_show", 1, r#"Show the person's emergency card as a clean text card to screenshot or copy."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let Some(r) = card_row(&ctx.db, ctx.user.id).await? else {
            return Ok(ActionResult::reply("You don't have an emergency card yet. Say \"set up my emergency card\" and I'll ask a few questions; every one is optional."));
        };
        let mut lines = vec![format!("Emergency card{}", ctx.user.name.as_deref().filter(|n| !n.is_empty()).map(|n| format!(": {n}")).unwrap_or_default())];
        for f in FIELDS {
            if let Some(v) = r.str(f).filter(|v| !v.is_empty()) {
                lines.push(format!("{}: {v}", label(f)));
            }
        }
        lines.push(format!("Updated {}", updated(&r, &ctx.user.tz)));
        Ok(ActionResult::reply(format!("Here's your emergency card. Screenshot it, or copy it into your phone's medical ID or lock screen.\n\n```\n{}\n```", lines.join("\n")))
            .with_buttons(vec![Button::new("Make it a lock-screen picture", "say:emergency card picture")]))
    })
}

fn card_picture() -> Action {
    Action::new("emergency.card_picture", 1, r#"Draw the person's emergency card as a lock-screen picture (a phone-sized PNG) to set as their wallpaper. Only what's already on their card goes on it."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let Some(r) = card_row(&ctx.db, ctx.user.id).await? else {
            return Ok(ActionResult::reply("You don't have an emergency card yet. Say \"set up my emergency card\" and I'll ask a few questions; every one is optional. Then I can make it a lock-screen picture."));
        };
        let card = LockCard {
            name: ctx.user.name.clone(),
            fields: FIELDS.iter().filter_map(|f| r.str(f).filter(|v| !v.is_empty()).map(|v| LockField { label: label(f).to_string(), value: v })).collect(),
            updated: updated(&r, &ctx.user.tz),
        };
        let data = base64::engine::general_purpose::STANDARD.encode(lock_screen_png(&card).await?);
        let drops = if lock_drops_something(&card) { " A few characters aren't in the picture's font, so check it against \"show my emergency card\"." } else { "" };
        Ok(ActionResult::reply(format!("Here's your emergency card as a lock-screen picture. Set it as your lock screen wallpaper; the top is left clear for the clock. The full-size file is attached too.{drops}"))
            .with_image(Image { data: data.clone(), mime: "image/png".into() })
            .with_file(FileAtt { data, name: "emergency-card.png".into(), mime: "image/png".into() }))
    })
}

fn card_forget() -> Action {
    Action::new("emergency.card_forget", 1, r#"Delete the person's emergency card completely."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let Some(prev) = ctx.db.one("SELECT blood, allergies, conditions, meds, contacts, plan FROM safety_ice WHERE user_id=$1", params![ctx.user.id]).await?.map(|r| r.to_json()) else {
                return Ok(ActionResult::reply("There's no emergency card to delete."));
            };
            ctx.db.query("DELETE FROM safety_ice WHERE user_id=$1", params![ctx.user.id]).await?;
            Ok(ActionResult::reply("Your emergency card is deleted.").with_undo(json!({ "prev": prev })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("INSERT INTO safety_ice (user_id) VALUES ($1) ON CONFLICT DO NOTHING", params![ctx.user.id]).await?;
            restore(&ctx.db, ctx.user.id, p.get("prev").unwrap_or(&Value::Null)).await?;
            Ok("Emergency card restored.".to_string())
        })
}

fn field_of(w: &str) -> Option<&'static str> {
    let words: [(&'static crate::js::JsRegex, &'static str); 6] = [
        (js_re!(r"^blood(?: group| type)?$", "i"), "blood"),
        (js_re!(r"^allerg(?:y|ies)$", "i"), "allergies"),
        (js_re!(r"^(?:medical )?conditions?$", "i"), "conditions"),
        (js_re!(r"^(?:meds|medications?|medicines?)$", "i"), "meds"),
        (js_re!(r"^(?:emergency |ice )?contacts?$", "i"), "contacts"),
        (js_re!(r"^(?:health ?plan|insurance|health insurance|medical aid|hmo)$", "i"), "plan"),
    ];
    words.iter().find(|(re, _)| re.test(js_trim(w))).map(|(_, f)| *f)
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS safety_ice (user_id INT PRIMARY KEY REFERENCES users(id), blood TEXT, allergies TEXT, conditions TEXT, meds TEXT, contacts TEXT, plan TEXT, updated_at TIMESTAMPTZ DEFAULT now())");

    register_actions(vec![card_setup(), card_set(), card_show(), card_picture(), card_forget()]);

    add_rules(vec![
        rule(js_re!(r"^(?:set up|make|create|start|update|fill in) (?:my |an? )?(?:emergency|ice|medical id) card$", "i"), |_| Some(Intent::new("emergency.card_setup", obj! {}))),
        rule(js_re!(r"^(?:show|open|see|view) (?:me )?my (?:emergency|ice|medical id) card$|^(?:my )?(?:emergency|ice) card$", "i"), |_| Some(Intent::new("emergency.card_show", obj! {}))),
        rule(js_re!(r"^(?:forget|delete|erase|remove|wipe) (?:my )?(?:emergency|ice|medical id) card$", "i"), |_| Some(Intent::new("emergency.card_forget", obj! {}))),
        rule(js_re!(r"^(?:(?:make|show|send|give|get) (?:me )?)?(?:my |an? )?(?:emergency|ice) card (?:as an? )?(?:picture|image|wallpaper|lock ?screen(?: picture| image| wallpaper)?)$|^(?:my |an? )?lock ?screen (?:emergency |ice )?card$|^(?:make|turn|set) my (?:emergency|ice) card (?:into )?(?:an? |my )?(?:picture|image|wallpaper|lock ?screen(?: picture| image| wallpaper)?)$|^(?:put )?my (?:emergency|ice) card on my lock ?screen$", "i"), |_| Some(Intent::new("emergency.card_picture", obj! {}))),
        rule(js_re!(r"^(?:emergency|ice) card (blood(?: group| type)?|allerg(?:y|ies)|(?:medical )?conditions?|meds|medications?|(?:emergency )?contacts?|health ?plan|insurance)[:\s]+(.+)$", "i"), |m| {
            Some(Intent::new("emergency.card_set", obj! { "field" => field_of(m.str(1)).map(str::to_string), "value" => m.s(2) }))
        }),
        rule(js_re!(r"^my blood (?:group|type) is\s+((?:a|b|ab|o)\s?[+-]|(?:a|b|ab|o) (?:positive|negative|pos|neg))$", "i"), |m| {
            let v = m.str(1).to_uppercase();
            let v = js_re!(r"\s?(?:POSITIVE|POS)$").replace(&v, "+");
            let v = js_re!(r"\s?(?:NEGATIVE|NEG)$").replace(&v, "-");
            let v = js_re!(r"\s", "g").replace(&v, "");
            Some(Intent::new("emergency.card_set", obj! { "field" => "blood", "value" => v }))
        }),
        rule(js_re!(r"^(?:add )?(?:my )?(?:meds|medications) (?:to|on) my (?:emergency|ice) card$", "i"), |_| Some(Intent::new("emergency.card_set", obj! { "field" => "meds", "value" => "from my list" }))),
    ]);
    add_examples("emergency.card_setup", &["set up my emergency card", "make an ICE card"]);
    add_examples("emergency.card_set", &["my blood group is O+", "emergency card allergies: penicillin, peanuts", "add my meds to my emergency card", "emergency card health plan: Bupa, member 1234567"]);
    add_examples("emergency.card_show", &["show my emergency card", "emergency card"]);
    add_examples("emergency.card_picture", &["emergency card picture", "lock screen card", "make my emergency card a wallpaper"]);
    add_examples("emergency.card_forget", &["delete my emergency card"]);
    add_cues("emergency", &["emergency card", "lock screen", "wallpaper", "ice card", "medical id", "blood group", "blood type", "allergies", "allergic", "in case of emergency", "emergency contact"]);
    add_capability(
        Card {
            key: "emergency_card".into(),
            name: "Emergency card".into(),
            cues: ["emergency card", "ice card", "medical id", "blood group", "in case of emergency"].map(String::from).to_vec(),
            what: "A short card with what a medic or stranger would need: blood group, allergies, medications, who to call. Only what you choose goes on it. Screenshot it, or ask for it as a lock-screen picture.".into(),
            say: ["set up my emergency card", "show my emergency card", "emergency card picture", "my blood group is O+"].map(String::from).to_vec(),
            then: "It's private and never appears in your brief. Say \"delete my emergency card\" to remove it. No ID numbers go on it.".into(),
            limits: None,
        },
        "Safety",
    );
}
