# Changelog

Each release is a tag `vX.Y.Z` equal to the workspace version; its notes are its section here, followed by the
board's timings on each platform (see README, CI and releases).

## Unreleased

- Keys hold letters and digits of every script: a `slugkey` made from a Korean title is the Korean title itself
  (`첫 번째 글` → `첫-번째-글`), no longer transliterated. A key is NFC; a file named in NFD (a copy from macOS, a
  zip, rsync) is read as its NFC key and written in place; keys are unique by NFC and case folded together, so
  no two records can be one file on macOS or Windows, and a pair that is two files on Linux is reported
  (`duplicate_key`, `key_case`), never picked from. The sidecar, CLI and MCP take keys in either form. Links write
  the key in NFC and read percent-encoded and NFD links too. Characters some file system refuses (`/ \ : * ? " < >
  |`, controls, spaces, format characters), a trailing `.` and Windows' reserved names stay out of keys.
- A record can be placed beside its owner: a template that starts with a required reference of the entity
  (`{post}/comments/{id}.md`) puts the record in the folder named as its owner's file, `posts/…/{id}/comments/`
  beside `posts/…/{id}.md`. The owner is the path's and is not
  written in the file; it cannot change; when the owner is renamed by hand, its records' folder follows it, and the
  links to them are written again. Entities may share a folder when no path is both theirs.
- A watch starts once a cookie has come back: on macOS a stream just started could deliver a cookie before a
  change made earlier, so a read right after the watch started might miss that change.

## 0.0.5

- CI can release a tag already pushed (`gh workflow run ci.yml -f tag=vX.Y.Z`): every job runs on the tag's commit
  and the release is built as the workflow on main says; the tag does not move. 0.0.1 and 0.0.2 are released so; such a release
  does not take "latest".
- References are links: a record ends with a `## Links` section, one line per reference, `- field: [key](path)`, the
  path relative to the record. A reference in the frontmatter still reads and moves to the section on the next
  write. The section title `Links` is reserved.
- A record renamed or moved by hand is followed: the index keeps each file's identity, pairs a key that went with a
  key that came one to one (by the file, then by its content), and the store writes the links to the old key again.
  A swap of two files, a chain of renames, a rename while the engine is off and an editor's stale buffer that writes
  an old link back (through the rename history) are followed; a copy that leaves two candidates, and a delete, are
  not guessed. The Links section of a changed file is kept standard; the rest of the file is not touched.
- `PROBLEMS.md` at the store root lists what the engine could not settle (dangling links, misplaced files,
  duplicate keys, unreadable files, symlinks) with links to the files; it is removed when nothing is left.
- `links`, `referrers` and `tree` follow references from a record, to a record, and down a parent field of its
  own entity, on the library, the CLI and MCP; `links` says of each target whether a record holds it.
- `slugkey` makes a record's key from its heading when the caller gives none: the heading in ASCII (other scripts
  transliterated), lower case, words joined by `-`, numbered from `-2` while another record holds it. The key
  stays when the heading changes.
- The saved index is format 3: older ones are read again from the files.

## 0.0.4

- A filtered `list`, `count` and `count_by` visit only the records whose values an `in` or `contains` of the
  filter names, from a value lookup that the index keeps with its entries; when those are more than half the
  records, a pass over the entries is cheaper and is taken. On 50,000 posts a count by an author takes 0.2 ms
  instead of about 4 ms.

## 0.0.3

- The Intel macOS binary is built on `macos-15-intel`: GitHub retired `macos-13`, whose job never started, so the
  tag runs of 0.0.1 and 0.0.2 released nothing.

## 0.0.2

- `count` without a filter answers by the index's length instead of a pass over it.
- A test pages and counts an index of 20,000 records against one pass over its entries.
- The test that reads are no change takes the notifications of its own setup first; macOS's FSEvents delivered
  them late, and the test failed in 0.0.1's tag run.

## 0.0.1

The first release.

- The engine: a record store whose files are markdown and whose schema is a mermaid erDiagram and stateDiagram-v2
  in `index.md`; `get`, `list`, `count` (also by a field), `insert`, `update`, `delete`, `next`, `check` and
  `migrate`, through the library, the CLI (JSON output), the MCP server and the sidecar.
- Timekeys to the microsecond, made in order within a store.
- A watched store follows the OS's change notifications: a file made, edited or deleted by hand counts at the next
  request; a notified folder is refreshed alone; an open or a read is no change (Linux's inotify reports them);
  sync's cookie lives in the root, so Linux's inotify cannot miss it.
- Durable writes: a temp file, a flush (a barrier on Apple systems), a rename, the folder's flush.
- `examples/board`: a bulletin board that uses every engine feature, and `board-bench`, its timings, which CI runs
  on Linux, macOS and Windows.
