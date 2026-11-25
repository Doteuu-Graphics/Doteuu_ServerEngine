//! 베드락 전용 서버(BDS) 버전 조회·검증·설치 (ARCHITECTURE.md §8.1)

use std::{
    fs,
    io::{self, Read},
    path::Path,
};

use serde::{Deserialize, Serialize};

use crate::{CoreError, CoreResult, instance::Channel};

/// 공식 다운로드 링크 API (2026-11-19 응답 형식 확인)
/// `{"result":{"links":[{"downloadType":"serverBedrockWindows","downloadUrl":".../bedrock-server-1.26.66.1.zip"}, ...]}}`
pub const LINKS_URL: &str = "https://net-secondary.web.minecraft-services.net/api/v1.0/download/links";

/// BDS가 배포되는 플랫폼
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BedrockPlatform {
    Windows,
    Linux,
}

impl BedrockPlatform {
    /// 현재 OS·CPU에서 BDS를 실행할 수 있으면 해당 플랫폼 (x86_64 Windows/Linux만)
    pub fn current() -> Option<Self> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") => Some(Self::Windows),
            ("linux", "x86_64") => Some(Self::Linux),
            _ => None,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Windows => "win",
            Self::Linux => "linux",
        }
    }

    /// 서버 실행 파일 이름
    pub fn executable(self) -> &'static str {
        match self {
            Self::Windows => "bedrock_server.exe",
            Self::Linux => "bedrock_server",
        }
    }

    fn download_type(self, channel: Channel) -> &'static str {
        match (self, channel) {
            (Self::Windows, Channel::Release) => "serverBedrockWindows",
            (Self::Linux, Channel::Release) => "serverBedrockLinux",
            (Self::Windows, Channel::Preview) => "serverBedrockPreviewWindows",
            (Self::Linux, Channel::Preview) => "serverBedrockPreviewLinux",
        }
    }
}

/// 내려받을 수 있는 BDS 릴리스
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BedrockRelease {
    pub version: String,
    pub url: String,
    pub channel: Channel,
    pub platform: BedrockPlatform,
}

impl BedrockRelease {
    /// 특정 버전의 공식 다운로드 주소. 최신 버전 조회가 돌려주는 주소와 같은 규칙이다
    /// (`https://www.minecraft.net/bedrockdedicatedserver/bin-win/bedrock-server-<버전>.zip`).
    /// 백업을 같은 버전으로 복원할 때 쓴다.
    pub fn official(version: &str, channel: Channel, platform: BedrockPlatform) -> CoreResult<Self> {
        if !is_valid_version(version) {
            return Err(CoreError::InvalidInput(format!("invalid version: {version}")));
        }
        let folder = match (platform, channel) {
            (BedrockPlatform::Windows, Channel::Release) => "bin-win",
            (BedrockPlatform::Linux, Channel::Release) => "bin-linux",
            (BedrockPlatform::Windows, Channel::Preview) => "bin-win-preview",
            (BedrockPlatform::Linux, Channel::Preview) => "bin-linux-preview",
        };
        Ok(Self {
            version: version.to_owned(),
            url: format!("https://www.minecraft.net/bedrockdedicatedserver/{folder}/bedrock-server-{version}.zip"),
            channel,
            platform,
        })
    }

    /// 다운로드 캐시 파일 이름
    pub fn cache_file_name(&self) -> String {
        let preview = if self.channel == Channel::Preview { "-preview" } else { "" };
        format!("bedrock-server-{}{preview}-{}.zip", self.platform.slug(), self.version)
    }
}

#[derive(Deserialize)]
struct LinksResponse {
    result: LinksResult,
}

#[derive(Deserialize)]
struct LinksResult {
    links: Vec<Link>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Link {
    download_type: String,
    download_url: String,
}

/// 최신 버전 조회
pub async fn resolve_latest(
    client: &reqwest::Client,
    channel: Channel,
    platform: BedrockPlatform,
) -> CoreResult<BedrockRelease> {
    let body = client
        .get(LINKS_URL)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| CoreError::Network(format!("bedrock version lookup failed: {e}")))?
        .text()
        .await
        .map_err(|e| CoreError::Network(format!("bedrock version lookup failed: {e}")))?;
    parse_links(&body, channel, platform)
}

/// 링크 API 응답 해석 (네트워크와 분리해 테스트)
pub fn parse_links(
    body: &str,
    channel: Channel,
    platform: BedrockPlatform,
) -> CoreResult<BedrockRelease> {
    let parsed: LinksResponse = serde_json::from_str(body)
        .map_err(|e| CoreError::Network(format!("unexpected download links response: {e}")))?;
    let wanted = platform.download_type(channel);
    let link = parsed
        .result
        .links
        .into_iter()
        .find(|l| l.download_type == wanted)
        .ok_or_else(|| CoreError::Network(format!("no {wanted} link in download links response")))?;
    if !link.download_url.starts_with("https://") {
        return Err(CoreError::Network("download link is not https".into()));
    }
    let version = version_from_url(&link.download_url).ok_or_else(|| {
        CoreError::Network(format!("cannot read version from {}", link.download_url))
    })?;
    Ok(BedrockRelease {
        version,
        url: link.download_url,
        channel,
        platform,
    })
}

/// `.../bedrock-server-1.26.66.1.zip` → `1.26.66.1`
fn version_from_url(url: &str) -> Option<String> {
    version_from_file_name(url.rsplit('/').next()?)
}

/// `bedrock-server-1.26.66.1.zip` → `1.26.66.1` (브라우저가 붙이는 ` (1)` 같은 꼬리는 허용하지 않음)
pub fn version_from_file_name(file: &str) -> Option<String> {
    let file = file.rsplit(['/', '\\']).next()?;
    let version = file.strip_prefix("bedrock-server-")?.strip_suffix(".zip")?;
    is_valid_version(version).then(|| version.to_owned())
}

/// 숫자와 점으로 된 버전 (`1.26.66.1`)
pub fn is_valid_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 32
        && v.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// zip이 열리고 필수 파일(실행 파일, server.properties)이 있는지
pub fn verify_zip(path: &Path, platform: BedrockPlatform) -> CoreResult<()> {
    let file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| invalid_zip(path, e))?;
    for required in [platform.executable(), "server.properties"] {
        // 이름 확인뿐 아니라 실제로 읽어 CRC까지 검사
        let mut entry = archive
            .by_name(required)
            .map_err(|_| invalid_zip(path, format!("missing {required}")))?;
        io::copy(&mut entry, &mut io::sink()).map_err(|e| invalid_zip(path, e))?;
    }
    Ok(())
}

/// zip 압축 해제. 경로 조작(zip slip) 항목은 거부한다. 반환: 파일 수
pub fn extract_zip(zip_path: &Path, dest: &Path) -> CoreResult<usize> {
    let file = fs::File::open(zip_path).map_err(|e| CoreError::io(zip_path, e))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| invalid_zip(zip_path, e))?;
    fs::create_dir_all(dest).map_err(|e| CoreError::io(dest, e))?;
    let mut files = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| invalid_zip(zip_path, e))?;
        let Some(relative) = entry.enclosed_name() else {
            return Err(invalid_zip(zip_path, format!("unsafe path {:?}", entry.name())));
        };
        let out_path = dest.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| CoreError::io(&out_path, e))?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        let mut out = fs::File::create(&out_path).map_err(|e| CoreError::io(&out_path, e))?;
        io::copy(&mut entry, &mut out).map_err(|e| CoreError::io(&out_path, e))?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
        }
        files += 1;
    }
    Ok(files)
}

/// Linux BDS 실행 파일에 실행 권한 부여 (zip에 권한 정보가 없을 때 대비)
pub fn ensure_executable(server_dir: &Path, platform: BedrockPlatform) -> CoreResult<()> {
    let exe = server_dir.join(platform.executable());
    if !exe.is_file() {
        return Err(CoreError::InvalidFile {
            path: exe,
            message: "server executable missing after install".into(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))
            .map_err(|e| CoreError::io(&exe, e))?;
    }
    Ok(())
}

/// 파일 앞부분이 zip 서명인지 (캐시 파일 빠른 점검용)
pub fn looks_like_zip(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && magic == *b"PK\x03\x04"
}

fn invalid_zip(path: &Path, e: impl std::fmt::Display) -> CoreError {
    CoreError::InvalidFile {
        path: path.to_owned(),
        message: format!("invalid server archive: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const LINKS: &str = r#"{"result":{"links":[
        {"downloadType":"serverBedrockWindows","downloadUrl":"https://www.minecraft.net/bedrockdedicatedserver/bin-win/bedrock-server-1.26.66.1.zip"},
        {"downloadType":"serverBedrockLinux","downloadUrl":"https://www.minecraft.net/bedrockdedicatedserver/bin-linux/bedrock-server-1.26.66.1.zip"},
        {"downloadType":"serverBedrockPreviewWindows","downloadUrl":"https://www.minecraft.net/bedrockdedicatedserver/bin-win-preview/bedrock-server-1.26.70.26.zip"},
        {"downloadType":"serverJar","downloadUrl":"https://piston-data.mojang.com/v1/objects/x/server.jar"}]}}"#;

    #[test]
    fn parses_release_and_preview() {
        let r = parse_links(LINKS, Channel::Release, BedrockPlatform::Windows).unwrap();
        assert_eq!(r.version, "1.26.66.1");
        assert!(r.url.ends_with("bin-win/bedrock-server-1.26.66.1.zip"));
        assert_eq!(r.cache_file_name(), "bedrock-server-win-1.26.66.1.zip");

        let p = parse_links(LINKS, Channel::Preview, BedrockPlatform::Windows).unwrap();
        assert_eq!(p.version, "1.26.70.26");
        assert_eq!(p.cache_file_name(), "bedrock-server-win-preview-1.26.70.26.zip");

        // 같은 버전을 다시 받을 때 만드는 주소는 조회 결과와 같다
        let again = BedrockRelease::official("1.26.66.1", Channel::Release, BedrockPlatform::Windows).unwrap();
        assert_eq!(again.url, r.url);
        let again = BedrockRelease::official("1.26.70.26", Channel::Preview, BedrockPlatform::Windows).unwrap();
        assert_eq!(again.url, p.url);
        assert!(BedrockRelease::official("../x", Channel::Release, BedrockPlatform::Windows).is_err());

        assert!(parse_links(LINKS, Channel::Preview, BedrockPlatform::Linux).is_err());
        assert!(parse_links("{}", Channel::Release, BedrockPlatform::Linux).is_err());
    }

    #[test]
    fn version_parsing() {
        assert_eq!(version_from_url("https://x/bedrock-server-1.2.3.zip").as_deref(), Some("1.2.3"));
        assert_eq!(version_from_url("https://x/bedrock-server-1..3.zip"), None);
        assert_eq!(version_from_url("https://x/bedrock-server-../a.zip"), None);
        assert_eq!(version_from_url("https://x/server.jar"), None);
        assert_eq!(version_from_file_name(r"C:\Down\bedrock-server-1.26.66.1.zip").as_deref(), Some("1.26.66.1"));
        assert_eq!(version_from_file_name("bedrock-server-1.26.66.1 (1).zip"), None);
    }

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn verify_and_extract() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("bds.zip");
        make_zip(
            &zip_path,
            &[
                ("bedrock_server.exe", b"MZ"),
                ("server.properties", b"server-port=19132\n"),
                ("behavior_packs/vanilla/manifest.json", b"{}"),
            ],
        );
        assert!(looks_like_zip(&zip_path));
        verify_zip(&zip_path, BedrockPlatform::Windows).unwrap();
        assert!(verify_zip(&zip_path, BedrockPlatform::Linux).is_err());

        let out = dir.path().join("server");
        assert_eq!(extract_zip(&zip_path, &out).unwrap(), 3);
        assert!(out.join("behavior_packs/vanilla/manifest.json").is_file());
        ensure_executable(&out, BedrockPlatform::Windows).unwrap();
    }

    #[test]
    fn rejects_zip_slip() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("evil.zip");
        make_zip(&zip_path, &[("../evil.txt", b"x")]);
        assert!(extract_zip(&zip_path, &dir.path().join("out")).is_err());
        assert!(!dir.path().join("evil.txt").exists());
    }

    #[test]
    fn not_a_zip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.zip");
        fs::write(&p, b"<html>").unwrap();
        assert!(!looks_like_zip(&p));
        assert!(verify_zip(&p, BedrockPlatform::Windows).is_err());
    }
}
