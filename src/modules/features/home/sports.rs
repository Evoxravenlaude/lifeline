//! Port of `lifeline-ts/src/modules/features/home/sports.ts` (379 lines of TypeScript).
//!
//! Sports: fixtures and results for teams people follow, any sport, any country.
//! TheSportsDB (free key "3", non-commercial) finds teams and covers every sport; football-data.org
//! (FOOTBALL_DATA_KEY, free tier: 12 football competitions, 10 calls a minute) is used for football
//! teams it covers. One shared poll for everyone; a kickoff ping an hour before (one a day per person)
//! and the final score in the next morning note.

use super::util::{
    add_schemas, and_list, cache_get, cache_put, day_word, encode_uri_component, end_of_day, fmt_l, get_json, iso_date, js_string, js_to_number, local, ping_once,
    plus_days, start_of_day, strip_marks, tpl, PingOpts,
};
use crate::base::plugins::{self, Card};
use crate::base::scheduler;
use crate::prelude::*;

fn tsdb() -> String {
    let key = std::env::var("THESPORTSDB_KEY").ok().filter(|k| !k.is_empty()).unwrap_or_else(|| "3".into());
    format!("https://www.thesportsdb.com/api/v1/json/{key}")
}
const FD: &str = "https://api.football-data.org/v4";
fn fd_key() -> String {
    std::env::var("FOOTBALL_DATA_KEY").unwrap_or_default()
}
/// The free football-data.org competitions: Premier League, Championship, La Liga, Serie A, Bundesliga, Ligue 1, Eredivisie, Primeira Liga, Brasileirão, Champions League, the Euros and the World Cup.
pub const FD_FREE: [&str; 12] = ["PL", "ELC", "PD", "SA", "BL1", "FL1", "DED", "PPL", "BSA", "CL", "EC", "WC"];

/// Nicknames people use for national sides.
fn alias(k: &str) -> Option<(&'static str, &'static str)> {
    Some(match k {
        "super eagles" => ("Nigeria", "Soccer"),
        "super falcons" => ("Nigeria Women", "Soccer"),
        "black stars" => ("Ghana", "Soccer"),
        "bafana bafana" => ("South Africa", "Soccer"),
        "indomitable lions" => ("Cameroon", "Soccer"),
        "pharaohs" => ("Egypt", "Soccer"),
        "atlas lions" => ("Morocco", "Soccer"),
        "harambee stars" => ("Kenya", "Soccer"),
        "les pantheres" => ("Gabon", "Soccer"),
        "the panthers" => ("Gabon", "Soccer"),
        "teranga lions" => ("Senegal", "Soccer"),
        "elephants" => ("Ivory Coast", "Soccer"),
        "les bleus" => ("France", "Soccer"),
        "three lions" => ("England", "Soccer"),
        "selecao" => ("Brazil", "Soccer"),
        "seleção" => ("Brazil", "Soccer"),
        "albiceleste" => ("Argentina", "Soccer"),
        "la roja" => ("Spain", "Soccer"),
        "azzurri" => ("Italy", "Soccer"),
        "die mannschaft" => ("Germany", "Soccer"),
        "oranje" => ("Netherlands", "Soccer"),
        "el tri" => ("Mexico", "Soccer"),
        "socceroos" => ("Australia", "Soccer"),
        "springboks" => ("South Africa", "Rugby"),
        "all blacks" => ("New Zealand", "Rugby"),
        "wallabies" => ("Australia", "Rugby"),
        _ => return None,
    })
}

/// A row of home_teams.
#[derive(Debug, Clone)]
pub struct Team {
    pub id: i64,
    pub source: String,
    pub ext_id: String,
    pub name: String,
    pub sport: Option<String>,
    pub league: Option<String>,
    pub fd_id: Option<String>,
    pub refreshed_at: Option<DateTime<Utc>>,
}

impl Team {
    fn from_row(r: &Row) -> Team {
        Team {
            id: r.int("id"),
            source: r.string("source"),
            ext_id: r.string("ext_id"),
            name: r.string("name"),
            sport: r.str("sport"),
            league: r.str("league"),
            fd_id: r.str("fd_id"),
            refreshed_at: r.time("refreshed_at"),
        }
    }
    fn stale(&self, now: DateTime<Utc>) -> bool {
        self.refreshed_at.is_none_or(|t| now.timestamp_millis() - t.timestamp_millis() > 3 * 3_600_000)
    }
}

/// A fixture or result from one of the two sources.
#[derive(Debug, Clone)]
struct Match {
    ext_id: String,
    source: &'static str,
    home: Value,
    away: Value,
    /// None where JS would hold an Invalid Date.
    starts_at: Option<DateTime<Utc>>,
    status: &'static str,
    home_score: Option<f64>,
    away_score: Option<f64>,
    competition: Value,
}

/* ---------------- the two sources ---------------- */

fn tsdb_time(e: &Value) -> Option<DateTime<Utc>> {
    let s = match &e["strTimestamp"] {
        Value::String(ts) if !ts.is_empty() => {
            if js_re!(r"(?:z|[+-]\d\d:?\d\d)$", "i").test(ts) { ts.clone() } else { format!("{ts}Z") }
        }
        _ if truthy(&e["dateEvent"]) => {
            let t = if truthy(&e["strTime"]) { js_string(&e["strTime"]) } else { "12:00:00".into() };
            format!("{}T{}Z", js_string(&e["dateEvent"]), js_slice(&t, 0, Some(8)))
        }
        _ => return None,
    };
    parse_js_date(&s)
}

fn num_of(v: &Value) -> Option<f64> {
    match v {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        _ => Some(js_to_number(v)).filter(|n| n.is_finite()),
    }
}

/// `a || b || c` over JSON values.
fn or_truthy(vs: &[&Value], last: Value) -> Value {
    vs.iter().find(|v| truthy(v)).map(|v| (*v).clone()).unwrap_or(last)
}

fn tsdb_match(e: &Value, now: DateTime<Utc>) -> Option<Match> {
    let starts = tsdb_time(e)?;
    if !truthy(&e["idEvent"]) || !truthy(&e["strHomeTeam"]) || !truthy(&e["strAwayTeam"]) {
        return None;
    }
    let (hs, aws) = (num_of(&e["intHomeScore"]), num_of(&e["intAwayScore"]));
    let st = if e["strStatus"].is_null() { String::new() } else { js_string(&e["strStatus"]) };
    let status = if js_re!(r"postpon|cancel|abandon|suspend", "i").test(&st) {
        "off"
    } else if js_re!(r"finish|^ft$|^aet$|^pen|ended|^aot$|final", "i").test(&st) || (hs.is_some() && aws.is_some() && starts.timestamp_millis() < now.timestamp_millis() - 3 * 3_600_000) {
        "finished"
    } else if js_re!(r"^(?:1h|2h|ht|et|bt|p|live|in ?play|q[1-4]|ot|\d+')$", "i").test(&st) {
        "live"
    } else {
        "scheduled"
    };
    Some(Match {
        ext_id: js_string(&e["idEvent"]),
        source: "tsdb",
        home: e["strHomeTeam"].clone(),
        away: e["strAwayTeam"].clone(),
        starts_at: Some(starts),
        status,
        home_score: hs,
        away_score: aws,
        competition: e["strLeague"].clone(),
    })
}

fn fd_match(m: &Value) -> Option<Match> {
    if !truthy(&m["id"]) || !truthy(&m["utcDate"]) {
        return None;
    }
    let s = if m["status"].is_null() { String::new() } else { js_string(&m["status"]) };
    let status = if s == "FINISHED" || s == "AWARDED" {
        "finished"
    } else if s == "IN_PLAY" || s == "PAUSED" || s == "LIVE" {
        "live"
    } else if js_re!(r"POSTPONED|CANCELLED|SUSPENDED").test(&s) {
        "off"
    } else {
        "scheduled"
    };
    Some(Match {
        ext_id: js_string(&m["id"]),
        source: "fd",
        home: or_truthy(&[&m["homeTeam"]["shortName"], &m["homeTeam"]["name"]], json!("?")),
        away: or_truthy(&[&m["awayTeam"]["shortName"], &m["awayTeam"]["name"]], json!("?")),
        starts_at: parse_js_date(&js_string(&m["utcDate"])),
        status,
        home_score: num_of(&m["score"]["fullTime"]["home"]),
        away_score: num_of(&m["score"]["fullTime"]["away"]),
        competition: m["competition"]["name"].clone(),
    })
}

async fn tsdb_search(name: &str) -> Option<Vec<Value>> {
    let r = get_json(&format!("{}/searchteams.php?t={}", tsdb(), encode_uri_component(name)), &[], 10_000).await?;
    if r.status >= 400 {
        return None;
    }
    Some(r.data["teams"].as_array().cloned().unwrap_or_default())
}

fn fd_norm(s: &str) -> String {
    let t = strip_marks(&s.to_lowercase());
    let t = js_re!(r"\b(?:fc|afc|cf|sc|ac|club|de|futbol|football)\b", "g").replace(&t, "");
    js_re!(r"[^a-z0-9]", "g").replace(&t, "")
}

/// football-data.org's (id, name, league) for a team, from the cached lists of its free competitions.
async fn fd_lookup(db: &Db, name: &str) -> Result<Option<(String, String, String)>> {
    let want = fd_norm(name);
    if want.is_empty() {
        return Ok(None);
    }
    for code in FD_FREE {
        let list = cache_get(db, &format!("fd:teams:{code}"), 60 * 86_400_000, Utc::now()).await?;
        let hit = list.as_ref().and_then(Value::as_array).and_then(|l| {
            l.iter().find(|x| [&x["name"], &x["shortName"], &x["tla"]].into_iter().filter(|n| truthy(n)).any(|n| fd_norm(&js_string(n)) == want)).cloned()
        });
        if let Some(t) = hit {
            let name = if truthy(&t["shortName"]) { js_string(&t["shortName"]) } else { js_string(&t["name"]) };
            return Ok(Some((js_string(&t["id"]), name, code.to_string())));
        }
    }
    Ok(None)
}

/// `a ?? b ?? []` for two arrays a JSON answer may hold.
fn events_of(a: &Value, b: &Value) -> Vec<Value> {
    let v = if !a.is_null() { a } else { b };
    v.as_array().cloned().unwrap_or_default()
}

/// Fresh fixtures and results for one team. False when no source answered.
pub async fn refresh_team(db: &Db, team: &Team, now: DateTime<Utc>) -> Result<bool> {
    let mut got: Option<Vec<Match>> = None;
    let key = fd_key();
    if let Some(fd_id) = team.fd_id.as_ref().filter(|f| !f.is_empty() && !key.is_empty()) {
        let utc = local(now, "UTC");
        let (from, to) = (iso_date(&plus_days(&utc, -3)), iso_date(&plus_days(&utc, 10)));
        let r = get_json(&format!("{FD}/teams/{fd_id}/matches?dateFrom={from}&dateTo={to}"), &[("X-Auth-Token", &key)], 10_000).await;
        if let Some(r) = r.filter(|r| r.status < 400)
            && let Some(ms) = r.data["matches"].as_array()
        {
            got = Some(ms.iter().filter_map(fd_match).collect());
        }
    }
    if got.is_none() && team.source == "tsdb" {
        let base = tsdb();
        let (next_url, last_url) = (format!("{base}/eventsnext.php?id={}", team.ext_id), format!("{base}/eventslast.php?id={}", team.ext_id));
        let (next, last) = futures::join!(get_json(&next_url, &[], 10_000), get_json(&last_url, &[], 10_000));
        if next.as_ref().is_some_and(|r| r.status < 400) || last.as_ref().is_some_and(|r| r.status < 400) {
            let mut evs = next.as_ref().map(|r| events_of(&r.data["events"], &r.data["results"])).unwrap_or_default();
            evs.extend(last.as_ref().map(|r| events_of(&r.data["results"], &r.data["events"])).unwrap_or_default());
            got = Some(evs.iter().filter_map(|e| tsdb_match(e, now)).collect());
        }
    }
    let Some(got) = got else {
        db.query("UPDATE home_teams SET refreshed_at=$2 WHERE id=$1", params![team.id, now - Duration::milliseconds(5 * 3_600_000)]).await?;
        return Ok(false);
    };
    for m in &got {
        let starts = m.starts_at.map(P::from).unwrap_or_else(|| P::Text("Invalid Date".into()));
        db.query(
            "INSERT INTO home_matches (team_id, source, ext_id, home, away, starts_at, status, home_score, away_score, competition, updated_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
      ON CONFLICT (team_id, source, ext_id) DO UPDATE SET home=EXCLUDED.home, away=EXCLUDED.away, starts_at=EXCLUDED.starts_at, status=EXCLUDED.status, home_score=EXCLUDED.home_score, away_score=EXCLUDED.away_score, competition=EXCLUDED.competition, updated_at=EXCLUDED.updated_at",
            vec![
                P::from(team.id),
                P::from(m.source),
                P::from(m.ext_id.clone()),
                P::from(&m.home),
                P::from(&m.away),
                starts,
                P::from(m.status),
                P::from(m.home_score),
                P::from(m.away_score),
                P::from(&m.competition),
                P::from(now),
            ],
        )
        .await?;
    }
    db.query("UPDATE home_teams SET refreshed_at=$2 WHERE id=$1", params![team.id, now]).await?;
    Ok(true)
}

/// Find a team by what people call it: TheSportsDB first, then football-data.org's cached lists. (team, reachable)
async fn find_team(db: &Db, said: &str) -> Result<(Option<Team>, bool)> {
    let q = js_re!(r"^the\s+", "i").replace(js_trim(said), "");
    let q = js_re!(r"\s+(?:fc|football club)$", "i").replace(&q, "");
    let al = alias(&q.to_lowercase());
    let name = al.map(|a| a.0.to_string()).unwrap_or_else(|| q.clone());
    let found = tsdb_search(&name).await;
    if let Some(found) = found.as_ref().filter(|f| !f.is_empty()) {
        let lc = name.to_lowercase();
        let sport_ok = |t: &Value| al.is_none_or(|a| t["strSport"].as_str() == Some(a.1));
        let pick = found
            .iter()
            .find(|t| js_string(&t["strTeam"]).to_lowercase() == lc && sport_ok(t))
            .or_else(|| found.iter().find(|t| sport_ok(t)))
            .unwrap_or(&found[0]);
        let fd = if pick["strSport"].as_str() == Some("Soccer") { fd_lookup(db, &js_string(&pick["strTeam"])).await? } else { None };
        let row = db
            .one(
                "INSERT INTO home_teams (source, ext_id, name, sport, league, fd_id) VALUES ('tsdb',$1,$2,$3,$4,$5)
      ON CONFLICT (source, ext_id) DO UPDATE SET name=EXCLUDED.name, sport=EXCLUDED.sport, league=EXCLUDED.league, fd_id=COALESCE(EXCLUDED.fd_id, home_teams.fd_id) RETURNING *",
                vec![P::from(js_string(&pick["idTeam"])), P::from(&pick["strTeam"]), P::from(&pick["strSport"]), P::from(&pick["strLeague"]), P::from(fd.map(|f| f.0))],
            )
            .await?;
        return Ok((row.as_ref().map(Team::from_row), true));
    }
    if !fd_key().is_empty()
        && let Some((id, fname, league)) = fd_lookup(db, &name).await?
    {
        let row = db
            .one("INSERT INTO home_teams (source, ext_id, name, sport, league, fd_id) VALUES ('fd',$1,$2,'Soccer',$3,$1) ON CONFLICT (source, ext_id) DO UPDATE SET name=EXCLUDED.name RETURNING *", params![id, fname, league])
            .await?;
        return Ok((row.as_ref().map(Team::from_row), true));
    }
    Ok((None, found.is_some()))
}

async fn followed(db: &Db, user_id: i64) -> Result<Vec<Team>> {
    Ok(db
        .query("SELECT t.* FROM home_teams t JOIN home_follows f ON f.team_id=t.id WHERE f.user_id=$1 ORDER BY f.created_at", params![user_id])
        .await?
        .iter()
        .map(Team::from_row)
        .collect())
}

fn pick_followed(list: &[Team], said: &str) -> Option<Team> {
    let q = js_re!(r"^the\s+", "i").replace(js_trim(said), "").to_lowercase();
    let al = alias(&q).map(|a| a.0.to_lowercase());
    list.iter()
        .find(|t| t.name.to_lowercase() == q || Some(t.name.to_lowercase()) == al)
        .or_else(|| list.iter().find(|t| t.name.to_lowercase().contains(&q) || al.as_ref().is_some_and(|a| !a.is_empty() && t.name.to_lowercase().contains(a.as_str()))))
        .cloned()
}

async fn matches_of(db: &Db, team_id: i64) -> Result<(Option<Row>, Option<Row>)> {
    let next = db.one("SELECT * FROM home_matches WHERE team_id=$1 AND status IN ('scheduled','live') AND starts_at > now() - interval '3 hours' ORDER BY starts_at LIMIT 1", params![team_id]).await?;
    let last = db.one("SELECT * FROM home_matches WHERE team_id=$1 AND status='finished' ORDER BY starts_at DESC LIMIT 1", params![team_id]).await?;
    Ok((next, last))
}

fn score(m: &Row) -> String {
    format!("{} {}, {} {}", tpl(m, "home"), tpl(m, "home_score"), tpl(m, "away"), tpl(m, "away_score"))
}

fn hhmm(m: &Row, col: &str, tz: &str) -> String {
    m.time(col).map(|t| fmt_l(&local(t, tz), "%H:%M")).unwrap_or_else(|| "Invalid DateTime".into())
}

fn fixture(m: &Row, user: &User, now: DateTime<Utc>) -> String {
    let when = if m.string("status") == "live" {
        "on now".to_string()
    } else {
        let l = local(m.time("starts_at").unwrap_or_default(), &user.tz);
        format!("{} at {}", day_word(&l, &local(now, &user.tz)), fmt_l(&l, "%H:%M"))
    };
    let comp = m.str("competition").filter(|c| !c.is_empty()).map(|c| format!(" ({c})")).unwrap_or_default();
    format!("{} v {}, {when}{comp}", tpl(m, "home"), tpl(m, "away"))
}

/* ---------------- actions ---------------- */

fn not_found(reachable: bool, team: &str, long: bool) -> anyhow::Error {
    if reachable {
        if long {
            anyhow!("I couldn't find a team called \"{team}\". Try its full name, like \"Manchester United\" or \"Los Angeles Lakers\".")
        } else {
            anyhow!("I couldn't find a team called \"{team}\". Try its full name?")
        }
    } else {
        anyhow!("I couldn't reach the sports listings just now. Try again in a few minutes.")
    }
}

fn follow() -> Action {
    Action::new("sports.follow", 1, r#"Follow a sports team (any sport, any country: 'Arsenal', 'the Lakers', 'Super Eagles'): a ping an hour before each game and the final score in the morning brief."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"team":{"type":"string","minLength":2,"maxLength":60}},"required":["team"]}"#)
        .run(|a, ctx| async move {
            let said = a["team"].as_str().unwrap_or("");
            let (team, reachable) = find_team(&ctx.db, said).await?;
            let Some(team) = team else { return Err(not_found(reachable, said, true)) };
            let mine = followed(&ctx.db, ctx.user.id).await?;
            if mine.iter().any(|t| t.id == team.id) {
                return Ok(ActionResult::reply(format!("You already follow {}.", team.name)));
            }
            if mine.len() >= 10 {
                return Ok(ActionResult::reply("You follow ten teams, which is as many as I keep. Say \"stop following ...\" to make room."));
            }
            ctx.db.query("INSERT INTO home_follows (user_id, team_id, created_at) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING", params![ctx.user.id, team.id, ctx.now]).await?;
            if team.stale(ctx.now) {
                refresh_team(&ctx.db, &team, ctx.now).await?;
            }
            let (next, _) = matches_of(&ctx.db, team.id).await?;
            let league = team.league.as_ref().filter(|l| !l.is_empty() && !js_re!(r"^_").test(l)).map(|l| format!(" ({l})")).unwrap_or_default();
            let next_bit = next.map(|n| format!(" Next: {}.", fixture(&n, &ctx.user, ctx.now))).unwrap_or_default();
            Ok(ActionResult::reply(format!(
                "Following {}{league}.{next_bit} I'll ping you an hour before each game, and the score comes in your morning note. Say \"stop following {}\" to stop.",
                team.name, team.name
            ))
            .with_undo(json!({ "team": team.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM home_follows WHERE user_id=$1 AND team_id=$2", params![ctx.user.id, &p["team"]]).await?;
            Ok("Unfollowed.".to_string())
        })
}

fn unfollow() -> Action {
    Action::new("sports.unfollow", 1, r#"Stop following a sports team: no more kickoff pings or scores for it."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"team":{"type":"string","minLength":2,"maxLength":60}},"required":["team"]}"#)
        .run(|a, ctx| async move {
            let said = a["team"].as_str().unwrap_or("");
            let Some(t) = pick_followed(&followed(&ctx.db, ctx.user.id).await?, said) else {
                return Ok(ActionResult::reply(format!("You weren't following {said}. Say \"my teams\" to see who you follow.")));
            };
            ctx.db.query("DELETE FROM home_follows WHERE user_id=$1 AND team_id=$2", params![ctx.user.id, t.id]).await?;
            Ok(ActionResult::reply(format!("Stopped following {}.", t.name)).with_undo(json!({ "team": t.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("INSERT INTO home_follows (user_id, team_id) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![ctx.user.id, &p["team"]]).await?;
            Ok("Following again.".to_string())
        })
}

fn next() -> Action {
    Action::new("sports.next", 1, r#"When a team plays next and how its last game went ('when do Barcelona play'). With no team, the next game for each team the person follows."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"team":{"type":"string","maxLength":60}}}"#)
        .run(|a, ctx| async move {
            let mine = followed(&ctx.db, ctx.user.id).await?;
            let mut not_followed = false;
            let teams: Vec<Team> = match a.get("team").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                Some(said) => match pick_followed(&mine, said) {
                    Some(t) => vec![t],
                    None => {
                        let (team, reachable) = find_team(&ctx.db, said).await?;
                        let Some(team) = team else { return Err(not_found(reachable, said, false)) };
                        not_followed = true;
                        vec![team]
                    }
                },
                None => mine,
            };
            if teams.is_empty() {
                // No teams yet: answer the question anyway ("what matches are on today"), then offer the follow.
                use crate::base::media::{media_abilities, search};
                let day = fmt_l(&local(ctx.now, &ctx.user.tz), "%A %-d %B %Y");
                let f = if media_abilities().search {
                    search(&format!("Which major football matches are on {day}? Kickoff times in {}. Premier League, La Liga, Serie A, Bundesliga, Champions League and the Nigerian league first; then any big NBA or other games.", ctx.user.tz), &ctx.user.tz).await
                } else {
                    None
                };
                let tip = "Say \"follow Arsenal\" (any team) and I'll ping you before their games.";
                return Ok(ActionResult::reply(match f {
                    Some(f) => format!("{}\n\n{tip}", f.answer),
                    None => format!("I couldn't get today's listings just now. {tip}"),
                }));
            }
            let mut lines: Vec<String> = Vec::new();
            for t in teams.iter().take(6) {
                if t.stale(ctx.now) {
                    refresh_team(&ctx.db, t, ctx.now).await?;
                }
                let (n, last) = matches_of(&ctx.db, t.id).await?;
                if teams.len() == 1 {
                    lines.push(match &n {
                        Some(n) => format!("{}: {}.", t.name, fixture(n, &ctx.user, ctx.now)),
                        None => format!("{} have nothing scheduled in the listings yet.", t.name),
                    });
                    if let Some(last) = last {
                        lines.push(format!("Last time: {}.", score(&last)));
                    }
                } else {
                    lines.push(format!("- {}: {}", t.name, n.map(|n| fixture(&n, &ctx.user, ctx.now)).unwrap_or_else(|| "nothing scheduled yet".into())));
                }
            }
            if not_followed {
                lines.push(format!("Say \"follow {}\" for a ping before kickoff.", teams[0].name));
            }
            Ok(ActionResult::reply(lines.join(if teams.len() == 1 { " " } else { "\n" })))
        })
}

fn list() -> Action {
    Action::new("sports.list", 1, r#"The teams the person follows."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let mine = followed(&ctx.db, ctx.user.id).await?;
            if mine.is_empty() {
                return Ok(ActionResult::reply("You don't follow any teams yet. Say \"follow Arsenal\" or \"follow the Lakers\"."));
            }
            let names: Vec<&str> = mine.iter().map(|t| t.name.as_str()).collect();
            Ok(ActionResult::reply(format!(
                "You follow {}. Say \"when do {} play\" for the next game, or \"stop following {}\" to drop one.",
                and_list(&names),
                mine[0].name,
                mine[0].name
            )))
        })
}

/// "What's the score in the Chelsea match", "is Man United playing today": the listings first (live and full-time
/// scores, refreshed when a game is on), and a web search only when the team isn't in them.
fn score_now() -> Action {
    Action::new("sports.score", 1, r#"The score of a team's game today (live or full time), or whether a team plays today ('what's the score in the Chelsea match', 'is Man United playing today', 'how did Arsenal do')."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"team":{"type":"string","minLength":2,"maxLength":60}},"required":["team"]}"#)
        .run(|a, ctx| async move {
            let said = a["team"].as_str().unwrap_or("");
            let mine = followed(&ctx.db, ctx.user.id).await?;
            let mut team = pick_followed(&mine, said);
            if team.is_none() {
                team = find_team(&ctx.db, said).await.ok().and_then(|(t, _)| t);
            }
            let Some(team) = team else {
                use crate::base::media::{media_abilities, search};
                let f = if media_abilities().search {
                    search(&format!("{said} score today: is the match live, or the final score? Say the competition and kickoff time."), &ctx.user.tz).await
                } else {
                    None
                };
                return Ok(ActionResult::reply(match f {
                    Some(f) => f.answer,
                    None => format!("I couldn't find \"{said}\" in the listings, and search isn't answering just now. Try the team's full name?"),
                }));
            };
            // A game on (or just finished) needs fresh numbers; otherwise a few hours old is fine.
            let stale = team.stale(ctx.now);
            let on_now = ctx.db.one("SELECT * FROM home_matches WHERE team_id=$1 AND starts_at BETWEEN $2 AND $3 ORDER BY starts_at DESC LIMIT 1", params![team.id, ctx.now - Duration::milliseconds(4 * 3_600_000), ctx.now]).await?;
            if stale || on_now.is_some() {
                let _ = refresh_team(&ctx.db, &team, ctx.now).await;
            }
            let l = local(ctx.now, &ctx.user.tz);
            let (day_start, day_end) = (start_of_day(&l).with_timezone(&Utc), end_of_day(&l).with_timezone(&Utc));
            let today = ctx.db.one("SELECT * FROM home_matches WHERE team_id=$1 AND starts_at BETWEEN $2 AND $3 ORDER BY (status='live') DESC, starts_at DESC LIMIT 1", params![team.id, day_start, day_end]).await?;
            let comp = |m: &Row| m.str("competition").filter(|c| !c.is_empty()).map(|c| format!(" ({c})")).unwrap_or_default();
            if let Some(today) = &today {
                match today.string("status").as_str() {
                    "live" => {
                        let hs = today.str("home_score").unwrap_or_else(|| "0".into());
                        let aws = today.str("away_score").unwrap_or_else(|| "0".into());
                        return Ok(ActionResult::reply(format!("{} {hs}, {} {aws}: on now{}.", tpl(today, "home"), tpl(today, "away"), comp(today))));
                    }
                    "finished" => return Ok(ActionResult::reply(format!("Full time: {}{}.", score(today), comp(today)))),
                    "scheduled" => {
                        let tail = if mine.iter().any(|t| t.id == team.id) { String::new() } else { format!(" Say \"follow {}\" for a ping before kickoff.", team.name) };
                        return Ok(ActionResult::reply(format!("{} play today: {}. Ask me again once it's started for the score.{tail}", team.name, fixture(today, &ctx.user, ctx.now))));
                    }
                    _ => {}
                }
            }
            let (n, last) = matches_of(&ctx.db, team.id).await?;
            let mut parts = vec![format!("{} aren't playing today.", team.name)];
            if let Some(last) = last {
                parts.push(format!("Last time: {}{}.", score(&last), comp(&last)));
            }
            if let Some(n) = n {
                parts.push(format!("Next: {}.", fixture(&n, &ctx.user, ctx.now)));
            }
            Ok(ActionResult::reply(parts.join(" ")))
        })
}

/// The kickoff ping's team button: stops following that team.
pub async fn team_button(db: &Db, user: &User, parts: &[String]) -> Result<Option<String>> {
    if parts.first().map(String::as_str) != Some("team") {
        return Ok(None);
    }
    let id = parts.get(1).map(|s| js_number(s)).unwrap_or(f64::NAN);
    let t = db.one("DELETE FROM home_follows WHERE user_id=$1 AND team_id=$2 RETURNING team_id", params![user.id, id]).await?;
    Ok(Some(if t.is_some() { "Stopped following them.".into() } else { "You weren't following that team any more.".into() }))
}

fn first<'a>(m: &'a Caps, idx: &[usize]) -> &'a str {
    idx.iter().find_map(|&i| m.get(i)).unwrap_or("")
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schemas(
        "CREATE TABLE IF NOT EXISTS home_teams (id SERIAL PRIMARY KEY, source TEXT NOT NULL, ext_id TEXT NOT NULL, name TEXT NOT NULL, sport TEXT, league TEXT, fd_id TEXT, refreshed_at TIMESTAMPTZ, UNIQUE (source, ext_id));
CREATE TABLE IF NOT EXISTS home_follows (user_id INT NOT NULL REFERENCES users(id), team_id INT NOT NULL REFERENCES home_teams(id), created_at TIMESTAMPTZ NOT NULL DEFAULT now(), PRIMARY KEY (user_id, team_id));
CREATE TABLE IF NOT EXISTS home_matches (id SERIAL PRIMARY KEY, team_id INT NOT NULL REFERENCES home_teams(id), source TEXT NOT NULL, ext_id TEXT NOT NULL, home TEXT NOT NULL, away TEXT NOT NULL, starts_at TIMESTAMPTZ NOT NULL, status TEXT NOT NULL, home_score INT, away_score INT, competition TEXT, updated_at TIMESTAMPTZ NOT NULL DEFAULT now(), UNIQUE (team_id, source, ext_id));
CREATE INDEX IF NOT EXISTS home_matches_time ON home_matches(starts_at);
CREATE TABLE IF NOT EXISTS home_match_sent (user_id INT NOT NULL REFERENCES users(id), day TEXT NOT NULL, kind TEXT NOT NULL, PRIMARY KEY (user_id, day, kind))",
    );

    crate::policy::registry::register(vec![follow(), unfollow(), next(), list(), score_now()]);

    plugins::add_rules(vec![
        rule(js_re!(r#"^follow\s+(?!.*\b(?:status|statuses|status pages?|uptime|alerts?|feed|repo|releases?|prices?|news|blog|account|wallet)$)(?!(?:me|up|you|him|her|them|us|this|that|it|along|through|suit|instructions?|orders|outages?|the (?:plan|rules|news|money|steps|recipe|instructions|link|thread)|my (?:gut|heart|dreams?)|greenhouse|lever|ashby|remoteok|remotive|jobs?|wallet|trader)\b)(?![@/])(?!\S*\d\S*$)(?:the\s+team\s+)?([\p{L}][\p{L}\p{N} .'&-]{1,40}?)(?:\s+(?:fixtures|games|matches|results))?$"#, "iu"), |m| {
            Some(Intent::new("sports.follow", obj! { "team" => js_trim(m.str(1)) }))
        }),
        rule(js_re!(r#"^(?:stop following|unfollow the team)\s+(?!.*\b(?:status|statuses|status pages?|uptime|alerts?|feed|repo|releases?|prices?|news|blog|account|wallet)$)(?!(?:me|up|you|him|her|them|us|this|that|it|along|through|suit|instructions?|orders|outages?|the (?:plan|rules|news|money|steps|recipe|instructions|link|thread)|my (?:gut|heart|dreams?)|greenhouse|lever|ashby|remoteok|remotive|jobs?|wallet|trader)\b)(?![@/])(?!\S*\d\S*$)(?:the\s+team\s+)?([\p{L}][\p{L}\p{N} .'&-]{1,40}?)(?:\s+(?:fixtures|games|matches|results|pings))?$"#, "iu"), |m| {
            Some(Intent::new("sports.unfollow", obj! { "team" => js_trim(m.str(1)) }))
        }),
        rule(js_re!(r#"^when\s+(?:do|does|are|is)\s+(?:the\s+)?([\p{L}][\p{L}\p{N} .'&-]{1,40}?)\s+(?:play|playing|play next|playing next|next playing)$|^(?:when'?s|when is)\s+(?:the\s+)?next\s+([\p{L}][\p{L}\p{N} .'&-]{1,40}?)\s+(?:game|match|fixture)$|^next\s+([\p{L}][\p{L}\p{N} .'&-]{1,40}?)\s+(?:game|match|fixture)$|^(?!my\s)([\p{L}][\p{L}\p{N} .'&-]{1,40}?)\s+(?:fixtures|next game|next match)$"#, "iu"), |m| {
            Some(Intent::new("sports.next", obj! { "team" => js_trim(first(m, &[1, 2, 3, 4])) }))
        }),
        rule(js_re!(r#"^(?:what(?:'s| is| was| the)?|whats|tell me)\s+(?:the\s+)?(?:score|scores|result)(?:\s+count)?\s+(?:for|of|in|on|from)\s+(?:the\s+)?(?!(?:my|your|our|his|her|their|this|that|the exam|exam|test|credit)\b)([\p{L}][\p{L}\p{N} .'&-]{1,40}?)(?:\s+(?:match|game|fixture))?(?:\s+today|\s+tonight)?\??$|^(?:how(?:'s| is| are| did))\s+(?:the\s+)?(?!(?:my|your|our|his|her|their|this|that|the exam|exam|test|credit)\b)([\p{L}][\p{L}\p{N} .'&-]{1,40}?)\s+(?:match|game)(?:\s+(?:going|doing|go|end))?\??$|^how did (?!(?:my|your|our|his|her|their|this|that|the exam|exam|test|credit)\b)([\p{L}][\p{L}\p{N} .'&-]{1,40}?) do(?:\s+today)?\??$|^(?:are|is|do|does)\s+(?:the\s+)?(?!(?:my|your|our|his|her|their|this|that|the exam|exam|test|credit)\b)([\p{L}][\p{L}\p{N} .'&-]{1,40}?)\s+play(?:ing)?\s+(?:today|tonight)\??$"#, "iu"), |m| {
            Some(Intent::new("sports.score", obj! { "team" => js_trim(first(m, &[1, 2, 3, 4])) }))
        }),
        rule(js_re!(r#"^(?:what|which) (?:matches|games|fixtures) are (?:on|playing)(?: today| tonight)?\??$|^(?:any|are there(?: any)?) (?:big )?(?:matches|games)(?: on)? (?:today|tonight)\??$"#, "i"), |_| Some(Intent::bare("sports.next"))),
        rule(js_re!(r#"^(?:my\s+)?(?:teams|fixtures)$|^who do i follow$"#, "i"), |m| {
            Some(if js_re!(r"fixtures", "i").test(m.full()) { Intent::bare("sports.next") } else { Intent::bare("sports.list") })
        }),
    ]);
    plugins::add_examples("sports.follow", &["follow Arsenal", "follow the Lakers", "follow Super Eagles", "follow Kaizer Chiefs"]);
    plugins::add_examples("sports.unfollow", &["stop following Arsenal", "stop following the Lakers"]);
    plugins::add_examples("sports.score", &["what's the score in the Chelsea match", "is Manchester United playing today", "how did Arsenal do"]);
    plugins::add_examples("sports.next", &["when do Barcelona play", "when is the next Arsenal game", "my fixtures"]);
    plugins::add_examples("sports.list", &["my teams", "who do I follow"]);
    plugins::add_cues("sports", &["follow", "team", "match", "game", "fixture", "fixtures", "kickoff", "kick off", "score", "result", "football", "soccer", "basketball", "nba", "premier league", "league", "play next", "super eagles"]);
    plugins::add_capability(
        Card {
            key: "sports".into(),
            name: "Your teams".into(),
            cues: ["team", "teams", "fixtures", "kickoff", "football", "soccer", "basketball", "match", "results", "follow arsenal"].map(String::from).to_vec(),
            what: "Follow any team in any sport and I'll ping you an hour before they play and put the final score in your morning note.".into(),
            say: ["follow Arsenal", "follow the Lakers", "when do Barcelona play", "stop following Arsenal"].map(String::from).to_vec(),
            then: "One kickoff ping a day at most, even if several of your teams play. Scores come in the morning.".into(),
            limits: Some("Listings come from TheSportsDB and, for the big football leagues, football-data.org. Smaller leagues can be late or missing.".into()),
        },
        "Your day",
    );

    /* ---------------- the shared poll, the ping and the brief ---------------- */

    plugins::add_system_job("home_sports", "4,19,34,49 * * * *");
    scheduler::on_job("home_sports", |_job, deps| async move {
        let now = Utc::now();
        // 1. Kickoffs in about an hour: one merged ping per person per day.
        let soon = deps
            .db
            .query(
                "SELECT m.*, t.name AS team, t.sport, f.user_id FROM home_matches m JOIN home_teams t ON t.id=m.team_id JOIN home_follows f ON f.team_id=m.team_id
    WHERE m.status='scheduled' AND m.starts_at > $1 AND m.starts_at <= $2 ORDER BY m.starts_at",
                params![now + Duration::milliseconds(45 * 60_000), now + Duration::milliseconds(75 * 60_000)],
            )
            .await?;
        let mut by_user: Vec<(i64, Vec<Row>)> = Vec::new();
        for r in soon {
            let uid = r.int("user_id");
            match by_user.iter_mut().find(|(u, _)| *u == uid) {
                Some((_, v)) => v.push(r),
                None => by_user.push((uid, vec![r])),
            }
        }
        for (uid, rows) in by_user {
            let Some(user) = deps.get_user(uid).await else { continue };
            let day = crate::base::time::local_day(now, &user.tz);
            if deps.db.one("SELECT 1 FROM home_match_sent WHERE user_id=$1 AND day=$2 AND kind='kickoff'", params![uid, day.clone()]).await?.is_some() {
                continue;
            }
            let mut seen: Vec<String> = Vec::new();
            let games: Vec<&Row> = rows
                .iter()
                .filter(|r| {
                    let id = r.string("ext_id");
                    if seen.contains(&id) {
                        false
                    } else {
                        seen.push(id);
                        true
                    }
                })
                .collect();
            let verb = |r: &Row| if r.str("sport").as_deref() == Some("Soccer") { "kicks off" } else { "starts" };
            let text = if games.len() == 1 {
                let g = games[0];
                format!("{} v {} {} at {}, in about an hour. Say \"stop following {}\" to stop these.", tpl(g, "home"), tpl(g, "away"), verb(g), hhmm(g, "starts_at", &user.tz), tpl(g, "team"))
            } else {
                let bits: Vec<String> = games.iter().map(|g| format!("{} v {} at {}", tpl(g, "home"), tpl(g, "away"), hhmm(g, "starts_at", &user.tz))).collect();
                format!("In about an hour: {}. Say \"stop following ...\" to drop a team.", and_list(&bits))
            };
            if ping_once(&deps, &user, "sports", &text, PingOpts { now: Some(now), ..Default::default() }).await? {
                deps.db.query("INSERT INTO home_match_sent (user_id, day, kind) VALUES ($1,$2,'kickoff') ON CONFLICT DO NOTHING", params![uid, day]).await?;
            }
        }
        // 2. Refresh a few teams: stale listings first, then games that should have finished by now.
        let stale = deps
            .db
            .query(
                "SELECT DISTINCT t.* FROM home_teams t JOIN home_follows f ON f.team_id=t.id
    WHERE t.refreshed_at IS NULL OR t.refreshed_at < $1 OR EXISTS (SELECT 1 FROM home_matches m WHERE m.team_id=t.id AND m.status IN ('scheduled','live') AND m.starts_at < $2 AND m.starts_at > $3 AND m.updated_at < $4)
    ORDER BY t.refreshed_at NULLS FIRST LIMIT 4",
                params![
                    now - Duration::milliseconds(6 * 3_600_000),
                    now - Duration::milliseconds(110 * 60_000),
                    now - Duration::milliseconds(2 * 86_400_000),
                    now - Duration::milliseconds(20 * 60_000)
                ],
            )
            .await?;
        for t in stale.iter().map(Team::from_row) {
            refresh_team(&deps.db, &t, now).await?;
        }
        // 3. With a football-data.org key, learn its team lists slowly (two competitions a run, kept for weeks), then map teams to it.
        let key = fd_key();
        if !key.is_empty() {
            let mut fetched = 0;
            for code in FD_FREE {
                if fetched >= 2 {
                    break;
                }
                if cache_get(&deps.db, &format!("fd:teams:{code}"), 30 * 86_400_000, now).await?.is_some() {
                    continue;
                }
                let r = get_json(&format!("{FD}/competitions/{code}/teams"), &[("X-Auth-Token", &key)], 10_000).await;
                fetched += 1;
                if let Some(teams) = r.filter(|r| r.status < 400).and_then(|r| r.data["teams"].as_array().cloned()) {
                    let slim: Vec<Value> = teams
                        .iter()
                        .map(|t| Value::Object(obj! { "id" => t.get("id").cloned(), "name" => t.get("name").cloned(), "shortName" => t.get("shortName").cloned(), "tla" => t.get("tla").cloned() }))
                        .collect();
                    cache_put(&deps.db, &format!("fd:teams:{code}"), &Value::Array(slim), now).await?;
                }
            }
            for t in deps.db.query("SELECT * FROM home_teams WHERE fd_id IS NULL AND sport='Soccer' LIMIT 20", params![]).await?.iter().map(Team::from_row) {
                if let Some((id, _, _)) = fd_lookup(&deps.db, &t.name).await? {
                    deps.db.query("UPDATE home_teams SET fd_id=$2 WHERE id=$1", params![t.id, id]).await?;
                }
            }
        }
        Ok(())
    });

    plugins::add_brief_section("home_sports", 60.0, |db, user, now, _opts| async move {
        let l = local(now, &user.tz);
        let rows = db
            .query(
                "SELECT DISTINCT ON (m.source, m.ext_id) m.* FROM home_matches m JOIN home_follows f ON f.team_id=m.team_id WHERE f.user_id=$1 AND m.starts_at > $2 AND m.starts_at < $3 ORDER BY m.source, m.ext_id, m.starts_at",
                params![user.id, now - Duration::milliseconds(30 * 3_600_000), end_of_day(&l).with_timezone(&Utc)],
            )
            .await?;
        let mut done: Vec<&Row> = rows.iter().filter(|r| r.string("status") == "finished" && !r.is_null("home_score")).collect();
        done.sort_by_key(|r| r.time("starts_at"));
        let today: Vec<&Row> = rows
            .iter()
            .filter(|r| r.string("status") == "scheduled" && r.time("starts_at").is_some_and(|t| t > now && local(t, &user.tz).date_naive() == l.date_naive()))
            .collect();
        let mut out: Vec<String> = Vec::new();
        if !done.is_empty() {
            let scores: Vec<String> = done.iter().take(3).map(|r| score(r)).collect();
            out.push(format!("{}: {}.", if done.len() == 1 { "Result" } else { "Results" }, scores.join("; ")));
        }
        if !today.is_empty() {
            let bits: Vec<String> = today.iter().take(3).map(|g| format!("{} v {} at {}", tpl(g, "home"), tpl(g, "away"), hhmm(g, "starts_at", &user.tz))).collect();
            out.push(format!("Today: {}.", and_list(&bits)));
        }
        Ok(out)
    });
}
