// What the TypeScript rules make of every corpus phrase: the whole chain, the loose parser, and each plugin rule alone.
// Run: TZ=UTC DOTENV_CONFIG_PATH=/nonexistent node --import tsx parity/dump-rules.mts
import "./load-app.mts";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { pluginRules } from "../src/core/plugins.js";
import { parseByRules, SPECIFIC } from "../src/intent/rules.js";
import { parseLoose, normalise, splitTime } from "../src/intent/loose.js";
import { SKIP } from "../src/intent/thread.js";
import { isCapabilityQuestion, answerCapability } from "../src/intent/capabilities.js";
import { corpus, NOW, ROOT } from "./corpus.mts";

const safe = <T,>(f: () => T): T | { error: string } => { try { return f(); } catch (e: any) { return { error: String(e?.message ?? e) }; } };
const rules = pluginRules();
const phrases = corpus().map((p) => {
  const t = p.trim().replace(/[.!]+$/, "");
  const hits: { i: number; out: unknown }[] = [];
  rules.forEach(([re, fn], i) => { const m = t.match(re); if (m) hits.push({ i, out: safe(() => fn(m)) ?? null }); });
  return {
    p,
    rules: safe(() => parseByRules(p)),
    loose: safe(() => parseLoose(p, NOW)),
    normalise: safe(() => normalise(p)),
    splitTime: safe(() => splitTime(p, NOW)),
    specific: SPECIFIC.test(p),
    skip: SKIP.test(p),
    capQ: safe(() => isCapabilityQuestion(p)),
    capA: safe(() => answerCapability(p, "Ada")),
    hits,
  };
});
writeFileSync(join(ROOT, "parity/fixtures/rules.json"), JSON.stringify({ now: NOW.toISOString(), rules: rules.map(([re]) => ({ source: re.source, flags: re.flags })), phrases }, null, 0));
console.log(`phrases ${phrases.length}, with a rule ${phrases.filter((x) => x.rules).length}, rule hits ${phrases.reduce((n, x) => n + x.hits.length, 0)}`);
process.exit(0);
