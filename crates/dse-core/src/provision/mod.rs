//! 서버 설치(프로비저닝): 버전 조회, 다운로드, 검증, 압축 해제, 설정 적용

pub mod allowlist;
pub mod bedrock;
pub mod config_keys;
pub mod java;
pub mod java_players;
pub mod manifest;
pub mod mariadb;
pub mod mod_loader;
pub mod network;
pub mod permissions;
pub mod ports;
pub mod properties;
pub mod settings;

use std::{path::Path, sync::OnceLock, time::Duration};

use tokio::io::AsyncWriteExt;

use crate::{CoreError, CoreResult, ENGINE_VERSION};

/// 공유 HTTP 클라이언트. 처음 필요할 때 만든다 (유휴 엔진 메모리 절약).
pub(crate) fn http_client() -> CoreResult<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    // TLS 암호 구현은 ring 사용 (aws-lc-rs보다 작음, D-017). 이미 설치돼 있으면 무시.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .user_agent(format!("DoteuuServerEngine/{ENGINE_VERSION}"))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .https_only(true)
        .build()
        .map_err(|e| CoreError::Network(format!("cannot create HTTP client: {e}")))?;
    Ok(CLIENT.get_or_init(|| client))
}

/// URL을 `dest`로 스트리밍 다운로드한다. 임시 파일(`.part`)에 받은 뒤 완료되면 교체.
/// `on_progress(받은 바이트, 전체 바이트)`는 일정 간격으로 호출된다.
pub(crate) async fn download_to(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    part_suffix: &str,
    on_progress: impl FnMut(u64, Option<u64>),
) -> CoreResult<u64> {
    download_request_to(client.get(url), dest, part_suffix, on_progress).await
}

/// [`download_to`]와 같되 요청(헤더 등)을 부르는 쪽이 만든다
pub(crate) async fn download_request_to(
    request: reqwest::RequestBuilder,
    dest: &Path,
    part_suffix: &str,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> CoreResult<u64> {
    const REPORT_EVERY: u64 = 512 * 1024;
    let part = dest.with_extension(format!("{part_suffix}.part"));
    let net = |e: reqwest::Error| CoreError::Network(format!("download failed: {e}"));

    let result = async {
        let mut resp = request
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(net)?;
        let total = resp.content_length();
        let mut file = tokio::fs::File::create(&part)
            .await
            .map_err(|e| CoreError::io(&part, e))?;
        let mut done = 0u64;
        let mut last_report = 0u64;
        on_progress(0, total);
        while let Some(chunk) = resp.chunk().await.map_err(net)? {
            file.write_all(&chunk)
                .await
                .map_err(|e| CoreError::io(&part, e))?;
            done += chunk.len() as u64;
            if done - last_report >= REPORT_EVERY {
                last_report = done;
                on_progress(done, total);
            }
        }
        file.sync_all().await.map_err(|e| CoreError::io(&part, e))?;
        drop(file);
        if let Some(total) = total
            && total != done
        {
            return Err(CoreError::Network(format!(
                "download incomplete: {done} of {total} bytes"
            )));
        }
        on_progress(done, total);
        tokio::fs::rename(&part, dest)
            .await
            .map_err(|e| CoreError::io(dest, e))?;
        Ok(done)
    }
    .await;

    if result.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    result
}
