# board

flowmark 저장소 위의 게시판이다. 글 목록, 글 보기, 쓰기, 고치기, 지우기가 있다. 글 하나가 markdown 파일 하나라서,
게시판의 데이터는 읽고, 손으로 고치고, git으로 관리할 수 있는 폴더다.

[English](README.md)

```sh
cargo run -p board -- ~/board            # 그다음 http://127.0.0.1:8000/ 을 연다
cargo run -p board -- ~/board --addr 127.0.0.1:9000
```

`index.md`가 없는 폴더에는 게시판 스키마 [index.md](index.md)를 쓴다. 글 하나는
`posts/<연월>/<일>/<시분초>/<키>.md`이고, 키는 엔진이 쓴 시각으로 만든다. 한 초에 담기는 키는 약 2,048개 이하라서 글이 아무리 빨리 들어와도 폴더 하나가 3,000개를 넘지 않는다. 예는 [README.md](README.md)에 있다.

| 화면 | 엔진 동작 |
|---|---|
| 목록(최신 글부터, 한 쪽에 20개) | 키(`id`) 역순 `list`, `offset`과 `limit`. "Older" 링크는 `has_more`로 정한다 |
| 글 보기 | `get` |
| 쓰기 | 키 없이 `insert`. 엔진이 timekey를 만들고, 제목이나 작성자가 없으면 거부한다 |
| 고치기 | 바뀐 필드를 patch로, 화면에 보였던 값을 `expected`로 `update` |
| 지우기 | 화면에 보였던 값을 `expected`로 `delete` |

화면을 연 뒤 다른 브라우저나 파일 직접 편집으로 바뀐 글을 고치거나 지우면 충돌로 거부하고, 지금 저장된 값을
보여 준다. 서버는 폴더를 감시하므로 손으로 고친 내용이 다음 요청에 보인다.

화면은 [src/lib.rs](src/lib.rs)에 있고, [tests/board.rs](tests/board.rs)가 그것을 직접 불러 시험한다.
[src/main.rs](src/main.rs)는 HTTP 서버다.
