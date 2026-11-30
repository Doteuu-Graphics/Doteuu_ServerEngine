//! Google 로그인(데스크톱 루프백 + PKCE)과 Drive v3 호출 (M3-6, D-056)
//!
//! 범위는 `drive.file` 하나다. 접속 주소는 [`Endpoints`]로 바꿀 수 있어 시험에서는 가짜 서버를 쓴다.

use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use crate::{CoreError, CoreResult};

pub const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
pub const FOLDER_MIME: &str = "application/vnd.google-apps.folder";
/// 재개 가능 업로드 조각 (256KiB의 배수)
pub const UPLOAD_CHUNK: usize = 32 * 256 * 1024;
/// 끊긴 업로드를 이어 보내는 최대 횟수
const UPLOAD_RETRIES: u32 = 5;

/// Google 주소. 기본값은 실제 서비스다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    pub auth: String,
    pub token: String,
    pub revoke: String,
    pub api: String,
    pub upload: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
            api: "https://www.googleapis.com/drive/v3".into(),
            upload: "https://www.googleapis.com/upload/drive/v3".into(),
        }
    }
}

/// Google Cloud의 "데스크톱 앱" 클라이언트. 보안 비밀번호는 데스크톱 앱에서 비밀이 아니다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCreds {
    pub client_id: String,
    pub client_secret: String,
}

impl ClientCreds {
    pub fn validate(&self) -> CoreResult<()> {
        let ok_id = self.client_id.ends_with(".apps.googleusercontent.com")
            && self.client_id.len() <= 200
            && self.client_id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'));
        let ok_secret = !self.client_secret.is_empty()
            && self.client_secret.len() <= 200
            && self.client_secret.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        if ok_id && ok_secret {
            Ok(())
        } else {
            Err(CoreError::InvalidInput(
                "enter the client ID (…apps.googleusercontent.com) and client secret of a Desktop app client".into(),
            ))
        }
    }
}

/// PKCE 검증값과 도전값 (S256)
#[derive(Debug, Clone)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> CoreResult<Self> {
        let verifier = random_token(48)?;
        let digest = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
        Ok(Self { challenge: base64url(digest.as_ref()), verifier })
    }
}

/// URL에 그대로 쓸 수 있는 무작위 문자열 (`bytes`바이트 → base64url)
pub fn random_token(bytes: usize) -> CoreResult<String> {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).map_err(|e| CoreError::Internal(format!("no randomness: {e}")))?;
    Ok(base64url(&raw))
}

fn base64url(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..=chunk.len() {
            out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// x-www-form-urlencoded 본문
fn form(pairs: &[(&str, &str)]) -> String {
    let mut u = Url::parse("http://form.invalid/").expect("static url");
    u.query_pairs_mut().extend_pairs(pairs);
    u.query().unwrap_or_default().to_owned()
}

/// 로그인 화면 주소
pub fn auth_url(ep: &Endpoints, creds: &ClientCreds, redirect: &str, state: &str, pkce: &Pkce) -> CoreResult<String> {
    let url = Url::parse_with_params(
        &ep.auth,
        &[
            ("client_id", creds.client_id.as_str()),
            ("redirect_uri", redirect),
            ("response_type", "code"),
            ("scope", SCOPE),
            ("state", state),
            ("code_challenge", pkce.challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("access_type", "offline"),
            ("prompt", "consent"),
        ],
    )
    .map_err(|e| CoreError::Internal(format!("bad auth endpoint: {e}")))?;
    Ok(url.into())
}

/// 로그인 뒤 돌아온 주소에서 (code, state)를 꺼낸다. 사용자가 거부했으면 오류다.
pub fn parse_redirect(url_or_query: &str) -> CoreResult<(String, String)> {
    let text = url_or_query.trim();
    let query = match text.split_once('?') {
        Some((_, q)) => q,
        None => text,
    };
    let query = query.split('#').next().unwrap_or_default();
    let u = Url::parse(&format!("http://x/?{query}")).map_err(|_| CoreError::InvalidInput("not a sign-in address".into()))?;
    let mut code = None;
    let mut state = None;
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => return Err(CoreError::InvalidInput(format!("Google sign-in was not completed ({v})"))),
            _ => {}
        }
    }
    match (code, state) {
        (Some(c), Some(s)) if !c.is_empty() && !s.is_empty() => Ok((c, s)),
        _ => Err(CoreError::InvalidInput("the address has no sign-in code".into())),
    }
}

/// 브라우저가 돌아올 때까지 루프백에서 기다린다. 다른 요청(파비콘 등)은 무시한다.
pub async fn wait_for_redirect(listener: TcpListener) -> CoreResult<String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(|e| CoreError::Network(e.to_string()))?;
        let mut buf = vec![0u8; 8192];
        let mut len = 0;
        // 요청 줄과 헤더 끝까지 읽는다 (본문은 없다)
        while len < buf.len() {
            let n = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf[len..])).await {
                Ok(Ok(n)) => n,
                _ => 0,
            };
            if n == 0 {
                break;
            }
            len += n;
            if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf[..len]);
        let target = head
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("GET "))
            .and_then(|l| l.split(' ').next())
            .unwrap_or_default()
            .to_owned();
        let is_callback = target.contains("code=") || target.contains("error=");
        let body = if is_callback {
            "<!doctype html><meta charset=utf-8><title>도트 서버 엔진</title><body style=\"font-family:sans-serif;padding:40px\"><h2>Google 계정 연결을 받았어요</h2><p>이 창을 닫고 앱으로 돌아가세요.</p>"
        } else {
            ""
        };
        let status = if is_callback { "200 OK" } else { "404 Not Found" };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
        if is_callback {
            return Ok(target);
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub expires_in: u64,
    #[serde(default)]
    pub refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct OAuthError {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

async fn token_request(client: &reqwest::Client, ep: &Endpoints, body: String) -> CoreResult<TokenResponse> {
    let resp = client
        .post(&ep.token)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| CoreError::Network(format!("Google sign-in failed: {e}")))?;
    let status = resp.status();
    let bytes = resp.bytes().await.map_err(|e| CoreError::Network(e.to_string()))?;
    if status.is_success() {
        return serde_json::from_slice(&bytes).map_err(|e| CoreError::Network(format!("bad token response: {e}")));
    }
    let detail = serde_json::from_slice::<OAuthError>(&bytes)
        .map(|e| format!("{}{}", e.error, e.error_description.map(|d| format!(": {d}")).unwrap_or_default()))
        .unwrap_or_else(|_| status.to_string());
    if detail.starts_with("invalid_grant") {
        return Err(CoreError::Conflict(format!(
            "the Google connection has expired or was revoked; connect again ({detail})"
        )));
    }
    Err(CoreError::Network(format!("Google sign-in failed ({detail})")))
}

pub async fn exchange_code(
    client: &reqwest::Client,
    ep: &Endpoints,
    creds: &ClientCreds,
    code: &str,
    verifier: &str,
    redirect: &str,
) -> CoreResult<TokenResponse> {
    let body = form(&[
        ("client_id", &creds.client_id),
        ("client_secret", &creds.client_secret),
        ("code", code),
        ("code_verifier", verifier),
        ("grant_type", "authorization_code"),
        ("redirect_uri", redirect),
    ]);
    token_request(client, ep, body).await
}

pub async fn refresh(client: &reqwest::Client, ep: &Endpoints, creds: &ClientCreds, refresh_token: &str) -> CoreResult<TokenResponse> {
    let body = form(&[
        ("client_id", &creds.client_id),
        ("client_secret", &creds.client_secret),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ]);
    token_request(client, ep, body).await
}

/// 연결 해제 때 Google 쪽 권한도 거둔다 (실패해도 이 기기의 토큰은 지운다)
pub async fn revoke(client: &reqwest::Client, ep: &Endpoints, token: &str) {
    let _ = client
        .post(&ep.revoke)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form(&[("token", token)]))
        .send()
        .await;
}

/// Drive 파일 정보
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "number_string")]
    pub size: Option<u64>,
    #[serde(default)]
    pub created_time: Option<String>,
    #[serde(default)]
    pub app_properties: std::collections::BTreeMap<String, String>,
}

/// Drive는 크기를 문자열로 준다
fn number_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(match v {
        Some(serde_json::Value::String(s)) => s.parse().ok(),
        Some(serde_json::Value::Number(n)) => n.as_u64(),
        _ => None,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileList {
    #[serde(default)]
    files: Vec<DriveFile>,
    #[serde(default)]
    next_page_token: Option<String>,
}

/// 접근 토큰을 쥔 Drive 호출
pub struct Drive<'a> {
    pub client: &'a reqwest::Client,
    pub ep: &'a Endpoints,
    pub token: &'a str,
}

const FILE_FIELDS: &str = "id,name,size,createdTime,appProperties";

/// 403 응답에서 사람이 고칠 수 있는 이유
fn forbidden_reason(body: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let reason = v["error"]["errors"][0]["reason"].as_str().or_else(|| v["error"]["status"].as_str()).unwrap_or("");
    match reason {
        "accessNotConfigured" | "SERVICE_DISABLED" => "the Google Drive API is not enabled in the Google Cloud project".into(),
        "storageQuotaExceeded" => "the Google Drive storage of this account is full; free some space or connect another account".into(),
        "insufficientPermissions" | "PERMISSION_DENIED" if body.contains("scope") => {
            "the Drive permission was not allowed; disconnect and connect again, keeping the Drive checkbox on".into()
        }
        _ => v["error"]["message"].as_str().unwrap_or("no details").chars().take(200).collect(),
    }
}

/// Drive 검색식 안의 문자열 (작은따옴표·역슬래시 이스케이프)
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

impl Drive<'_> {
    async fn check(resp: reqwest::Response, what: &str) -> CoreResult<reqwest::Response> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let text = resp.text().await.unwrap_or_default();
        let short: String = text.chars().take(300).collect();
        Err(match status {
            StatusCode::UNAUTHORIZED => CoreError::Conflict(format!("Google rejected the connection; connect again ({what})")),
            // 이유를 남긴다: Drive API가 꺼져 있음, 권한(drive.file) 체크를 풀고 허용함, 사용량 한도 등
            StatusCode::FORBIDDEN => {
                tracing::warn!("Google Drive {what} refused (403): {short}");
                CoreError::Conflict(format!("Google Drive refused {what} (403): {}", forbidden_reason(&text)))
            }
            StatusCode::NOT_FOUND => CoreError::InvalidInput(format!("{what}: not found in Google Drive")),
            _ => CoreError::Network(format!("Google Drive {what} failed ({status}): {short}")),
        })
    }

    /// 검색식에 맞는 파일 (휴지통 제외, 모든 쪽)
    pub async fn list(&self, q: &str) -> CoreResult<Vec<DriveFile>> {
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut params = vec![
                ("q", format!("({q}) and trashed=false")),
                ("fields", format!("nextPageToken,files({FILE_FIELDS})")),
                ("pageSize", "1000".to_owned()),
                ("spaces", "drive".to_owned()),
            ];
            if let Some(token) = &page {
                params.push(("pageToken", token.clone()));
            }
            let url = Url::parse_with_params(&format!("{}/files", self.ep.api), &params)
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            let resp = self.client.get(url).bearer_auth(self.token).send().await.map_err(net)?;
            let list: FileList = Self::check(resp, "list").await?.json().await.map_err(net)?;
            out.extend(list.files);
            match list.next_page_token {
                Some(t) if !t.is_empty() => page = Some(t),
                _ => return Ok(out),
            }
        }
    }

    /// 표시용 속성이 붙은 전용 폴더를 찾고, 없으면 만든다
    pub async fn ensure_folder(&self, name: &str) -> CoreResult<String> {
        let q = format!(
            "mimeType={} and appProperties has {{ key='dseRoot' and value='1' }}",
            quote(FOLDER_MIME)
        );
        if let Some(found) = self.list(&q).await?.into_iter().next() {
            return Ok(found.id);
        }
        let body = serde_json::json!({ "name": name, "mimeType": FOLDER_MIME, "appProperties": { "dseRoot": "1" } });
        let url = format!("{}/files?fields=id", self.ep.api);
        let resp = self.client.post(url).bearer_auth(self.token).json(&body).send().await.map_err(net)?;
        #[derive(Deserialize)]
        struct Made {
            id: String,
        }
        let made: Made = Self::check(resp, "create folder").await?.json().await.map_err(net)?;
        Ok(made.id)
    }

    /// 재개 가능 업로드. 끊기면 서버가 받은 만큼을 물어 이어서 보낸다.
    pub async fn upload(
        &self,
        path: &Path,
        name: &str,
        parent: &str,
        app_properties: &serde_json::Value,
        progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> CoreResult<DriveFile> {
        let total = std::fs::metadata(path).map_err(|e| CoreError::io(path, e))?.len();
        let meta = serde_json::json!({ "name": name, "parents": [parent], "appProperties": app_properties });
        let url = format!("{}/files?uploadType=resumable&fields={FILE_FIELDS}", self.ep.upload);
        let resp = self
            .client
            .post(url)
            .bearer_auth(self.token)
            .header("X-Upload-Content-Type", "application/octet-stream")
            .header("X-Upload-Content-Length", total.to_string())
            .json(&meta)
            .send()
            .await
            .map_err(net)?;
        let resp = Self::check(resp, "start upload").await?;
        let session = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| CoreError::Network("Google Drive did not give an upload address".into()))?
            .to_owned();

        let mut file = std::fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
        let mut sent = 0u64;
        let mut failures = 0u32;
        let mut buf = vec![0u8; UPLOAD_CHUNK];
        progress(0, total);
        loop {
            let n = if total == 0 {
                0
            } else {
                file.seek(SeekFrom::Start(sent)).map_err(|e| CoreError::io(path, e))?;
                let want = UPLOAD_CHUNK.min((total - sent) as usize);
                file.read_exact(&mut buf[..want]).map_err(|e| CoreError::io(path, e))?;
                want
            };
            let range = if total == 0 {
                "bytes */0".to_owned()
            } else {
                format!("bytes {}-{}/{}", sent, sent + n as u64 - 1, total)
            };
            let result = self
                .client
                .put(&session)
                .header("Content-Range", range)
                .body(buf[..n].to_vec())
                .send()
                .await;
            match result {
                Ok(resp) if resp.status().is_success() => {
                    progress(total, total);
                    return resp.json().await.map_err(net);
                }
                Ok(resp) if resp.status().as_u16() == 308 => {
                    sent = received(&resp).unwrap_or(sent + n as u64);
                    failures = 0;
                    progress(sent, total);
                }
                Ok(resp) if resp.status() == StatusCode::NOT_FOUND || resp.status() == StatusCode::GONE => {
                    return Err(CoreError::Network("the upload session expired; try again".into()));
                }
                Ok(resp) if !resp.status().is_server_error() && resp.status() != StatusCode::TOO_MANY_REQUESTS => {
                    let status = resp.status();
                    return Err(Self::check(resp, "upload")
                        .await
                        .err()
                        .unwrap_or_else(|| CoreError::Network(format!("unexpected upload answer {status}"))));
                }
                // 네트워크 오류·서버 오류: 받은 양을 묻고 이어서 보낸다
                _ => {
                    failures += 1;
                    if failures > UPLOAD_RETRIES {
                        return Err(CoreError::Network("the upload kept failing; try again later".into()));
                    }
                    tokio::time::sleep(Duration::from_secs(1 << failures.min(5))).await;
                    sent = self.upload_status(&session, total).await?;
                }
            }
        }
    }

    /// 재개 가능 업로드에서 서버가 받은 바이트 수
    async fn upload_status(&self, session: &str, total: u64) -> CoreResult<u64> {
        let resp = self
            .client
            .put(session)
            .header("Content-Range", format!("bytes */{total}"))
            .body(Vec::new())
            .send()
            .await
            .map_err(net)?;
        match resp.status().as_u16() {
            308 => Ok(received(&resp).unwrap_or(0)),
            200 | 201 => Ok(total),
            _ => Err(CoreError::Network(format!("cannot resume the upload ({})", resp.status()))),
        }
    }

    /// 파일 내용을 `dst`로 받는다
    pub async fn download(&self, file_id: &str, dst: &Path, progress: &mut (dyn FnMut(u64) + Send)) -> CoreResult<u64> {
        let url = format!("{}/files/{}?alt=media", self.ep.api, encode_segment(file_id));
        let resp = self.client.get(url).bearer_auth(self.token).send().await.map_err(net)?;
        let mut resp = Self::check(resp, "download").await?;
        let mut out = tokio::fs::File::create(dst).await.map_err(|e| CoreError::io(dst, e))?;
        let mut done = 0u64;
        while let Some(chunk) = resp.chunk().await.map_err(net)? {
            out.write_all(&chunk).await.map_err(|e| CoreError::io(dst, e))?;
            done += chunk.len() as u64;
            progress(done);
        }
        out.sync_all().await.map_err(|e| CoreError::io(dst, e))?;
        Ok(done)
    }

    pub async fn delete(&self, file_id: &str) -> CoreResult<()> {
        let url = format!("{}/files/{}", self.ep.api, encode_segment(file_id));
        let resp = self.client.delete(url).bearer_auth(self.token).send().await.map_err(net)?;
        Self::check(resp, "delete").await.map(|_| ())
    }

    /// 연결한 계정의 이메일 (표시용, 실패하면 없음)
    pub async fn account_email(&self) -> Option<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct About {
            user: Option<User>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct User {
            email_address: Option<String>,
        }
        let url = format!("{}/about?fields=user(emailAddress)", self.ep.api);
        let resp = self.client.get(url).bearer_auth(self.token).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.json::<About>().await.ok()?.user?.email_address
    }
}

/// `Range: bytes=0-N` → N+1
fn received(resp: &reqwest::Response) -> Option<u64> {
    let range = resp.headers().get("range")?.to_str().ok()?;
    let end = range.strip_prefix("bytes=")?.split('-').nth(1)?;
    end.parse::<u64>().ok().map(|e| e + 1)
}

fn encode_segment(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect()
}

fn net(e: reqwest::Error) -> CoreError {
    CoreError::Network(format!("Google Drive request failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_answers_say_what_to_fix() {
        let full = r#"{"error":{"errors":[{"reason":"storageQuotaExceeded"}],"message":"The user's Drive storage quota has been exceeded."}}"#;
        assert!(forbidden_reason(full).contains("storage of this account is full"));
        let off = r#"{"error":{"errors":[{"reason":"accessNotConfigured"}],"message":"Drive API has not been used"}}"#;
        assert!(forbidden_reason(off).contains("not enabled"));
        assert_eq!(forbidden_reason("not json"), "no details");
    }

    #[test]
    fn base64url_matches_known_values() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        // RFC 7636 부록 B의 예
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let digest = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
        assert_eq!(base64url(digest.as_ref()), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn auth_url_has_pkce_and_scope() {
        let creds = ClientCreds { client_id: "abc.apps.googleusercontent.com".into(), client_secret: "GOCSPX-x".into() };
        let pkce = Pkce::new().unwrap();
        let url = auth_url(&Endpoints::default(), &creds, "http://127.0.0.1:5555", "st", &pkce).unwrap();
        let u = Url::parse(&url).unwrap();
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        assert_eq!(q["scope"], SCOPE);
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["code_challenge"], pkce.challenge);
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:5555");
        assert!(!url.contains("GOCSPX"), "secret must not be in the browser URL");
        assert!(pkce.verifier.len() >= 43);
    }

    #[test]
    fn redirects_are_parsed_or_rejected() {
        assert_eq!(
            parse_redirect("http://127.0.0.1:5555/?state=s1&code=4%2F0Abc&scope=x").unwrap(),
            ("4/0Abc".to_owned(), "s1".to_owned())
        );
        assert!(parse_redirect("/?code=x&state=y").is_ok());
        assert!(parse_redirect("http://127.0.0.1:5555/?error=access_denied&state=s1").is_err());
        assert!(parse_redirect("hello").is_err());
    }

    #[test]
    fn credentials_are_checked() {
        let ok = ClientCreds { client_id: "123-abc.apps.googleusercontent.com".into(), client_secret: "GOCSPX-a_b".into() };
        assert!(ok.validate().is_ok());
        let bad = ClientCreds { client_id: "evil\"".into(), client_secret: "x".into() };
        assert!(bad.validate().is_err());
        assert_eq!(quote("a'b\\c"), "'a\\'b\\\\c'");
        assert_eq!(encode_segment("1a/../x"), "1ax");
    }

    #[tokio::test]
    async fn loopback_ignores_other_requests_and_answers_the_callback() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let waiter = tokio::spawn(wait_for_redirect(listener));
        let send = |path: &'static str| async move {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        };
        assert!(send("/favicon.ico").await.starts_with("HTTP/1.1 404"));
        assert!(send("/?code=abc&state=s").await.starts_with("HTTP/1.1 200"));
        assert_eq!(waiter.await.unwrap().unwrap(), "/?code=abc&state=s");
    }
}
