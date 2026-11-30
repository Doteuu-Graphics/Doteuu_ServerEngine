# 도트 서버 엔진 (Dot Server Engine)

마인크래프트 서버를 **설치 · 구동 · 관리 · 모니터링 · 백업 · 복원**까지 한 화면에서 하는 가벼운 서버 프로그램이에요.
서버 파일을 찾아 받고, 설정 파일을 고치고, 명령 창을 띄우는 일을 대신 해 줘요.

> **소스 코드를 고칠 필요가 없어요.** 공식 설치 파일을 받아 그대로 쓰면 돼요.
> 서버 이름·포트·플러그인·설정은 모두 프로그램 화면에서 정하고, 도트 퍼블리셔와 연결하면 플러그인·설정 파일도 자동으로 맞춰져요.

> 현재 상태: **개발 중 · 첫 정식 릴리스 준비 중** (Windows). 베드락 서버, 자바 서버(Paper·바닐라·Velocity), 네트워크(프록시 + 여러 서버 + 베드락 접속), 백업, 퍼블리셔 배포 연결까지 동작해요.

## 이런 걸 할 수 있어요
- **서버 만들기**: 베드락(바닐라), 자바(Paper · 바닐라 · Velocity 프록시), 그리고 **네트워크**(Velocity 프록시 + 로비·생활·야생 Paper 서버 + 베드락 접속 Geyser)를 몇 번의 클릭으로. 서버 파일과 자바 런타임은 공식 배포처에서 자동으로 받아요.
- **운영**: 시작·정지·재시작, 콘솔, 접속자·플레이어 기록·밴, 성능(CPU·메모리), 이벤트와 로그, 비정상 종료 시 자동 재시작.
- **설정**: `server.properties`를 화면에서 고치기, 자바 메모리, 서버 버전 업데이트(업데이트 전 자동 백업).
- **백업**: 지금 백업, 주기 자동 백업, 복원(복원 전 자동 백업). 백업 암호화와 Google Drive 올리기(선택).
- **외부 접속 도우미**: 공유기 포트포워딩에 쓸 포트 묶음 관리와 연결 진단.
- **도트 퍼블리셔 연결**: 퍼블리셔가 게시한 배포를 연결해 플러그인·설정 파일을 그대로 맞추기.
- 예정: 다른 기기의 브라우저에서 같은 화면으로 관리(원격 웹), AI 에이전트 연동(MCP), macOS·Linux.

---

## 1. 설치하기 (Step by Step)

### 1-1. 내려받기
[Releases](https://github.com/Doteuu-Graphics/Doteuu_ServerEngine/releases)에서 둘 중 하나를 받아요. (첫 정식 릴리스 전에는 비어 있을 수 있어요.)

| 파일 | 이런 분께 |
| --- | --- |
| `DoteuuServerEngine_<버전>_x64-setup.exe` | 보통은 이것. 설치하고 시작 메뉴에서 실행해요. |
| `DoteuuServerEngine_<버전>_x64_portable.zip` | 설치 없이 폴더째 들고 다니며 쓰고 싶을 때. 데이터도 그 폴더 안 `data\`에 저장돼요. |

### 1-2. 설치하고 실행하기
1. 설치 파일을 실행해요. "Windows의 PC 보호" 창이 뜨면 **추가 정보 → 실행**을 눌러요(코드 서명 준비 중이라 그래요).
2. 라이선스 화면에서 동의하고 설치해요. 필요하면 WebView2(화면 표시용 구성 요소)를 자동으로 받아요.
3. **도트 서버 엔진**을 실행해요. 처음에는 대시보드가 비어 있어요.

> 서버를 24시간 켜 둘 PC가 따로 있다면 그 PC에 설치하세요. 플레이어는 이 PC로 접속하게 돼요.

## 2. 첫 서버 만들기 (Step by Step)

1. 왼쪽 **서버 → 새 서버** (또는 대시보드의 **첫 서버 만들기**)를 눌러요.
2. 종류를 골라요.
   | 종류 | 언제 |
   | --- | --- |
   | **베드락 (바닐라)** | 휴대폰·콘솔·PC 베드락 에디션 친구들과 |
   | **자바 · Paper (추천)** | 자바 에디션, 플러그인을 쓰고 싶을 때 |
   | **자바 · 바닐라** | Mojang 공식 서버 그대로 |
   | **자바 · 네트워크** | 로비·생활·야생처럼 서버 여러 대를 주소 하나로 묶을 때(Velocity + Paper). 베드락 접속(Geyser)도 켤 수 있어요 |
   | **직접 받은 서버 파일(zip)** | 이미 가지고 있는 서버 파일로 만들 때 |
3. 이름을 정하고, 친구들이 **인터넷으로** 들어와야 하면 "인터넷에 공개하기"(네트워크는 "프록시만 공개")를 켜요. 같은 집·같은 와이파이에서만 할 거면 꺼 두세요.
4. 자바 서버는 **Minecraft 최종 사용자 사용권 계약(EULA)** 을 읽고 직접 **동의**해야 만들어져요(프로그램이 대신 동의하지 않아요).
5. **서버 만들기**를 누르면 공식 배포처에서 서버 파일(필요하면 자바 런타임까지)을 받아 준비해요.
6. 서버 화면에서 **시작**을 눌러요. Windows 방화벽 허용 창이 뜨면 **허용**을 눌러요.
7. 같은 와이파이의 친구는 개요 화면에 보이는 주소로 바로 들어올 수 있어요.

## 3. 인터넷으로 친구 초대하기

집 밖의 친구가 들어오려면 **공유기 포트포워딩**이 한 번 필요해요. 엔진은 공유기 설정을 직접 바꾸지 않아요.

1. **설정 → 네트워크 → 포트 묶음**을 확인해요(기본 `19132–19191`). 인터넷 공개 서버는 이 범위의 포트를 써요.
2. 공유기 관리 화면에서 이 범위를 **이 PC의 사설 IP**로 TCP·UDP 모두 포워딩해요(외부·내부 같은 번호). 방법은 공유기 제조사 설명서를 참고하세요.
3. 엔진에서 "공유기에 이 범위를 포워딩했어요"를 체크하고 저장해요.
4. 서버 화면의 외부 접속 진단으로 확인해요(이때 공인 IP를 알기 위해 Cloudflare에 한 번 요청해요).
5. 친구에게는 **IP 대신 도메인**을 알려 주는 걸 권해요. 집 IP는 바뀔 수 있고, 퍼블리셔로 배포하면 주소가 공개되니까요.

> 네트워크(Velocity)라면 공개되는 건 **프록시 하나뿐**이에요. 자바는 프록시 포트, 베드락은 그 **다음 번호**로 접속해요(예: 자바 19132, 베드락 19133). 로비·생활·야생 서버는 이 PC 안에서만 열려요.

## 4. 도트 퍼블리셔와 연결하기 (선택)

퍼블리셔에서 플러그인·설정 파일을 정하고 게시했다면, 서버마다 한 번 연결해 두세요.

1. 퍼블리셔에서 게시하고 **배포 주소**(`https://…/distribution.json`)를 복사해요.
2. 엔진의 서버 화면에서 **관리 → 배포 연결 → 배포 연결하기**를 눌러요.
3. 주소를 붙여 넣고 **불러오기** → 이 서버의 자리를 골라요(네트워크면 `proxy`·`lobby`·`life`·`wild`처럼 퍼블리셔의 서버 식별자와 같은 것).
4. **새 배포 확인**을 누르면 무엇이 바뀌는지 이름과 판으로 미리 보여요(업데이트 `LuckPerms 5.4 → 5.5`, 새로 넣음, 원래대로 맞춤, 치움). 처음 보는 다운로드 주소(예: `cdn.modrinth.com`, `github.com`)는 직접 허락해요.
5. 서버를 **정지**한 뒤 **적용**해요. 적용 전에 자동으로 백업하고, 받은 파일은 크기·해시를 모두 확인해요. 바뀌거나 빠진 파일은 지우지 않고 서버 옆 `manifest-removed` 폴더로 옮기고, 최근 5번 적용분만 남겨요.
6. 다시 **시작**해요. 이후 퍼블리셔에서 다시 게시하면 2~6번 중 "새 배포 확인 → 정지 → 적용 → 시작"만 하면 돼요.

## 5. 도트 제품군은 어떻게 함께 동작하나요?

```mermaid
flowchart LR
  P["도트 퍼블리셔<br/>모드·플러그인·설정·공지 정하기"] -->|"게시 (GitHub)"| D[("distribution.json<br/>+ 서버용·플레이어용 명세")]
  D -->|"배포 연결"| E["도트 서버 엔진<br/>(여기)"]
  D -->|"서버 목록 주소"| L["도트 런처<br/>(플레이어)"]
  E -->|"서버 구동"| S(("마인크래프트 서버"))
  L -->|"게임 실행 + 접속"| S
```

- **엔진**은 서버를 띄우고 관리해요. 혼자서도 완전해요.
- **퍼블리셔**는 "이 서버에는 이 플러그인·설정, 플레이어에게는 이 모드·설정"을 한 번에 정해 게시해요.
- **런처**는 플레이어 PC에서 그 서버에 맞는 모드·설정을 자동으로 맞추고 바로 접속시켜요.
- 세 프로그램은 공개 파일 형식([Doteuu Core](https://github.com/Doteuu-Graphics/Doteuu_Core))으로만 이어져서, 하나만 써도 되고 다른 도구와 섞어 써도 돼요.

## 6. 데이터는 어디에 저장되나요?
- 설치형: `%APPDATA%\DoteuuServerEngine` (서버·월드·백업·설정)
- 포터블: 압축을 푼 폴더 안 `data\` (폴더째 다른 PC로 옮길 수 있어요)
- 엔진을 지워도 서버·월드 데이터는 남아요. 서버를 지울 때는 서버 화면 **관리 → 서버 삭제**에서 월드 사본을 남길 수 있어요.

## 7. 도움말
- [Google Drive 백업 연동 준비](docs/guides/GOOGLE_DRIVE_SETUP.md)
- [GitHub 백업 연동 준비](docs/guides/GITHUB_APP_SETUP.md) (기능 준비 중)

---

## 개발자용: 소스에서 빌드하기

일반 사용에는 필요 없어요. 기능을 고치거나 기여하고 싶을 때만 보세요.

| 필요한 것 | 받는 곳 |
| --- | --- |
| Git | <https://git-scm.com> |
| Rust (stable) | <https://rustup.rs> |
| Visual Studio Build Tools — "C++를 사용한 데스크톱 개발" | <https://visualstudio.microsoft.com/visual-cpp-build-tools/> |
| Node.js 24 | <https://nodejs.org> |

```powershell
git clone https://github.com/Doteuu-Graphics/Doteuu_ServerEngine.git
cd Doteuu_ServerEngine
npm ci --prefix apps/web
npm ci --prefix apps/desktop
cd apps/desktop
npx tauri build          # → target/release/bundle/nsis/*-setup.exe
cd ../..
powershell -ExecutionPolicy Bypass -File scripts/package-portable.ps1   # → target/release/bundle/portable/
```

- 개발 실행: `cd apps/desktop && npx tauri dev`
- 테스트: `cargo test --workspace --exclude doteuu-server-engine`
- 시험할 때는 `DSE_DATA_DIR` 환경 변수로 임시 데이터 폴더를 지정해 실제 서버 데이터를 건드리지 마세요.
- 기술: Rust (tokio, axum) · Tauri 2 · Svelte 5 + TypeScript
- 릴리스: `v*` 태그를 올리면 GitHub Actions(`.github/workflows/release.yml`)가 설치 파일과 포터블 zip을 만들어 초안 릴리스에 올려요.

## Code signing policy

Windows 릴리스는 [SignPath Foundation](https://signpath.org)의 무료 오픈소스 서명으로 서명해요(신청 중). 서명 범위·승인자·개인정보 처리: [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md)

## 라이선스

[GNU GPL v3.0 only](LICENSE)에 **7조 추가 조항**([NOTICE](NOTICE))을 더해 배포해요.

- 이 코드를 고치거나 바탕으로 만든 프로그램을 배포하면 그 프로그램도 GPL-3.0으로 소스를 공개해야 해요.
- **"Powered by Dot. Server Engine & Dot. Core"** 문구를 프로그램의 정보 화면과 README에 그대로 남겨야 해요 (7조 b).
- 수정판은 다른 이름을 쓰고 Dot Server Engine의 수정판임을 밝혀야 하며, 공식 Doteuu 배포처럼 보이게 하면 안 돼요 (7조 c).
- "dot.", "Dot Server Engine", "Dot. Core", "Doteuu" 이름과 로고의 사용권은 주지 않아요 (7조 e).

Powered by Dot. Server Engine & Dot. Core

---

본 프로젝트는 Mojang Studios 또는 Microsoft와 관련이 없는 비공식 도구입니다. Minecraft는 Mojang Synergies AB의 상표입니다.
