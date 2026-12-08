// Every mermaid block of each markdown file given parses in mermaid: `node schemas.mjs <file.md>…`.
// Prints one line per block, OK or FAIL; exits 1 when any block fails or a file holds none.
import { JSDOM } from 'jsdom';
import { readFileSync } from 'node:fs';
const dom = new JSDOM('<!doctype html><body></body>');
globalThis.window = dom.window; globalThis.document = dom.window.document;
const { default: mermaid } = await import('mermaid');
mermaid.initialize({ startOnLoad: false });
const ver = JSON.parse(readFileSync(new URL('./node_modules/mermaid/package.json', import.meta.url))).version;
let failed = false;
for (const f of process.argv.slice(2)) {
  const blocks = [...readFileSync(f, 'utf8').matchAll(/^```mermaid\n([\s\S]*?)^```/gm)].map(m => m[1]);
  if (blocks.length === 0) { console.log(ver, 'FAIL', f, 'no mermaid block'); failed = true; }
  for (const [i, text] of blocks.entries()) {
    try {
      const d = await mermaid.mermaidAPI.getDiagramFromText(text);
      const db = d.db;
      const what = db.getEntities
        ? [...db.getEntities().values()].map(e => `${e.label}(${e.attributes.length})`).join(' ') + ` rels ${db.getRelationships().length}`
        : d.type;
      console.log(ver, 'OK', `${f}#${i + 1}`, what);
    } catch (e) {
      console.log(ver, 'FAIL', `${f}#${i + 1}`, String(e.message).split('\n').slice(0, 3).join(' / '));
      failed = true;
    }
  }
}
process.exit(failed ? 1 : 0);
