# GitHub 백업 연동 준비 — GitHub App 등록

> 문서 종류: 가이드 · 최종 수정: 2026-11-27 · 관련: [M3 명세 §7](../specs/M3_BACKUP_CLOUD.md), [D-055](../decisions/DECISIONS.md)

도트 서버 엔진은 서버 백업을 **비공개 GitHub 저장소의 Release 파일**로 올린다(M3-5). 이 가이드는 한 번만 하는 준비 작업이다.
엔진에 넣는 값은 **Client ID 하나**뿐이며 이것은 비밀값이 아니다(Device Flow는 비밀값 없이 동작). Client secret과 개인 키는 만들지 않는다.

## 1. GitHub App 만들기

1. GitHub에 로그인 → 오른쪽 위 프로필 → **Settings** → 왼쪽 맨 아래 **Developer settings** → **GitHub Apps** → **New GitHub App**
2. 아래처럼 입력한다.

| 항목 | 값 |
| --- | --- |
| GitHub App name | `Doteuu Server Engine Backup` 등 (34자 이하, GitHub 전체에서 고유) |
| Homepage URL | 아무 본인 주소 (예: `https://github.com/<내 아이디>`) |
| Callback URL | **비워 둔다** (Device Flow는 쓰지 않음) |
| Expire user authorization tokens | **켠다** (기본값, 8시간 토큰 + 6개월 갱신 토큰) |
| Request user authorization (OAuth) during installation | 끈다 |
| **Enable Device Flow** | **켠다** (필수) |
| Webhook → Active | **끈다** (엔진은 웹훅을 받지 않는다) |
| Repository permissions → **Contents** | **Read and write** |
| Repository permissions → Metadata | Read-only (자동으로 정해짐) |
| 그 밖의 권한 | 모두 No access |
| Where can this GitHub App be installed? | **Only on this account** (나중에 다른 사람에게 배포할 때 Any account로 바꾼다) |

3. **Create GitHub App**을 누른다.
4. 만들어진 앱 페이지(General)에서 **Client ID**(`Iv23…`로 시작)를 확인한다. App ID(숫자)와 다르다.
   - "Generate a new client secret", "Generate a private key"는 **누르지 않는다**.

## 2. 백업용 비공개 저장소 만들기

1. GitHub에서 **New repository** → 이름 예: `dse-backups`
2. **Private** 선택
3. **Add a README file**을 켠다 (빈 저장소에는 Release를 만들 수 없다)

## 3. 앱을 그 저장소에만 설치하기

1. 앱 페이지 왼쪽 **Install App** → 본인 계정 옆 **Install**
2. **Only select repositories** → 2단계의 백업 저장소만 고른다 → **Install**

앱이 접근할 수 있는 곳은 이 저장소의 내용(Contents)뿐이다. OAuth App의 `repo` 권한처럼 모든 비공개 저장소에 쓰기 권한을 주지 않는다.

## 4. 엔진에 알려 줄 것

- **Client ID** (`Iv23…`) — 공개해도 되는 값이라 엔진 코드에 넣는다.
- 백업 저장소 이름(예: `<내 아이디>/dse-backups`)은 앱 화면에서 로그인할 때 고른다.

## 참고 (2026-11-27, GitHub 공식 문서 확인)

- 데스크톱 앱은 Device Flow를 쓴다. 기기 코드 요청과 토큰 교환에 Client secret이 필요 없다.
- GitHub App 사용자 토큰은 8시간 뒤 만료되고, 갱신 토큰은 6개월간 쓸 수 있다. Device Flow로 받은 토큰은 Client secret 없이 Client ID만으로 갱신한다. 갱신하면 이전 토큰과 갱신 토큰은 쓸 수 없게 된다(회전).
- 사용자 토큰은 "앱이 설치된 저장소 ∩ 사용자가 접근할 수 있는 저장소"에만 쓸 수 있다.
- Release 만들기·파일 삭제는 Contents 쓰기, 파일 내려받기는 Contents 읽기가 필요하다. 파일 올리기 권한은 표에 따로 없어 구현할 때 실제로 확인한다.
- Release 파일은 하나당 2GiB 미만, Release 하나에 1,000개까지, 전체 용량·대역폭 제한은 없다.
- 비공개 Release 파일은 `Accept: application/octet-stream`으로 받고, 200(바로 받기)과 302(다른 주소로 안내) 둘 다 처리해야 한다.
- 저장소가 비공개인지는 저장소 정보의 `private`(참/거짓)로 판단한다.
