//! Port of `lifeline-ts/src/core/pipthings.ts` (93 lines of TypeScript).
//!
//! Pip grows with you. Days you keep something up (a habit checked in, a dose taken, three good things written)
//! add up, and at each milestone Pip gains a small thing to carry: a scarf, a lantern, a cap, a satchel, a flower,
//! a pennant. They're counted from kept days in total, never from a run, so a missed day never takes one away.
//!
//! Drawn over Pip's picture on the dashboard and the menu pages, in 512-unit coordinates of Pip's art (all poses
//! share the same body: shell top at y 103, head centred near 256,275, feet near y 335, shadow at y 372).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PipThing { pub key: &'static str, pub name: &'static str, pub at: i64, pub why: &'static str, pub svg: &'static str }

/// In Pip's own 512 by 512 space. Muted inks from the cards' palette, so they sit with the drawing. (`THINGS`)
static THINGS: [PipThing; 6] = [
    PipThing {
        key: "scarf", name: "a scarf", at: 7, why: "a week of days kept",
        svg: r##"<path d="M196 330 Q256 352 316 330 L320 346 Q256 370 192 346 Z" fill="#b5523b"/><path d="M290 348 L304 346 L312 392 L296 394 Z" fill="#9c4532"/><path d="M200 336 Q256 356 312 336" stroke="#e8c9a8" stroke-width="3" fill="none" stroke-dasharray="6 6"/>"##,
    },
    PipThing {
        key: "lantern", name: "a lantern", at: 21, why: "three weeks of days kept",
        svg: r##"<circle cx="78" cy="330" r="34" fill="#f2c96b" opacity="0.28"/><path d="M78 284 v10" stroke="#5b4a34" stroke-width="4"/><rect x="62" y="294" width="32" height="8" rx="3" fill="#5b4a34"/><rect x="64" y="302" width="28" height="44" rx="6" fill="#f6dc94" stroke="#5b4a34" stroke-width="4"/><rect x="60" y="346" width="36" height="9" rx="3" fill="#5b4a34"/><path d="M78 312 q6 10 0 20 q-6 -10 0 -20" fill="#e39a3b"/>"##,
    },
    PipThing {
        key: "cap", name: "a little cap", at: 45, why: "forty-five days kept",
        svg: r##"<path d="M220 108 Q256 66 292 108 Z" fill="#3f5a74"/><rect x="214" y="104" width="84" height="10" rx="5" fill="#2f4458"/><circle cx="256" cy="72" r="7" fill="#c9a24a"/>"##,
    },
    PipThing {
        key: "satchel", name: "a satchel", at: 75, why: "seventy-five days kept",
        svg: r##"<path d="M420 300 Q440 268 460 300" stroke="#6b4a2b" stroke-width="5" fill="none"/><rect x="408" y="300" width="64" height="54" rx="9" fill="#8a5d36" stroke="#5c3d22" stroke-width="4"/><path d="M408 314 h64 v12 q-32 14 -64 0 Z" fill="#a8743f"/><circle cx="440" cy="328" r="4" fill="#d8b46a"/>"##,
    },
    PipThing {
        key: "flower", name: "a flower for his shell", at: 120, why: "a hundred and twenty days kept",
        svg: r##"<g transform="translate(176 150)"><circle cx="0" cy="-9" r="8" fill="#e9a3b4"/><circle cx="9" cy="0" r="8" fill="#e9a3b4"/><circle cx="0" cy="9" r="8" fill="#e9a3b4"/><circle cx="-9" cy="0" r="8" fill="#e9a3b4"/><circle cx="0" cy="0" r="6" fill="#f2c96b"/></g>"##,
    },
    PipThing {
        key: "pennant", name: "a pennant", at: 200, why: "two hundred days kept",
        svg: r##"<path d="M336 132 V60" stroke="#5b4a34" stroke-width="4" stroke-linecap="round"/><path d="M338 62 L380 74 L338 88 Z" fill="#4f7a5c"/>"##,
    },
];

pub fn things() -> &'static [PipThing] { &THINGS }

/// Days with something kept: a habit, a dose taken, or three good things. Distinct days, all time.
pub async fn kept_days(db: &Db, user_id: i64) -> Result<i64> {
    let mut parts = vec![
        "SELECT c.day::date AS d FROM habit_checkins c JOIN habits h ON h.id=c.habit_id WHERE h.user_id=$1",
        "SELECT (l.taken_at AT TIME ZONE 'UTC')::date AS d FROM medication_logs l JOIN medications m ON m.id=l.medication_id WHERE m.user_id=$1 AND l.status='taken' AND l.taken_at IS NOT NULL",
    ];
    // Three good things lives in a feature folder that may not be installed.
    let good = db.one("SELECT to_regclass('well_good')::text AS t", params![]).await.ok().flatten();
    if good.and_then(|r| r.str("t")).is_some_and(|t| !t.is_empty()) {
        parts.push("SELECT day AS d FROM well_good WHERE user_id=$1");
    }
    let sql = format!("SELECT count(DISTINCT d)::text AS n FROM ({}) x", parts.join(" UNION "));
    let r = db.one(&sql, params![user_id]).await.ok().flatten();
    Ok(r.and_then(|r| r.str("n")).map(|n| js_number(&n)).unwrap_or(0.0) as i64)
}

/// `earnedBy(days)`
pub fn earned_by(days: i64) -> Vec<PipThing> {
    THINGS.iter().filter(|t| days >= t.at).cloned().collect()
}

/// `nextThing(days)`
pub fn next_thing(days: i64) -> Option<PipThing> {
    THINGS.iter().find(|t| days < t.at).cloned()
}

/// What Pip carries for this person (from prefs, so drawing never waits on a count).
pub fn carried(prefs: &Map<String, Value>) -> Vec<PipThing> {
    let keys: Vec<&Value> = match prefs.get("pipThings") {
        Some(Value::Array(a)) => a.iter().collect(),
        _ => Vec::new(),
    };
    THINGS.iter().filter(|t| keys.iter().any(|k| k.as_str() == Some(t.key))).cloned().collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct CatchUp { pub days: i64, pub fresh: Vec<PipThing>, pub all: Vec<PipThing> }

/// Count again and keep what's newly earned. Things are only ever added. (The TypeScript also wrote the new
/// keys back into `user.prefs.pipThings`; callers holding the user do that with `all`.)
pub async fn catch_up(db: &Db, user: &User) -> Result<CatchUp> {
    let days = kept_days(db, user.id).await?;
    let had: Vec<&str> = carried(&user.prefs).iter().map(|t| t.key).collect();
    let all: Vec<PipThing> = THINGS.iter().filter(|t| had.contains(&t.key) || days >= t.at).cloned().collect();
    let fresh: Vec<PipThing> = all.iter().filter(|t| !had.contains(&t.key)).cloned().collect();
    if !fresh.is_empty() {
        let keys: Vec<&str> = all.iter().map(|t| t.key).collect();
        db.exec("UPDATE users SET prefs = prefs || jsonb_build_object('pipThings', $2::jsonb) WHERE id=$1", params![user.id, P::json(&keys)]).await?;
    }
    Ok(CatchUp { days, fresh, all })
}

fn n(x: f64) -> String {
    js_num_str(x)
}

/// The things, drawn where Pip is: same x, y and size as pipArt. Clipped the same way (Pip's art shows its top 69%).
pub fn things_art(things: &[PipThing], x: f64, y: f64, size: f64) -> String {
    if things.is_empty() {
        return String::new();
    }
    let k = size / 512.0;
    let top = y - size * 0.08;
    let id = format!("things{}{}", n(js_round(x)), n(js_round(y)));
    format!(
        "<clipPath id=\"{id}\"><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/></clipPath>\n  <g clip-path=\"url(#{id})\"><g transform=\"translate({} {}) scale({})\">{}</g></g>",
        n(x),
        n(y),
        n(size),
        n(size * 0.69),
        n(x),
        n(top),
        n(k),
        things.iter().map(|t| t.svg).collect::<String>()
    )
}

/// "Pip has a scarf and a lantern."
pub fn things_line(things: &[PipThing]) -> String {
    if things.is_empty() {
        return String::new();
    }
    let names: Vec<&str> = things.iter().map(|t| t.name).collect();
    let list = if names.len() == 1 { names[0].to_string() } else { format!("{} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1]) };
    format!("Pip carries {list}.")
}
