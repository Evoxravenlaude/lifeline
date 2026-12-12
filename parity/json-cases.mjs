// Labels JSON.parse inputs with V8's result, for `parity json FILE`:
//   node parity/json-cases.mjs OUT.json
// Each case: { input, ok: JSON.stringify(JSON.parse(input), null, 2) } or { input, err: e.message }.
import { writeFileSync } from "node:fs";
const seeds = [
  `{"a":1,"b":[true,false,null],"c":{"d":"e\\n\\u00e9\\ud83d\\ude00"},"n":-12.5e-3}`,
  `[1, 2.5, -0, 1e400, "x", {"k": []}, [[[]]], "tab\\there", "q\\"uote"]`,
  `  {\r\n  "line": 1,\r\n  "next": "two",\n\t"three": [1,\n2]\n}  `,
  `{"long key that is quite long indeed":"and a value that is longer than ten characters","z":0}`,
  `"just a string with é and 😀 inside"`,
  `{"a":{"a":{"a":{"a":[1,{"b":null}]}}}}`,
  `[0, 0.0, 10, 1E5, 1e+5, 1e-5, -1, 123456789012345678901234567890]`,
  `{"dup":1,"dup":2,"__proto__":3}`,
];
const extra = ["", " ", "{", "[", "{a:1}", '{"a":1,}', "[1,]", "[1 2]", '{"a" 1}', '"abc', '"a\nb"', '"\\x"', '"\\u12g4"', '"\\u12', '"\\',
  "-", "-a", "1.", "1.e5", "1e", "1e+", "01", "00", "-01", "1 2", "true false", "tru", "nul", "fals", "undefined", "NaN", "Infinity",
  "[object Object]", '{"a":tru}', '{"a":t1}', 'tr"', '"abc"x', '{"a":}', "[,1]", "{,}", "é", "😀", "[😀]", '"\\ud800"', '"\\udc00\\ud800"',
  "0x10", "+1", ".5", '{"a"}', "[1,,2]", "\t\n\r ", '"\t"', "[1", '{"a":1', '{"a":1,"a"', '{"a":1,', "[1,", '{"a":"', "nulll",
  "x123456789012345678901234567890", "12345678901234567890x12345678901234567890", "{\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\":x}",
  "123456789012345678901x", "[\"0123456789\",x,\"0123456789\"]", "\r\n\r\nx", "\r\rx", "\n\r\nx", "[1]\r\n\r\n,", "\u2028", "[\u00a01]", "{\"a\":1}\u0000"];
let rnd = 12345;
const rand = (n) => { rnd = (rnd * 1103515245 + 12345) % 2147483648; return rnd % n; };
const alphabet = ['"', "{", "}", "[", "]", ",", ":", " ", "\n", "\\", "u", "e", "E", ".", "-", "+", "0", "1", "9", "t", "n", "x", "é", "😀", "\t", "\u0001"];
const inputs = new Set(extra);
for (const s of seeds) {
  inputs.add(s);
  for (let i = 0; i <= s.length; i++) inputs.add(s.slice(0, i));
  for (let k = 0; k < 400; k++) {
    const i = rand(s.length + 1), op = rand(3), c = alphabet[rand(alphabet.length)];
    inputs.add(op === 0 ? s.slice(0, i) + c + s.slice(i) : op === 1 ? s.slice(0, i) + s.slice(i + 1) : s.slice(0, i) + c + s.slice(i + 1));
  }
}
// Input reaching the app is UTF-8, so never holds a lone surrogate: those inputs are left out, and so are values whose
// escapes decode to one (a Rust String can't hold it; json_parse gives U+FFFD). An error message that quotes half a
// pair is compared with U+FFFD in its place, which is also what Postgres stores for it.
const LONE = /\\ud[89a-f][0-9a-f]{2}/i;
const cases = [...inputs].filter((input) => input.isWellFormed()).map((input) => {
  try { return { input, ok: JSON.stringify(JSON.parse(input), null, 2) }; } catch (e) { return { input, err: e.message.toWellFormed() }; }
}).filter((c) => !(c.ok && LONE.test(c.ok)));
writeFileSync(process.argv[2], JSON.stringify(cases));
console.log(cases.length, "cases,", cases.filter((c) => c.err).length, "errors");
