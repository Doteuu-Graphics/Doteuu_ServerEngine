//! 자바 서버 설치 (M6 명세 §2–3): Mojang 공식 서버, PaperMC fill API(Paper·Velocity), Adoptium Temurin JRE
//!
//! 받은 파일은 모두 공식 API가 알려 준 해시(sha1·sha256)와 크기로 검사한 뒤에만 쓴다.
//! 응답의 다운로드 주소도 공식 호스트인지 확인한다 (응답이 조작돼도 다른 곳에서 받지 않게).

use std::{
    cmp::Ordering,
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use serde::Serialize;
use serde_json::Value;

use crate::{CoreError, CoreResult, instance::JavaSoftware, util::write_atomic};

const MOJANG_MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const FILL_API: &str = "https://fill.papermc.io/v3/projects";
const ADOPTIUM_API: &str = "https://api.adoptium.net/v3/assets/latest";
/// 설치가 끝난 런타임 폴더에만 있는 표시 파일
pub const RUNTIME_MARKER: &str = "dse-runtime.json";
/// 버전 문자열 최대 길이 (파일 이름에 쓰인다)
const MAX_VERSION_LEN: usize = 64;

/// 받은 파일을 검사할 해시
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "algorithm", content = "value", rename_all = "lowercase")]
pub enum FileHash {
    Sha1(String),
    Sha256(String),
}

/// 설치할 서버 jar
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaRelease {
    pub software: JavaSoftware,
    /// 마인크래프트 버전 (Velocity는 Velocity 버전)
    pub version: String,
    /// Paper·Velocity 빌드 번호
    pub build: Option<String>,
    #[serde(skip)]
    pub url: String,
    #[serde(skip)]
    pub hash: FileHash,
    pub size: Option<u64>,
    /// 필요한 자바 메이저 버전
    pub java_major: u32,
    /// 권장 JVM 플래그 (Paper)
    #[serde(skip)]
    pub flags: Vec<String>,
    /// 모드 서버(Fabric)가 함께 쓰는 바닐라 서버 jar. 이때 `url`·`hash`는 로더 설치 파일이다.
    #[serde(skip)]
    pub vanilla: Option<Box<JavaRelease>>,
}

impl JavaRelease {
    /// 다운로드 캐시의 파일 이름 (`downloads/java/` 아래)
    pub fn cache_file_name(&self) -> String {
        cache_file_name(self.software, &self.version, self.build.as_deref())
    }

    /// 화면·작업 상세에 보이는 이름 (예: `paper 26.3 #263`, `fabric 26.3 (0.20.1)`)
    pub fn label(&self) -> String {
        match &self.build {
            Some(b) if self.software.is_mod_server() => format!("{} {} ({b})", self.software.as_str(), self.version),
            Some(b) => format!("{} {} #{b}", self.software.as_str(), self.version),
            None => format!("{} {}", self.software.as_str(), self.version),
        }
    }
}

/// 설치할 자바 런타임 (Temurin JRE)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JrePackage {
    pub major: u32,
    pub version: String,
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

impl JrePackage {
    fn is_zip(&self) -> bool {
        self.name.ends_with(".zip")
    }
}

/// 버전 문자열이 파일 이름에 써도 안전한지
pub fn is_valid_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= MAX_VERSION_LEN
        && !v.starts_with('.')
        && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

/// 정식 버전인지 (`26.3`, `4.3.1`). `-rc`, `-pre`, `-SNAPSHOT`은 아니다.
pub fn is_stable_version(v: &str) -> bool {
    !v.is_empty() && v.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// 숫자 부분끼리 비교 (`1.21.10` > `1.21.9`)
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let parts = |s: &str| -> Vec<u64> { s.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    parts(a).cmp(&parts(b))
}

pub(crate) fn bad_response(what: &str) -> CoreError {
    CoreError::Network(format!("unexpected response from {what}"))
}

/// 공식 호스트의 https 주소인지
pub(crate) fn is_official_url(url: &str, hosts: &[&str]) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    hosts
        .iter()
        .any(|h| host == *h || (h.starts_with('.') && host.ends_with(h)))
}

async fn get_ok(client: &reqwest::Client, url: &str, what: &str) -> CoreResult<reqwest::Response> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| CoreError::Network(format!("cannot reach {what}: {e}")))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(CoreError::InvalidInput(format!("{what}: not found")));
    }
    resp.error_for_status().map_err(|e| CoreError::Network(format!("{what}: {e}")))
}

pub(crate) async fn get_json(client: &reqwest::Client, url: &str, what: &str) -> CoreResult<Value> {
    get_ok(client, url, what).await?.json().await.map_err(|_| bad_response(what))
}

pub(crate) async fn get_text(client: &reqwest::Client, url: &str, what: &str) -> CoreResult<String> {
    get_ok(client, url, what).await?.text().await.map_err(|_| bad_response(what))
}

// ---------- Mojang (바닐라) ----------

/// 버전 목록에서 (버전, 버전 JSON 주소)를 찾는다. `version`이 없으면 최신 정식 버전.
pub fn parse_mojang_manifest(json: &Value, version: Option<&str>) -> CoreResult<(String, String)> {
    let what = "Mojang version list";
    let wanted = match version {
        Some(v) => v.to_owned(),
        None => json["latest"]["release"].as_str().ok_or_else(|| bad_response(what))?.to_owned(),
    };
    let entry = json["versions"]
        .as_array()
        .ok_or_else(|| bad_response(what))?
        .iter()
        .find(|v| v["id"].as_str() == Some(wanted.as_str()))
        .ok_or_else(|| CoreError::InvalidInput(format!("unknown Minecraft version: {wanted}")))?;
    let url = entry["url"].as_str().ok_or_else(|| bad_response(what))?;
    if !is_official_url(url, &[".mojang.com"]) {
        return Err(bad_response(what));
    }
    Ok((wanted, url.to_owned()))
}

/// 버전 JSON에서 서버 jar
pub fn parse_mojang_version(json: &Value, version: &str) -> CoreResult<JavaRelease> {
    let what = "Mojang version info";
    let server = &json["downloads"]["server"];
    let url = server["url"].as_str().ok_or_else(|| {
        CoreError::InvalidInput(format!("Minecraft {version} has no official server download"))
    })?;
    let sha1 = server["sha1"].as_str().filter(|h| is_hex(h, 40)).ok_or_else(|| bad_response(what))?;
    if !is_official_url(url, &[".mojang.com"]) {
        return Err(bad_response(what));
    }
    // 아주 오래된 버전은 javaVersion이 없다 — 그 버전들은 자바 8이면 된다
    let major = json["javaVersion"]["majorVersion"].as_u64().unwrap_or(8) as u32;
    Ok(JavaRelease {
        software: JavaSoftware::Vanilla,
        version: version.to_owned(),
        build: None,
        url: url.to_owned(),
        hash: FileHash::Sha1(sha1.to_ascii_lowercase()),
        size: server["size"].as_u64(),
        java_major: major,
        flags: Vec::new(),
        vanilla: None,
    })
}

// ---------- PaperMC fill (Paper·Velocity) ----------

/// 프로젝트의 모든 버전 (`versions`는 묶음별 목록)
pub fn parse_fill_versions(json: &Value) -> CoreResult<Vec<String>> {
    let groups = json["versions"].as_object().ok_or_else(|| bad_response("PaperMC"))?;
    Ok(groups
        .values()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect())
}

/// 가장 높은 정식 버전
pub fn latest_stable(versions: &[String]) -> Option<String> {
    versions
        .iter()
        .filter(|v| is_stable_version(v))
        .max_by(|a, b| compare_versions(a, b))
        .cloned()
}

/// 버전 정보에서 (자바 최소 메이저, 권장 플래그)
pub fn parse_fill_version(json: &Value) -> CoreResult<(u32, Vec<String>)> {
    let java = &json["version"]["java"];
    let major = java["version"]["minimum"].as_u64().ok_or_else(|| bad_response("PaperMC"))? as u32;
    let flags = java["flags"]["recommended"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                // 플래그만 받는다 (응답이 이상해도 임의 인자·jar를 끼워 넣지 못하게)
                .filter(|f| f.starts_with("-XX:") && !f.contains(char::is_whitespace))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok((major, flags))
}

/// 빌드 목록에서 가장 최근 STABLE 빌드의 (빌드 번호, 주소, sha256, 크기)
pub fn parse_fill_builds(json: &Value) -> CoreResult<Option<(String, String, String, Option<u64>)>> {
    let what = "PaperMC builds";
    let builds = json.as_array().ok_or_else(|| bad_response(what))?;
    let Some(best) = builds
        .iter()
        .filter(|b| b["channel"].as_str() == Some("STABLE"))
        .max_by_key(|b| b["id"].as_u64().unwrap_or(0))
    else {
        return Ok(None);
    };
    parse_fill_build(best).map(Some)
}

/// 빌드 하나의 (빌드 번호, 주소, sha256, 크기)
pub fn parse_fill_build(build: &Value) -> CoreResult<(String, String, String, Option<u64>)> {
    let what = "PaperMC build";
    let id = build["id"].as_u64().ok_or_else(|| bad_response(what))?;
    let file = &build["downloads"]["server:default"];
    let url = file["url"].as_str().ok_or_else(|| bad_response(what))?;
    let sha256 = file["checksums"]["sha256"]
        .as_str()
        .filter(|h| is_hex(h, 64))
        .ok_or_else(|| bad_response(what))?;
    if !is_official_url(url, &[".papermc.io"]) {
        return Err(bad_response(what));
    }
    Ok((id.to_string(), url.to_owned(), sha256.to_ascii_lowercase(), file["size"].as_u64()))
}

/// 정해진 버전(과 빌드)의 서버 jar (복원·되돌리기용, 네트워크). 빌드가 없으면 그 버전의 최신 STABLE 빌드.
pub async fn resolve_exact(
    client: &reqwest::Client,
    software: JavaSoftware,
    version: &str,
    build: Option<&str>,
) -> CoreResult<JavaRelease> {
    if software.is_mod_server() {
        return super::mod_loader::resolve(client, software, Some(version), build).await;
    }
    let Some(build) = build.filter(|_| software != JavaSoftware::Vanilla) else {
        return resolve(client, software, Some(version)).await;
    };
    if !is_valid_version(version) || !build.bytes().all(|b| b.is_ascii_digit()) || build.is_empty() || build.len() > 9 {
        return Err(CoreError::InvalidInput(format!("invalid version: {version} #{build}")));
    }
    let project = software.as_str();
    let vbase = format!("{FILL_API}/{project}/versions/{version}");
    let (major, flags) = parse_fill_version(&get_json(client, &vbase, "PaperMC").await?)?;
    let info = get_json(client, &format!("{vbase}/builds/{build}"), "PaperMC build").await?;
    let (build, url, sha256, size) = parse_fill_build(&info)?;
    Ok(JavaRelease {
        software,
        version: version.to_owned(),
        build: Some(build),
        url,
        hash: FileHash::Sha256(sha256),
        size,
        java_major: major,
        flags: if software == JavaSoftware::Paper { flags } else { Vec::new() },
        vanilla: None,
    })
}

/// 고를 수 있는 정식 버전, 최신부터 (네트워크). 바닐라는 Mojang 목록, Paper·Velocity는 PaperMC.
pub async fn stable_versions(client: &reqwest::Client, software: JavaSoftware, limit: usize) -> CoreResult<Vec<String>> {
    if software.is_mod_server() {
        return super::mod_loader::game_versions(client, software, limit).await;
    }
    let mut versions = if software == JavaSoftware::Vanilla {
        let json = get_json(client, MOJANG_MANIFEST, "Mojang version list").await?;
        json["versions"]
            .as_array()
            .ok_or_else(|| bad_response("Mojang version list"))?
            .iter()
            .filter(|v| v["type"].as_str() == Some("release"))
            .filter_map(|v| v["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    } else {
        let json = get_json(client, &format!("{FILL_API}/{}", software.as_str()), "PaperMC").await?;
        parse_fill_versions(&json)?
    };
    versions.retain(|v| is_stable_version(v));
    versions.sort_by(|a, b| compare_versions(b, a));
    versions.dedup();
    versions.truncate(limit);
    Ok(versions)
}

/// 다운로드 캐시의 jar 이름 (`downloads/java/` 아래). 모드 서버는 로더 설치 파일.
pub fn cache_file_name(software: JavaSoftware, version: &str, build: Option<&str>) -> String {
    match build {
        Some(b) if software.is_mod_server() => format!("{}-{version}-{b}-installer.jar", software.as_str()),
        Some(b) => format!("{}-{version}-{b}.jar", software.as_str()),
        None => format!("{}-{version}.jar", software.as_str()),
    }
}

/// 설치할 서버 jar를 정한다 (네트워크). `version`이 없으면 최신 정식 버전. 모드 서버는 권하는 로더 판.
pub async fn resolve(
    client: &reqwest::Client,
    software: JavaSoftware,
    version: Option<&str>,
) -> CoreResult<JavaRelease> {
    if let Some(v) = version
        && !is_valid_version(v)
    {
        return Err(CoreError::InvalidInput(format!("invalid version: {v}")));
    }
    match software {
        JavaSoftware::Vanilla => resolve_vanilla(client, version).await,
        JavaSoftware::Fabric | JavaSoftware::NeoForge | JavaSoftware::Forge => {
            super::mod_loader::resolve(client, software, version, None).await
        }
        JavaSoftware::Paper | JavaSoftware::Velocity => {
            let project = software.as_str();
            let base = format!("{FILL_API}/{project}");
            let versions = parse_fill_versions(&get_json(client, &base, "PaperMC").await?)?;
            let version = match version {
                Some(v) if versions.iter().any(|x| x == v) => v.to_owned(),
                Some(v) => {
                    return Err(CoreError::InvalidInput(format!("{project} has no version {v}")));
                }
                None => latest_stable(&versions)
                    .ok_or_else(|| CoreError::InvalidInput(format!("{project} has no stable version")))?,
            };
            let vbase = format!("{base}/versions/{version}");
            let (major, flags) = parse_fill_version(&get_json(client, &vbase, "PaperMC").await?)?;
            let builds = get_json(client, &format!("{vbase}/builds"), "PaperMC builds").await?;
            let (build, url, sha256, size) = parse_fill_builds(&builds)?.ok_or_else(|| {
                CoreError::InvalidInput(format!("{project} {version} has no stable build yet"))
            })?;
            Ok(JavaRelease {
                software,
                version,
                build: Some(build),
                url,
                hash: FileHash::Sha256(sha256),
                size,
                java_major: major,
                flags: if software == JavaSoftware::Paper { flags } else { Vec::new() },
                vanilla: None,
            })
        }
    }
}

/// 바닐라 서버 jar (네트워크). `version`이 없으면 최신 정식 버전.
pub(crate) async fn resolve_vanilla(client: &reqwest::Client, version: Option<&str>) -> CoreResult<JavaRelease> {
    let list = get_json(client, MOJANG_MANIFEST, "Mojang version list").await?;
    let (version, url) = parse_mojang_manifest(&list, version)?;
    let info = get_json(client, &url, "Mojang version info").await?;
    parse_mojang_version(&info, &version)
}

// ---------- Adoptium (Temurin JRE) ----------

/// Adoptium의 (os, arch) 이름. 지원하지 않는 플랫폼이면 없음.
pub fn jre_platform() -> Option<(&'static str, &'static str)> {
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "linux" => "linux",
        "macos" => "mac",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "aarch64",
        _ => return None,
    };
    Some((os, arch))
}

/// 최신 JRE 목록 응답에서 설치 파일
pub fn parse_adoptium(json: &Value, major: u32) -> CoreResult<JrePackage> {
    let what = "Adoptium";
    let first = json.as_array().and_then(|a| a.first()).ok_or_else(|| {
        CoreError::Unsupported(format!("no Java {major} runtime is available for this device"))
    })?;
    let pkg = &first["binary"]["package"];
    let name = pkg["name"].as_str().ok_or_else(|| bad_response(what))?;
    let url = pkg["link"].as_str().ok_or_else(|| bad_response(what))?;
    let sha256 = pkg["checksum"].as_str().filter(|h| is_hex(h, 64)).ok_or_else(|| bad_response(what))?;
    let size = pkg["size"].as_u64().ok_or_else(|| bad_response(what))?;
    let safe_name = !name.contains(['/', '\\']) && !name.starts_with('.') && (name.ends_with(".zip") || name.ends_with(".tar.gz"));
    if !safe_name || !is_official_url(url, &["github.com"]) || !url.starts_with("https://github.com/adoptium/") {
        return Err(bad_response(what));
    }
    // release_name(`jdk-25.0.5.1+2`)이 사람이 읽기 좋다. semver는 `25.0.5+100000002.0.LTS`처럼 나온다.
    let version = first["release_name"]
        .as_str()
        .map(|r| r.trim_start_matches("jdk-").trim_end_matches("-jre").to_owned())
        .or_else(|| first["version"]["semver"].as_str().map(str::to_owned))
        .unwrap_or_default();
    Ok(JrePackage {
        major,
        version,
        name: name.to_owned(),
        url: url.to_owned(),
        sha256: sha256.to_ascii_lowercase(),
        size,
    })
}

/// 이 기기에 맞는 최신 JRE (네트워크)
pub async fn resolve_jre(client: &reqwest::Client, major: u32) -> CoreResult<JrePackage> {
    let (os, arch) = jre_platform().ok_or_else(|| {
        CoreError::Unsupported("Java runtime cannot be installed automatically on this device".into())
    })?;
    let url = format!("{ADOPTIUM_API}/{major}/hotspot?architecture={arch}&image_type=jre&os={os}&vendor=eclipse");
    parse_adoptium(&get_json(client, &url, "Adoptium").await?, major)
}

/// `runtimes/java/<major>`
pub fn java_home(runtimes_dir: &Path, major: u32) -> PathBuf {
    runtimes_dir.join(major.to_string())
}

/// 런타임 폴더의 java 실행 파일 (macOS는 `Contents/Home` 아래)
pub fn java_executable(home: &Path) -> PathBuf {
    let exe = if cfg!(windows) { "java.exe" } else { "java" };
    let mac_home = home.join("Contents").join("Home");
    if mac_home.is_dir() {
        mac_home.join("bin").join(exe)
    } else {
        home.join("bin").join(exe)
    }
}

/// 설치를 끝낸 런타임인지
pub fn runtime_installed(home: &Path) -> bool {
    home.join(RUNTIME_MARKER).is_file() && java_executable(home).is_file()
}

/// 받은 JRE 압축 파일을 `runtimes/java/<major>`에 설치한다 (블로킹).
/// 임시 폴더에 풀고 실행 파일을 확인한 뒤 표시 파일을 쓰고 이름을 바꾼다.
pub fn install_jre(archive: &Path, pkg: &JrePackage, runtimes_dir: &Path) -> CoreResult<PathBuf> {
    let home = java_home(runtimes_dir, pkg.major);
    if runtime_installed(&home) {
        return Ok(home);
    }
    fs::create_dir_all(runtimes_dir).map_err(|e| CoreError::io(runtimes_dir, e))?;
    let staging = runtimes_dir.join(format!(".staging-{}", pkg.major));
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| CoreError::io(&staging, e))?;
    }
    let result = (|| {
        if pkg.is_zip() {
            extract_zip_stripped(archive, &staging)?;
        } else {
            extract_tar_gz_stripped(archive, &staging)?;
        }
        let exe = java_executable(&staging);
        if !exe.is_file() {
            return Err(CoreError::InvalidFile {
                path: archive.to_owned(),
                message: "Java runtime archive has no java executable".into(),
            });
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).map_err(|e| CoreError::io(&exe, e))?;
        }
        let marker = serde_json::json!({ "major": pkg.major, "version": pkg.version, "sha256": pkg.sha256 });
        let path = staging.join(RUNTIME_MARKER);
        write_atomic(&path, marker.to_string().as_bytes()).map_err(|e| CoreError::io(&path, e))?;
        if home.exists() {
            // 표시 파일이 없는 폴더 = 덜 끝난 이전 설치
            fs::remove_dir_all(&home).map_err(|e| CoreError::io(&home, e))?;
        }
        fs::rename(&staging, &home).map_err(|e| CoreError::io(&home, e))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result.map(|()| home)
}

/// 맨 앞 폴더 하나를 벗긴 안전한 상대 경로. 벗기고 남는 게 없으면 없음.
fn stripped(path: &Path) -> CoreResult<Option<PathBuf>> {
    let mut out = PathBuf::new();
    for (i, c) in path.components().enumerate() {
        match c {
            Component::Normal(part) if i > 0 => out.push(part),
            Component::Normal(_) => {}
            Component::CurDir => {}
            _ => {
                return Err(CoreError::InvalidFile {
                    path: path.to_owned(),
                    message: "unsafe path in Java runtime archive".into(),
                });
            }
        }
    }
    Ok((!out.as_os_str().is_empty()).then_some(out))
}

fn invalid_archive(path: &Path, e: impl std::fmt::Display) -> CoreError {
    CoreError::InvalidFile { path: path.to_owned(), message: format!("invalid Java runtime archive: {e}") }
}

pub(crate) fn extract_zip_stripped(archive: &Path, dest: &Path) -> CoreResult<()> {
    let file = fs::File::open(archive).map_err(|e| CoreError::io(archive, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| invalid_archive(archive, e))?;
    fs::create_dir_all(dest).map_err(|e| CoreError::io(dest, e))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| invalid_archive(archive, e))?;
        let Some(name) = entry.enclosed_name() else {
            return Err(invalid_archive(archive, format!("unsafe path {:?}", entry.name())));
        };
        if entry.is_symlink() {
            return Err(invalid_archive(archive, "links are not allowed"));
        }
        let Some(rel) = stripped(&name)? else { continue };
        let out = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| CoreError::io(&out, e))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        let mut f = fs::File::create(&out).map_err(|e| CoreError::io(&out, e))?;
        io::copy(&mut entry, &mut f).map_err(|e| CoreError::io(&out, e))?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&out, fs::Permissions::from_mode(mode & 0o777));
        }
    }
    Ok(())
}

/// 링크 대상이 풀 폴더 밖으로 나가지 않는지 (`link`는 dest 기준 상대 경로)
fn link_stays_inside(link: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth: i64 = link.components().count() as i64 - 1;
    for c in target.components() {
        match c {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

pub(crate) fn extract_tar_gz_stripped(archive: &Path, dest: &Path) -> CoreResult<()> {
    let file = fs::File::open(archive).map_err(|e| CoreError::io(archive, e))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    fs::create_dir_all(dest).map_err(|e| CoreError::io(dest, e))?;
    for entry in tar.entries().map_err(|e| invalid_archive(archive, e))? {
        let mut entry = entry.map_err(|e| invalid_archive(archive, e))?;
        let path = entry.path().map_err(|e| invalid_archive(archive, e))?.into_owned();
        let Some(rel) = stripped(&path)? else { continue };
        let out = dest.join(&rel);
        let kind = entry.header().entry_type();
        if kind.is_symlink() {
            let target = entry
                .link_name()
                .map_err(|e| invalid_archive(archive, e))?
                .ok_or_else(|| invalid_archive(archive, "link without target"))?;
            if !link_stays_inside(&rel, &target) {
                return Err(invalid_archive(archive, format!("link leaves the runtime folder: {}", rel.display())));
            }
        } else if !(kind.is_file() || kind.is_dir()) {
            // 하드 링크·장치 파일 등은 받지 않는다
            return Err(invalid_archive(archive, format!("unsupported entry: {}", rel.display())));
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        entry.unpack(&out).map_err(|e| invalid_archive(archive, e))?;
    }
    Ok(())
}

// ---------- 해시 ----------

pub(crate) fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 파일이 해시·크기와 맞는지 (블로킹)
pub fn file_matches(path: &Path, hash: &FileHash, size: Option<u64>) -> CoreResult<bool> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(CoreError::io(path, e)),
    };
    if size.is_some_and(|s| s != meta.len()) {
        return Ok(false);
    }
    let (algorithm, expected) = match hash {
        FileHash::Sha1(h) => (&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, h),
        FileHash::Sha256(h) => (&ring::digest::SHA256, h),
    };
    let mut ctx = ring::digest::Context::new(algorithm);
    let mut file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| CoreError::io(path, e))?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex(ctx.finish().as_ref()) == *expected)
}

// ---------- 실행 ----------

/// 자바 실행 인자 (M6 명세 §6). 모드 서버는 `version`(게임)과 `build`(로더 판)로 시작 방법을 정한다.
pub fn launch_args(
    software: JavaSoftware,
    java: &crate::instance::JavaConfig,
    version: Option<&str>,
    build: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        format!("-Xms{}M", java.memory_mb),
        format!("-Xmx{}M", java.memory_mb),
    ];
    args.extend(java.flags.iter().cloned());
    args.extend(java.extra_args.iter().cloned());
    // 콘솔 출력·한글을 UTF-8로
    for p in ["file.encoding", "stdout.encoding", "stderr.encoding", "stdin.encoding"] {
        args.push(format!("-D{p}=UTF-8"));
    }
    // 콘솔은 엔진 화면이 그린다: JLine 터미널 기능과 색 코드를 끈다 (TerminalConsoleAppender 설정)
    args.push("-Dterminal.jline=false".into());
    args.push("-Dterminal.ansi=false".into());
    if software.is_mod_server() {
        args.extend(super::mod_loader::launch_tail(software, version.unwrap_or(""), build.unwrap_or("")));
        return args;
    }
    args.push("-jar".into());
    args.push("server.jar".into());
    match software {
        JavaSoftware::Vanilla => args.push("nogui".into()),
        JavaSoftware::Paper => args.push("--nogui".into()),
        JavaSoftware::Velocity => {
            if let Some(port) = java.port {
                args.push("--port".into());
                args.push(port.to_string());
            }
        }
        JavaSoftware::Fabric | JavaSoftware::NeoForge | JavaSoftware::Forge => {}
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::JavaConfig;
    use serde_json::json;

    #[test]
    fn version_rules() {
        assert!(is_stable_version("26.3"));
        assert!(is_stable_version("4.3.1"));
        assert!(!is_stable_version("26.3-rc-3"));
        assert!(!is_stable_version("4.3.2-SNAPSHOT"));
        assert!(!is_stable_version("1.21.11-pre5"));
        assert_eq!(compare_versions("1.21.10", "1.21.9"), Ordering::Greater);
        assert_eq!(compare_versions("26.3", "1.21.11"), Ordering::Greater);
        assert!(is_valid_version("26.3-rc-3"));
        assert!(!is_valid_version("../x"));
        assert!(!is_valid_version(""));
    }

    #[test]
    fn picks_latest_stable_fill_version() {
        let j = json!({"project":{"id":"velocity"},"versions":{
            "4.0.0":["4.3.2-SNAPSHOT","4.3.1","4.3.0"],"3.0.0":["3.5.1","3.6.0-SNAPSHOT"]}});
        let v = parse_fill_versions(&j).unwrap();
        assert_eq!(latest_stable(&v).as_deref(), Some("4.3.1"));
        let j = json!({"versions":{"26.3":["26.3","26.3-rc-3"],"1.21":["1.21.11","1.21.9"]}});
        assert_eq!(latest_stable(&parse_fill_versions(&j).unwrap()).as_deref(), Some("26.3"));
    }

    #[test]
    fn parses_fill_version_and_builds() {
        let v = json!({"version":{"id":"26.3","java":{"version":{"minimum":25},
            "flags":{"recommended":["-XX:+UseG1GC","-XX:G1HeapRegionSize=8M","-jar evil.jar","--nogui"]}}}});
        let (major, flags) = parse_fill_version(&v).unwrap();
        assert_eq!(major, 25);
        assert_eq!(flags, vec!["-XX:+UseG1GC", "-XX:G1HeapRegionSize=8M"]);

        let sha = "949a1b05063d5bfd9ca324509d1d4726f2051e5bc81bc5f6f5d96f56f3a6e392";
        let file = |id: u64| json!({"name":format!("paper-26.3-{id}.jar"),"checksums":{"sha256":sha},"size":55307955,
            "url":format!("https://fill-data.papermc.io/v1/objects/{sha}/paper-26.3-{id}.jar")});
        let builds = json!([
            {"id":264,"channel":"BETA","downloads":{"server:default":file(264)}},
            {"id":263,"channel":"STABLE","downloads":{"server:default":file(263)}},
            {"id":262,"channel":"STABLE","downloads":{"server:default":file(262)}}]);
        let (build, url, hash, size) = parse_fill_builds(&builds).unwrap().unwrap();
        assert_eq!(build, "263");
        assert!(url.ends_with("paper-26.3-263.jar"));
        assert_eq!(hash, sha);
        assert_eq!(size, Some(55307955));

        assert!(parse_fill_builds(&json!([{"id":1,"channel":"ALPHA"}])).unwrap().is_none());
        // 공식 호스트가 아닌 주소는 받지 않는다
        let evil = json!([{"id":1,"channel":"STABLE","downloads":{"server:default":
            {"checksums":{"sha256":sha},"url":"https://papermc.io.example.com/x.jar"}}}]);
        assert!(parse_fill_builds(&evil).is_err());
    }

    #[test]
    fn parses_mojang() {
        let list = json!({"latest":{"release":"26.3","snapshot":"26.4-pre-2"},"versions":[
            {"id":"26.4-pre-2","url":"https://piston-meta.mojang.com/v1/packages/a/26.4-pre-2.json"},
            {"id":"26.3","url":"https://piston-meta.mojang.com/v1/packages/b/26.3.json"}]});
        let (v, url) = parse_mojang_manifest(&list, None).unwrap();
        assert_eq!(v, "26.3");
        assert!(url.ends_with("26.3.json"));
        assert!(parse_mojang_manifest(&list, Some("9.9")).is_err());

        let sha1 = "0123456789abcdef0123456789abcdef01234567";
        let info = json!({"downloads":{"server":{"sha1":sha1,"size":10,
            "url":"https://piston-data.mojang.com/v1/objects/x/server.jar"}},"javaVersion":{"majorVersion":25}});
        let r = parse_mojang_version(&info, "26.3").unwrap();
        assert_eq!(r.java_major, 25);
        assert_eq!(r.hash, FileHash::Sha1(sha1.into()));
        assert_eq!(r.cache_file_name(), "vanilla-26.3.jar");
        assert!(parse_mojang_version(&json!({"downloads":{}}), "1.0").is_err());
    }

    #[test]
    fn parses_adoptium() {
        let sha = "a".repeat(64);
        let j = json!([{"binary":{"package":{"name":"OpenJDK25U-jre_x64_windows_hotspot_25.0.5.1_2.zip",
            "link":"https://github.com/adoptium/temurin25-binaries/releases/download/x/OpenJDK25U-jre_x64_windows_hotspot_25.0.5.1_2.zip",
            "checksum":sha,"size":58599439}},"version":{"semver":"25.0.5+11"}}]);
        let p = parse_adoptium(&j, 25).unwrap();
        assert!(p.is_zip());
        assert_eq!(p.size, 58599439);
        let mut evil = j.clone();
        evil[0]["binary"]["package"]["link"] = json!("https://example.com/jre.zip");
        assert!(parse_adoptium(&evil, 25).is_err());
        assert!(parse_adoptium(&json!([]), 25).is_err());
    }

    #[test]
    fn hashes_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.bin");
        fs::write(&p, b"abc").unwrap();
        let sha256 = FileHash::Sha256("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into());
        let sha1 = FileHash::Sha1("a9993e364706816aba3e25717850c26c9cd0d89d".into());
        assert!(file_matches(&p, &sha256, Some(3)).unwrap());
        assert!(file_matches(&p, &sha1, None).unwrap());
        assert!(!file_matches(&p, &sha256, Some(4)).unwrap());
        assert!(!file_matches(&dir.path().join("none"), &sha1, None).unwrap());
    }

    fn pkg(name: &str) -> JrePackage {
        JrePackage { major: 25, version: "25.0.5+11".into(), name: name.into(), url: String::new(), sha256: "x".into(), size: 0 }
    }

    #[test]
    fn installs_zip_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("jre.zip");
        {
            let mut w = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
            let opt = zip::write::SimpleFileOptions::default();
            let exe = if cfg!(windows) { "jdk-25+11-jre/bin/java.exe" } else { "jdk-25+11-jre/bin/java" };
            w.start_file(exe, opt).unwrap();
            io::Write::write_all(&mut w, b"bin").unwrap();
            w.start_file("jdk-25+11-jre/release", opt).unwrap();
            w.finish().unwrap();
        }
        let runtimes = dir.path().join("runtimes");
        let home = install_jre(&archive, &pkg("jre.zip"), &runtimes).unwrap();
        assert_eq!(home, runtimes.join("25"));
        assert!(runtime_installed(&home));
        assert!(home.join("release").is_file());
        assert!(!runtimes.join(".staging-25").exists());
    }

    #[test]
    fn rejects_runtime_without_java() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("jre.zip");
        {
            let mut w = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
            w.start_file("jdk/README", zip::write::SimpleFileOptions::default()).unwrap();
            w.finish().unwrap();
        }
        let runtimes = dir.path().join("runtimes");
        assert!(install_jre(&archive, &pkg("jre.zip"), &runtimes).is_err());
        assert!(!runtimes.join("25").exists());
        assert!(!runtimes.join(".staging-25").exists());
    }

    #[test]
    fn installs_tar_runtime_and_checks_links() {
        let dir = tempfile::tempdir().unwrap();
        let build = |links: &[(&str, &str)]| {
            let archive = dir.path().join("jre.tar.gz");
            let gz = flate2::write::GzEncoder::new(fs::File::create(&archive).unwrap(), flate2::Compression::fast());
            let mut t = tar::Builder::new(gz);
            let exe = if cfg!(windows) { "jdk/bin/java.exe" } else { "jdk/bin/java" };
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_mode(0o755);
            t.append_data(&mut h, exe, &b"bin"[..]).unwrap();
            for (name, target) in links {
                let mut h = tar::Header::new_gnu();
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                t.append_link(&mut h, name, target).unwrap();
            }
            t.into_inner().unwrap().finish().unwrap();
            archive
        };
        assert!(link_stays_inside(Path::new("lib/a"), Path::new("../bin/java")));
        assert!(!link_stays_inside(Path::new("lib/a"), Path::new("../../x")));
        assert!(!link_stays_inside(Path::new("a"), Path::new("/etc/passwd")));

        let runtimes = dir.path().join("rt");
        let bad = build(&[("jdk/lib/evil", "../../../outside")]);
        assert!(install_jre(&bad, &pkg("jre.tar.gz"), &runtimes).is_err());
        let good = build(&[]);
        let home = install_jre(&good, &pkg("jre.tar.gz"), &runtimes).unwrap();
        assert!(runtime_installed(&home));
    }

    #[test]
    fn builds_launch_args() {
        let cfg = JavaConfig {
            major: 25,
            memory_mb: 2048,
            flags: vec!["-XX:+UseG1GC".into()],
            extra_args: vec![],
            port: Some(19_400),
        };
        let paper = launch_args(JavaSoftware::Paper, &cfg, Some("26.3"), Some("263"));
        assert_eq!(&paper[..3], ["-Xms2048M", "-Xmx2048M", "-XX:+UseG1GC"]);
        assert_eq!(paper.last().unwrap(), "--nogui");
        let vel = launch_args(JavaSoftware::Velocity, &cfg, None, None);
        assert_eq!(&vel[vel.len() - 2..], ["--port", "19400"]);
        assert_eq!(launch_args(JavaSoftware::Vanilla, &cfg, None, None).last().unwrap(), "nogui");
        let neo = launch_args(JavaSoftware::NeoForge, &cfg, Some("26.3"), Some("26.3.0.119"));
        assert_eq!(&neo[..2], ["-Xms2048M", "-Xmx2048M"]);
        assert!(!neo.contains(&"server.jar".to_owned()));
        assert!(neo[neo.len() - 2].starts_with("@libraries/net/neoforged/neoforge/26.3.0.119/"));
        assert_eq!(neo.last().unwrap(), "nogui");
        assert_eq!(cache_file_name(JavaSoftware::Forge, "26.3", Some("66.1.9")), "forge-26.3-66.1.9-installer.jar");
    }
}
