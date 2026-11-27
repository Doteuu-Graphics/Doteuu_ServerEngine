# 도트 서버 엔진 (Doteuu Server Engine)

마인크래프트 서버를 **설치 · 구동 · 관리 · 모니터링 · 백업 · 복원**까지 한 곳에서 처리하는 초경량 다기능 서버 구동기.

- 바닐라 베드락 / 자바 서버를 공식 출처에서 자동으로 받아 즉시 구동
- Paper, Spigot 등 서드파티 서버 파일 직접 구동
- 데스크톱 GUI와 같은 UI를 LAN / Tailscale의 다른 기기 브라우저에서 사용
- 내장 MCP 서버로 Claude Code 같은 AI 에이전트가 (같은 PC · LAN · Tailscale에서) 서버를 관리
- Windows → macOS · Linux · Headless Linux → Android · iOS 로 확장 예정

> 현재 상태: 개발 중 (Windows · 베드락 서버 관리 기능 구현 중, 아직 출시 전)

## 안내

- [Google Drive 백업 연동 준비](docs/guides/GOOGLE_DRIVE_SETUP.md)
- [GitHub 백업 연동 준비](docs/guides/GITHUB_APP_SETUP.md) (기능 준비 중)

## 기술 스택

Rust (tokio, axum) · Tauri 2 · Svelte 5 + TypeScript

---

본 프로젝트는 Mojang Studios 또는 Microsoft와 관련이 없는 비공식 도구입니다. Minecraft는 Mojang Synergies AB의 상표입니다.
