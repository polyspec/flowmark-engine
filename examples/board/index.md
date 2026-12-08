# board

The schema of the board example: one post is one markdown file under `posts/<year><month>/<day>/<hhmmss>/`, named
by a key the engine makes from the time it is written. A second holds about 2,048 keys at most, so no folder passes
3,000 entries however fast posts come.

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
