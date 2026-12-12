// Runs scripted conversations through the real message handler (rules only: run it with no AI keys) and prints every
// reply plus a dump of every table, so the Rust port can be diffed end to end (`parity transcript` on the Rust side).
//
//   TZ=UTC DOTENV_CONFIG_PATH=/nonexistent DATABASE_URL=postgres://.../fresh_db \
//     node --import tsx parity/transcript.mts ../parity/scripts/smoke.json out.json
//
// Script: { "start": ISO, "stepSec": n, "tz": IANA, "sessions": [{ "user": "ada", "name": "Ada", "turns": [text | { "button": data }] }] }
import "./load-app.mts";
import { readFileSync, writeFileSync } from "node:fs";
import { getDb } from "../src/core/db.js";
import { ensureUser, getUserById, handleCallback, handleMessage } from "../src/core/handler.js";

// Reply variants pick with Math.random; pin it so both sides choose the same one (the Rust harness pins it to 0 too).
Math.random = () => 0;

type Turn = string | { button: string };
const script = JSON.parse(readFileSync(process.argv[2], "utf8")) as {
  start: string; stepSec: number; tz: string; sessions: { user: string; name?: string; turns: Turn[] }[];
};

const db = await getDb();
let now = new Date(script.start);
const sessions: unknown[] = [];
for (const s of script.sessions) {
  const first = await ensureUser(db, "web", `parity-${s.user}`, s.name ?? s.user);
  await db.query(`UPDATE users SET tz=$2 WHERE id=$1`, [first.id, script.tz]);
  const turns: unknown[] = [];
  for (const turn of s.turns) {
    const user = (await getUserById(db, first.id))!;
    try {
      const reply = typeof turn === "string"
        ? await handleMessage(db, user, turn, { channel: "web", now })
        : await handleCallback(db, user, turn.button, now);
      turns.push({ turn, reply });
    } catch (e) {
      turns.push({ turn, error: (e as Error).message });
    }
    now = new Date(now.getTime() + script.stepSec * 1000);
  }
  sessions.push({ user: s.user, turns });
}

const tables = await db.query<{ t: string }>(
  `SELECT table_name AS t FROM information_schema.tables WHERE table_schema='public' AND table_type='BASE TABLE' ORDER BY 1`,
);
const dump: Record<string, unknown[]> = {};
for (const { t } of tables) dump[t] = await db.query(`SELECT * FROM "${t}" ORDER BY 1`);
writeFileSync(process.argv[3], JSON.stringify({ sessions, db: dump }));
process.exit(0);
