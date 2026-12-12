# Changelog

Each release is a tag `vX.Y.Z` equal to the workspace version; its notes are its section here, followed by the
board's timings on each platform (see README, CI and releases).

## 0.0.1

The first release.

- A record store whose files are markdown and whose schema is a mermaid erDiagram and stateDiagram-v2 in `index.md`:
  `get`, `list`, `count` (also by a field), `insert`, `update`, `delete`, `next`, `links`, `referrers`, `tree`,
  `check` and `migrate`, through the library, the CLI (JSON output), the MCP server and the sidecar.
- Keys hold letters and digits of every script, in NFC, unique by NFC and case folded together; a `slugkey` is made
  from the record's heading, a `timekey` holds the microsecond and is made in order within a store.
- References are links in a `## Links` section. A record renamed or moved by hand is followed and the links to it
  are written again; what cannot be settled is listed in `PROBLEMS.md`.
- A record can be placed beside its owner (`{post}/comments/{id}.md`).
- A watched store follows the OS's change notifications. A filter visits only the records whose values it names.
- Durable writes: a temp file, a flush (a barrier on Apple systems), a rename, the folder's flush.
- `examples/board`: a bulletin board that uses every engine feature, and `board-bench`, its timings on Linux, macOS
  and Windows.
