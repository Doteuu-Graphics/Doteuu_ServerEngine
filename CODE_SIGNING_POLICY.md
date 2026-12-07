# Code signing policy

> Status: **releases are not code-signed yet.** Our application to the SignPath Foundation open
> source program was not accepted (2026-11-30), and another signing method is being chosen. Until
> then Windows may show a SmartScreen warning. Every release lists the SHA-256 hash of each file
> in `SHA256SUMS.txt`, and the built-in updater installs a file only when its hash matches.
> (아직 코드 서명이 없어요. SignPath Foundation 무료 서명은 받지 못해 다른 방법을 고르는 중이에요.
> 릴리스마다 `SHA256SUMS.txt`에 파일별 SHA-256이 있고, 앱 안 업데이트는 해시가 맞을 때만 설치해요.)

## What is signed

Only release files built by this repository's GitHub Actions workflow
([`.github/workflows/release.yml`](.github/workflows/release.yml)) from the tagged source:
the Windows installer and the portable executable. Once signing is set up, every signing request
is approved by hand.

## Team roles

- Committers and reviewers: [K-SeongWon](https://github.com/K-SeongWon)
- Approvers: [K-SeongWon](https://github.com/K-SeongWon)

All team members use multi-factor authentication for GitHub.

## Privacy

This program will not transfer any information to other networked systems unless specifically
requested by the user or the person installing or operating it.

What it connects to, and when:
- **Official Minecraft / server software sources** (Mojang, Microsoft, PaperMC, Velocity,
  GeyserMC, Fabric, NeoForged, Minecraft Forge, Eclipse Adoptium for Java, MariaDB for the shared
  database) — when the administrator creates, updates or restores a server or installs the database.
- **Modrinth and Hangar** — searching plugins and mods and downloading the version the
  administrator picks.
- **A distribution address the administrator connects** (`distribution.json`) and the hosts it
  lists — only when the administrator checks or applies it; new hosts need approval first.
- **Optional services the administrator turns on**, off by default: Google Drive backup (with
  the administrator's own Google client), Discord webhooks, player skin lookup (GeyserMC or
  mc-api.io; the player's XUID is sent to the chosen service, as the settings screen says).
- **Network check** — when a server is opened to the internet (or the administrator runs the check):
  one request to Cloudflare (1.1.1.1) to learn this PC's public IP. The router is not changed.
- **Remote access and the AI agent endpoint** are off by default and need authentication.
- **GitHub releases of this program** — checking for a new version every 12 hours
  while it runs (can be turned off in the update window), and downloading it when the user
  chooses to install.

No analytics, telemetry or advertising. No data is sent to Doteuu.
