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

CLI는 스스로 실행한다. 유일 값을 검사하거나 마지막 rank를 잡는 쓰기는 엔티티 전체를 stat한다(APFS, `insert`: 레코드
1만 개 약 40ms, 10만 개 약 0.3초). 그 저장소의 서버(`flowmark mcp` 또는 `flowmark serve`)가 떠 있으면 CLI는 서버에
묻는다. 서버는 OS 변경 알림으로 색인을 최신으로 두므로 stat을 건너뛴다(10만 개에서 `insert` 약 22ms). 서버는
선택이고, 결과는 같다.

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
cargo test -- --ignored # examples/의 실제 데이터 사본이 있을 때의 선택 시험
```
