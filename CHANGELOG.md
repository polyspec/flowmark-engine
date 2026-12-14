# Changelog

Each release is a tag `vX.Y.Z` equal to the workspace version; its notes are its section here, followed by the
board's timings on each platform (see README, CI and releases).

## 0.0.3

- Entities can share one section of their owner's document (`%% in {card} flow T`): their records stand in the order of
  time, each under a title and a line in plain words (`%% line`, `%% under`, `%% words`), from which the values are read back.

## 0.0.2

What a person saves is kept, whatever the engine does at that moment.

- A document saved by an editor, or changed by `git pull`, while the engine writes or deletes it is no longer lost: the
  engine looks at the file it displaces, puts it back when it is not the one it read, and makes its change again on what
  is there now. A document that never rests is refused as `changed`, with nothing written. A program other than the
  engine may, on Windows and at a removal, find no file for an instant.
- A change notification that never comes no longer holds a watched store forever: after two seconds every file is
  checked, and a store whose folder is gone is an error.
- Records can be kept inside their owner's document (`%% in {card} section T`), or in one beside it: many small records
  in one file that reads as a document. `migrate` moves between the two layouts, both ways.
- `apply` makes several changes to one document as one write, or none.
- A store's schema may say its version (`%% version N`). A host gives its schema when it opens a store: records are
  moved to a higher version, and a lower one is refused (`schema_version`) with nothing written.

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
