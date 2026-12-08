# board

A bulletin board on a flowmark store: list the posts, read one, write, edit and delete. Each post is one markdown
file, so the board's data is a folder you can read, edit by hand and keep in git.

[한국어](README.ko.md)

```sh
cargo run -p board -- ~/board            # then open http://127.0.0.1:8000/
cargo run -p board -- ~/board --addr 127.0.0.1:9000
```

A folder without `index.md` gets the board's schema, [index.md](index.md):

```mermaid
erDiagram
    post {
        %% file posts/{id:0..6}/{id:6..8}/{id:9..15}/{id}.md
        timekey id PK
        text author
        text title "heading"
        text body "optional, body"
    }
```

A post written on 8 December 2026 at 17:25:27 UTC is `posts/202612/08/172527/20261208-172527-cgnmz9.md`:

```markdown
---
author: "민"
---

# First post

Hello.
```

What it shows of the engine:

| Page | Engine call |
|---|---|
| The list, newest first, 20 a page | `list` ordered by the key (`id`) descending, `offset` and `limit`; `has_more` makes the "Older" link |
| One post | `get` |
| Write | `insert` with no key: the engine makes a timekey, and refuses a post without a title or an author |
| Edit | `update` with the changed fields as the patch and the values the form showed as `expected` |
| Delete | `delete` with the values the page showed as `expected` |

An edit or a delete of a post that changed after the page was opened, in another browser or by hand in its file, is
refused as a conflict and the page shows what is stored now. The server watches the folder, so a hand edit shows on
the next request.

The pages are in [src/lib.rs](src/lib.rs) and its tests in [tests/board.rs](tests/board.rs) call them directly;
[src/main.rs](src/main.rs) is the HTTP server.
