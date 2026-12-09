# board

The schema of the board example. Boards have keys a person picks (`notice`, `free`), a name no two boards share and
an order changed by hand. Posts and comments get keys the engine makes from the time they are written, to the
microsecond. A post belongs to a board, a comment to a post, and a reply to the comment it answers; nothing that
something points at can be deleted. A post's state moves only along the diagram below, and a published post has a
body.

The comments of a notice (a post on the board `notice`) are placed under the notice, beside the notice's file (`posts/…/{post}.md` and `posts/…/{post}/comments/`):
the folder says which notice they answer, and the file does not say it again. The other posts' comments are kept
apart and link to their post. Posts and comments go under the second they were written in, so a folder holds what the engine writes in a second
(each write waits for the disk), far below the 3,000 entries a folder should keep under.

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
        %% file {post}/comments/{id}.md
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
