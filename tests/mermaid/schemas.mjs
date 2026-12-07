import { JSDOM } from 'jsdom';
import { readFileSync } from 'node:fs';
const dom = new JSDOM('<!doctype html><body></body>');
globalThis.window = dom.window; globalThis.document = dom.window.document;
const { default: mermaid } = await import('mermaid');
mermaid.initialize({ startOnLoad: false });
const ver = JSON.parse(readFileSync(new URL('./node_modules/mermaid/package.json', import.meta.url))).version;
for (const f of process.argv.slice(2)) {
  const md = readFileSync(f, 'utf8');
  const text = md.match(/```mermaid\n([\s\S]*?)```/)[1];
  try {
    const d = await mermaid.mermaidAPI.getDiagramFromText(text);
    const ents = [...d.db.getEntities().values()];
    console.log(ver, 'OK', f.split('examples/')[1], ents.map(e => `${e.label}(${e.attributes.length})`).join(' '), 'rels', d.db.getRelationships().length);
  } catch (e) { console.log(ver, 'FAIL', f, String(e.message).split('\n').slice(0, 3).join(' / ')); }
}
