//! Parity checks against the TypeScript app (fixtures in parity/fixtures, produced by lifeline-ts/parity/*.mts).
//! A dev tool, not a test suite: run it, read the differences, fix them.
//!
//!   cargo run --bin parity -- registry [--module src/modules/reminders.ts]   actions, rules, cues, cards, ... vs TS
//!   cargo run --bin parity -- rules --module src/modules/reminders.ts        each plugin rule of that module, per phrase
//!   cargo run --bin parity -- rules --builtin                                intent/rules.ts's own RULES (no plugins)
//!   cargo run --bin parity -- rules                                          the whole chain (after the merge)
//!   cargo run --bin parity -- time                                           core/time.ts across zones and DST
//!   cargo run --bin parity -- transcript parity/scripts/x.json out.json       conversations through the handler
//!                                                    (needs DATABASE_URL; compare with parity/compare-transcript.mjs)
//! Options: --max N (differences to print, default 40), --fixtures DIR (default parity/fixtures)

use lifeline::base::plugins::{self, Intent};
use lifeline::boot::MODULES;
use lifeline::policy::registry::all_actions;
use serde_json::{json, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};

struct Opts {
    module: Option<String>,
    builtin: bool,
    max: usize,
    dir: String,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().cloned().unwrap_or_default();
    let val = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let o = Opts {
        module: val("--module"),
        builtin: args.iter().any(|a| a == "--builtin"),
        max: val("--max").and_then(|v| v.parse().ok()).unwrap_or(40),
        dir: val("--fixtures").unwrap_or_else(|| "parity/fixtures".into()),
    };
    // unported stubs panic with todo!: counted, not printed. Any other panic is a bug and is shown.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info.payload().downcast_ref::<String>().map(String::as_str).or_else(|| info.payload().downcast_ref::<&str>().copied()).unwrap_or("");
        if !msg.starts_with("not yet implemented") {
            default_hook(info);
        }
    }));
    let failures = match cmd.as_str() {
        "registry" => registry(&o),
        "rules" => rules(&o),
        "time" => time(&o),
        "regexes" => regexes(&o),
        "json" => json_parse(&o),
        "transcript" => transcript(&args),
        _ => {
            eprintln!("usage: parity registry|rules|time|regexes|json [--module src/...ts] [--builtin] [--max N] | transcript SCRIPT OUT");
            std::process::exit(2);
        }
    };
    std::process::exit(if failures == 0 { 0 } else { 1 });
}

fn load(o: &Opts, name: &str) -> Value {
    let p = format!("{}/{name}", o.dir);
    let s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("{p}: {e}"))
}

/// Runs registration: one module (by TypeScript path), or everything.
fn register(o: &Opts) -> Result<(), String> {
    let r = match &o.module {
        Some(m) => {
            let Some((_, f)) = MODULES.iter().find(|(p, _)| p == m) else {
                return Err(format!("{m} isn't in boot::MODULES (no top-level registrations?)"));
            };
            catch_unwind(AssertUnwindSafe(f))
        }
        None if o.builtin => Ok(()),
        None => catch_unwind(AssertUnwindSafe(lifeline::boot::register_all)),
    };
    r.map_err(|e| format!("register() panicked: {}", panic_msg(&e)))
}

fn panic_msg(e: &Box<dyn std::any::Any + Send>) -> String {
    e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into())
}

struct Report {
    name: String,
    ok: usize,
    bad: usize,
    skipped: usize,
    max: usize,
}
impl Report {
    fn new(name: &str, max: usize) -> Self {
        Report { name: name.into(), ok: 0, bad: 0, skipped: 0, max }
    }
    fn check(&mut self, what: impl FnOnce() -> String, want: &Value, got: &Value) {
        if json_eq(want, got) {
            self.ok += 1;
        } else {
            self.bad += 1;
            if self.bad <= self.max {
                println!("✗ {}\n    want {}\n    got  {}", what(), short(want), short(got));
            }
        }
    }
    fn fail(&mut self, what: String) {
        self.bad += 1;
        if self.bad <= self.max {
            println!("✗ {what}");
        }
    }
    fn done(&self) -> usize {
        println!("{}: {} match, {} differ{}", self.name, self.ok, self.bad, if self.skipped > 0 { format!(", {} not ported yet (todo!)", self.skipped) } else { String::new() });
        self.bad + self.skipped
    }
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 600 { format!("{}…", &s[..s.char_indices().nth(600).map(|(i, _)| i).unwrap_or(s.len())]) } else { s }
}

/// JSON equality with JS number semantics (5 == 5.0).
fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w))),
        _ => a == b,
    }
}

fn intent_json(i: Option<Intent>) -> Value {
    i.map(|i| serde_json::to_value(i).unwrap()).unwrap_or(Value::Null)
}

/// Calls f, turning a todo!() panic into None.
fn guard<T>(f: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).ok()
}

// ---------------------------------------------------------------- registry

fn registry(o: &Opts) -> usize {
    let fx = load(o, "registry.json");
    if let Err(e) = register(o) {
        println!("✗ {e}");
        return 1;
    }
    let mut rep = Report::new("registry", o.max);
    let want_actions: Vec<&Value> = fx["actions"].as_array().unwrap().iter().collect();
    let got = all_actions();
    for a in &got {
        let Some(w) = want_actions.iter().find(|w| w["name"] == a.name.as_str()) else {
            rep.fail(format!("action {} isn't in the TypeScript app", a.name));
            continue;
        };
        rep.check(|| format!("action {} tier", a.name), &w["tier"], &json!(a.tier));
        rep.check(|| format!("action {} description", a.name), &w["description"], &json!(a.description));
        rep.check(|| format!("action {} schema", a.name), &w["schema"], &a.schema);
        let has = json!({ "echo": a.echo.is_some(), "undo": a.undo.is_some(), "gate": a.gate.is_some(), "needs": a.needs.is_some(), "fill": a.fill.is_some() });
        rep.check(|| format!("action {} hooks (echo/undo/gate/needs/fill)", a.name), &w["has"], &has);
    }
    let rules = plugins::plugin_rules();
    let got_rules: Vec<Value> = rules.rules().iter().map(|r| json!({ "source": r.re.source, "flags": r.re.flags })).collect();
    drop(rules);
    let want_rules = fx["rules"].as_array().unwrap();
    if o.module.is_none() {
        let want_names: Vec<&Value> = want_actions.iter().map(|w| &w["name"]).collect();
        let got_names: Vec<Value> = got.iter().map(|a| json!(a.name)).collect();
        rep.check(|| "action order".into(), &json!(want_names), &json!(got_names));
        rep.check(|| "rule order (source/flags)".into(), &Value::Array(want_rules.clone()), &Value::Array(got_rules.clone()));
        let cues: serde_json::Map<String, Value> = plugins::plugin_cues().into_iter().map(|(k, v)| (k, json!(v))).collect();
        rep.check(|| "cues".into(), &fx["cues"], &Value::Object(cues));
        let cards: Vec<Value> = plugins::plugin_cards().into_iter().map(|(c, d)| json!({ "card": c, "drawer": d })).collect();
        rep.check(|| "capability cards".into(), &fx["cards"], &json!(cards));
        let ex: serde_json::Map<String, Value> = plugins::plugin_examples().into_iter().map(|(k, v)| (k, json!(v))).collect();
        rep.check(|| "examples".into(), &fx["examples"], &Value::Object(ex));
        let brief: Vec<Value> = plugins::plugin_brief().iter().map(|b| json!({ "key": b.key, "order": b.order })).collect();
        rep.check(|| "brief sections".into(), &fx["brief"], &json!(brief));
        let jobs: Vec<Value> = plugins::plugin_system_jobs().into_iter().map(|(k, c)| json!([k, c])).collect();
        rep.check(|| "system jobs".into(), &fx["systemJobs"], &json!(jobs));
        rep.check(|| "photo actions".into(), &fx["photoActions"], &json!(plugins::plugin_photo_actions()));
        let counts = json!({
            "firstLooks": plugins::plugin_first_looks().len(), "textReplyHandlers": plugins::plugin_text_reply_handlers().len(),
            "forwardedRules": plugins::plugin_forwarded_rules().len(), "locationHandlers": plugins::plugin_location_handlers().len(),
        });
        rep.check(|| "hook counts".into(), &fx["counts"], &counts);
        rep.check(|| "plugin schemas (SQL, in order)".into(), &fx["schemas"], &json!(plugins::plugin_schemas()));
        let mut want_kinds: Vec<String> = fx["jobKinds"].as_array().unwrap().iter().map(|j| j["value"].as_str().unwrap().to_string()).collect();
        want_kinds.sort();
        want_kinds.dedup();
        let mut got_kinds = lifeline::base::scheduler::job_kinds();
        got_kinds.sort();
        rep.check(|| "job kinds (onJob)".into(), &json!(want_kinds), &json!(got_kinds));
        let mut want_btn: Vec<String> = fx["buttonPrefixes"].as_array().unwrap().iter().map(|j| j["value"].as_str().unwrap().to_string()).collect();
        want_btn.sort();
        want_btn.dedup();
        let mut got_btn = plugins::button_prefixes();
        got_btn.sort();
        rep.check(|| "button prefixes".into(), &json!(want_btn), &json!(got_btn));
    } else {
        // one module: its rules must appear in the TypeScript list, in the same relative order
        let mut from = 0;
        for g in &got_rules {
            match want_rules[from..].iter().position(|w| w == g) {
                Some(p) => {
                    from += p + 1;
                    rep.ok += 1;
                }
                None => rep.fail(format!("rule /{}/{} isn't in the TypeScript rules (or is out of order)", g["source"].as_str().unwrap(), g["flags"].as_str().unwrap())),
            }
        }
        let schemas = plugins::plugin_schemas();
        for s in &schemas {
            if fx["schemas"].as_array().unwrap().iter().any(|w| w == s) { rep.ok += 1 } else { rep.fail(format!("schema SQL not in TypeScript: {}", &s[..s.len().min(200)])) }
        }
        println!("(module {}: {} actions, {} rules, {} schemas registered)", o.module.as_deref().unwrap(), got.len(), got_rules.len(), schemas.len());
    }
    rep.done()
}

// ---------------------------------------------------------------- rules

fn rules(o: &Opts) -> usize {
    let fx = load(o, "rules.json");
    if let Err(e) = register(o) {
        println!("✗ {e}");
        return 1;
    }
    let phrases = fx["phrases"].as_array().unwrap();
    let want_rules = fx["rules"].as_array().unwrap();
    let now = lifeline::js::parse_js_date(fx["now"].as_str().unwrap()).unwrap();
    let mut rep = Report::new("rules", o.max);
    let trim_re = lifeline::js_re!(r"[.!]+$");

    if o.module.is_some() {
        // each of this module's rules alone, against what that TypeScript rule did with every phrase
        let reg = plugins::plugin_rules();
        let mut from = 0;
        for r in reg.rules() {
            let key = json!({ "source": r.re.source, "flags": r.re.flags });
            let Some(p) = want_rules[from..].iter().position(|w| *w == key) else {
                rep.fail(format!("rule /{}/{} isn't in the TypeScript rules", r.re.source, r.re.flags));
                continue;
            };
            let idx = from + p;
            from = idx + 1;
            for ph in phrases {
                let p = ph["p"].as_str().unwrap();
                let t = trim_re.replace(lifeline::js::js_trim(p), "");
                let want = ph["hits"].as_array().unwrap().iter().find(|h| h["i"] == idx).map(|h| h["out"].clone());
                let got = match guard(|| r.re.exec(&t).map(|m| (r.f)(&m))) {
                    None => {
                        rep.skipped += 1;
                        continue;
                    }
                    Some(None) => None,
                    Some(Some(out)) => Some(intent_json(out)),
                };
                if want.is_none() && got.is_none() {
                    continue;
                }
                rep.check(|| format!("rule #{idx} /{}/{} on {p:?}", r.re.source, r.re.flags), &want.unwrap_or(json!("(no match)")), &got.unwrap_or(json!("(no match)")));
            }
        }
        return rep.done();
    }

    for ph in phrases {
        let p = ph["p"].as_str().unwrap();
        if o.builtin {
            // only phrases no plugin rule answered: those came from intent/rules.ts's own list (or nothing)
            if ph["hits"].as_array().unwrap().iter().any(|h| !h["out"].is_null() && h["out"].get("error").is_none()) {
                continue;
            }
        }
        match guard(|| lifeline::intent::rules::parse_by_rules(p)) {
            Some(i) => rep.check(|| format!("parse_by_rules({p:?})"), &ph["rules"], &intent_json(i)),
            None => rep.skipped += 1,
        }
        if o.builtin {
            continue;
        }
        match guard(|| lifeline::intent::loose::parse_loose(p, now)) {
            Some(i) => rep.check(|| format!("parse_loose({p:?})"), &ph["loose"], &intent_json(i)),
            None => rep.skipped += 1,
        }
        match guard(|| lifeline::intent::loose::normalise(p)) {
            Some(s) => rep.check(|| format!("normalise({p:?})"), &ph["normalise"], &json!(s)),
            None => rep.skipped += 1,
        }
        match guard(|| lifeline::intent::loose::split_time(p, now)) {
            Some(s) => rep.check(|| format!("split_time({p:?})"), &ph["splitTime"], &serde_json::to_value(s).unwrap()),
            None => rep.skipped += 1,
        }
        rep.check(|| format!("SPECIFIC.test({p:?})"), &ph["specific"], &json!(lifeline::intent::rules::specific().test(p)));
        rep.check(|| format!("SKIP.test({p:?})"), &ph["skip"], &json!(lifeline::intent::thread::skip().test(p)));
        match guard(|| lifeline::intent::capabilities::is_capability_question(p)) {
            Some(b) => rep.check(|| format!("is_capability_question({p:?})"), &ph["capQ"], &json!(b)),
            None => rep.skipped += 1,
        }
        match guard(|| lifeline::intent::capabilities::answer_capability(p, Some("Ada"))) {
            Some(a) => rep.check(|| format!("answer_capability({p:?})"), &ph["capA"], &json!(a)),
            None => rep.skipped += 1,
        }
    }
    rep.done()
}

// ---------------------------------------------------------------- time

fn time(o: &Opts) -> usize {
    use lifeline::base::time::*;
    use lifeline::js::{iso, parse_js_date};
    let fx = load(o, "time.json");
    let mut rep = Report::new("time", o.max);
    let d = |s: &Value| parse_js_date(s.as_str().unwrap()).unwrap();
    let opt_iso = |x: Option<chrono::DateTime<chrono::Utc>>| x.map(|t| json!(iso(&t))).unwrap_or(Value::Null);
    for ph in fx["parse"].as_array().unwrap() {
        let p = ph["p"].as_str().unwrap();
        match guard(|| parse_clock(p)) {
            Some(c) => rep.check(|| format!("parse_clock({p:?})"), &ph["clock"], &c.map(|(h, m)| json!([h, m])).unwrap_or(Value::Null)),
            None => rep.skipped += 1,
        }
        match guard(|| parse_money(p)) {
            Some(m) => rep.check(|| format!("parse_money({p:?})"), &ph["money"], &m.map(|m| json!({ "amount": lifeline::js::num(m.amount), "currency": m.currency })).unwrap_or(Value::Null)),
            None => rep.skipped += 1,
        }
        for at in ph["at"].as_array().unwrap() {
            let tz = at["tz"].as_str().unwrap();
            let now = d(&at["now"]);
            let ctx = || format!("{p:?} in {tz} at {}", at["now"].as_str().unwrap());
            match guard(|| parse_when(p, tz, now)) {
                Some(w) => rep.check(|| format!("parse_when {}", ctx()), &at["when"], &opt_iso(w)),
                None => rep.skipped += 1,
            }
            match guard(|| parse_when_or_morning(p, tz, now)) {
                Some(w) => rep.check(|| format!("parse_when_or_morning {}", ctx()), &at["orMorning"], &opt_iso(w)),
                None => rep.skipped += 1,
            }
            match guard(|| parse_range(p, tz, now)) {
                Some(r) => rep.check(|| format!("parse_range {}", ctx()), &at["range"], &r.map(|r| json!({ "start": iso(&r.start), "end": opt_iso(r.end) })).unwrap_or(Value::Null)),
                None => rep.skipped += 1,
            }
        }
    }
    for row in fx["format"].as_array().unwrap() {
        let tz = row["tz"].as_str().unwrap();
        let (now, at) = (d(&row["now"]), d(&row["d"]));
        let ctx = || format!("{} in {tz}, now {}", row["d"].as_str().unwrap(), row["now"].as_str().unwrap());
        let mut chk = |name: &str, f: &dyn Fn() -> Value| match guard(f) {
            Some(v) => rep.check(|| format!("{name} {}", ctx()), &row[name], &v),
            None => rep.skipped += 1,
        };
        chk("human", &|| json!(human(at, tz, now)));
        chk("fmt", &|| json!(fmt(at, tz, true)));
        chk("fmtNoDate", &|| json!(fmt(at, tz, false)));
        chk("fmtDate", &|| json!(fmt_date(at, tz)));
        chk("localDay", &|| json!(local_day(at, tz)));
        chk("humanDelta", &|| json!(human_delta(now, at)));
        chk("quiet", &|| json!(in_quiet_hours(at, tz, 22, 7)));
        chk("nextClock", &|| json!(iso(&next_clock(7, 30, tz, at))));
    }
    rep.done()
}

// ---------------------------------------------------------------- the JS regex translator itself

/// Every TypeScript plugin rule regex, compiled by `JsRegex`, on every phrase: matches exactly where JS matched?
fn regexes(o: &Opts) -> usize {
    let fx = load(o, "rules.json");
    let mut rep = Report::new("regexes", o.max);
    let trim_re = lifeline::js_re!(r"[.!]+$");
    let phrases: Vec<(String, std::collections::HashSet<u64>)> = fx["phrases"].as_array().unwrap().iter().map(|ph| {
        let t = trim_re.replace(lifeline::js::js_trim(ph["p"].as_str().unwrap()), "");
        (t, ph["hits"].as_array().unwrap().iter().map(|h| h["i"].as_u64().unwrap()).collect())
    }).collect();
    for (i, r) in fx["rules"].as_array().unwrap().iter().enumerate() {
        let src: &'static str = Box::leak(r["source"].as_str().unwrap().to_string().into_boxed_str());
        let flags: &'static str = Box::leak(r["flags"].as_str().unwrap().to_string().into_boxed_str());
        let re = match lifeline::js::JsRegex::try_new(src, flags) {
            Ok(re) => re,
            Err(e) => { rep.fail(format!("rule #{i} /{src}/{flags} doesn't compile: {e}")); continue; }
        };
        for (t, hits) in &phrases {
            let want = hits.contains(&(i as u64));
            rep.check(|| format!("rule #{i} /{src}/{flags} on {t:?}"), &json!(want), &json!(re.test(t)));
        }
    }
    rep.done()
}

/// js::json_parse against V8's JSON.parse (fixture from parity/json-cases.mjs): the same value, stringified with
/// indent 2, or the same error message.
fn json_parse(o: &Opts) -> usize {
    let fx = load(o, "json.json");
    let mut rep = Report::new("json", o.max);
    for c in fx.as_array().unwrap() {
        let input = c["input"].as_str().unwrap();
        let want = if c["err"].is_string() { json!({ "err": c["err"] }) } else { json!({ "ok": c["ok"] }) };
        let got = match lifeline::js::json_parse(input) {
            Ok(v) => json!({ "ok": lifeline::modules::features::tech::shared::js_stringify(&v, 2) }),
            Err(e) => json!({ "err": e }),
        };
        rep.check(|| format!("JSON.parse({input:?})"), &want, &got);
    }
    rep.done()
}

// ---------------------------------------------------------------- end to end: conversations through the handler

/// The Rust side of lifeline-ts/parity/transcript.mts: same script format, same output shape.
fn transcript(args: &[String]) -> usize {
    let (Some(script), Some(out)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: parity transcript SCRIPT OUT   (DATABASE_URL must point at a fresh database)");
        return 1;
    };
    let script: Value = serde_json::from_str(&std::fs::read_to_string(script).expect("script")).expect("script json");
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    match rt.block_on(run_transcript(script)) {
        Ok(v) => {
            std::fs::write(out, v.to_string()).expect("write out");
            0
        }
        Err(e) => {
            println!("✗ transcript failed: {e:#}");
            1
        }
    }
}

async fn run_transcript(script: Value) -> anyhow::Result<Value> {
    use lifeline::base::handler::{ensure_user, get_user_by_id, handle_callback, handle_message, EnsureOpts, MsgOpts};
    use lifeline::policy::types::Channel;
    lifeline::js::pin_math_random(0.0); // the TS harness sets Math.random = () => 0
    lifeline::boot::register_all();
    let db = lifeline::base::db::get_db().await?;
    let mut now = lifeline::js::parse_js_date(script["start"].as_str().unwrap()).unwrap();
    let step = chrono::Duration::seconds(script["stepSec"].as_i64().unwrap());
    let tz = script["tz"].as_str().unwrap();
    let mut sessions = vec![];
    for s in script["sessions"].as_array().unwrap() {
        let name = s["user"].as_str().unwrap();
        let first = ensure_user(&db, Channel::Web, &format!("parity-{name}"), Some(s["name"].as_str().unwrap_or(name)), EnsureOpts { prefs: None, email: None }).await?;
        db.exec("UPDATE users SET tz=$2 WHERE id=$1", lifeline::params![first.id, tz]).await?;
        let mut turns = vec![];
        for turn in s["turns"].as_array().unwrap() {
            let user = get_user_by_id(&db, first.id).await?.expect("user");
            let r = match turn.get("button").and_then(Value::as_str) {
                Some(data) => handle_callback(&db, &user, data, now).await,
                None => handle_message(&db, &user, turn.as_str().unwrap(), MsgOpts { now: Some(now), ..MsgOpts::new(Channel::Web) }).await,
            };
            turns.push(match r {
                Ok(reply) => json!({ "turn": turn, "reply": reply }),
                Err(e) => json!({ "turn": turn, "error": e.to_string() }),
            });
            now += step;
        }
        sessions.push(json!({ "user": name, "turns": turns }));
    }
    let tables = db.query("SELECT table_name AS t FROM information_schema.tables WHERE table_schema='public' AND table_type='BASE TABLE' ORDER BY 1", lifeline::params![]).await?;
    let mut dump = serde_json::Map::new();
    for t in tables {
        let name = t.string("t");
        let rows = db.query(&format!("SELECT * FROM \"{name}\" ORDER BY 1"), lifeline::params![]).await?;
        dump.insert(name, Value::Array(rows.iter().map(|r| r.to_json()).collect()));
    }
    Ok(json!({ "sessions": sessions, "db": dump }))
}
