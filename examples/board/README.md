# board

A bulletin board on a flowmark store, written to show what the engine does: boards, posts with states and tags,
comments with replies, pages, filters and conflicts. Every record is a markdown file, so the board's data is a
folder you can read, edit by hand and keep in git.

[한국어](README.ko.md)

```sh
cargo run --release -p board -- ~/board                # then open http://127.0.0.1:8000/
cargo run --release -p board -- ~/board --seed 50000   # first write Post 1 to Post 50000, one after another
cargo run --release -p board -- ~/board --addr 127.0.0.1:9000
```

A folder without `index.md` gets the board's schema, [index.md](index.md), which GitHub draws:

```mermaid
erDiagram
    board {
        %% file boards/{id}.md
        key id PK
        text name UK
        rank rank
        text about "optional, body"
    }
    post {
        %% file posts/{id:0..6}/{id:6..8}/{id:9..15}/{id}.md
        timekey id PK
        enum state
        text author
        text[] tags
        text title "heading"
        text body "optional, body, required in published"
    }
    comment {
        %% file comments/{id:0..6}/{id:6..8}/{id:9..15}/{id}.md
        timekey id PK
        text author
        text body "body"
    }
    notice_comment {
        %% file posts/{post}/comments/{id}.md
        timekey id PK
        text author
        text body "body"
    }
    board ||--o{ post : board
    post ||--o{ comment : post
    comment |o--o{ comment : parent
    post ||--o{ notice_comment : post
    notice_comment |o--o{ notice_comment : parent
```

```mermaid
---
title: post.state
---
stateDiagram-v2
    [*] --> draft
    [*] --> published
    draft --> published : publish
    published --> hidden : hide
    hidden --> published : show again
```

A post is one file, `posts/202612/09/031522/20261209-031522.481920-k3f9.md`:

```markdown
---
state: published
author: kim
tags: [rust, git]
---

# Hello

The first post of the board.

## Links

- board: [free](../../../../boards/free.md)
```

## What it shows

| On the board | In the engine |
|---|---|
| Boards have addresses a person picks (`/boards/free`) | a user key: the file `boards/free.md`; refused when taken, reserved (`con`) or not a file name |
| No two boards share a name | `UK` |
| Boards move up and down | `rank`: a move rewrites the moved board's file alone |
| Posts and comments get their key when written | `timekey`: the time to the microsecond; keys a store's engine makes sort in the order they were made |
| A board lists its posts newest first, 20 a page, with page numbers | `list` ordered by the key descending, with `offset` and `limit`; `count` for the number of pages |
| Tabs for published, drafts and hidden; a tag or an author narrows the list | `list` and `count` with a filter: a value, or a value a list field holds (`tags`) |
| The tabs' counts, each board's count on the home page and each post's comments | `count` by a field (`state`, `board`, `post`): every value's count in one pass |
| A post starts as a draft or published, and moves by buttons | the state diagram: start states, edges; `next` gives the moves and what each needs |
| A published post needs a body; the publish button of a draft without one says so | the invariant `required in published` |
| Comments, and replies to comments to any depth | references: a comment points at its post, a reply at its comment; a reference to nothing is refused |
| A board with posts, a post with comments, a comment with replies cannot be deleted | restrict |
| An edit or delete of a post changed after the page was opened is refused, showing what is stored | `expected`; sending the same state change again succeeds without writing (a retry) |
| The check page lists every problem of the folder | `check` |

Edit a post's file by hand while the server runs: the board shows it on the next request, since the server
watches the folder, and an edit form opened before is refused as a conflict.

The pages are in [src/lib.rs](src/lib.rs), and [tests/board.rs](tests/board.rs) calls them directly, a case for what
each feature accepts and one for what it refuses; [src/main.rs](src/main.rs) is the HTTP server.

## Timings

`board-bench <empty folder> [posts]` writes a store of posts by hand (50,000 by default) and times each kind of
request through `board::handle`, as the server answers it. CI runs it on Linux, macOS and Windows; the tables are
in each run's summary and in each release's notes.
