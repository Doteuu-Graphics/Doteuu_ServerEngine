# Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org)

> Status: applied to the SignPath Foundation open source program. Releases are signed from the
> first release after approval; until then the installers are unsigned.
> (SignPath Foundation 무료 서명을 신청했어요. 승인된 뒤 릴리스부터 서명돼요.)

## What is signed

Only release files built by this repository's GitHub Actions workflow
([`.github/workflows/release.yml`](.github/workflows/release.yml)) from the tagged source:
the Windows installer and the portable executable. Every signing request is approved by hand.

## Team roles

- Committers and reviewers: [K-SeongWon](https://github.com/K-SeongWon)
- Approvers: [K-SeongWon](https://github.com/K-SeongWon)

All team members use multi-factor authentication for GitHub and SignPath.

## Privacy

This program will not transfer any information to other networked systems unless specifically
requested by the user or the person installing or operating it.

What it connects to, and when:
- **Official Minecraft / server software sources** (Mojang, Microsoft, PaperMC, Velocity,
  GeyserMC, Eclipse Adoptium for Java) — when the administrator creates or updates a server.
- **A distribution address the administrator connects** (`distribution.json`) and the hosts it
  lists — only when the administrator checks or applies it; new hosts need approval first.
- **Optional services the administrator turns on**, off by default: Google Drive backup (with
  the administrator's own Google client), Discord webhooks, player skin lookup (GeyserMC or
  mc-api.io; the player's XUID is sent to the chosen service, as the settings screen says).
- **Network check** — when a server is opened to the internet (or the administrator runs the check):
  one request to Cloudflare (1.1.1.1) to learn this PC's public IP. The router is not changed.
- **Remote access and the AI agent endpoint** are off by default and need authentication.

No analytics, telemetry or advertising. No data is sent to Doteuu.
