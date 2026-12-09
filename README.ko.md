# flowmark-engine

레코드는 markdown 파일이고 스키마는 mermaid 다이어그램인 레코드 저장소다. 사람과 에이전트가 파일을 읽고 고치며,
git이 이력을 지키고, 엔진이 모든 쓰기를 스키마로 검사한다.

[English](README.md) · 설계: [docs/design.ko.md](docs/design.ko.md) · 예제: [게시판](examples/board/README.ko.md)

## 저장소

저장소는 `index.md`에 mermaid `erDiagram` 블록이 하나 있는 폴더다. 그 블록이 스키마이고, GitHub가 그리고 엔진이
읽는다. 제목이 `<엔티티>.<필드>`인 `stateDiagram-v2` 블록은 엔진이 그 필드에 강제하는 상태 전이다. 예는
[README.md](README.md)에 있다.

## 사용

실행 파일 하나가 CLI와 MCP 서버(`flowmark mcp`) 두 얼굴을 갖고, 둘 다 JSON을 주고받는다. 동작은 `schema`, `get`,
`list`, `count`, `insert`, `update`, `delete`, `next`, `check`, `migrate`다.

CLI는 매번 혼자 실행한다. 유일 값을 검사하거나 마지막 rank를 잡는 쓰기는 엔티티 전체를 stat한다(APFS, `insert`:
레코드 1만 개 약 40ms, 10만 개 약 0.3초). MCP 서버는 OS 변경 알림으로 색인을 메모리에 최신으로 두므로 stat을
건너뛴다.

사이드카(`flowmark sidecar`, 또는 인자 없이 시작하는 실행 파일 `flowmark-sidecar`)는 영역마다 네이티브 프로세스를
하나씩 두는 호스트를 위한 세 번째 얼굴이다. 한 줄에 `{"surface", "root", "cids"?, "body": {"operation", …}}`를 받고
`{"surface", "cids"?, "body"}`로 답하며, body는 결과이거나 `{"error": …}`다. 표면은 먼저 자기 root 기준의 저장소
폴더를 연다: `{"operation": "open", "store": ".kanban", "schema"?: "<index.md 내용>"}`. `index.md`가 없는 저장소는
`schema`로 만든다. 그 뒤 표면의 다른 동작은 그 저장소에 대해 실행되고, 엔진이 썼든 손으로 고쳤든 저장소 파일의 변경은
`{"event": "changed", "paths": [...], "lost": bool}`로 표면에 전달된다. `{"surface", "root", "closed": true}`는 표면을
끝내고 `{"surface", "closed": true}`로 답한다.

`--store <폴더>`가 없으면 현재 폴더에서 위로 올라가며 `erDiagram`이 있는 `index.md`를 찾는다. 종료 코드: 0 성공,
2 인자 오류, 3 없음, 4 충돌, 5 규칙 거부, 6 읽을 수 없는 파일, 7 끝나지 않은 이전, 8 파일 시스템, 9 `check`가 문제를
찾음.

## 설치와 등록

설치는 실행 파일을 둘 뿐이고 설정을 바꾸지 않는다. MCP 서버 등록은 저장소를 쓰는 프로젝트가 저장소를 지정해서 한다.
서버는 저장소가 아닌 폴더에서 시작되기 때문이다.

```sh
cargo install --path crates/flowmark
claude mcp add --scope project flowmark -- flowmark --store <저장소 폴더> mcp
```

## 빌드

```sh
cargo build --release   # target/release/flowmark
cargo test              # 필수 시험
cargo test -- --ignored # private/의 실제 데이터 사본이 있을 때의 선택 시험
```

## CI와 릴리스

검증은 CI가 한다. `.github/workflows/ci.yml`이 Linux, macOS, Windows에서 빌드, 린트, 시험을 하고, 참조 구현의 스키마
규칙과 모든 스키마가 mermaid로 파싱되는지 확인한다.

- 변경은 pull request로 `main`에 들어간다. pull request에서 CI가 돌고, `main`에 머지할 때는 돌지 않는다.
- CI는 각 플랫폼에서 글 5만 개로 게시판의 시간을 재서(`board-bench`) 실행 요약에 남긴다.
- 릴리스는 0.0.1부터 패치 릴리스를 차례로 쌓는다. 릴리스는 `Cargo.toml`의 워크스페이스 버전과 같은 태그 `vX.Y.Z`이고,
  `CHANGELOG.md`에 그 절이 있어야 한다. 태그가 CI를 돌리고, 모든 작업이 통과하면 각 플랫폼의 `flowmark`,
  `flowmark-sidecar` 실행 파일을 GitHub 릴리스로 내고, 노트는 변경 기록의 그 절과 시간표다.
- 자기 실행에서 릴리스하지 못한 태그(지정한 runner가 없어진 경우)는 `gh workflow run ci.yml -f tag=vX.Y.Z`로 릴리스한다.
  모든 작업이 그 태그의 커밋에서 돌고, 릴리스는 `main`의 워크플로대로 만든다. 태그는 옮기지도 다시 올리지도 않는다.
