# Porting Lifeline from TypeScript to Rust

`lifeline-ts/` is the TypeScript app, frozen as the reference. The Rust crate at the repository root must be a
carbon copy of its behaviour: same SQL against the same production Postgres (Supabase, existing data, schema
unchanged), same reply text byte for byte, same rule order, same job kinds, same HTTP routes and payloads, same
Telegram behaviour. The reason for the port is memory on Railway, so the code should also stay lean.

When the TypeScript does something odd, port the oddity. Behaviour changes come after the port, not during it.

## Layout

Every Rust file starts with `//! Port of lifeline-ts/src/<path>.ts`. The mapping is mechanical:

- `src/core/*.ts` becomes `src/base/*.rs` (a crate-root module named `core` would shadow Rust's `core`).
- Everything else keeps its path. camelCase names become snake_case (`parseWhen` becomes `parse_when`).
- A module's top-level side effects (`register`, `addRules`, `onJob`, `addSchema`, `addCues`, ...) go into its
  `pub fn register()`, in source order. `src/boot.rs` calls the 88 `register()` functions in the exact order the
  TypeScript evaluated them at runtime (recorded, not guessed). Rules are tried in registration order and the
  first match wins, so this order is behaviour.
- `use crate::prelude::*;` brings in `Db`, `Row`, `P`, `params!`, `obj!`, `js_re!`, the JS helpers (`js.rs`),
  the policy types (`Action`, `Ctx`, `User`, `ActionResult`, ...), `anyhow`'s `Result`/`bail!`/`anyhow!`,
  chrono (`Duration` there is `chrono::Duration`; write `std::time::Duration` for timeouts), `Tz`, serde and
  `json!`/`Map`/`Value`, and the tracing macros.

## Writing the port

**Actions.** Generate each action's head, with its description and JSON schema exactly as the TS registry
produced them:

```sh
node parity/scaffold.mjs lifeline-ts/src/modules/reminders.ts
```

Then chain the hooks the TypeScript had (`.run`, `.needs`, `.undo`, `.gate`, `.echo`, `.fill`) and register them
at the same point in `register()` as the TS `register([...])` call:

```rust
crate::policy::registry::register(vec![
    Action::new("reminder.list", 1, r#"List upcoming reminders."#, r#"{...}"#)
        .run(|args, ctx| async move {
            let rows = ctx.db.query("SELECT id, text FROM reminders WHERE user_id=$1", params![ctx.user.id]).await?;
            Ok(ActionResult::reply(format!("{} reminders", rows.len())))
        }),
]);
```

The engine validates `args` against the schema before `run` (zod-equivalent, `policy/schema.rs`), so read them
directly: `args["text"].as_str()`, `args.get("when").and_then(Value::as_str)`, or `args_as::<T>(&args)?`. A TS
`throw new Error(msg)` that the user sees becomes `bail!(msg)` with the same text.

**Rules.** Paste the regex source from the TypeScript literal verbatim into a raw string, with the same flags.
`js_re!` compiles it once with regress, an ECMAScript regex engine, so JS syntax and meaning carry over as written
(`\d`, `\w`, `\b`, `\s`, `.`, `\/`, `\uXXXX`, `\p{...}` under `u`, lookbehind, case folding):

```rust
crate::base::plugins::add_rules(vec![
    rule(js_re!(r"^remind me (?:to )?(.+?) (in .+|at .+)$", "i"), |m| {
        Some(Intent::new("reminder.create", obj! { "text" => m.s(1), "when" => m.s(2) }))
    }),
]);
```

`Caps`: `m.get(i) -> Option<&str>`, `m.s(i) -> Option<String>`, `m.str(i) -> &str` ("" when unmatched),
`m.full()`, `m.name("n")`. `JsRegex` has `test`, `exec`, `exec_at`, `match_all`, `match_strings`, `replace` (JS
semantics: first match only unless the `g` flag, `$1`/`$<name>`/`$&` expansion), `replace_with`, `replace_all`,
`split`. Use `js_re!` for every regex the TypeScript has, even trivial ones, so matching stays identical.
Don't reach for the `regex` or `fancy-regex` crates for the app's own patterns: they build automata per pattern
(a bounded repeat of a Unicode class such as `[\p{L}]{1,40}` costs about 2 MB there, a few KiB in regress) and cache
lazy-DFA states per pattern on top, which is what kept the first Rust build at 70 MB of regexes. fancy-regex is kept
only for patterns people type (the devtools regex tester), where its backtrack limit matters.

**Objects.** `obj! { "a" => x, "b" => y }` builds a `Map`. An `Option` that is `None` is omitted (JS
`undefined`); pass `Value::Null` for JS `null`. JSON numbers go through `num(f64)` so `5` stays `5`, not `5.0`.

**Database.** Copy SQL verbatim, `$1`-style placeholders included. Parameters go in as text and Postgres infers
their types, exactly like node-pg, so `params![user.id, text, due, None::<String>]` works for any column type
(`DateTime<Utc>`, `NaiveDate`, `bool`, numbers, `Value` for json, `Vec<String>` for arrays, `P::json(&v)`).
`db.query` returns `Vec<Row>`, `db.one` returns `Option<Row>`, `db.exec` returns `()`. Row getters follow
node-pg: `row.i64("id")`, `row.int("n")`, `row.num("x")`, `row.str("t") -> Option<String>`, `row.string("t")`,
`row.flag("b")`, `row.time("at")`, `row.date("d")`, `row.json("p")`, `row.strings("tags")`, `row.to_json()`
(int8 and numeric come out as JSON strings, as node-pg returns them). A TS `.catch(() => {})` on a query
becomes `.ok()` or `let _ =`. No database is running during the port; the SQL is checked against Postgres
after the merge, so copy it exactly and keep parameter order.

**JavaScript semantics** (`src/js.rs`). String length and slicing are UTF-16: `js_len`, `js_slice`. `trim()` is
`js_trim`. `s.charAt(0).toUpperCase() + s.slice(1)` is `cap_first`. `Number(x)` is `js_number`, `parseFloat` is
`parse_float`, `parseInt` is `parse_int`, `String(n)` and template interpolation of a number is `js_num_str`,
`Math.round` is `js_round`, `n.toFixed(d)` is `to_fixed`, truthiness of a JSON value is `truthy`.
`toISOString()` is `iso`, `Date.now()` is `now_ms`, `new Date(ms)` is `from_ms`, `new Date(str)` is
`parse_js_date`. JS `sort` is stable, so use `sort_by`, never `sort_unstable_by`. `localeCompare` is not byte
order. Check `Intl`/`toLocaleString`/luxon output against Node (recent ICU puts U+202F before AM/PM).

**Time.** Use `ctx.now` (or the `now` passed in) wherever the TypeScript uses `ctx.now`, and `Utc::now()` only
where it calls `Date.now()`/`new Date()`. Time zones are `chrono_tz::Tz` parsed from the user's IANA name.
Natural-language dates go through `crate::base::time` (`parse_when`, ...) or `crate::base::chrono_nl::parse`,
which is the chrono-node port.

**Everything else.**
- Scheduler jobs: `crate::base::scheduler::on_job("kind", |job, deps| async move { ... })`.
- Plugin hooks: `crate::base::plugins::{add_cues, add_capability, add_schema, add_brief_section, add_examples,
  add_system_job, add_buttons, add_location_handler, add_photo_action, add_first_look, add_text_reply_handler,
  add_forwarded_rule}`, called where the TypeScript calls them.
- HTTP: `crate::base::http::client()` (shared reqwest client) with the same URL, method, headers, body and
  timeout. URLs that come from users go through `crate::base::safefetch` only.
- Concurrency: `Promise.all` is `futures::future::join_all`/`try_join_all` (results keep their order).
  Fire-and-forget `void f()` is `tokio::spawn`.
- Logging: `info!`/`warn!`/`error!` with the same message text as the TypeScript log line.
- Config: `config().field_name` (snake_case of the TS `config.fieldName`).
- User-facing text: copy every string exactly, including emoji, curly quotes and non-breaking spaces
  (`\u{2019}` in Rust). Reply text is what users see; a changed apostrophe is a regression.
- Memory: build large tables lazily (`LazyLock`), don't preload what TypeScript loads on demand, don't
  start threads (use tokio tasks).
- No tests: don't write `#[test]` or `#[cfg(test)]` code and don't run `cargo test`. Verification is the parity
  tool, `cargo check`, `cargo clippy`, and running the TypeScript to compare (below).

## Dependencies

Prefer what is already in `Cargo.toml`: reqwest, axum, tokio-tungstenite, croner, lettre, jsonwebtoken,
scraper, resvg, hmac/sha1/sha2, base64, hex, rand, url, urlencoding, chrono-tz. When a crate is needed, choose a small,
pure-Rust one that builds on Windows and on Linux (Docker). TLS is rustls with aws-lc-rs everywhere; don't enable
native-tls or ring features.

## Building and verifying

```sh
cargo check --all-targets
cargo clippy --all-targets
cargo run -q --bin parity -- registry --module src/modules/reminders.ts
cargo run -q --bin parity -- rules --module src/modules/reminders.ts
```

`registry --module` compares the actions (tier, description, schema, hooks), rule order, cues, cards, examples,
brief sections, system jobs, schemas, job kinds and button prefixes that module registers against the TS
registry dump. `rules --module` runs each of that module's rules on 3,254 phrases and compares the intent with
what TypeScript produced. `rules --builtin` covers `intent/rules.ts` itself plus normalise, split-time,
SPECIFIC, SKIP and the capability questions; `time` covers `core/time.ts` across six zones and four reference
instants; `regexes` runs every plugin rule regex on every phrase against what JS matched; `json` checks `js::json_parse` against V8's `JSON.parse`. `--max N` prints
more differences. `parity transcript SCRIPT OUT` runs scripted conversations through the real handler against a
fresh database; `lifeline-ts/parity/transcript.mts` does the same on the TypeScript side, and
`parity/compare-transcript.mjs` diffs the two.

For code the fixtures don't cover, run the TypeScript and compare (`npm ci` in `lifeline-ts/` first):

```sh
cd lifeline-ts && TZ=UTC DOTENV_CONFIG_PATH=/nonexistent node --import tsx --input-type=module -e '
const m = await import("./src/core/humanize.ts"); console.log(JSON.stringify(m.someFn("input")))'
```
