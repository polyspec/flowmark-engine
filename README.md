# flowmark-engine

A record store whose records are markdown files and whose schema is a mermaid diagram. People and agents read and
edit the files; git keeps their history; the engine checks every write against the schema.

[한국어](README.ko.md) · Design: [docs/design.ko.md](docs/design.ko.md) · Example: [a bulletin board](examples/board/README.md)

## A store

A store is a folder whose `index.md` holds one mermaid `erDiagram` block: the schema, which GitHub draws and the
engine reads. A `stateDiagram-v2` block titled `<entity>.<field>` is the transitions the engine enforces on that
field.

```mermaid
erDiagram
    task {
        %% file tasks/{id}.md
        key id PK
        enum state
        rank rank
        text title "heading"
        text evidence "optional, section Evidence, required in done"
    }
    task |o--o{ task : parent
```

```mermaid
---
title: task.state
---
stateDiagram-v2
    [*] --> open
    open --> active
    active --> done
    active --> open : back
```

Each record is one file, `tasks/T1.md`:

```markdown
---
state: active
rank: r
---

# Write the parser

## Links

- parent: [T0](T0.md)
```

A reference is a link in the record's `## Links` section, so the file opens its target in any editor: the label
is the target's key, and the path is computed from it. The section is the engine's.

Files can be renamed, moved and deleted by hand. The index keeps each file's identity, so a record renamed or
moved by hand is followed and every link to it is written again: a swap, a chain, a rename while the engine was
off, and an editor's stale buffer that writes an old link back are followed too. What is not certain is not
guessed: a deleted target, or two copies of it, leaves the link as it is, and `PROBLEMS.md` at the store root
lists it, with the other problems the engine cannot settle (misplaced files, duplicate keys, unreadable files).
The file is removed when nothing is left. The rules and the experiments behind them, run on Linux, macOS and
Windows, are in design §11.

## Use

One executable, two faces; both take and give JSON.

```sh
flowmark schema
flowmark insert task '{"title":"Write the parser"}' --key T1
flowmark get task T1
flowmark update task T1 '{"state":"active"}' --expected '{"state":"open"}'
flowmark next task T1          # where the state can go, and what each state requires
flowmark links task T2         # the records T2 points at, and whether each exists
flowmark referrers task T1     # the records that point at T1
flowmark tree task T1 parent   # the records under T1 through its parent field
flowmark list task --where '{"state":{"in":["open","active"]}}' --order rank --limit 20
flowmark count task --where '{"state":"open"}'
flowmark count task --by state
flowmark delete task T1
flowmark check                 # every problem of the store; changes nothing
flowmark migrate [--plan]      # move the records to a changed schema
flowmark mcp                   # the same operations as an MCP server over stdio
flowmark sidecar               # the same operations as a sidecar over stdio (also the executable flowmark-sidecar)
```

The sidecar serves a host that runs one native process per domain. Each line in is
`{"surface", "root", "cids"?, "body": {"operation", …}}` and each answer is `{"surface", "cids"?, "body"}`, whose
body is the result or `{"error": …}`. A surface first opens a store folder relative to its root,
`{"operation": "open", "store": ".kanban", "schema"?: "<index.md text>"}`; `schema` creates a store that has no
`index.md`. The surface's other operations then act on that store, and every change of the store's files, by the
engine or by hand, is sent to the surface as `{"event": "changed", "paths": [...], "lost": bool}`.
`{"surface", "root", "closed": true}` ends the surface and is answered `{"surface", "closed": true}`.

`--store <dir>` names the store; without it the nearest folder above the working one whose `index.md` holds an
`erDiagram` is used. The exit code groups the errors: 0 success, 2 argument, 3 not found, 4 conflict, 5 refused by
a rule, 6 a file that does not read, 7 locked by an unfinished migrate, 8 file system, 9 `check` found problems.

The CLI runs each call by itself; a write that checks a unique value or takes the last rank stats the whole
entity (on APFS, `insert`: about 40 ms at 10,000 records, about 0.3 s at 100,000). The MCP server keeps the index
in memory, current from the OS's change notifications, and skips the stat.

## Install and register

Installing puts the executable on the machine; it changes no setting. A store is registered as an MCP server by the
project that uses it, with the store named, since a server is started from a folder that is not the store:

```sh
cargo install --path crates/flowmark
claude mcp add --scope project flowmark -- flowmark --store <store folder> mcp
```

## Build

```sh
cargo build --release   # target/release/flowmark
cargo test              # the required tests
cargo test -- --ignored # the optional tests on the real-data copies in private/, when present
```

## CI and releases

Verification is CI's: `.github/workflows/ci.yml` builds, lints and tests on Linux, macOS and Windows, checks the
reference schema rules and that every schema parses in mermaid.

- A change goes to `main` by a pull request; the pull request runs CI, and the merge to `main` does not.
- CI also times the board on 50,000 posts on each platform (`board-bench`), in each run's summary.
- Releases are patch releases from 0.0.1 on, one after another. A release is a tag `vX.Y.Z` equal to the workspace
  version in `Cargo.toml`, with its section in `CHANGELOG.md`. The tag runs CI, and when every job passes it
  releases: the `flowmark` and `flowmark-sidecar` binaries of each platform on a GitHub release, its notes the
  changelog section and the timings.
- A tag whose run could not release (a runner it named was retired) is released by
  `gh workflow run ci.yml -f tag=vX.Y.Z`: every job runs on the tag's commit, and the release is built as the
  workflow on `main` says. No tag is moved or pushed again.
