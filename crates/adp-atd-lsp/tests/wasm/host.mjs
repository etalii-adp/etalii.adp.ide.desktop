// Described tools through the WebAssembly module (etalii.adp spec 095, T010): the calls of
// crates/adp-atd-host/tests/calls.json, over the causal loop diagram's delivered description and its reference
// example, give through `WasmTools` what the native crate gives. Run after `wasm-bindgen --target nodejs`:
//
//     ANSWERS=target/release/examples/answers node crates/adp-atd-lsp/tests/wasm/host.mjs <wasm-bindgen out dir>

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';

const glue = process.argv[2];
const answers = process.env.ANSWERS;
if (!glue || !answers) {
  console.error('usage: ANSWERS=<the answers example> node host.mjs <wasm-bindgen out dir>');
  process.exit(2);
}
const root = resolve(dirname(new URL(import.meta.url).pathname), '../../../..');
const read = (path) => readFileSync(join(root, path), 'utf8');
const { WasmTools } = createRequire(import.meta.url)(resolve(glue, 'adp_atd_lsp.js'));

const definitions = 'vendor/etalii.adp/definitions/diagrams';
const files = Object.fromEntries(
  ['causal-loop-diagram.atd', 'causal-loop-diagram.cld.atd', 'causal-loop-diagram.notation.atd'].map((name) => [name, read(`${definitions}/${name}`)]),
);
const example = 'parity/fixtures/systems/causal-loop-diagram/reference';
const source = { fileName: 'reference.cld', text: read(`${example}/reference.cld`), registration: read(`${example}/reference.adp`) };

const tools = new WasmTools();
const call = (method, ...args) => JSON.parse(tools.call(method, JSON.stringify(args)));
const loaded = call('load', { root: 'causal-loop-diagram.atd', files });
assert.equal(loaded.error, undefined, JSON.stringify(loaded));
const tool = loaded.tool.handle;
const calls = JSON.parse(read('crates/adp-atd-host/tests/calls.json'));
const given = [loaded, ...calls.map(({ method, arguments: args }) => call(method, ...args.map((one) => (one === '$tool' ? tool : one === '$source' ? source : one))))];

const expected = JSON.parse(execFileSync(answers, [root], { encoding: 'utf8', maxBuffer: 1 << 28 }));
assert.equal(given.length, expected.length);
let differing = 0;
expected.forEach((answer, index) => {
  const what = index === 0 ? 'load' : `${calls[index - 1].method} ${JSON.stringify(calls[index - 1].arguments.slice(2)).slice(0, 80)}`;
  try {
    assert.deepStrictEqual(given[index], answer);
  } catch (error) {
    differing += 1;
    console.error(`${what}: the WebAssembly module answers otherwise than the native crate.\n${error.message.slice(0, 2000)}`);
  }
});
// A scene was drawn, an edit gave splices, and a call that does not exist said so.
const view = given[1 + calls.findIndex((one) => one.method === 'view')];
assert.ok(view.nodes.length >= 6 && view.edges.length >= 6, 'the scene has its nodes and edges');
assert.ok(given.some((answer) => answer.kind === 'applied' && answer.splices.length > 0), 'an edit gave splices');
assert.ok(typeof given.at(-1).error === 'string', 'a call that does not exist is an error');
if (differing > 0) process.exit(1);
console.log(`${expected.length} calls answered through WebAssembly as the native crate answers them.`);
