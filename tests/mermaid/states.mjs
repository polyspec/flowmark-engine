import { JSDOM } from 'jsdom';
const dom = new JSDOM('<!doctype html><body></body>');
globalThis.window = dom.window; globalThis.document = dom.window.document;
const { default: mermaid } = await import('mermaid');
mermaid.initialize({ startOnLoad: false });
const t = {
 titled: `---\ntitle: item.state\n---\nstateDiagram-v2\n    [*] --> waiting\n    waiting --> active : start\n    active --> verifying : verify\n    verifying --> done : accept\n    verifying --> active : reject\n    active --> bypassed : bypass\n    bypassed --> active : retry\n    done --> [*]`,
 pct: `stateDiagram-v2\n    %% was impossible blocked\n    [*] --> a\n    a --> b : go`,
 same_event_two_edges: `stateDiagram-v2\n    [*] --> a\n    a --> b : next\n    b --> c : next`,
 hyphen_state: `stateDiagram-v2\n    [*] --> in-progress`,
 korean_label: `stateDiagram-v2\n    [*] --> a\n    a --> b : 시작`,
};
for (const [k, v] of Object.entries(t)) { try { await mermaid.parse(v); console.log('OK  ', k); } catch (e) { console.log('FAIL', k, String(e.message).split('\n')[0]); } }
