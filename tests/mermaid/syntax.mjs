import { JSDOM } from 'jsdom';
const dom = new JSDOM('<!doctype html><body></body>');
globalThis.window = dom.window; globalThis.document = dom.window.document;
for (const k of ['Element','HTMLElement','Node','DOMParser','navigator']) { try { globalThis[k] = dom.window[k]; } catch {} }
const { default: mermaid } = await import('mermaid');
mermaid.initialize({ startOnLoad: false });
const cases = {
 base: `erDiagram\n  item {\n    key id PK\n  }`,
 pct_outside: `erDiagram\n  %% item file {id:bucket}/{id}.md\n  item {\n    key id PK\n  }`,
 pct_inside: `erDiagram\n  item {\n    %% file {id:bucket}/{id}.md\n    key id PK\n  }`,
 optional_type: `erDiagram\n  item {\n    text? note\n  }`,
 list_type: `erDiagram\n  item {\n    item[] follows\n  }`,
 comment_pipe_comma: `erDiagram\n  item {\n    enum state "one of open | done, index, section Task"\n  }`,
 comment_korean_paren: `erDiagram\n  item {\n    text task_ko "section(작업), was(old_name)"\n  }`,
 comment_braces: `erDiagram\n  item {\n    text x "{id:bucket}/{id}.md"\n  }`,
 comment_at: `erDiagram\n  item {\n    text x "@section(Task)"\n  }`,
 multi_rel_same_pair: `erDiagram\n  item |o--o{ item : parent\n  item }o--o{ item : follows\n  item }o--o{ item : linked`,
 rel_label_underscore: `erDiagram\n  item }o--o{ item : part_of`,
 entity_alias_path: `erDiagram\n  item["items/{id:bucket}/{id}.md"] {\n    key id PK\n  }`,
 entity_alias_plain: `erDiagram\n  item[items] {\n    key id PK\n  }`,
 entity_alone: `erDiagram\n  release`,
 attr_name_star: `erDiagram\n  item {\n    key *id\n  }`,
 keys_multi: `erDiagram\n  item {\n    key id PK, UK\n  }`,
 type_paren: `erDiagram\n  item {\n    rank(3) rank\n  }`,
 type_hyphen: `erDiagram\n  item {\n    one-of state\n  }`,
 bad_comment_quote: `erDiagram\n  item {\n    text x "a \\"b\\" c"\n  }`,
 bad_type_digit: `erDiagram\n  item {\n    3x a\n  }`,
 bad_type_quote_sum: `erDiagram\n  item {\n    "open"|"done" state\n  }`,
 entity_nonascii: `erDiagram\n  항목 {\n    key id PK\n  }`,
 entity_hyphen: `erDiagram\n  line-item {\n    key id PK\n  }`,
 trailing_pct_same_line: `erDiagram\n  item {\n    key id PK %% note\n  }`,
 direction: `erDiagram\n  direction LR\n  item {\n    key id PK\n  }`,
};
for (const [name, text] of Object.entries(cases)) {
  try { await mermaid.parse(text); console.log('OK  ', name); }
  catch (e) { console.log('FAIL', name, '|', String(e.message).split('\n').slice(0,3).join(' / ').slice(0,160)); }
}
// what the parser keeps: inspect the db
const { default: m2 } = await import('mermaid');
const d = await mermaid.mermaidAPI.getDiagramFromText(`erDiagram\n  %% item file x\n  item {\n    text? note "section Task, index"\n    item[] follows FK\n  }\n  item |o--o{ item : parent\n  item }o--o{ item : follows`);
const db = d.db;
console.log(JSON.stringify([...db.getEntities().values()].map(e=>({label:e.label, alias:e.alias, attrs:e.attributes}))));
console.log(JSON.stringify(db.getRelationships()));
