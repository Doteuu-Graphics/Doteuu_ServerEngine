//! MariaDB 서버 받기·설치 (공유 데이터베이스)
//!
//! 공식 배포 API(`downloads.mariadb.org/rest-api`)에서 가장 최근 장기 지원(LTS) 정식판을 고르고,
//! 그 API가 알려 준 SHA-512로 검사한 파일만 `runtimes/mariadb/<버전>`에 푼다.
//! Windows는 `winx64.zip`, Linux x86_64는 `linux-systemd-x86_64.tar.gz`. macOS는 공식 바이너리가 없다.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{CoreError, CoreResult, util::write_atomic};

const API: &str = "https://downloads.mariadb.org/rest-api/mariadb";
/// 설치가 끝났다는 표시 파일
const MARKER: &str = "dse-mariadb.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MariaRelease {
    pub version: String,
    pub file_name: String,
    pub url: String,
    pub sha512: String,
}

impl MariaRelease {
    pub fn is_zip(&self) -> bool {
        self.file_name.ends_with(".zip")
    }
}

/// 이 컴퓨터용 배포 파일 이름의 끝
pub fn platform_suffix() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("-winx64.zip"),
        ("linux", "x86_64") => Some("-linux-systemd-x86_64.tar.gz"),
        _ => None,
    }
}

/// 장기 지원 정식 버전 중 가장 최근 것 (`12.3` 등)
pub fn newest_lts(body: &Value) -> Option<String> {
    body["major_releases"].as_array()?.iter().find_map(|r| {
        (r["release_status"] == "Stable" && r["release_support_type"] == "Long Term Support")
            .then(|| r["release_id"].as_str().map(str::to_owned))
            .flatten()
    })
}

/// `…/<major>/latest/` 응답에서 이 컴퓨터용 서버 파일
pub fn pick_file(body: &Value, suffix: &str) -> Option<MariaRelease> {
    let (version, release) = body["releases"].as_object()?.iter().next()?;
    release["files"].as_array()?.iter().find_map(|f| {
        let name = f["file_name"].as_str()?;
        // 서버 묶음만 (플러그인·디버그 기호·설치 프로그램 제외)
        if name != format!("mariadb-{version}{suffix}") {
            return None;
        }
        let sha512 = f["checksum"]["sha512sum"].as_str()?.to_ascii_lowercase();
        (sha512.len() == 128).then(|| MariaRelease {
            version: version.clone(),
            file_name: name.to_owned(),
            url: format!("{API}/{version}/{name}"),
            sha512,
        })
    })
}

pub async fn resolve(client: &reqwest::Client) -> CoreResult<MariaRelease> {
    let suffix = platform_suffix().ok_or_else(|| {
        CoreError::Unsupported("MariaDB has no official build for this computer".into())
    })?;
    let get = |url: String| async move {
        let resp = client
            .get(&url)
            .send()
            .await
            .map_err(|e| CoreError::Network(format!("MariaDB: {e}")))?;
        if !resp.status().is_success() {
            return Err(CoreError::Network(format!(
                "MariaDB answered {}",
                resp.status()
            )));
        }
        resp.json::<Value>()
            .await
            .map_err(|e| CoreError::Network(format!("MariaDB: {e}")))
    };
    let majors = get(format!("{API}/")).await?;
    let major = newest_lts(&majors)
        .ok_or_else(|| CoreError::Network("no MariaDB LTS release found".into()))?;
    let latest = get(format!("{API}/{major}/latest/")).await?;
    pick_file(&latest, suffix)
        .ok_or_else(|| CoreError::Network(format!("no MariaDB {major} file for this computer")))
}

/// SHA-512 검사 (블로킹)
pub fn sha512_matches(path: &Path, expected: &str) -> CoreResult<bool> {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA512);
    let mut file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| CoreError::io(path, e))?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    let hex: String = ctx
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(hex == expected)
}

pub fn home(runtimes_dir: &Path, version: &str) -> PathBuf {
    runtimes_dir.join(version)
}

pub fn exe(home: &Path, name: &str) -> PathBuf {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    home.join("bin").join(file)
}

pub fn installed(home: &Path) -> bool {
    home.join(MARKER).is_file() && exe(home, "mariadbd").is_file()
}

/// 받은 묶음을 `runtimes/mariadb/<버전>`에 설치한다 (블로킹). 임시 폴더에 풀고 확인한 뒤 이름을 바꾼다.
pub fn install(archive: &Path, release: &MariaRelease, runtimes_dir: &Path) -> CoreResult<PathBuf> {
    let home = home(runtimes_dir, &release.version);
    if installed(&home) {
        return Ok(home);
    }
    fs::create_dir_all(runtimes_dir).map_err(|e| CoreError::io(runtimes_dir, e))?;
    let staging = runtimes_dir.join(format!(".staging-{}", release.version));
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| CoreError::io(&staging, e))?;
    }
    let result = (|| {
        if release.is_zip() {
            super::java::extract_zip_stripped(archive, &staging)?;
        } else {
            super::java::extract_tar_gz_stripped(archive, &staging)?;
        }
        for name in ["mariadbd", "mariadb", "mariadb-dump", "mariadb-admin"] {
            let path = exe(&staging, name);
            if !path.is_file() {
                return Err(CoreError::InvalidFile {
                    path: archive.to_owned(),
                    message: format!("MariaDB archive has no {name}"),
                });
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                    .map_err(|e| CoreError::io(&path, e))?;
            }
        }
        let marker = serde_json::json!({ "version": release.version, "sha512": release.sha512 });
        let path = staging.join(MARKER);
        write_atomic(&path, marker.to_string().as_bytes()).map_err(|e| CoreError::io(&path, e))?;
        if home.exists() {
            fs::remove_dir_all(&home).map_err(|e| CoreError::io(&home, e))?;
        }
        fs::rename(&staging, &home).map_err(|e| CoreError::io(&home, e))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result.map(|()| home)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn picks_the_newest_lts_and_the_server_archive() {
        let majors = json!({ "major_releases": [
            { "release_id": "13.2", "release_status": "RC", "release_support_type": "Rolling" },
            { "release_id": "13.1", "release_status": "Stable", "release_support_type": "Rolling" },
            { "release_id": "12.3", "release_status": "Stable", "release_support_type": "Long Term Support" },
            { "release_id": "11.8", "release_status": "Stable", "release_support_type": "Long Term Support" }
        ]});
        assert_eq!(newest_lts(&majors).as_deref(), Some("12.3"));
        let sha = "ab".repeat(64);
        let latest = json!({ "releases": { "12.3.4": { "files": [
            { "file_name": "mariadb-12.3.4-winx64-debugsymbols.zip", "checksum": { "sha512sum": sha } },
            { "file_name": "mariadb-plugin-x-12.3.4-linux-systemd-x86_64.tar.gz", "checksum": { "sha512sum": sha } },
            { "file_name": "mariadb-12.3.4-winx64.zip", "checksum": { "sha512sum": sha.to_uppercase() } }
        ]}}});
        let r = pick_file(&latest, "-winx64.zip").unwrap();
        assert_eq!(r.file_name, "mariadb-12.3.4-winx64.zip");
        assert_eq!(
            r.url,
            "https://downloads.mariadb.org/rest-api/mariadb/12.3.4/mariadb-12.3.4-winx64.zip"
        );
        assert_eq!(r.sha512, sha);
        assert!(pick_file(&latest, "-linux-systemd-x86_64.tar.gz").is_none());
    }
}
