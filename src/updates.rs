use crate::network::{self, Response};
use crate::signature::{SIGNATURE_BYTES, digest, verify};
use semver::Version;
use serde::Deserialize;
use std::time::Duration;
use windows::core::Result;

mod install;
mod pending;
pub(crate) use install::install_dir;
pub use install::{Installed, UPDATED, cleanup};
pub use pending::resume;
const MAX_EXE: usize = 64 * 1024 * 1024;
const RELEASE_KEY: &[u8] = include_bytes!("../plugin-kit/release.blob");

pub const REPOSITORY: &str = "https://github.com/wannong719-ui/st";
const RELEASES: &str = "https://github.com/wannong719-ui/st/releases";

const PAGES: (&str, &str) = ("wannong719-ui.github.io", "/st/latest.json");
const ATTACHMENT: (&str, &str) = (
    "github.com",
    "/wannong719-ui/st/releases/latest/download/latest.json",
);
const API: (&str, &str) = ("api.github.com", "/repos/wannong719-ui/st/releases/latest");
const MAX_MANIFEST: usize = 16 * 1024;

// Only the two fixed static origins can supply a pre-verified digest.
// The API fallback must fetch and verify the detached signature on download.
#[derive(Debug, PartialEq, Clone)]
pub struct Package {
    size: usize,
    // Preserve the proof so an interrupted install can be verified offline.
    verified: Option<(String, Vec<u8>)>,
}

impl Package {
    pub(crate) fn detached(size: usize) -> Self {
        Self {
            size,
            verified: None,
        }
    }
}

#[derive(Debug, PartialEq, Default)]
pub enum Status {
    #[default]
    Idle,
    Unpublished,
    Current,
    Available {
        tag: String,
        package: Option<Package>,
    },
    Downloading(u8),
    Ready(&'static str),
    Unavailable(&'static str),
    Failed(&'static str),
}

impl Status {
    pub fn message(&self) -> String {
        match self {
            Self::Idle => "检查 GitHub 上的最新正式版本".into(),
            Self::Unpublished => "暂无可用的正式版本".into(),
            Self::Current => "当前已是最新版本".into(),
            Self::Available { tag, .. } => format!("发现新版本 {tag}"),
            Self::Downloading(100) => "正在验证并保存更新…".into(),
            Self::Downloading(n) => format!("正在下载新版… {n}%，完成后自动重启"),
            Self::Ready(message) => (*message).into(),
            Self::Unavailable(text) | Self::Failed(text) => (*text).into(),
        }
    }

    pub fn action(&self) -> Option<(&'static str, String)> {
        // Only open a fixed GitHub origin and a validated release tag.
        match self {
            Self::Available { tag, package: None } => {
                Some(("查看版本", format!("{RELEASES}/tag/{tag}")))
            }
            Self::Unavailable(_) => Some(("浏览器下载", format!("{RELEASES}/latest"))),
            _ => None,
        }
    }
}

pub fn check() -> Status {
    if !crate::channel::STABLE {
        return Status::Failed("此渠道未启用正式版更新");
    }
    check_with(
        &Version::parse(env!("CARGO_PKG_VERSION")).unwrap(),
        network::metadata,
    )
}

fn check_with(
    current: &Version,
    mut fetch: impl FnMut(&str, &str, usize) -> Result<Response>,
) -> Status {
    for (host, path) in [PAGES, ATTACHMENT] {
        if let Ok(Response::Body(body)) = fetch(host, path, MAX_MANIFEST)
            && let Some(status) = manifest_status(&body, current)
        {
            return status;
        }
    }
    interpret(fetch(API.0, API.1, 1024 * 1024), current)
}

fn stable_version(tag: &str) -> Option<Version> {
    if tag.len() > 48 {
        return None;
    }
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
    version.pre.is_empty().then_some(version)
}

fn manifest_status(body: &[u8], current: &Version) -> Option<Status> {
    #[derive(Deserialize)]
    struct Manifest {
        schema: u8,
        tag_name: String,
        size: usize,
        sha256: String,
        signature: Vec<u8>,
    }
    let manifest = serde_json::from_slice::<Manifest>(body).ok()?;
    let tag = manifest.tag_name;
    let version = stable_version(&tag)?;
    if manifest.schema != 1
        || !tag.starts_with('v')
        || !version.build.is_empty()
        || !(1..=MAX_EXE).contains(&manifest.size)
    {
        return None;
    }
    // Never follow a manifest URL. The existing release signature binds the
    // exact tag, executable name and hash, even if a cache serves bad JSON.
    let line = format!("{}  st.exe", manifest.sha256);
    let hash = signed_hash(&tag, line.as_bytes(), &manifest.signature)?;
    match version.cmp_precedence(current) {
        std::cmp::Ordering::Less => None, // stale cache, continue looking
        std::cmp::Ordering::Equal => Some(Status::Current),
        std::cmp::Ordering::Greater => Some(Status::Available {
            tag,
            package: Some(Package {
                size: manifest.size,
                verified: Some((hash, manifest.signature)),
            }),
        }),
    }
}

fn interpret(response: Result<Response>, current: &Version) -> Status {
    let body = match response {
        Ok(Response::Body(body)) => body,
        Ok(Response::Status(404)) => return Status::Unpublished,
        Ok(Response::Status(403)) => return Status::Unavailable("更新请求被拒绝，请稍后重试"),
        Ok(Response::Status(429)) => return Status::Unavailable("更新请求过于频繁，请稍后重试"),
        Ok(Response::Status(_)) => return Status::Unavailable("更新服务暂时不可用，请稍后重试"),
        Err(_) => return Status::Unavailable("无法连接更新服务器，请检查网络"),
    };
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        #[serde(default)]
        assets: Vec<Asset>,
        #[serde(default)]
        draft: bool,
        #[serde(default)]
        prerelease: bool,
    }
    #[derive(Deserialize)]
    struct Asset {
        name: String,
        state: String,
        #[serde(default)]
        size: usize,
    }

    let invalid = Status::Unavailable("无法读取版本信息，请稍后重试");
    let Ok(release) = serde_json::from_slice::<Release>(&body) else {
        return invalid;
    };
    let tag = release.tag_name;
    let Some(version) = stable_version(&tag) else {
        return invalid;
    };
    if release.draft || release.prerelease {
        return invalid;
    }
    if version.cmp_precedence(current).is_gt() {
        let asset = |name: &str| {
            release
                .assets
                .iter()
                .find(|a| a.name == name && a.state == "uploaded")
        };
        let exe = asset("st.exe");
        let signed_size = exe.map(|a| a.size).filter(|size| {
            (1..=MAX_EXE).contains(size)
                && asset("SHA256SUMS.txt").is_some()
                && asset("st.exe.sig").is_some_and(|s| s.size == SIGNATURE_BYTES)
        });
        Status::Available {
            tag,
            package: signed_size.map(Package::detached),
        }
    } else {
        Status::Current
    }
}

impl Status {
    pub fn in_app_update(&self) -> bool {
        crate::channel::STABLE
            && matches!(
                self,
                Self::Available {
                    package: Some(_),
                    ..
                }
            )
    }
}

fn signed_hash(tag: &str, sums: &[u8], sig: &[u8]) -> Option<String> {
    let line = std::str::from_utf8(sums)
        .ok()?
        .trim_end_matches(['\n', '\r']);
    let hash = line.strip_suffix("  st.exe")?;
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // Only the release key can authorize a particular product, tag and digest.
    let payload = format!("ST Windows x64\n{tag}\n{line}\n");
    verify(RELEASE_KEY, payload.as_bytes(), sig).ok()?;
    Some(hash.to_owned())
}

// Retry only transient transport errors. Rate limits, signature failures and
// mismatched bytes must not cause a loop or a less strict download path.
fn retry(
    mut request: impl FnMut() -> Result<Response>,
    delay: Duration,
) -> std::result::Result<Vec<u8>, Status> {
    for attempt in 0..=1 {
        match request() {
            Ok(Response::Body(bytes)) => return Ok(bytes),
            Ok(Response::Status(403)) => {
                return Err(Status::Unavailable("下载请求被拒绝，请稍后重试"));
            }
            Ok(Response::Status(429)) => {
                return Err(Status::Unavailable("下载请求过于频繁，请稍后重试"));
            }
            Ok(Response::Status(408 | 500..=599)) | Err(_) if attempt == 0 => {
                std::thread::sleep(delay)
            }
            _ => break,
        }
    }
    Err(Status::Unavailable("无法下载更新，请检查网络后重试"))
}

pub fn download(tag: &str, package: Package, notify: impl FnMut(Status)) -> Status {
    if !crate::channel::STABLE {
        return Status::Failed("此渠道未启用正式版更新");
    }
    download_package(tag, package, notify, |path, limit, progress| {
        network::get_with_progress("github.com", path, limit, progress)
    })
    .map(
        |(bytes, signature)| match pending::save(tag, &signature, &bytes) {
            Ok(()) => Status::Ready("更新已就绪，正在准备重启"),
            Err(e) => {
                crate::log_error("保存 ST 更新失败", &e);
                Status::Failed("无法保存更新，请检查磁盘空间和目录权限")
            }
        },
    )
    .unwrap_or_else(|status| status)
}

fn download_package(
    tag: &str,
    package: Package,
    mut notify: impl FnMut(Status),
    mut request: impl FnMut(&str, usize, &mut dyn FnMut(usize)) -> Result<Response>,
) -> std::result::Result<(Vec<u8>, Vec<u8>), Status> {
    let size = package.size;
    if !(1..=MAX_EXE).contains(&size) || stable_version(tag).is_none() {
        return Err(Status::Failed("版本信息无效，已停止更新"));
    }
    let mut fetch = |file: &str, max, progress: &mut dyn FnMut(usize)| {
        let path = format!("/wannong719-ui/st/releases/download/{tag}/{file}");
        retry(|| request(&path, max, progress), Duration::from_millis(600))
    };
    let (expected, signature) = if let Some(proof) = package.verified {
        proof
    } else {
        let sums = fetch("SHA256SUMS.txt", 256, &mut |_| {})?;
        let sig = fetch("st.exe.sig", SIGNATURE_BYTES, &mut |_| {})?;
        let hash =
            signed_hash(tag, &sums, &sig).ok_or(Status::Failed("发布签名无效，已停止更新"))?;
        (hash, sig)
    };
    let mut last = 0;
    let bytes = fetch("st.exe", size, &mut |n| {
        let percent = (n * 100 / size) as u8;
        if percent > last {
            last = percent;
            notify(Status::Downloading(percent));
        }
    })?;
    if bytes.len() != size || !digest(&bytes).is_ok_and(|h| h == expected) {
        return Err(Status::Failed("文件校验失败，已停止更新"));
    }
    Ok((bytes, signature))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{Win32::Foundation::E_FAIL, core::Error};

    fn check_body(json: &str) -> Status {
        interpret(
            Ok(Response::Body(json.as_bytes().to_vec())),
            &Version::new(0, 2, 0),
        )
    }

    #[test]
    #[cfg(not(st_channel = "stable"))]
    fn local_builds_do_not_use_the_stable_updater() {
        assert_eq!(check(), Status::Failed("此渠道未启用正式版更新"));
        assert_eq!(
            download("v0.1.0", Package::detached(1), |_| panic!()),
            Status::Failed("此渠道未启用正式版更新")
        );
        assert!(!Status::Ready("").in_app_update());
    }

    #[test]
    fn release_and_plugin_keys_are_distinct() {
        assert_ne!(RELEASE_KEY, include_bytes!("../plugin-kit/publisher.blob"));
        assert_eq!(RELEASE_KEY.len(), 411);
        assert_eq!(&RELEASE_KEY[..4], b"RSA1");
    }

    #[test]
    #[ignore = "requires a signed ST_RELEASE_TEST_DIR and ST_RELEASE_TAG"]
    fn verifies_signed_release() {
        let Some(dir) = std::env::var_os("ST_RELEASE_TEST_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let tag = std::env::var("ST_RELEASE_TAG").unwrap();
        let exe = std::fs::read(dir.join("st.exe")).unwrap();
        let mut sums = std::fs::read(dir.join("SHA256SUMS.txt")).unwrap();
        let mut sig = std::fs::read(dir.join("st.exe.sig")).unwrap();
        assert_eq!(signed_hash(&tag, &sums, &sig), Some(digest(&exe).unwrap()));
        let cache = tempfile::tempdir().unwrap();
        let path = cache.path().join("pending");
        let old = Version::new(0, 0, 0);
        pending::write(&path, &tag, &sig, &exe).unwrap();
        assert_eq!(pending::take(&path, &old).unwrap().unwrap(), exe);
        assert!(pending::take(&path, &old).unwrap().is_none());
        pending::write(&path, &tag, &sig, &exe).unwrap();
        assert!(
            pending::take(&path, &stable_version(&tag).unwrap())
                .unwrap()
                .is_none()
        );
        let mut modified = exe.clone();
        modified[0] ^= 1;
        pending::write(&path, &tag, &sig, &modified).unwrap();
        assert!(pending::take(&path, &old).is_err());
        assert!(!path.exists());
        assert!(signed_hash(&format!("{tag}0"), &sums, &sig).is_none());
        sums[0] ^= 1;
        assert!(signed_hash(&tag, &sums, &sig).is_none());
        sums[0] ^= 1;
        sig[0] ^= 1;
        assert!(signed_hash(&tag, &sums, &sig).is_none());
    }

    // Public metadata only, generated from the signed v0.5.1 release.
    const SAMPLE: &[u8] = include_bytes!("updates/fixtures/v0.5.1.json");

    #[test]
    fn static_sources_stop_at_the_first_verified_release() {
        let old = Version::new(0, 4, 1);
        for failed in [false, true] {
            let mut seen = Vec::new();
            let result = check_with(&old, |host, path, limit| {
                seen.push(format!("{host}{path}"));
                assert_eq!(limit, MAX_MANIFEST);
                if failed && host == PAGES.0 {
                    return Ok(Response::Status(403));
                }
                Ok(Response::Body(SAMPLE.to_vec()))
            });
            assert!(
                matches!(result,Status::Available {tag,package:Some(Package{verified:Some(_),..})} if tag=="v0.5.1")
            );
            let mut expected = vec!["wannong719-ui.github.io/st/latest.json"];
            if failed {
                expected.push("github.com/wannong719-ui/st/releases/latest/download/latest.json");
            }
            assert_eq!(seen, expected);
        }
        assert_eq!(
            manifest_status(SAMPLE, &Version::new(0, 5, 1)),
            Some(Status::Current)
        );
        assert_eq!(manifest_status(SAMPLE, &Version::new(0, 5, 2)), None);
    }

    #[test]
    fn invalid_static_sources_fall_back_to_the_api() {
        let old = Version::new(0, 4, 1);
        let fixture: serde_json::Value = serde_json::from_slice(SAMPLE).unwrap();
        for (key, value) in [
            ("schema", serde_json::json!(2)),
            ("signature", serde_json::json!([])),
            ("sha256", serde_json::json!("0".repeat(64))),
            ("tag_name", serde_json::json!("v0.6.1")),
            ("tag_name", serde_json::json!("v1.2.3-rc.1")),
            ("size", serde_json::json!(MAX_EXE + 1)),
        ] {
            let mut bad = fixture.clone();
            bad[key] = value;
            let mut calls = 0;
            let result = check_with(&old, |host, path, _| {
                calls += 1;
                if host == PAGES.0 {
                    return Ok(Response::Body(serde_json::to_vec(&bad).unwrap()));
                }
                if host == ATTACHMENT.0 {
                    return Ok(Response::Body(b"<html>blocked</html>".to_vec()));
                }
                assert_eq!((host, path), API);
                Ok(Response::Body(br#"{"tag_name":"v0.6.0","assets":[{"name":"st.exe","state":"uploaded","size":6},{"name":"SHA256SUMS.txt","state":"uploaded"},{"name":"st.exe.sig","state":"uploaded","size":384}]}"#.to_vec()))
            });
            assert_eq!(calls, 3);
            assert_eq!(
                result,
                Status::Available {
                    tag: "v0.6.0".into(),
                    package: Some(Package::detached(6))
                }
            );
        }
        for key in ["draft", "prerelease"] {
            let body = format!(r#"{{"tag_name":"v1.0.0","{key}":true}}"#);
            assert!(matches!(check_body(&body), Status::Unavailable(_)));
        }
    }

    #[test]
    fn rate_limits_offer_a_browser_without_repeated_requests() {
        for code in [403, 429] {
            let mut calls = 0;
            let status = check_with(&Version::new(0, 4, 1), |host, _, _| {
                calls += 1;
                if host == PAGES.0 {
                    return Err(Error::from_hresult(E_FAIL));
                }
                if host == ATTACHMENT.0 {
                    return Ok(Response::Status(404));
                }
                Ok(Response::Status(code))
            });
            assert_eq!(calls, 3);
            assert_eq!(
                status.action(),
                Some(("浏览器下载", format!("{RELEASES}/latest")))
            );
            let mut attempts = 0;
            let err = retry(
                || {
                    attempts += 1;
                    Ok(Response::Status(code))
                },
                Duration::ZERO,
            );
            assert!(matches!(err, Err(Status::Unavailable(_))));
            assert_eq!(attempts, 1);
        }
    }

    #[test]
    fn retries_transient_downloads_once_and_rejects_bad_files() {
        let mut calls = 0;
        let bytes = retry(
            || {
                calls += 1;
                if calls == 1 {
                    return Ok(Response::Status(503));
                }
                Ok(Response::Body(vec![1, 2, 3]))
            },
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!(bytes, [1, 2, 3]);
        assert_eq!(calls, 2);
        let mut failures = 0;
        assert!(
            retry(
                || {
                    failures += 1;
                    Err(Error::from_hresult(E_FAIL))
                },
                Duration::ZERO
            )
            .is_err()
        );
        assert_eq!(failures, 2);

        let mut requests = 0;
        let result = download_package(
            "v0.5.1",
            Package {
                size: 3,
                verified: Some((digest(&bytes).unwrap(), vec![])),
            },
            |_| {},
            |path, limit, progress| {
                requests += 1;
                assert_eq!(path, "/wannong719-ui/st/releases/download/v0.5.1/st.exe");
                assert_eq!(limit, 3);
                progress(3);
                Ok(Response::Body(vec![1, 2, 4]))
            },
        );
        assert_eq!(requests, 1);
        let error = result.unwrap_err();
        assert!(matches!(error, Status::Failed(_)));
        assert!(error.action().is_none());
    }

    #[test]
    #[ignore = "requires live ST releases with latest.json"]
    fn live_update_sources_and_download() {
        let previous = Version::new(0, 5, 1);
        let mut releases = vec![];
        for first in [PAGES, ATTACHMENT, API] {
            let mut contacted = false;
            let found = check_with(&previous, |host, path, limit| {
                if (host, path) != first {
                    return Ok(Response::Status(503));
                }
                contacted = true;
                network::metadata(host, path, limit)
            });
            assert!(contacted);
            let Status::Available {
                tag,
                package: Some(package),
            } = found
            else {
                panic!("{}: {found:?}", first.0)
            };
            println!("{} -> {tag} ({} bytes)", first.0, package.size);
            assert_eq!(package.verified.is_some(), first != API);
            releases.push((tag, package));
        }
        assert!(
            releases
                .iter()
                .all(|r| r.0 == releases[0].0 && r.1.size == releases[0].1.size)
        );
        assert_eq!(releases[0], releases[1]);
        let mut hashes = Vec::new();
        // Exercise the disk cache in a temporary directory without starting ST.
        for (tag, package) in releases.into_iter().step_by(2) {
            let (bytes, signature) = download_package(
                &tag,
                package,
                |_| {},
                |path, limit, progress| {
                    network::get_with_progress("github.com", path, limit, progress)
                },
            )
            .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("pending");
            pending::write(&path, &tag, &signature, &bytes).unwrap();
            assert_eq!(
                pending::take(&path, &previous).unwrap(),
                Some(bytes.clone())
            );
            assert!(!path.exists());
            hashes.push(digest(&bytes).unwrap());
        }
        assert_eq!(hashes[0], hashes[1]);
        println!("verified st.exe SHA-256 {}", hashes[0]);
    }

    #[test]
    fn only_complete_releases_offer_installation() {
        let json = r#"{"tag_name":"v0.3.0","assets":[{"name":"st.exe","size":132,"state":"uploaded"},{"name":"SHA256SUMS.txt","state":"uploaded"},{"name":"st.exe.sig","state":"uploaded","size":384}]}"#;
        let ready = check_body(json);
        assert_eq!(ready.in_app_update(), crate::channel::STABLE);
        assert!(ready.action().is_none());
        for invalid in ["384", "132", "SHA256SUMS.txt", "st.exe.sig"] {
            assert!(!check_body(&json.replace(invalid, "0")).in_app_update());
        }
        let line = format!("{}  st.exe\r\n", "a".repeat(64));
        assert!(signed_hash("v0.3.0", line.as_bytes(), &[0; SIGNATURE_BYTES]).is_none());
    }

    #[test]
    fn distinguishes_missing_releases_from_failures() {
        let current = Version::new(0, 1, 0);
        assert_eq!(
            interpret(Ok(Response::Status(404)), &current),
            Status::Unpublished
        );
        for response in [
            Err(Error::from_hresult(E_FAIL)),
            Ok(Response::Status(429)),
            Ok(Response::Status(500)),
        ] {
            let status = interpret(response, &current);
            assert!(matches!(status, Status::Unavailable(_)));
            assert!(!status.message().contains("0x"));
            assert_eq!(
                status.action(),
                Some(("浏览器下载", format!("{RELEASES}/latest")))
            );
        }
    }

    #[test]
    fn compares_versions_and_only_offers_uploaded_windows_assets() {
        for v in ["v0.1.0", "0.2.0", "v0.2.0+build"] {
            assert_eq!(
                check_body(&format!(r#"{{"tag_name":"{v}"}}"#)),
                Status::Current
            );
        }
        let ready = check_body(
            r#"{"tag_name":"v0.10.0","assets":[{"name":"st.exe","state":"uploaded","browser_download_url":"https://example.org/"}]}"#,
        );
        assert_eq!(
            ready.action(),
            Some(("查看版本", format!("{RELEASES}/tag/v0.10.0")))
        );
        let missing =
            check_body(r#"{"tag_name":"v1.0.0","assets":[{"name":"st.exe","state":"starter"}]}"#);
        assert_eq!(
            missing.action(),
            Some(("查看版本", format!("{RELEASES}/tag/v1.0.0")))
        );
        for json in [
            "{}",
            r#"{"tag_name":"v1.0.0/other"}"#,
            r#"{"tag_name":"v1.0.0-rc.1"}"#,
        ] {
            assert!(matches!(check_body(json), Status::Unavailable(_)));
        }
    }
}
