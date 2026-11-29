<#
.SYNOPSIS
  도트 서버 엔진 포터블 zip을 만든다 (설치 없이 실행, 데이터는 exe 옆 data\ 폴더).

.DESCRIPTION
  미리 `npx tauri build`(apps/desktop)로 배포 빌드를 만든 뒤 실행한다.
  결과: target\release\bundle\portable\DoteuuServerEngine_<버전>_x64_portable.zip
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$conf = Get-Content (Join-Path $root 'apps\desktop\src-tauri\tauri.conf.json') -Raw | ConvertFrom-Json
$version = $conf.version
$exe = Join-Path $root 'target\release\doteuu-server-engine.exe'
if (-not (Test-Path $exe)) { throw "배포 빌드가 없습니다: $exe (apps/desktop에서 npx tauri build 먼저 실행)" }

$name = "DoteuuServerEngine_${version}_x64_portable"
$outDir = Join-Path $root 'target\release\bundle\portable'
$stage = Join-Path $outDir $name
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force $stage | Out-Null

Copy-Item $exe (Join-Path $stage 'DoteuuServerEngine.exe')
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $stage 'LICENSE.txt')
Copy-Item (Join-Path $root 'NOTICE') (Join-Path $stage 'NOTICE.txt')
# 이 파일이 exe 옆에 있으면 포터블 모드 (데이터를 exe 옆 data\ 에 저장)
[System.IO.File]::WriteAllBytes((Join-Path $stage 'portable'), [byte[]]@())

$readme = @"
도트 서버 엔진 $version (포터블)
================================

설치 없이 바로 실행하는 버전입니다.

실행
  DoteuuServerEngine.exe 를 실행하세요.

데이터 위치
  서버·설정·다운로드 파일은 이 폴더 안의 data\ 에 저장됩니다.
  폴더째 USB나 다른 PC로 옮겨도 그대로 쓸 수 있습니다.
  ('portable' 파일을 지우면 일반 설치형처럼 %APPDATA%\DoteuuServerEngine 을 씁니다.)

필요 조건
  Windows 10/11 64비트, Microsoft Edge WebView2 런타임 (Windows 11에는 기본 포함).

참고
  - 마인크래프트 서버 소프트웨어는 실행 중에 Mojang/Microsoft 공식 서버에서 직접 받으며,
    사용하려면 Minecraft EULA에 동의해야 합니다.
  - 서버를 처음 시작할 때 Windows 방화벽 허용 창이 뜨면 '허용'을 눌러 주세요.
  - 본 프로그램은 Mojang Studios 또는 Microsoft와 관련이 없는 비공식 도구입니다.
"@
# 메모장 호환을 위해 BOM 있는 UTF-8 + CRLF
[System.IO.File]::WriteAllText((Join-Path $stage 'README.txt'), ($readme -replace "`r?`n", "`r`n"), (New-Object System.Text.UTF8Encoding $true))

$zip = Join-Path $outDir "$name.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -CompressionLevel Optimal
$size = [math]::Round((Get-Item $zip).Length / 1MB, 2)
Write-Output "포터블 zip: $zip ($size MB)"
