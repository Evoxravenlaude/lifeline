// Prints the Rust `Action::new(...)` head for every action a TypeScript file defines, with its description and
// JSON schema exactly as the TS registry produced them (parity/fixtures/registry.json), so nothing is retyped by hand.
//
//   node parity/scaffold.mjs lifeline-ts/src/modules/reminders.ts [more.ts ...]
//   node parity/scaffold.mjs --names reminder.create reminder.list
//
// Chain .run(...) / .needs(...) / .undo(...) etc. onto each line yourself; the `hooks:` comment lists the ones TS had.
import { readFileSync } from "node:fs";

const reg = JSON.parse(readFileSync(new URL("./fixtures/registry.json", import.meta.url), "utf8"));
const byName = new Map(reg.actions.map((a) => [a.name, a]));

const raw = (s) => {
  let h = "#";
  while (s.includes(`"${h}`)) h += "#";
  return `r${h}"${s}"${h}`;
};

const print = (a) => {
  const hooks = Object.entries(a.has ?? {}).filter(([, v]) => v).map(([k]) => k);
  console.log(`// ${a.name}${hooks.length ? `  hooks: ${hooks.join(", ")}` : ""}`);
  console.log(`Action::new(${JSON.stringify(a.name)}, ${a.tier}, ${raw(a.description)}, ${raw(JSON.stringify(a.schema))})\n`);
};

const args = process.argv.slice(2);
if (args[0] === "--names") {
  for (const n of args.slice(1)) byName.has(n) ? print(byName.get(n)) : console.log(`// ${n}: not in the registry fixture`);
} else {
  for (const file of args) {
    const src = readFileSync(file, "utf8");
    const names = [...src.matchAll(/\bname:\s*["'`]([a-z0-9_.]+)["'`]/gi)].map((m) => m[1]).filter((n) => byName.has(n));
    console.log(`// ---- ${file}: ${names.length} action(s), in source order`);
    for (const n of [...new Set(names)]) print(byName.get(n));
  }
}
