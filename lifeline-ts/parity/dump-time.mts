// What src/core/time.ts makes of time phrases across zones and clock changes. The Rust chrono-node port must match.
// Run: TZ=UTC DOTENV_CONFIG_PATH=/nonexistent node --import tsx parity/dump-time.mts
import "./load-app.mts";
import { writeFileSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
  parseWhen, parseWhenOrMorning, parseRange, parseClock, parseMoney, human, fmt, fmtDate, localDay, humanDelta, inQuietHours, nextClock,
} from "../src/core/time.js";
import { parseByRules } from "../src/intent/rules.js";
import { corpus, NOW, ROOT } from "./corpus.mts";

const TZS = ["Africa/Lagos", "UTC", "America/New_York", "Europe/London", "Asia/Kolkata", "Australia/Sydney"];
const NOWS = [NOW.toISOString(), "2026-03-07T23:30:00.000Z", "2026-10-24T22:00:00.000Z", "2026-12-31T21:00:00.000Z"];
const iso = (d: Date | null | undefined) => (d ? d.toISOString() : null);
const safe = <T,>(f: () => T): T | { error: string } => { try { return f(); } catch (e: any) { return { error: String(e?.message ?? e) }; } };

// Time phrases: what the rules hand to time.ts, plus the words people use.
const set = new Set<string>(JSON.parse(readFileSync(join(ROOT, "lifeline-ts/parity/time-extra.json"), "utf8")));
const TIMEY = /\b(?:today|tomorrow|tonight|yesterday|morning|afternoon|evening|night|noon|midnight|next|this|last|in \d|at \d|\d ?(?:am|pm)|\d:\d\d|mon|tue|wed|thu|fri|sat|sun|jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec|week|month|year|hour|minute|day|weekend|from|until|till|to)\b/i;
for (const p of corpus()) {
  const r = safe(() => parseByRules(p));
  if (r && !("error" in r)) for (const k of ["when", "due", "at", "start", "end", "date", "time", "dates", "from", "until"]) { const v = (r as any).args?.[k]; if (typeof v === "string" && v.trim()) set.add(v.trim()); }
  if (TIMEY.test(p) && p.length <= 120) set.add(p);
}
const phrases = [...set].sort();

const parse = phrases.map((p) => ({
  p,
  clock: safe(() => parseClock(p)),
  money: safe(() => parseMoney(p)),
  at: TZS.flatMap((tz) => NOWS.map((n) => {
    const now = new Date(n);
    const range = safe(() => parseRange(p, tz, now));
    return {
      tz, now: n,
      when: safe(() => iso(parseWhen(p, tz, now))),
      orMorning: safe(() => iso(parseWhenOrMorning(p, tz, now))),
      range: range && !("error" in (range as any)) ? { start: iso((range as any).start), end: iso((range as any).end) } : range,
    };
  })),
}));

// Formatting over a grid of instants.
const instants = ["2026-03-10T09:00:00.000Z", "2026-03-10T17:45:00.000Z", "2026-03-11T08:05:00.000Z", "2026-03-14T12:00:00.000Z", "2026-04-02T23:59:00.000Z", "2027-01-05T06:30:00.000Z", "2026-03-10T09:20:00.000Z", "2026-03-09T09:00:00.000Z"];
const format = TZS.flatMap((tz) => NOWS.flatMap((n) => instants.map((d) => {
  const now = new Date(n), at = new Date(d);
  return {
    tz, now: n, d,
    human: safe(() => human(at, tz, now)), fmt: safe(() => fmt(at, tz)), fmtNoDate: safe(() => fmt(at, tz, false)), fmtDate: safe(() => fmtDate(at, tz)),
    localDay: safe(() => localDay(at, tz)), humanDelta: safe(() => humanDelta(now, at)), quiet: safe(() => inQuietHours(at, tz, 22, 7)),
    nextClock: safe(() => iso(nextClock(7, 30, tz, at))),
  };
})));

writeFileSync(join(ROOT, "parity/fixtures/time.json"), JSON.stringify({ tzs: TZS, nows: NOWS, parse, format }, null, 0));
console.log(`time phrases ${phrases.length}, format rows ${format.length}`);
process.exit(0);
