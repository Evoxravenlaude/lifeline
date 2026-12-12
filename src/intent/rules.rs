//! Port of `lifeline-ts/src/intent/rules.ts` (170 lines of TypeScript).
//!
//! Rule-based fallback parser. Covers the daily sentences so the bot works without a model key (and so tests are
//! deterministic). Anything it can't match returns None and the model handles it.

use crate::prelude::*;
use std::sync::LazyLock;

pub use crate::base::plugins::Intent;

fn split(re: &'static JsRegex, s: &str) -> Vec<String> {
    re.split(s)
}

fn n(s: &str) -> f64 {
    js_number(s)
}

/// `m[i].replace(/,/g, "")`.
fn no_commas(s: &str) -> String {
    js_re!(r",", "g").replace(s, "")
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    vec![
        // reminders
        // time first: "remind me at 9 tomorrow to stretch", "remind me tomorrow to call Ada"
        rule(js_re!(r"^remind me ((?:at|on|in|by|today|tomorrow|tonight|next|this|every)\b.*?)\s+(?:to|that|about)\s+(.+)$", "i"), |m| {
            Some(Intent::new("reminder.create", obj! { "text" => m.s(2), "when" => m.s(1) }))
        }),
        rule(js_re!(r"^remind me (?:to )?(.+?)\s+(?:at|on|in|today|tomorrow|tonight|next|this)\s+(.+)$", "i"), |m| {
            let full = m.full();
            let at = full.find(m.str(1)).unwrap_or(0) + m.str(1).len();
            Some(Intent::new("reminder.create", obj! { "text" => m.s(1), "when" => js_trim(&full[at..]) }))
        }),
        rule(js_re!(r"^remind me (?:to )?(.+)$", "i"), |m| Some(Intent::new("reminder.create", obj! { "text" => m.s(1) }))),
        rule(js_re!(r"^(?:list|show|my) reminders$", "i"), |_| Some(Intent::bare("reminder.list"))),
        rule(js_re!(r"^(?:delete|remove|cancel) reminder (?:#?(\d+)|(.+))$", "i"), |m| {
            Some(Intent::new("reminder.delete", if truthy_s(m.get(1)) { obj! { "id" => n(m.str(1)) } } else { obj! { "match" => m.s(2) } }))
        }),

        // calendar
        rule(js_re!(r"^(?:add|schedule|put)\s+(?!.*\b(?:trip|shopping|todo|list)\b)(.+?)\s+(?:on|at|for)\s+(.+?)(?:\s+(?:at|in)\s+(.+))?$", "i"), |m| {
            let when = if truthy_s(m.get(3)) { format!("{} {}", m.str(2), m.str(3)) } else { m.str(2).to_string() };
            Some(Intent::new("calendar.add", obj! { "title" => m.s(1), "when" => when }))
        }),
        rule(js_re!(r"^(?:what'?s|whats|show)\s+(?:on\s+)?(?:my\s+)?(?:calendar|schedule|plan)\s*(today|tomorrow|this week|week|month)?", "i"), |m| {
            Some(Intent::new("calendar.list", obj! { "range" => norm(m.get(1)) }))
        }),
        rule(js_re!(r"^(?:delete|remove) event #?(\d+)$", "i"), |m| Some(Intent::new("calendar.delete", obj! { "id" => n(m.str(1)) }))),

        // medications
        rule(js_re!(r"^(?:add )?med(?:ication|s)?\s+(.+?)\s+(?:at|every day at|daily at)\s+(.+)$", "i"), |m| {
            Some(Intent::new("medication.add", obj! { "name" => m.s(1), "times" => split(js_re!(r"\s*(?:,|and|&)\s*"), m.str(2)) }))
        }),
        rule(js_re!(r"^(?:list|show|my) (?:meds|medications)$", "i"), |_| Some(Intent::bare("medication.list"))),
        rule(js_re!(r"^stop med(?:ication)? #?(\d+)$", "i"), |m| Some(Intent::new("medication.delete", obj! { "id" => n(m.str(1)) }))),

        // classes
        rule(js_re!(r"^(?:add )?class\s+(.+?)\s+(?:on\s+)?(mon|tue|wed|thu|fri|sat|sun)[a-z]*\s+(?:at\s+)?(\S+)(?:\s*[-–to]+\s*(\S+))?(?:\s+(?:at|in)\s+(.+))?$", "i"), |m| {
            Some(Intent::new("class.add", obj! { "name" => m.s(1), "day" => m.s(2), "start" => m.s(3), "end" => m.s(4), "location" => m.s(5) }))
        }),
        rule(js_re!(r"^(?:my )?(?:classes|timetable)$", "i"), |_| Some(Intent::bare("class.list"))),
        rule(js_re!(r"^(?:assignment|exam|homework)\s+(.+?)\s+due\s+(.+)$", "i"), |m| {
            Some(Intent::new("assignment.add", obj! { "title" => m.s(1), "due" => m.s(2) }))
        }),
        rule(js_re!(r"^(?:done|finished|submitted) (?:assignment|homework) (.+)$", "i"), |m| {
            Some(Intent::new("assignment.done", obj! { "match" => m.s(1) }))
        }),

        // trips
        rule(js_re!(r"^plan (?:a )?trip to (.+?)(?:\s+from\s+(.+?))?(?:\s+(?:to|until|till)\s+(.+?))?(?:\s+budget\s+(\d+)\s*([a-z]{3})?)?$", "i"), |m| {
            Some(Intent::new(
                "trip.create",
                obj! {
                    "destination" => m.s(1), "start" => m.s(2), "end" => m.s(3),
                    "budget" => if truthy_s(m.get(4)) { Some(n(m.str(4))) } else { None },
                    "currency" => m.get(5).map(str::to_uppercase),
                },
            ))
        }),
        rule(js_re!(r"^add (flight|stay|hotel|transport|activity|todo|pack)\s+(.+?)\s+to (?:the |my )?trip(?:\s+(?:on|at)\s+(.+))?$", "i"), |m| {
            let kind = m.str(1).to_lowercase();
            let kind = if kind == "hotel" { "stay".to_string() } else { kind };
            Some(Intent::new("trip.add_item", obj! { "kind" => kind, "title" => m.s(2), "at" => m.s(3) }))
        }),
        rule(js_re!(r"^packed\s+(.+)$", "i"), |m| Some(Intent::new("trip.tick", obj! { "match" => m.s(1) }))),
        rule(js_re!(r"^(?:show |my )?trip$", "i"), |_| Some(Intent::bare("trip.show"))),

        // habits / spend / notes / memory
        rule(js_re!(r"^track habit (.+?)(?:\s+(\d)x?(?:\/| per )week)?$", "i"), |m| {
            Some(Intent::new("habit.add", obj! { "name" => m.s(1), "target_per_week" => if truthy_s(m.get(2)) { Some(n(m.str(2))) } else { None } }))
        }),
        rule(js_re!(r"^(?:done|finished) with (.+)$", "i"), |m| Some(Intent::new("list.done", obj! { "match" => m.s(1) }))),
        rule(js_re!(r"^(?:did|done)\s+(?!my\s+(?:[a-z]+\s+)?(?:skin ?care|hair ?care|face|beard|wash day|nail|self[- ]care|[a-z]+\s+routine)\b)(.+?)(\s+yesterday)?$", "i"), |m| {
            Some(Intent::new("habit.checkin", obj! { "name" => m.s(1), "day" => if truthy_s(m.get(2)) { "yesterday" } else { "today" } }))
        }),
        rule(js_re!(r"^(?:my )?habits$", "i"), |_| Some(Intent::bare("habit.list"))),
        rule(js_re!(r"^spent\s+([\d,.]+)\s*(naira|dollars?|pounds?|cfa|[a-z]{3})?\s*(?:on\s+)?(.+)?$", "i"), |m| {
            Some(Intent::new(
                "spend.log",
                obj! {
                    "amount" => n(&no_commas(m.str(1))),
                    "currency" => cur(m.get(2)),
                    "category" => m.get(3).map(|s| split(js_re!(r"\s+"), s).swap_remove(0)),
                    "note" => m.s(3),
                },
            ))
        }),
        rule(js_re!(r"^(?:spend|spending|expenses)\s*(week|month)?$", "i"), |m| {
            Some(Intent::new("spend.summary", obj! { "range" => m.get(1).map(str::to_lowercase) }))
        }),
        rule(js_re!(r"^note:?\s+(.+)$", "i"), |m| Some(Intent::new("note.add", obj! { "text" => m.s(1) }))),
        rule(js_re!(r"^(?:find|search) notes?\s+(.+)$", "i"), |m| Some(Intent::new("note.search", obj! { "query" => m.s(1) }))),
        rule(js_re!(r"^remember (?:that )?(.+)$", "i"), |m| Some(Intent::new("memory.remember", obj! { "fact" => m.s(1) }))),
        rule(js_re!(r"^forget (?!(?:all\s+)?(?:of\s+)?my\s+(?:cycle|period|menstrual)\s+(?:data|history|tracking|logs?)$)(?:that |about )?(.+)$", "i"), |m| {
            Some(Intent::new("memory.forget", obj! { "match" => m.s(1) }))
        }),

        // hackathons
        rule(js_re!(r"^(?:send me|show me|give me|turn on|i want)\s+(?:new\s+)?hackathons?(?:\s+(?:in|with)\s+(?:my|the)\s+(?:brief|morning note|digest))?$|^hackathon (?:news|suggestions) on$", "i"), |_| {
            Some(Intent::new("hackathon.news", obj! { "on" => true }))
        }),
        rule(js_re!(r"^(?:stop|no more|turn off|don'?t send(?: me)?|i don'?t want)\s+(?:the\s+|any\s+)?(?:new\s+)?hackathons?(?:\s+(?:news|messages|suggestions|updates))?$|^hackathon (?:news|suggestions) off$", "i"), |_| {
            Some(Intent::new("hackathon.news", obj! { "on" => false }))
        }),
        rule(js_re!(r"^(?:hackathons?|find hackathons?|discover)(?:\s+(.+))?$", "i"), |m| Some(Intent::new("hackathon.discover", obj! { "tag" => m.s(1) }))),
        // Only a hackathon by name or with a deadline: "track my period" or "track my order" are not entries.
        rule(js_re!(r"^track (?!(?:my|a|an|the|our|this|that|it)\b)(.+?\bhackathon\b.*?|.+?)\s+(?:due|deadline)\s+(.+)$|^track (?:the )?hackathon (.+)$", "i"), |m| {
            Some(Intent::new("hackathon.track", obj! { "title" => m.s(1).or(m.s(3)), "deadline" => m.s(2) }))
        }),
        rule(js_re!(r"^(?:ledger|my entries|my hackathons)$", "i"), |_| Some(Intent::bare("hackathon.ledger"))),
        // "submitted my tax return", "won the lottery", "lost my phone" are life, not the ledger.
        rule(js_re!(r"^(?:submitted|registered|building|won|lost|withdrew|withdrawn)\s+(?!(?:my|a|an|some|it|that|this|our|his|her|their|for|to|on|in|at|me|you|him|them|us|everything|nothing|track|sleep|weight)\b)(?!the\s+(?!.*\b(?:hackathon|buildathon|bounty|hack)\b))(.+)$", "i"), |m| {
            let first = split(js_re!(r"\s"), m.full()).swap_remove(0).to_lowercase();
            Some(Intent::new("hackathon.update", obj! { "match" => m.s(1), "status" => first.replacen("withdrew", "withdrawn", 1) }))
        }),
        rule(js_re!(r"^(?:got paid|payout received)\s+for\s+(?![\d$₦£€])(?!(?:my|the|a|an|lunch|dinner|breakfast|work|it|that|this)\b)(.+)$|^paid\s+for\s+(?:the\s+)?(.+?\s+(?:hackathon|bounty|buildathon))$", "i"), |m| {
            Some(Intent::new("hackathon.update", obj! { "match" => m.s(1).or(m.s(2)), "payout_received" => "today" }))
        }),
        rule(js_re!(r"^(?:interests:|my interests are)\s*(.+)$", "i"), |m| {
            Some(Intent::new("hackathon.set_interests", obj! { "tags" => split(js_re!(r"\s*,\s*"), m.str(1)) }))
        }),

        // trading (shadow)
        rule(js_re!(r"^follow\s+(\S{20,})\s+on\s+(polymarket|pumpfun)(?:\s+max\s+([\d.]+)(?:\/trade)?\s+([\d.]+)(?:\/day)?)?", "i"), |m| {
            Some(Intent::new(
                "trading.follow_wallet",
                obj! {
                    "address" => m.s(1), "venue" => m.str(2).to_lowercase(),
                    "max_per_trade" => m.get(3).map(n).unwrap_or(10.0),
                    "max_per_day" => m.get(4).map(n).unwrap_or(50.0),
                },
            ))
        }),
        rule(js_re!(r"^unfollow\s+(.+)$", "i"), |m| Some(Intent::new("trading.unfollow", obj! { "match" => m.s(1) }))),
        rule(js_re!(r"^shadow report$", "i"), |_| Some(Intent::bare("trading.shadow_report"))),

        // prices / portfolio / jobs / launches / bills / persona
        rule(js_re!(r"^(?:alert|tell me)(?: me)? (?:when|if)\s+(\w+)\s+(?:goes |is |drops |rises )?(above|below|over|under)\s+\$?([\d,.]+)(k)?$", "i"), |m| {
            let op = if js_re!(r"above|over", "i").test(m.str(2)) { "above" } else { "below" };
            let target = n(&no_commas(m.str(3))) * if truthy_s(m.get(4)) { 1000.0 } else { 1.0 };
            Some(Intent::new("price.alert", obj! { "coin" => m.s(1), "op" => op, "target" => target }))
        }),
        rule(js_re!(r"^(?:alert|tell me)(?: me)? (?:when|if)\s+(\w+)\s+moves\s+(\d+)%(?:\s+in\s+(\d+)h)?$", "i"), |m| {
            Some(Intent::new(
                "price.alert",
                obj! { "coin" => m.s(1), "op" => "move", "target" => n(m.str(2)), "pct_window" => if truthy_s(m.get(3)) { n(m.str(3)) } else { 24.0 } },
            ))
        }),
        rule(js_re!(r"^price(?:s)?\s+(?:of\s+)?(.+)$", "i"), |m| {
            let coins: Vec<String> = split(js_re!(r"[\s,]+"), m.str(1)).into_iter().filter(|s| !s.is_empty()).collect();
            Some(Intent::new("price.check", obj! { "coins" => coins }))
        }),
        rule(js_re!(r"^watch wallet\s+(\S+)\s+on\s+(\w+)(?:\s+(?:as|called)\s+(.+))?$", "i"), |m| {
            Some(Intent::new("wallet.add", obj! { "address" => m.s(1), "chain" => m.str(2).to_lowercase(), "label" => m.s(3) }))
        }),
        rule(js_re!(r"^portfolio$", "i"), |_| Some(Intent::bare("portfolio"))),
        rule(js_re!(r"^watch jobs\s+(greenhouse|lever|ashby|remoteok|remotive)(?:\s+(\S+))?(?:\s+for\s+(.+))?$", "i"), |m| {
            Some(Intent::new(
                "jobs.watch",
                obj! { "ats" => m.str(1).to_lowercase(), "slug" => m.s(2), "keywords" => m.get(3).map(|k| split(js_re!(r"\s*,\s*"), k)) },
            ))
        }),
        rule(js_re!(r"^jobs$", "i"), |_| Some(Intent::bare("jobs.list"))),
        rule(js_re!(r"^launches(?:\s+(showhn|github|dexboost))?$", "i"), |m| {
            Some(Intent::new("launch.discover", obj! { "source" => m.get(1).map(str::to_lowercase) }))
        }),
        rule(js_re!(r"^contact\s+(\S+)$", "i"), |m| {
            Some(Intent::new("launch.contact", obj! { "github_login" => js_re!(r"^@").replace(m.str(1), "") }))
        }),
        rule(js_re!(r"^billers\s+(.+)$", "i"), |m| Some(Intent::new("bill.billers", obj! { "category" => m.s(1) }))),
        rule(js_re!(r"^(?:pay|top ?up)\s+(\d[\d,]*)\s*(?:naira|ngn)?\s+(?:to\s+)?(\S+)\s+(?:for\s+)?(\S+)$", "i"), |m| {
            Some(Intent::new("bill.pay", obj! { "amount" => n(&no_commas(m.str(1))), "biller_code" => m.s(2), "customer" => m.s(3) }))
        }),
        rule(js_re!(r"^(?:persona|voice)\s+(?!(?:replies|reply|notes?|messages?)\b)(.+)$", "i"), |m| {
            let v = m.str(1);
            let args = if js_len(v) > 12 && !js_re!(r"^[a-z]+$", "i").test(v) { obj! { "custom" => v } } else { obj! { "preset" => v } };
            Some(Intent::new("persona.set", args))
        }),

        // lists / dates / weather / fx / summarize / scout
        rule(js_re!(r"^(?:add )?(?:to )?(todo|shopping)(?: list)?:?\s+(.+)$", "i"), |m| {
            Some(Intent::new("list.add", obj! { "list" => m.str(1).to_lowercase(), "items" => split(js_re!(r"\s*,\s*"), m.str(2)) }))
        }),
        rule(js_re!(r"^(?:bought|got|ticked)\s+(.+)$", "i"), |m| Some(Intent::new("list.done", obj! { "match" => m.s(1) }))),
        rule(js_re!(r"^(?:show |my )?(todo|todos|shopping|lists?)$", "i"), |m| {
            let list = if js_re!(r"^lists?$", "i").test(m.str(1)) { None } else { Some(js_re!(r"s$").replace(m.str(1), "").to_lowercase()) };
            Some(Intent::new("list.show", obj! { "list" => list }))
        }),
        // Only a name before "birthday": "Delete the bank reminder and add Bunmi's birthday on the 2nd" is two asks, for the model.
        rule(js_re!(r"^(?!(?:cancel|delete|remove|drop|move|change|set|add|put|remind|make|create|save)\b)(?!.*\b(?:and|then|also)\s+(?:cancel|delete|remove|drop|move|change|set|add|put|remind|make|create|save)\b.*(?:birthday|bday|anniversary))(.+?(?:birthday|bday|anniversary))\s+(?:is\s+)?(?:on\s+)?(.+)$", "i"), |m| {
            Some(Intent::new("date.add", obj! { "label" => m.s(1), "on" => m.s(2) }))
        }),
        rule(js_re!(r"^countdown\s+(?:to\s+)?(.+?)\s+(?:on\s+)?((?:\d|jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec|next|tomorrow).*)$", "i"), |m| {
            Some(Intent::new("date.add", obj! { "label" => m.s(1), "on" => m.s(2), "kind" => "countdown" }))
        }),
        rule(js_re!(r"^(?:dates|birthdays|countdowns)$", "i"), |_| Some(Intent::bare("date.list"))),
        rule(js_re!(r"^weather(?:\s+in)?\s+(.+?)(?:\s+(today|tomorrow))?$", "i"), |m| {
            Some(Intent::new("weather", obj! { "city" => m.s(1), "day" => m.get(2).map(str::to_lowercase) }))
        }),
        rule(js_re!(r"^([\d,.]+)\s*([a-z]{3,5})\s+(?:to|in)\s+([a-z]{3,5})$", "i"), |m| {
            Some(Intent::new("fx", obj! { "amount" => n(&no_commas(m.str(1))), "from" => m.s(2), "to" => m.s(3) }))
        }),
        rule(js_re!(r"^(?:summari[sz]e|tldr)\s+(https?:\/\/\S+)(?:\s+(.+))?$", "i"), |m| {
            Some(Intent::new("summarize", obj! { "url" => m.s(1), "focus" => m.s(2) }))
        }),
        rule(js_re!(r"^scout\s+(.+?)(?:\s+(?:for|to)\s+(.+))?$", "i"), |m| {
            Some(Intent::new("scout.find", obj! { "niche" => m.s(1), "objective" => m.s(2) }))
        }),
        rule(js_re!(r"^watch scout\s+(.+?)(?:\s+(?:for|to)\s+(.+))?$", "i"), |m| {
            Some(Intent::new("scout.watch", obj! { "niche" => m.s(1), "objective" => m.s(2) }))
        }),
        rule(js_re!(r"^(?:draft )?outreach (?:to )?(.+?)\s*[:—-]\s*(.+)$", "i"), |m| {
            Some(Intent::new("scout.draft_outreach", obj! { "project" => m.s(1), "ask" => m.s(2) }))
        }),

        // digest / settings
        rule(js_re!(r"^(?:digest|brief|today|morning)$", "i"), |_| Some(Intent::bare("digest.now"))),
        rule(js_re!(r"^(?:set )?timezone\s+(\S+)$", "i"), |m| Some(Intent::new("settings.update", obj! { "tz" => m.s(1) }))),
        rule(js_re!(r"^(?:digest at|set digest)\s+(\d{1,2})", "i"), |m| Some(Intent::new("settings.update", obj! { "digest_hour" => n(m.str(1)) }))),
        rule(js_re!(r"^(?:my )?country\s+([a-z]{2})$", "i"), |m| Some(Intent::new("settings.update", obj! { "country" => m.s(1) }))),
        rule(js_re!(r"^(?:my )?email\s+(\S+@\S+)$", "i"), |m| Some(Intent::new("settings.update", obj! { "email" => m.s(1) }))),
        // Fun.
        rule(js_re!(r"^\/(?:play|games?)$|^(?:let'?s )?play(?: a)?(?: game)?$|^i'?m (?:so )?bored$|^(?:entertain me|surprise me)$", "i"), |_| Some(Intent::bare("game.play"))),
        rule(js_re!(r"^(?:trivia|quiz me|(?:give me |a )?(?:a )?(?:trivia|quiz)(?: question)?)(?: (?:on|about) (.+))?$", "i"), |m| {
            Some(Intent::new("game.play", obj! { "kind" => "trivia", "topic" => m.s(1) }))
        }),
        rule(js_re!(r"^(?:give me |tell me )?(?:a )?riddle(?: (?:on|about) (.+))?$", "i"), |m| {
            Some(Intent::new("game.play", obj! { "kind" => "riddle", "topic" => m.s(1) }))
        }),
        rule(js_re!(r"^would you rather(?: (?:on|about) (.+))?$", "i"), |m| Some(Intent::new("game.play", obj! { "kind" => "wyr", "topic" => m.s(1) }))),
        rule(js_re!(r"^(?:flip a coin|coin ?flip|heads or tails)\??$", "i"), |_| Some(Intent::bare("fun.decide"))),
        rule(js_re!(r"^(?:pick|choose|decide)(?: for me)?[:,]?\s+(.+?)\s+or\s+(.+?)\??$", "i"), |m| {
            let mut options = split(js_re!(r",\s*"), m.str(1));
            options.push(m.str(2).to_string());
            Some(Intent::new("fun.decide", obj! { "options" => options }))
        }),
        rule(js_re!(r"^(.+?)\s+or\s+(.+?)[?,]?\s+(?:pick|choose|decide)(?: for me)?\??$", "i"), |m| {
            let mut options = split(js_re!(r",\s*"), m.str(1));
            options.push(m.str(2).to_string());
            Some(Intent::new("fun.decide", obj! { "options" => options }))
        }),
        rule(js_re!(r"^roll(?: a| the)?(?: dice| die)?$", "i"), |_| Some(Intent::new("fun.roll", obj! { "kind" => "dice" }))),
        rule(js_re!(r"^(?:throw|play|shoot)?\s*(darts|basketball|football|bowling|slots)$", "i"), |m| {
            Some(Intent::new("fun.roll", obj! { "kind" => m.str(1).to_lowercase() }))
        }),
        rule(js_re!(r"^(?:magic )?8[ -]?ball[:,]?\s*(.*)$", "i"), |m| {
            Some(Intent::new("fun.eightball", obj! { "question" => m.get(1).filter(|s| !s.is_empty()) }))
        }),
        rule(js_re!(r"^roast me(?: (?:about|on|for) (.+))?$", "i"), |m| Some(Intent::new("fun.roast", obj! { "about" => m.s(1) }))),
        rule(js_re!(r"^hype me(?: up)?(?: (?:for|before) (.+))?$", "i"), |m| Some(Intent::new("fun.hype", obj! { "about" => m.s(1) }))),
        rule(js_re!(r"^(?:my )?(?:week )?wrapped$|^my week in numbers$|^how was my week$", "i"), |_| Some(Intent::bare("fun.wrapped"))),
        rule(js_re!(r"^(?:my )?currency(?: is)?\s+([a-z]{3})$", "i"), |m| {
            Some(Intent::new("settings.update", obj! { "currency" => m.str(1).to_uppercase() }))
        }),
        rule(js_re!(r"^(?:i live in|my city is|i moved to|i(?:'ve| have) moved to|set my city to|my home is in)\s+(.{2,60})$", "i"), |m| {
            Some(Intent::new("settings.city", obj! { "city" => m.s(1) }))
        }),
        rule(js_re!(r"^(?:verify|code|confirm)\s*:?\s*(\d{6})$", "i"), |m| Some(Intent::new("settings.verify_email", obj! { "code" => m.s(1) }))),
        // Email.
        rule(js_re!(r"^(?:e-?mail|mail) me (.{2,})$", "i"), |m| Some(Intent::new("email.me", obj! { "body" => m.s(1) }))),
        rule(js_re!(r"^(?:e-?mail|mail) (\S+@\S+?)[,:]? (?:saying|that|to say|and say|telling (?:them|him|her))[:,]? (.{2,})$", "i"), |m| {
            let body = m.str(2);
            let subject = js_slice(&split(js_re!(r"[.!?]"), body).swap_remove(0), 0, Some(60));
            Some(Intent::new("email.send", obj! { "to" => m.s(1), "subject" => subject, "body" => cap_first(body) }))
        }),
        // Pictures, search, voice.
        rule(js_re!(r"^(?:please\s+)?(?:draw|sketch|paint|illustrate)(?: me)?\s+(.{2,})$", "i"), |m| Some(Intent::new("image.draw", obj! { "prompt" => m.s(1) }))),
        rule(js_re!(r"^(?:please\s+)?(?:make|generate|create)(?: me)? (?:an? )?(?:picture|image|illustration|drawing|wallpaper|sticker|pfp|avatar)(?: of)?\s+(.{2,})$", "i"), |m| {
            Some(Intent::new("image.draw", obj! { "prompt" => m.s(1) }))
        }),
        rule(js_re!(r"^(?:search|google|look up|search for|search the web for)\s+(.{2,})$", "i"), |m| Some(Intent::new("web.search", obj! { "query" => m.s(1) }))),
        rule(js_re!(r"^(?:voice replies|voice notes?|talk back)\s+(on|off|always)$", "i"), |m| {
            let v = m.str(1).to_lowercase();
            Some(Intent::new("speech.settings", obj! { "replies" => if v == "on" { "mirror".to_string() } else { v } }))
        }),
        rule(js_re!(r"^(?:text only|no voice(?: notes| replies)?|stop (?:talking|the voice notes))$", "i"), |_| {
            Some(Intent::new("speech.settings", obj! { "replies" => "off" }))
        }),
        rule(js_re!(r"^(?:talk to me|reply (?:with|in) voice(?: notes?)?|always (?:talk|reply in voice))$", "i"), |_| {
            Some(Intent::new("speech.settings", obj! { "replies" => "always" }))
        }),
        rule(js_re!(r"^(?:use|switch to|change to)? ?(?:an? |the )?(warm|upbeat|calm|deep|lively|gentle|bright|easy) voice$", "i"), |m| {
            Some(Intent::new("speech.settings", obj! { "voice" => m.str(1).to_lowercase() }))
        }),
        rule(js_re!(r"^(?:say|read) (?:that|it|this) (?:out loud|aloud|to me)|^read (?:that|it) to me$", "i"), |_| Some(Intent::bare("speech.say"))),
    ]
});

/// JS truthiness of a capture group (`undefined` and `""` are falsy).
fn truthy_s(s: Option<&str>) -> bool {
    s.is_some_and(|s| !s.is_empty())
}

fn norm(s: Option<&str>) -> Option<String> {
    let s = s.filter(|s| !s.is_empty())?;
    let v = s.to_lowercase();
    Some(if v == "this week" { "week".to_string() } else { v })
}

fn cur(s: Option<&str>) -> Option<String> {
    let v = s.unwrap_or("").to_lowercase();
    if v.is_empty() {
        return None;
    }
    if v == "naira" {
        return Some("NGN".into());
    }
    if v.starts_with("dollar") {
        return Some("USD".into());
    }
    if v.starts_with("pound") {
        return Some("GBP".into());
    }
    if v == "cfa" {
        return Some("XAF".into());
    }
    Some(v.to_uppercase())
}

/// Something only a real request carries: a number, a link, an address or hash, a handle, a pasted message.
pub fn specific() -> &'static crate::js::JsRegex { js_re!(r"\d|https?:\/\/|\b0x[0-9a-f]{6,}|@\w{3,}|:\s*\S", "i") }

pub fn parse_by_rules(text: &str) -> Option<Intent> {
    let t = js_re!(r"[.!]+$").replace(js_trim(text), "");
    let try_all = |x: &str| -> Option<Intent> {
        {
            let plugins = crate::base::plugins::plugin_rules();
            for r in plugins.rules() {
                if let Some(hit) = r.apply(x) {
                    return Some(hit);
                }
            }
        }
        RULES.iter().find_map(|r| r.apply(x))
    };
    // "can you explain tx 0x…", "please check this link …": the ask without the politeness.
    let plain = js_re!(r"^(?:(?:hey|hi|ok|okay),?\s+)?(?:(?:can|could|would|will) you(?: please)?|please|pls|kindly)\s+(?=\S)", "i").replace(&t, "");
    let plain = js_re!(r"\?$").replace(&plain, "");
    try_all(&t).or_else(|| if plain != t && specific().test(&plain) { try_all(&plain) } else { None })
}
