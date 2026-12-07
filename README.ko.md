# flowmark-engine

레코드는 markdown 파일이고 스키마는 mermaid 다이어그램인 레코드 저장소다. 사람과 에이전트가 파일을 읽고 고치며,
git이 이력을 지키고, 엔진이 모든 쓰기를 스키마로 검사한다.

[English](README.md) · 설계: [docs/design.ko.md](docs/design.ko.md)

## 저장소

저장소는 `index.md`에 mermaid `erDiagram` 블록이 하나 있는 폴더다. 그 블록이 스키마이고, GitHub가 그리고 엔진이
읽는다. 제목이 `<엔티티>.<필드>`인 `stateDiagram-v2` 블록은 엔진이 그 필드에 강제하는 상태 전이다. 예는
[README.md](README.md)에 있다.

## 사용

실행 파일 하나가 CLI와 MCP 서버(`flowmark mcp`) 두 얼굴을 갖고, 둘 다 JSON을 주고받는다. 동작은 `schema`, `get`,
`list`, `insert`, `update`, `delete`, `next`, `check`, `migrate`다.

`--store <폴더>`가 없으면 현재 폴더에서 위로 올라가며 `erDiagram`이 있는 `index.md`를 찾는다. 종료 코드: 0 성공,
2 인자 오류, 3 없음, 4 충돌, 5 규칙 거부, 6 읽을 수 없는 파일, 7 끝나지 않은 이전, 8 파일 시스템, 9 `check`가 문제를
찾음.

## 빌드

```sh
cargo build --release   # target/release/flowmark
cargo test              # 필수 시험
cargo test -- --ignored # examples/의 실제 데이터 사본이 있을 때의 선택 시험
```
