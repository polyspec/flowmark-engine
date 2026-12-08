# mermaid checks

What the design's §4.2 says about mermaid was measured with these two scripts against mermaid 11.12.0 and 11.17.2
(each in its own folder with `npm i mermaid@<version> jsdom`, then `node <script>`).

- `syntax.mjs`: which candidate lines the mermaid parser accepts.
- `schemas.mjs <file.md>…`: every mermaid block of each file parses, an erDiagram with its entities and relationships. CI runs it on every tracked markdown file that holds a mermaid block, with mermaid 11.12.0.

Results on 2026-12-07: every case of `syntax.mjs` gave the same answer on both versions except `text? note`, which
11.12.0 refuses; both example schemas parse on both versions.
