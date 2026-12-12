// Compares two transcript outputs (TypeScript: lifeline-ts/parity/transcript.mts, Rust: `parity transcript`).
//
//   node parity/compare-transcript.mjs ts.json rs.json [--max N]
//
// Replies are compared turn by turn, then every table row by row. Key order doesn't matter. Timestamps that come from
// the wall clock (column defaults like now(), jobs scheduled from Date.now()) differ between two runs by nature, so any
// ISO timestamp (or epoch-milliseconds number) within two days of the comparison time is replaced by "<wall clock>"
// on both sides first.
import { readFileSync } from "node:fs";

const [tsPath, rsPath] = process.argv.slice(2);
const maxArg = process.argv.indexOf("--max");
const max = maxArg > 0 ? Number(process.argv[maxArg + 1]) : 40;
const ISO = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})$/;
const wall = Date.now();

const norm = (v) => {
  if (typeof v === "string" && ISO.test(v) && Math.abs(Date.parse(v) - wall) < 2 * 86_400_000) return "<wall clock>";
  if (typeof v === "number" && Number.isInteger(v) && Math.abs(v - wall) < 2 * 86_400_000) return "<wall clock>"; // Date.now()
  if (Array.isArray(v)) return v.map(norm);
  if (v && typeof v === "object") return Object.fromEntries(Object.keys(v).sort().map((k) => [k, norm(v[k])]));
  return v;
};
const same = (a, b) => JSON.stringify(norm(a)) === JSON.stringify(norm(b));
const show = (v) => { const s = JSON.stringify(norm(v)); return s.length > 700 ? s.slice(0, 700) + "…" : s; };

const ts = JSON.parse(readFileSync(tsPath, "utf8"));
const rs = JSON.parse(readFileSync(rsPath, "utf8"));
let ok = 0, bad = 0;
const diff = (what, a, b) => {
  if (same(a, b)) { ok++; return; }
  bad++;
  if (bad <= max) console.log(`✗ ${what}\n    ts ${show(a)}\n    rs ${show(b)}`);
};

ts.sessions.forEach((s, i) => {
  const r = rs.sessions[i] ?? { turns: [] };
  s.turns.forEach((t, j) => diff(`${s.user} #${j} ${JSON.stringify(t.turn)}`, t.reply ?? { error: t.error }, r.turns[j]?.reply ?? { error: r.turns[j]?.error }));
});
for (const table of new Set([...Object.keys(ts.db), ...Object.keys(rs.db)])) {
  const a = ts.db[table] ?? [], b = rs.db[table] ?? [];
  if (a.length !== b.length) diff(`table ${table}: row count`, a.length, b.length);
  for (let i = 0; i < Math.max(a.length, b.length); i++) diff(`table ${table} row ${i}`, a[i], b[i]);
}
console.log(`transcript: ${ok} match, ${bad} differ`);
process.exit(bad ? 1 : 0);
