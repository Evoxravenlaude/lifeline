// Ground truth for the Rust port: everything the TypeScript app registers at load time, in order.
// Run (from lifeline-ts/):  TZ=UTC DOTENV_CONFIG_PATH=/nonexistent node --import tsx --import ./parity/register.mjs parity/dump-registry.mts
import "./load-app.mts";
import { readFileSync, writeFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { z } from "zod";
import { allActions } from "../src/policy/registry.js";
import {
  pluginRules, pluginCues, pluginCards, pluginExamples, pluginBrief, pluginSystemJobs, pluginPhotoActions,
  pluginFirstLooks, pluginTextReplyHandlers, pluginForwardedRules, pluginLocationHandlers, applySchemas,
} from "../src/core/plugins.js";
import { allCapabilities, helpGroups, everythingIndex, overview, intro, catalogueForModel, helpIndex } from "../src/intent/capabilities.js";
import { PERSONAS } from "../src/intent/persona.js";

const root = join(fileURLToPath(import.meta.url), "../../..");
const rel = (u: string) => relative(join(root, "lifeline-ts"), fileURLToPath(u)).replace(/\\/g, "/");

const walk = (d: string): string[] => readdirSync(d).flatMap((n) => { const p = join(d, n); return statSync(p).isDirectory() ? walk(p) : p.endsWith(".ts") ? [p] : []; });
const srcFiles = walk(join(root, "lifeline-ts/src"));
const grepAll = (re: RegExp) => srcFiles.flatMap((f) => [...readFileSync(f, "utf8").matchAll(re)].map((m) => ({ file: rel("file://" + f.replace(/\\/g, "/")), value: m[1] })));

const schemas: string[] = [];
await applySchemas({ query: async (s: string) => { schemas.push(s); return []; }, one: async () => undefined, close: async () => {} } as any);

const out = {
  evalOrder: ((globalThis as any).__evalOrder as string[]).map(rel),
  actions: allActions().map((a) => ({
    name: a.name, tier: a.tier, description: a.description,
    schema: z.toJSONSchema(a.schema, { io: "input" }),
    has: { echo: !!a.echo, undo: !!a.undo, gate: !!a.gate, needs: !!a.needs, fill: !!a.fill },
  })),
  rules: pluginRules().map(([re]) => ({ source: re.source, flags: re.flags })),
  cues: pluginCues(),
  cards: pluginCards(),
  examples: pluginExamples(),
  brief: pluginBrief().map((b) => ({ key: b.key, order: b.order })),
  systemJobs: pluginSystemJobs(),
  photoActions: [...pluginPhotoActions()],
  counts: { firstLooks: pluginFirstLooks().length, textReplyHandlers: pluginTextReplyHandlers().length, forwardedRules: pluginForwardedRules().length, locationHandlers: pluginLocationHandlers().length },
  schemas,
  jobKinds: grepAll(/\bonJob\(\s*"([^"]+)"/g),
  buttonPrefixes: grepAll(/\baddButtons\(\s*"([^"]+)"/g),
  texts: {
    overview: overview(), overviewNamed: overview("Ada"), intro: intro(), helpIndex: helpIndex(), everythingIndex: everythingIndex(),
    helpGroups: helpGroups(), catalogueForModel: catalogueForModel(),
  },
  capabilities: allCapabilities(),
  personas: PERSONAS,
};
writeFileSync(join(root, "parity/fixtures/registry.json"), JSON.stringify(out, null, 1));
console.log(`actions ${out.actions.length}, rules ${out.rules.length}, modules ${out.evalOrder.length}, schemas ${schemas.length}, jobKinds ${out.jobKinds.length}`);
process.exit(0);
