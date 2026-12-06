//! 백업 파일(`.dsebak`) 만들기·검증·읽기 (M3 명세 §3, D-034)
//!
//! `.dsebak`은 zip 컨테이너다. 파일들을 먼저 넣고 마지막에 `manifest.json`(파일 목록·크기·SHA-256)을 넣는다.
//! 만든 뒤에는 처음부터 다시 읽어 해시를 대조한다. 이 모듈은 파일만 다루고, 서버 제어(`save hold`)는
//! 엔진 계층이 맡는다.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use ring::digest;
use serde::{Deserialize, Serialize};
use zip::{CompressionMethod, write::SimpleFileOptions};

use crate::{CoreError, CoreResult, InstanceId, instance::ServerKind};

/// 백업 파일 확장자
pub const BACKUP_EXT: &str = "dsebak";
/// 이 엔진이 쓰고 읽는 형식 버전
pub const FORMAT_VERSION: u32 = 1;
/// 파일 목록이 든 항목 이름
pub const MANIFEST_NAME: &str = "manifest.json";
/// 매니페스트 최대 크기 (파일 수십만 개도 들어간다)
const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
/// 진행률을 알리는 간격
const PROGRESS_STEP: u64 = 4 * 1024 * 1024;
/// 이미 압축된 형식은 다시 압축하지 않는다 (LevelDB `.ldb`는 블록마다 압축돼 있다)
const STORED_EXTENSIONS: [&str; 9] = ["ldb", "png", "jpg", "jpeg", "zip", "mcpack", "mcworld", "mcaddon", "gz"];

/// 백업할 때 서버 상태
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupMode {
    /// 실행 중 (`save hold`로 저장을 멈추고 복사)
    Live,
    /// 정지 상태
    Stopped,
}

/// 공식 서버 파일(실행 파일·기본 팩)을 넣었는지
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerSoftware {
    /// 서버 폴더 전체
    Included,
    /// 공식 zip과 같은 파일은 뺐다. 복원할 때 같은 버전을 공식 출처에서 받는다.
    Excluded,
}

/// 백업을 만든 이유
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupReason {
    /// 사용자가 만들었다
    #[default]
    Manual,
    /// 덮어쓰기 복원 직전의 현재 상태
    BeforeRestore,
    /// 예약 백업 (보관 정책이 지우는 대상)
    Scheduled,
    /// 서버 버전 업데이트 직전의 현재 상태
    BeforeUpdate,
    /// 월드 초기화 직전의 월드
    BeforeReset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInstance {
    pub id: InstanceId,
    pub name: String,
    pub kind: ServerKind,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    pub format: u32,
    pub engine_version: String,
    pub created_at: String,
    pub instance: BackupInstance,
    pub mode: BackupMode,
    /// 형식 1에 나중에 더한 값이라 없으면 `Manual`
    #[serde(default)]
    pub reason: BackupReason,
    pub server_software: ServerSoftware,
    /// 빼낸 공식 파일의 출처 zip 이름
    pub official_archive: Option<String>,
    /// 공식 zip과 같아서 뺀 파일 수
    pub excluded_files: u64,
    /// 백업한 월드 이름 (`level-name`)
    pub world: Option<String>,
    /// 실행 중 백업에서 월드 저장을 멈춘 시간
    pub paused_ms: Option<u64>,
    /// 원본 파일 크기 합
    pub total_bytes: u64,
    pub files: Vec<BackupFile>,
    /// 함께 넣은 공유 데이터베이스 덤프 (`dse-database/<이름>.sql`). 형식 1에 나중에 더한 값
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
}

/// 백업 안에서 데이터베이스 덤프를 두는 폴더. 복원할 때 서버 폴더에는 남기지 않는다
pub const DATABASE_DIR: &str = "dse-database";

/// 백업에 넣을 파일 하나
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    /// 백업 안의 경로 (`/` 구분)
    pub name: String,
    pub path: PathBuf,
    /// 이 길이까지만 읽는다 (목록을 만들 때의 크기, `save query`가 알려 준 길이)
    pub limit: u64,
    /// 그사이 지워졌으면 오류 대신 건너뛴다 (돌아가는 로그 조각)
    pub optional: bool,
}

/// `dir` 아래 파일을 `prefix` 경로로 모은다. `keep(상대 경로)`가 false면 뺀다.
/// 링크는 따라가지 않고 오류로 처리해 폴더 밖의 파일을 끌어오지 않는다.
pub fn collect_files(
    dir: &Path,
    prefix: &str,
    keep: &mut dyn FnMut(&str, &Path, u64) -> io::Result<bool>,
    out: &mut Vec<SourceFile>,
) -> io::Result<()> {
    walk(dir, "", prefix, keep, out)
}

fn walk(
    dir: &Path,
    relative: &str,
    prefix: &str,
    keep: &mut dyn FnMut(&str, &Path, u64) -> io::Result<bool>,
    out: &mut Vec<SourceFile>,
) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<io::Result<_>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| io::Error::other(format!("file name is not valid text: {}", entry.path().display())))?;
        let rel = if relative.is_empty() { name.to_owned() } else { format!("{relative}/{name}") };
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(io::Error::other(format!("folder contains a link: {}", entry.path().display())));
        }
        if kind.is_dir() {
            walk(&entry.path(), &rel, prefix, keep, out)?;
        } else {
            let size = entry.metadata()?.len();
            let path = entry.path();
            if keep(&rel, &path, size)? {
                out.push(SourceFile {
                    name: format!("{prefix}{rel}"),
                    path,
                    limit: size,
                    optional: false,
                });
            }
        }
    }
    Ok(())
}

/// 공식 서버 zip의 파일 목록 (경로 → 크기, CRC-32)
#[derive(Debug, Default)]
pub struct OfficialFiles {
    files: HashMap<String, (u64, u32)>,
}

impl OfficialFiles {
    pub fn load(zip_path: &Path) -> CoreResult<Self> {
        let file = fs::File::open(zip_path).map_err(|e| CoreError::io(zip_path, e))?;
        let mut archive = zip::ZipArchive::new(file).map_err(|e| invalid(zip_path, e))?;
        let mut files = HashMap::with_capacity(archive.len());
        for i in 0..archive.len() {
            let entry = archive.by_index_raw(i).map_err(|e| invalid(zip_path, e))?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().map_err(|e| invalid(zip_path, e))?.replace('\\', "/");
            files.insert(name, (entry.size(), entry.crc32()));
        }
        Ok(Self { files })
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// 공식 zip에 있는 경로인지 (내용은 보지 않는다)
    pub fn contains(&self, rel: &str) -> bool {
        self.files.contains_key(rel)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// 서버 폴더의 `rel` 파일이 공식 zip의 것과 같은지 (크기가 같을 때만 `crc_of`로 CRC를 구한다)
    pub fn is_unchanged(
        &self,
        rel: &str,
        path: &Path,
        size: u64,
        crc_of: &mut dyn FnMut(&Path) -> io::Result<u32>,
    ) -> io::Result<bool> {
        let Some(&(official_size, crc)) = self.files.get(rel) else {
            return Ok(false);
        };
        if official_size != size {
            return Ok(false);
        }
        Ok(crc_of(path)? == crc)
    }
}

/// 파일 전체의 CRC-32
pub fn file_crc32(path: &Path) -> io::Result<u32> {
    let mut hasher = crc32fast::Hasher::new();
    let mut file = fs::File::open(path)?;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize())
}

/// `save query`의 파일 목록 줄을 (월드 폴더 기준 경로, 길이)로 나눈다.
/// 예: `Bedrock level/db/000005.ldb:696981, Bedrock level/level.dat:3056`
/// 이름에 `, `가 들어 있어도 `:숫자`로 끝나는 조각까지 이어 붙여 읽는다.
pub fn parse_save_query(line: &str) -> CoreResult<Vec<(String, u64)>> {
    let mut files = Vec::new();
    let mut pending = String::new();
    for piece in line.trim().split(", ") {
        if !pending.is_empty() {
            pending.push_str(", ");
        }
        pending.push_str(piece);
        let Some((path, len)) = pending.rsplit_once(':') else {
            continue;
        };
        let Ok(len) = len.parse::<u64>() else {
            continue;
        };
        let path = path.replace('\\', "/");
        if !is_safe_relative(&path) {
            return Err(CoreError::Internal(format!("unexpected path in save query: {path}")));
        }
        files.push((path, len));
        pending.clear();
    }
    if !pending.is_empty() || files.is_empty() {
        return Err(CoreError::Internal("cannot read the file list from save query".into()));
    }
    Ok(files)
}

/// `..`, 절대 경로, 드라이브 문자가 없는 상대 경로인지
pub fn is_safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

/// 이 엔진이 만든 백업 파일 이름인지 (경로 조작 방지)
pub fn is_backup_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(&format!(".{BACKUP_EXT}")) else {
        return false;
    };
    !stem.is_empty()
        && stem.len() <= 64
        && !stem.starts_with('.')
        && stem.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// 파일들을 `out`에 백업으로 쓴다. `manifest.files`·`total_bytes`는 쓴 내용으로 채운다.
/// `progress`에는 지금까지 읽은 바이트 수가 들어온다.
pub fn write_archive(
    sources: &[SourceFile],
    mut manifest: BackupManifest,
    out: &Path,
    progress: &mut dyn FnMut(u64),
) -> CoreResult<BackupManifest> {
    let file = fs::File::create(out).map_err(|e| CoreError::io(out, e))?;
    let mut zip = zip::ZipWriter::new(io::BufWriter::with_capacity(256 * 1024, file));
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let mut reported = 0u64;
    manifest.files.clear();
    let mut seen = HashSet::new();

    for source in sources {
        if !is_safe_relative(&source.name) || source.name == MANIFEST_NAME || !seen.insert(source.name.clone()) {
            return Err(CoreError::Internal(format!("bad backup entry name {}", source.name)));
        }
        let input = match fs::File::open(&source.path) {
            Ok(f) => f,
            Err(e) if source.optional && e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(CoreError::io(&source.path, e)),
        };
        let mut input = input.take(source.limit);
        zip.start_file(source.name.as_str(), entry_options(&source.name, source.limit))
            .map_err(|e| CoreError::io(out, io::Error::other(e)))?;
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut size = 0u64;
        loop {
            let n = input.read(&mut buf).map_err(|e| CoreError::io(&source.path, e))?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            zip.write_all(&buf[..n]).map_err(|e| CoreError::io(out, e))?;
            size += n as u64;
            done += n as u64;
            if done - reported >= PROGRESS_STEP {
                reported = done;
                progress(done);
            }
        }
        if size != source.limit {
            return Err(CoreError::Conflict(format!(
                "{} changed while it was being backed up; try again",
                source.name
            )));
        }
        manifest.files.push(BackupFile {
            path: source.name.clone(),
            size,
            sha256: hex(hash.finish().as_ref()),
        });
    }
    manifest.total_bytes = done;
    let text = serde_json::to_vec_pretty(&manifest).map_err(|e| CoreError::Internal(e.to_string()))?;
    zip.start_file(MANIFEST_NAME, SimpleFileOptions::default().compression_method(CompressionMethod::Deflated))
        .map_err(|e| CoreError::io(out, io::Error::other(e)))?;
    zip.write_all(&text).map_err(|e| CoreError::io(out, e))?;
    let writer = zip.finish().map_err(|e| CoreError::io(out, io::Error::other(e)))?;
    let file = writer.into_inner().map_err(|e| CoreError::io(out, e.into_error()))?;
    file.sync_all().map_err(|e| CoreError::io(out, e))?;
    progress(done);
    Ok(manifest)
}

fn entry_options(name: &str, size: u64) -> SimpleFileOptions {
    let stored = name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| STORED_EXTENSIONS.iter().any(|s| ext.eq_ignore_ascii_case(s)));
    SimpleFileOptions::default()
        .compression_method(if stored { CompressionMethod::Stored } else { CompressionMethod::Deflated })
        .large_file(size >= u64::from(u32::MAX))
}

/// 백업을 처음부터 끝까지 읽어 매니페스트의 크기·해시와 대조한다.
/// 목록에 없는 항목, 위험한 경로, 빠진 파일이 있으면 거부한다.
pub fn verify_archive(path: &Path, progress: &mut dyn FnMut(u64)) -> CoreResult<BackupManifest> {
    let file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut archive = zip::ZipArchive::new(io::BufReader::new(file)).map_err(|e| invalid(path, e))?;
    let manifest = manifest_from(&mut archive, path)?;
    let mut expected: HashMap<&str, &BackupFile> = manifest.files.iter().map(|f| (f.path.as_str(), f)).collect();
    if expected.len() != manifest.files.len() {
        return Err(invalid(path, "duplicate file in manifest"));
    }
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let mut reported = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| invalid(path, e))?;
        let name = entry.name().map_err(|e| invalid(path, e))?.into_owned();
        if name == MANIFEST_NAME {
            continue;
        }
        if entry.is_dir() || entry.is_symlink() || entry.enclosed_name().is_none() || !is_safe_relative(&name) {
            return Err(invalid(path, format!("unsafe entry {name}")));
        }
        let Some(want) = expected.remove(name.as_str()) else {
            return Err(invalid(path, format!("entry {name} is not in the manifest")));
        };
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut size = 0u64;
        loop {
            let n = entry.read(&mut buf).map_err(|e| invalid(path, format!("{name}: {e}")))?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            size += n as u64;
            if size > want.size {
                return Err(invalid(path, format!("{name} is larger than recorded")));
            }
            done += n as u64;
            if done - reported >= PROGRESS_STEP {
                reported = done;
                progress(done);
            }
        }
        if size != want.size || hex(hash.finish().as_ref()) != want.sha256 {
            return Err(invalid(path, format!("{name} does not match its checksum")));
        }
    }
    if let Some(missing) = expected.keys().next() {
        return Err(invalid(path, format!("{missing} is missing")));
    }
    progress(done);
    Ok(manifest)
}

/// 백업을 `dest` 폴더에 풀면서 매니페스트의 크기·해시와 대조한다.
/// 경로는 [`verify_archive`]와 같은 규칙으로 검사하고, 하나라도 어긋나면 오류다(호출 측이 `dest`를 지운다).
/// `progress(done, total)`: 푼 바이트와 풀 전체 바이트(압축 전 크기 합)
pub fn extract_archive(path: &Path, dest: &Path, progress: &mut dyn FnMut(u64, u64)) -> CoreResult<BackupManifest> {
    let file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut archive = zip::ZipArchive::new(io::BufReader::new(file)).map_err(|e| invalid(path, e))?;
    let manifest = manifest_from(&mut archive, path)?;
    let total: u64 = manifest.files.iter().map(|f| f.size).sum();
    let mut expected: HashMap<&str, &BackupFile> = manifest.files.iter().map(|f| (f.path.as_str(), f)).collect();
    if expected.len() != manifest.files.len() {
        return Err(invalid(path, "duplicate file in manifest"));
    }
    fs::create_dir_all(dest).map_err(|e| CoreError::io(dest, e))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let mut reported = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| invalid(path, e))?;
        let name = entry.name().map_err(|e| invalid(path, e))?.into_owned();
        if name == MANIFEST_NAME {
            continue;
        }
        if entry.is_dir() || entry.is_symlink() || entry.enclosed_name().is_none() || !is_safe_relative(&name) {
            return Err(invalid(path, format!("unsafe entry {name}")));
        }
        let Some(want) = expected.remove(name.as_str()) else {
            return Err(invalid(path, format!("entry {name} is not in the manifest")));
        };
        let target = dest.join(&name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        let mut out = io::BufWriter::with_capacity(256 * 1024, fs::File::create(&target).map_err(|e| CoreError::io(&target, e))?);
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut size = 0u64;
        loop {
            let n = entry.read(&mut buf).map_err(|e| invalid(path, format!("{name}: {e}")))?;
            if n == 0 {
                break;
            }
            size += n as u64;
            if size > want.size {
                return Err(invalid(path, format!("{name} is larger than recorded")));
            }
            hash.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(|e| CoreError::io(&target, e))?;
            done += n as u64;
            if done - reported >= PROGRESS_STEP {
                reported = done;
                progress(done, total);
            }
        }
        out.flush().map_err(|e| CoreError::io(&target, e))?;
        if size != want.size || hex(hash.finish().as_ref()) != want.sha256 {
            return Err(invalid(path, format!("{name} does not match its checksum")));
        }
    }
    if let Some(missing) = expected.keys().next() {
        return Err(invalid(path, format!("{missing} is missing")));
    }
    progress(done, total);
    Ok(manifest)
}

/// 공식 서버 zip을 `dest`에 풀되 이미 있는 파일(백업에서 온 것)은 덮어쓰지 않는다. 반환: 새로 푼 파일 수
pub fn extract_missing(zip_path: &Path, dest: &Path) -> CoreResult<usize> {
    let file = fs::File::open(zip_path).map_err(|e| CoreError::io(zip_path, e))?;
    let mut archive = zip::ZipArchive::new(io::BufReader::new(file)).map_err(|e| invalid(zip_path, e))?;
    let mut count = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| invalid(zip_path, e))?;
        let Some(relative) = entry.enclosed_name() else {
            return Err(invalid(zip_path, format!("unsafe path {:?}", entry.name())));
        };
        let target = dest.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(|e| CoreError::io(&target, e))?;
            continue;
        }
        if entry.is_symlink() {
            return Err(invalid(zip_path, "archive contains a link"));
        }
        if target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        let mut out = fs::File::create(&target).map_err(|e| CoreError::io(&target, e))?;
        io::copy(&mut entry, &mut out).map_err(|e| CoreError::io(&target, e))?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&target, fs::Permissions::from_mode(mode));
        }
        count += 1;
    }
    Ok(count)
}

/// 매니페스트만 읽는다 (목록 화면용, 파일 내용은 읽지 않음)
pub fn read_manifest(path: &Path) -> CoreResult<BackupManifest> {
    let file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut archive = zip::ZipArchive::new(io::BufReader::new(file)).map_err(|e| invalid(path, e))?;
    manifest_from(&mut archive, path)
}

fn manifest_from<R: Read + io::Seek>(archive: &mut zip::ZipArchive<R>, path: &Path) -> CoreResult<BackupManifest> {
    let entry = archive
        .by_name(MANIFEST_NAME)
        .map_err(|_| invalid(path, "manifest.json is missing"))?;
    if entry.size() > MAX_MANIFEST_BYTES {
        return Err(invalid(path, "manifest.json is too large"));
    }
    let mut text = Vec::with_capacity(entry.size() as usize);
    entry
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut text)
        .map_err(|e| invalid(path, e))?;
    let manifest: BackupManifest = serde_json::from_slice(&text).map_err(|e| invalid(path, e))?;
    if manifest.format != FORMAT_VERSION {
        return Err(invalid(path, format!("unsupported backup format {}", manifest.format)));
    }
    Ok(manifest)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[usize::from(b >> 4)] as char);
        out.push(DIGITS[usize::from(b & 0xf)] as char);
    }
    out
}

fn invalid(path: &Path, e: impl std::fmt::Display) -> CoreError {
    CoreError::InvalidFile {
        path: path.to_owned(),
        message: e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> BackupManifest {
        BackupManifest {
            format: FORMAT_VERSION,
            engine_version: "test".into(),
            created_at: "2026-11-25T00:00:00Z".into(),
            instance: BackupInstance {
                id: InstanceId::generate(),
                name: "테스트".into(),
                kind: ServerKind::Bedrock,
                version: Some("1.26.66.1".into()),
            },
            mode: BackupMode::Stopped,
            reason: BackupReason::Manual,
            server_software: ServerSoftware::Included,
            official_archive: None,
            excluded_files: 0,
            world: Some("월드".into()),
            paused_ms: None,
            total_bytes: 0,
            files: Vec::new(),
            database: None,
        }
    }

    fn sources(dir: &Path) -> Vec<SourceFile> {
        let mut out = Vec::new();
        collect_files(dir, "server/", &mut |_, _, _| Ok(true), &mut out).unwrap();
        out
    }

    fn sample_tree(dir: &Path) {
        fs::create_dir_all(dir.join("worlds/월드/db")).unwrap();
        fs::write(dir.join("server.properties"), "level-name=월드\n").unwrap();
        fs::write(dir.join("worlds/월드/db/000005.ldb"), vec![9u8; 300_000]).unwrap();
        fs::write(dir.join("worlds/월드/level.dat"), b"level").unwrap();
    }

    #[test]
    fn database_dump_is_optional_in_the_manifest() {
        let mut m = manifest();
        let text = serde_json::to_string(&m).unwrap();
        assert!(!text.contains("database"));
        let back: BackupManifest = serde_json::from_str(&text).unwrap();
        assert_eq!(back.database, None);
        m.database = Some("srv_x".into());
        let back: BackupManifest = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back.database.as_deref(), Some("srv_x"));
        assert!(is_safe_relative(&format!("{DATABASE_DIR}/srv_x.sql")));
    }

    #[test]
    fn parses_save_query_lists() {
        let line = "Bedrock level/db/000005.ldb:696981, Bedrock level/db/CURRENT:16, Bedrock level/level.dat:3056";
        let files = parse_save_query(line).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0], ("Bedrock level/db/000005.ldb".into(), 696_981));
        assert_eq!(files[2], ("Bedrock level/level.dat".into(), 3056));

        // 월드 이름에 쉼표와 공백이 있어도 읽는다
        let odd = parse_save_query("a, b/level.dat:12, a, b/db/CURRENT:16").unwrap();
        assert_eq!(odd, [("a, b/level.dat".into(), 12), ("a, b/db/CURRENT".into(), 16)]);

        assert!(parse_save_query("").is_err());
        assert!(parse_save_query("no length here").is_err());
        assert!(parse_save_query("../evil:3").is_err());
    }

    #[test]
    fn backup_names_are_strict() {
        assert!(is_backup_name("2026-11-25T15-20-00Z.dsebak"));
        assert!(is_backup_name("2026-11-25T15-20-00Z-2.dsebak"));
        assert!(!is_backup_name("../x.dsebak"));
        assert!(!is_backup_name(".partial-x.dsebak"));
        assert!(!is_backup_name("x.zip"));
        assert!(!is_backup_name(".dsebak"));
        assert!(!is_backup_name("a b.dsebak"));
    }

    #[test]
    fn writes_verifies_and_reads_back() {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        sample_tree(&server);
        let out = tmp.path().join("b.dsebak");
        let mut calls = 0;
        let written = write_archive(&sources(&server), manifest(), &out, &mut |_| calls += 1).unwrap();
        assert!(calls >= 1);
        assert_eq!(written.files.len(), 3);
        assert_eq!(written.total_bytes, 300_000 + 5 + "level-name=월드\n".len() as u64);

        let verified = verify_archive(&out, &mut |_| {}).unwrap();
        assert_eq!(verified, written);
        assert_eq!(read_manifest(&out).unwrap(), written);

        // ldb는 압축하지 않고 넣는다
        let mut zip = zip::ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
        let ldb = zip.by_name("server/worlds/월드/db/000005.ldb").unwrap();
        assert_eq!(ldb.compression(), CompressionMethod::Stored);
    }

    #[test]
    fn reads_only_up_to_the_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("000022.log");
        fs::write(&file, b"0123456789").unwrap();
        let out = tmp.path().join("b.dsebak");
        let source = SourceFile {
            name: "server/worlds/w/db/000022.log".into(),
            path: file.clone(),
            limit: 4,
            optional: false,
        };
        let written = write_archive(std::slice::from_ref(&source), manifest(), &out, &mut |_| {}).unwrap();
        assert_eq!(written.files[0].size, 4);
        let mut zip = zip::ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
        let mut text = String::new();
        zip.by_name(&source.name).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "0123");

        // 목록보다 짧아진 파일은 실패한다
        let short = SourceFile { limit: 20, ..source };
        assert!(write_archive(&[short], manifest(), &out, &mut |_| {}).is_err());
    }

    #[test]
    fn skips_optional_files_that_vanished() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("b.dsebak");
        let gone = SourceFile {
            name: "logs/server/1.log".into(),
            path: tmp.path().join("missing.log"),
            limit: 10,
            optional: true,
        };
        let written = write_archive(std::slice::from_ref(&gone), manifest(), &out, &mut |_| {}).unwrap();
        assert!(written.files.is_empty());
        let required = SourceFile { optional: false, ..gone };
        assert!(write_archive(&[required], manifest(), &out, &mut |_| {}).is_err());
    }

    #[test]
    fn rejects_tampered_or_extended_archives() {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        sample_tree(&server);
        let good = tmp.path().join("good.dsebak");
        let written = write_archive(&sources(&server), manifest(), &good, &mut |_| {}).unwrap();

        // 같은 매니페스트에 내용만 다른 파일
        let mut changed = written.clone();
        changed.files[0].sha256 = "0".repeat(64);
        let bad = tmp.path().join("bad.dsebak");
        rewrite(&good, &bad, &changed, None);
        assert!(verify_archive(&bad, &mut |_| {}).is_err());

        // 목록에 없는 항목이 끼어 있음
        let extra = tmp.path().join("extra.dsebak");
        rewrite(&good, &extra, &written, Some("server/evil.txt"));
        assert!(verify_archive(&extra, &mut |_| {}).is_err());

        // 빠진 파일
        let mut missing = written.clone();
        missing.files.push(BackupFile { path: "server/gone.txt".into(), size: 1, sha256: "0".repeat(64) });
        let lost = tmp.path().join("lost.dsebak");
        rewrite(&good, &lost, &missing, None);
        assert!(verify_archive(&lost, &mut |_| {}).is_err());
    }

    /// `from`의 파일들을 그대로 옮기고 매니페스트를 바꿔 쓴다
    fn rewrite(from: &Path, to: &Path, manifest: &BackupManifest, extra: Option<&str>) {
        let mut src = zip::ZipArchive::new(fs::File::open(from).unwrap()).unwrap();
        let mut zip = zip::ZipWriter::new(fs::File::create(to).unwrap());
        for i in 0..src.len() {
            let mut entry = src.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            if name == MANIFEST_NAME {
                continue;
            }
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(&data).unwrap();
        }
        if let Some(name) = extra {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.start_file(MANIFEST_NAME, SimpleFileOptions::default()).unwrap();
        zip.write_all(&serde_json::to_vec(manifest).unwrap()).unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn official_files_match_by_size_and_crc() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("bds.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        zip.start_file("bedrock_server.exe", SimpleFileOptions::default()).unwrap();
        zip.write_all(b"official exe").unwrap();
        zip.start_file("server.properties", SimpleFileOptions::default()).unwrap();
        zip.write_all(b"level-name=Bedrock level\n").unwrap();
        zip.finish().unwrap();
        let official = OfficialFiles::load(&zip_path).unwrap();
        assert_eq!(official.len(), 2);

        let server = tmp.path().join("server");
        fs::create_dir_all(&server).unwrap();
        fs::write(server.join("bedrock_server.exe"), b"official exe").unwrap();
        fs::write(server.join("server.properties"), b"level-name=My World!!!!\n").unwrap();
        fs::write(server.join("allowlist.json"), b"[]").unwrap();
        let exe = server.join("bedrock_server.exe");
        let crc = &mut |p: &Path| file_crc32(p);
        assert!(official.is_unchanged("bedrock_server.exe", &exe, 12, crc).unwrap());
        // 같은 크기지만 내용이 다름
        let props = server.join("server.properties");
        assert!(!official.is_unchanged("server.properties", &props, 25, crc).unwrap());
        assert!(!official.is_unchanged("allowlist.json", &server.join("allowlist.json"), 2, crc).unwrap());
    }

    #[test]
    fn links_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        fs::create_dir_all(&server).unwrap();
        let outside = tmp.path().join("secret.txt");
        fs::write(&outside, b"x").unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, server.join("link.txt")).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&outside, server.join("link.txt")).is_ok();
        if linked {
            let mut out = Vec::new();
            assert!(collect_files(&server, "server/", &mut |_, _, _| Ok(true), &mut out).is_err());
        }
    }
}
