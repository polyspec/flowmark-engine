# flowmark-engine

A record store whose records are markdown files and whose schema is a mermaid diagram. People and agents read and
edit the files; git keeps their history; the engine checks every write against the schema.

[한국어](README.ko.md) · Design: [docs/design.ko.md](docs/design.ko.md)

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
parent: T0
---

# Write the parser
```

## Use

One executable, two faces; both take and give JSON.

```sh
flowmark schema
flowmark insert task '{"title":"Write the parser"}' --key T1
flowmark get task T1
flowmark update task T1 '{"state":"active"}' --expected '{"state":"open"}'
flowmark next task T1          # where the state can go, and what each state requires
flowmark list task --where '{"state":{"in":["open","active"]}}' --order rank --limit 20
flowmark delete task T1
flowmark check                 # every problem of the store; changes nothing
flowmark migrate [--plan]      # move the records to a changed schema
flowmark mcp                   # the same operations as an MCP server over stdio
flowmark serve [--auto]        # answer the CLI from a watched index (--auto: as the CLI starts it)
```

`--store <dir>` names the store; without it the nearest folder above the working one whose `index.md` holds an
`erDiagram` is used. The exit code groups the errors: 0 success, 2 argument, 3 not found, 4 conflict, 5 refused by
a rule, 6 a file that does not read, 7 locked by an unfinished migrate, 8 file system, 9 `check` found problems.

A CLI call is answered by the store's server; when none runs, the CLI starts one (`flowmark serve --auto`) and
asks it. The server keeps the index current from the OS's change notifications, so a call costs the same in a store
of any size (on APFS at 100,000 records: `insert` about 22 ms, the first call, which starts the server, about
0.25 s). A server the CLI started ends when the store is gone or a CLI of another version asks it. With
`FLOWMARK_NO_AUTOSERVE` set the CLI runs the operation itself, and a write that checks a unique value or takes the
last rank stats the whole entity (about 0.3 s there).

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
cargo test -- --ignored # the optional tests on the real-data copies in examples/, when present
```
