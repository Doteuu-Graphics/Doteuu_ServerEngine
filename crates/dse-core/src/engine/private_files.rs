//! 비공개 배포 파일 받기 (M7)
//!
//! 퍼블리셔는 공개하면 안 되는 서버 파일(유료 플러그인 등)을 비공개 GitHub 저장소의 릴리스 파일로 올리고,
//! 명세에는 `https://api.github.com/repos/<계정>/<저장소>/releases/assets/<번호>`를 적는다
//! (Core `HOSTING.md` "비공개 파일"). 엔진은 사람이 넣은 읽기 전용 토큰으로 그 저장소의 파일만 받는다.
//! 토큰은 비밀값 저장소에만 두고, 적어 둔 저장소의 그 주소로만 보낸다.

use reqwest::{RequestBuilder, Url};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Engine;
use crate::{
    CoreError, CoreResult, Principal,
    authz::{Access, authorize},
    provision::{http_client, manifest::FileEntry},
};

const KEY: &str = "distribution.private";
const HOST: &str = "api.github.com";

/// 토큰과 그 토큰을 쓸 저장소 하나 (`owner/repo`)
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct PrivateRepo {
    pub(super) repo: String,
    pub(super) token: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivateFilesView {
    /// 토큰을 넣어 둔 저장소 (토큰 값은 보내지 않는다)
    pub repo: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePrivateFiles {
    /// `owner/repo`나 GitHub 주소. 비우면 지운다
    pub repo: String,
    #[serde(default)]
    pub token: String,
}

/// 비공개 파일 주소가 가리키는 저장소 (`owner/repo`). 다른 주소면 `None`
fn asset_repo(url: &Url) -> Option<String> {
    if url.scheme() != "https" || url.host_str() != Some(HOST) || url.port().is_some() {
        return None;
    }
    let parts: Vec<&str> = url.path_segments()?.collect();
    match parts[..] {
        ["repos", o, r, "releases", "assets", id] if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => Some(format!("{o}/{r}")),
        _ => None,
    }
}

/// 입력한 저장소를 `owner/repo`로 (주소를 붙여 넣어도 된다)
fn parse_repo(text: &str) -> Option<String> {
    let t = text.trim().trim_end_matches('/');
    let t = t.strip_prefix("https://github.com/").unwrap_or(t);
    let t = t.strip_suffix(".git").unwrap_or(t);
    let (owner, repo) = t.split_once('/')?;
    let ok = |s: &str, extra: &str| {
        !s.is_empty() && s.len() <= 100 && !s.starts_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
    };
    (ok(owner, "-") && ok(repo, "-_.")).then(|| format!("{owner}/{repo}"))
}

/// 받을 주소의 요청. 비공개 파일 주소면 토큰을 붙이고, 맞는 토큰이 없으면 알린다
pub(super) fn get(url: &str, auth: Option<&PrivateRepo>) -> CoreResult<RequestBuilder> {
    let client = http_client()?;
    let Some(repo) = Url::parse(url).ok().and_then(|u| asset_repo(&u)) else { return Ok(client.get(url)) };
    match auth {
        // 저장소가 다르면 토큰을 보내지 않는다. 파일을 줄 때 GitHub가 넘기는 다른 호스트로는 reqwest가 토큰을 뗀다
        Some(a) if a.repo.eq_ignore_ascii_case(&repo) => Ok(client
            .get(url)
            .bearer_auth(&a.token)
            .header("Accept", "application/octet-stream")
            .header("X-GitHub-Api-Version", "2022-11-28")),
        _ => Err(CoreError::Conflict(format!("files from the private repository {repo} need its read-only token"))),
    }
}

/// 지금 토큰으로는 받을 수 없는 비공개 저장소들
pub(super) fn missing(files: &[FileEntry], auth: Option<&PrivateRepo>) -> Vec<String> {
    let repos = |f: &FileEntry| f.sources.iter().map(|s| Url::parse(s).ok().and_then(|u| asset_repo(&u))).collect::<Vec<_>>();
    let mut out: Vec<String> = files
        .iter()
        .filter(|f| f.direct)
        // 공개 주소가 하나라도 있으면 그쪽으로 받는다
        .filter_map(|f| repos(f).into_iter().collect::<Option<Vec<_>>>())
        .filter(|r| !r.iter().any(|r| auth.is_some_and(|a| a.repo.eq_ignore_ascii_case(r))))
        .flatten()
        .collect();
    out.sort();
    out.dedup();
    out
}

/// 사람이 허락한 호스트에 비공개 저장소의 호스트를 더한다 (토큰을 넣은 것이 곧 허락)
pub(super) fn trusted(hosts: &[String], auth: Option<&PrivateRepo>) -> Vec<String> {
    hosts.iter().cloned().chain(auth.map(|_| HOST.to_owned())).collect()
}

impl Engine {
    pub(super) fn private_repo(&self) -> Option<PrivateRepo> {
        self.secrets.get(KEY).ok().flatten().and_then(|t| serde_json::from_str(&t).ok())
    }

    pub fn private_files(&self, who: &Principal) -> CoreResult<PrivateFilesView> {
        authorize(who, Access::Admin)?;
        Ok(PrivateFilesView { repo: self.private_repo().map(|p| p.repo) })
    }

    /// 토큰을 넣거나(GitHub에서 확인한 뒤) 지운다. 사람만.
    pub async fn update_private_files(&self, who: &Principal, req: UpdatePrivateFiles) -> CoreResult<PrivateFilesView> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if req.repo.trim().is_empty() {
            self.secrets.remove(KEY)?;
            self.engine_admin_log(who, "distribution.privateOff", json!({}));
            return self.private_files(who);
        }
        let repo = parse_repo(&req.repo).ok_or_else(|| CoreError::InvalidInput("write the repository as owner/name".into()))?;
        let token = req.token.trim().to_owned();
        if token.len() < 20 || token.len() > 400 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(CoreError::InvalidInput("that does not look like a GitHub token".into()));
        }
        // 릴리스 목록을 읽을 수 있어야 파일도 받을 수 있다
        let url = format!("https://{HOST}/repos/{repo}/releases?per_page=1");
        let status = http_client()?
            .get(&url)
            .bearer_auth(&token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await
            .map_err(|e| CoreError::Network(format!("{HOST}: {e}")))?
            .status();
        match status.as_u16() {
            200..=299 => {}
            401 => return Err(CoreError::InvalidInput("GitHub does not accept this token (wrong or expired)".into())),
            403 | 404 => {
                return Err(CoreError::InvalidInput(format!("this token cannot read {repo} (it needs Contents: Read-only on that repository)")));
            }
            n => return Err(CoreError::Network(format!("{HOST} answered {n}"))),
        }
        let value = serde_json::to_string(&PrivateRepo { repo: repo.clone(), token }).expect("plain strings");
        self.secrets.set(KEY, &value)?;
        self.engine_admin_log(who, "distribution.private", json!({ "repo": repo }));
        self.private_files(who)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provision::manifest::{Reference, SyncPolicy};

    const URL: &str = "https://api.github.com/repos/o/work/releases/assets/12";

    fn auth(repo: &str) -> PrivateRepo {
        PrivateRepo { repo: repo.into(), token: "test-token".into() }
    }

    #[test]
    fn token_goes_only_to_its_own_repository() {
        let has = |url: &str, a: Option<&PrivateRepo>| get(url, a).map(|r| r.build().unwrap().headers().contains_key("authorization"));
        let a = auth("O/Work");
        assert!(has(URL, Some(&a)).unwrap());
        assert!(has(URL, None).is_err());
        assert!(has(URL, Some(&auth("o/other"))).is_err());
        for url in [
            "https://api.github.com/repos/o/work/contents/x",
            "https://api.github.com/repos/o/work/releases/assets/12/../../x",
            "https://api.github.com.example.com/repos/o/work/releases/assets/12",
            "https://api.github.com:8443/repos/o/work/releases/assets/12",
            "https://example.com/repos/o/work/releases/assets/12",
            "https://github.com/o/work/releases/download/dot-files/ab",
        ] {
            assert!(!has(url, Some(&a)).unwrap(), "{url}");
        }
    }

    #[test]
    fn reads_repository_names() {
        for t in ["o/work", " https://github.com/o/work/ ", "https://github.com/o/work.git"] {
            assert_eq!(parse_repo(t).as_deref(), Some("o/work"));
        }
        for t in ["", "work", "o/", "o/a/b", "o/..", "o/a b", "https://example.com/o/work"] {
            assert_eq!(parse_repo(t), None, "{t}");
        }
    }

    #[test]
    fn tells_which_repositories_need_a_token() {
        let entry = |sources: &[&str]| FileEntry {
            path: "plugins/a.jar".into(),
            archive: false,
            reference: Reference { url: sources[0].into(), size: 1, sha256: None, sha512: None },
            sources: sources.iter().map(|s| (*s).to_owned()).collect(),
            inside: None,
            direct: true,
            sync: SyncPolicy::Enforce,
            unpacked_size: None,
            name: None,
            version: None,
            project: None,
        };
        let files = [entry(&[URL]), entry(&["https://example.com/a", URL]), entry(&["https://example.com/a"])];
        assert_eq!(missing(&files, None), ["o/work"]);
        assert_eq!(missing(&files, Some(&auth("o/x"))), ["o/work"]);
        assert!(missing(&files, Some(&auth("o/work"))).is_empty());
        assert!(missing(&files[1..], None).is_empty());
    }
}
