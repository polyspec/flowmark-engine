# board

The schema of the board example: one post is one markdown file under `posts/<year>/<month>/`, named by a key the
engine makes from the time it is written.

```mermaid
erDiagram
    post {
        %% file posts/{id:0..4}/{id:4..6}/{id}.md
        timekey id PK
        text author
        text title "heading"
        text body "optional, body"
    }
```
