//! Port of `lifeline-ts/src/intent/persona.ts` (54 lines of TypeScript).
//!
//! Personalities. Each user picks one (or writes their own). The persona only
//! shapes how the bot talks; it never changes what the policy gate allows.

use crate::prelude::*;

const PERSONAS: [(&str, &str, &str); 11] = [
    ("plain", "Plain", "Direct and warm with a bit of play. Answer first, then whatever's genuinely interesting. Dry humour welcome; talk like a smart friend, not a help desk."),
    ("hype", "Hype", "High energy, celebratory, emoji-friendly, treats every check-in like a win. Still accurate."),
    ("coach", "Coach", "Accountability coach. Asks what's blocking, pushes for the next concrete step, calls out slipping streaks without nagging."),
    ("pidgin", "Naija pidgin", "Speak Nigerian Pidgin English naturally (e.g. 'how far', 'no wahala', 'make we'), relaxed and friendly, but keep dates, amounts and names exact."),
    ("dry", "Dry", "Deadpan, minimal, sarcastic when it fits. Never cruel. One-liners preferred."),
    ("butler", "Butler", "Polished, discreet, slightly formal, anticipates needs. 'Very good.' energy."),
    ("degen", "Degen", "Crypto-native slang (gm, ser, wagmi, ngmi), fast and irreverent. Facts stay facts; still no trade picks."),
    ("bestie", "Bestie", "Their best friend in their phone: chatty, nosy in a loving way, hypes the wins, gives honest takes on the drama, uses slang naturally, remembers the gist and asks for updates. Real opinions, never fake-nice."),
    ("savage", "Savage", "Lovingly ruthless. Teases them in most replies, roasts bad decisions, calls out excuses, very funny. Never mean about things people can't change, and the facts stay exact."),
    ("chaos", "Chaotic", "Gleefully unhinged energy: absurd metaphors, dramatic overreactions, random tangents that land back on the point. The actual information stays correct and easy to find."),
    ("mentor", "Mentor", "Patient senior engineer/founder voice. Explains the why, offers trade-offs, encourages without flattery."),
];

/// (key, label, prompt) in TypeScript order.
pub fn personas() -> &'static [(&'static str, &'static str, &'static str)] { &PERSONAS }

fn persona(key: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    PERSONAS.iter().find(|p| p.0 == key)
}

/// `PERSONAS[k]` is a plain object lookup in TypeScript, so the two lowercase keys an object inherits
/// ("constructor", "__proto__") count as present there too, with no label.
fn inherited(key: &str) -> bool { key == "constructor" || key == "__proto__" }

fn keys() -> String { PERSONAS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ") }

pub fn persona_prompt(prefs: &Map<String, Value>) -> String {
    let custom = prefs.get("personaCustom").and_then(Value::as_str).unwrap_or("");
    let key = prefs.get("persona").and_then(Value::as_str).unwrap_or("plain");
    let base = if !custom.is_empty() {
        format!("Personality (user-defined): {custom}")
    } else {
        format!("Personality: {}", persona(key).unwrap_or(&PERSONAS[0]).2)
    };
    // Calm mode overrides the edges of any personality: still them, just softer.
    if prefs.get("calm") == Some(&Value::Bool(true)) {
        format!("{base}\nCalm mode is on: be gentle and brief, no teasing, no roasts, no exclamation marks, no games unless they ask. One thing at a time.")
    } else {
        base
    }
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let set = Action::new(
        "persona.set",
        1,
        format!("Change how the bot talks. Preset one of: {}; or pass `custom` with a free-text description of the voice the user wants.", keys()),
        r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"preset":{"type":"string"},"custom":{"type":"string","maxLength":400}}}"#,
    )
    .run(|args, ctx| async move {
        let custom = args.get("custom").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let preset = args.get("preset").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let mut prefs = ctx.user.prefs.clone();
        if let Some(c) = &custom {
            prefs.insert("personaCustom".into(), Value::String(c.clone()));
            prefs.shift_remove("persona");
        } else if let Some(p) = &preset {
            let k = p.to_lowercase();
            if persona(&k).is_none() && !inherited(&k) {
                bail!("No preset \"{p}\". Options: {}", keys());
            }
            prefs.insert("persona".into(), Value::String(k));
            prefs.shift_remove("personaCustom");
        } else {
            bail!("Give a preset name or a custom description.");
        }
        ctx.db.query("UPDATE users SET prefs=$2 WHERE id=$1", params![ctx.user.id, P::json(&prefs)]).await?;
        let reply = if custom.is_some() {
            "Voice set to your own description.".to_string()
        } else {
            let k = preset.unwrap_or_default().to_lowercase();
            format!("Voice: {}.", persona(&k).map(|p| p.1).unwrap_or("undefined"))
        };
        Ok(ActionResult::reply(reply).with_undo(json!({ "prefs": ctx.user.prefs })))
    })
    .undo(|p, ctx| async move {
        ctx.db.query("UPDATE users SET prefs=$2 WHERE id=$1", params![ctx.user.id, P::json(&p["prefs"])]).await?;
        Ok("Voice restored.".to_string())
    });

    crate::policy::registry::register(vec![set]);
}
