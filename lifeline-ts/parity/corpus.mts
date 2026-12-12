// Phrases people actually send: registered examples, capability "say" lines, and sentences from the test suite.
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { pluginExamples, pluginCards } from "../src/core/plugins.js";
import { allCapabilities } from "../src/intent/capabilities.js";

export const ROOT = join(fileURLToPath(import.meta.url), "../../..");
/** A Tuesday morning, UTC. Every fixture is computed against this instant unless it says otherwise. */
export const NOW = new Date("2026-03-10T09:00:00.000Z");

export function corpus(): string[] {
  const set = new Set<string>();
  const add = (s: unknown) => {
    if (typeof s !== "string") return;
    const t = s.trim();
    if (t.length >= 2 && t.length <= 300 && /[a-z]/i.test(t) && !t.includes("${")) set.add(t);
  };
  for (const list of Object.values(pluginExamples())) list.forEach(add);
  for (const { card } of pluginCards()) card.say.forEach(add);
  for (const c of allCapabilities()) c.say.forEach(add);
  const testDir = join(ROOT, "lifeline-ts/test");
  for (const f of readdirSync(testDir).filter((n) => n.endsWith(".ts")).sort()) {
    const src = readFileSync(join(testDir, f), "utf8");
    for (const m of src.matchAll(/(["'`])((?:(?!\1)[^\\\n]|\\.){2,300})\1/g)) {
      const s = m[2].replace(/\\(["'`\\])/g, "$1").replace(/\\n/g, "\n");
      if (/\s/.test(s) && !/^[./@]|\.(?:js|ts)$|^\w+\.\w+$/.test(s)) add(s);
    }
  }
  return [...set].sort();
}
