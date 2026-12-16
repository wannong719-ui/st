use crate::network::{self, Response};
use crate::signature::{SIGNATURE_BYTES, digest, verify};
use semver::Version;
use serde::Deserialize;
use windows::core::Result;

mod install;
pub use install::{Installed, UPDATED, cleanup};
const MAX_EXE: usize = 64 * 1024 * 1024;
const RELEASE_KEY: &[u8] = include_bytes!("../plugin-kit/release.blob");

pub const REPOSITORY: &str = "https://github.com/wannong719-ui/st";
const RELEASES: &str = "https://github.com/wannong719-ui/st/releases";

#[derive(Debug, PartialEq, Default)]
pub enum Status {
    #[default]
    Idle,
    Unpublished,
    Current,
    Available {
        tag: String,
        has_exe: bool,
        signed_size: Option<usize>,
    },
    Downloading(u8),
    Ready(Vec<u8>),
    Failed(&'static str),
}

impl Status {
    pub fn message(&self) -> String {
        match self {
            Self::Idle => "检查 GitHub 上的最新正式版本".into(),
            Self::Unpublished => "暂无可用的正式版本".into(),
            Self::Current => "当前已是最新版本".into(),
            Self::Available { tag, .. } => format!("发现新版本 {tag}"),
            Self::Downloading(n) => format!("正在下载新版… {n}%"),
            Self::Ready(_) => "已验证发布签名和文件，重启后生效".into(),
            Self::Failed(text) => (*text).into(),
        }
    }

    pub fn action(&self) -> Option<(&'static str, String)> {
        // Only open a fixed GitHub origin and a validated release tag.
        match self {
            Self::Available {
                tag, has_exe: true, ..
            } => Some(("下载新版", format!("{RELEASES}/download/{tag}/st.exe"))),
            Self::Available {
                tag,
                has_exe: false,
                ..
            } => Some(("查看版本", format!("{RELEASES}/tag/{tag}"))),
            _ => None,
        }
    }
}

pub fn check() -> Status {
    if !crate::channel::STABLE {
        return Status::Failed("此渠道未启用正式版更新");
    }
    let response = network::get(
        "api.github.com",
        "/repos/wannong719-ui/st/releases/latest",
        1024 * 1024,
    );
    interpret(
        response,
        &Version::parse(env!("CARGO_PKG_VERSION")).unwrap(),
    )
}

fn interpret(response: Result<Response>, current: &Version) -> Status {
    let body = match response {
        Ok(Response::Body(body)) => body,
        Ok(Response::Status(404)) => return Status::Unpublished,
        Ok(Response::Status(403 | 429)) => {
            return Status::Failed("GitHub 暂时限制了访问，请稍后重试");
        }
        Ok(Response::Status(_)) => return Status::Failed("更新服务暂时不可用，请稍后重试"),
        Err(_) => return Status::Failed("无法连接更新服务器，请检查网络后重试"),
    };
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        #[serde(default)]
        assets: Vec<Asset>,
    }
    #[derive(Deserialize)]
    struct Asset {
        name: String,
        state: String,
        #[serde(default)]
        size: usize,
    }

    let invalid = Status::Failed("无法读取版本信息，请稍后重试");
    let Ok(release) = serde_json::from_slice::<Release>(&body) else {
        return invalid;
    };
    let tag = release.tag_name;
    let Ok(version) = Version::parse(tag.strip_prefix('v').unwrap_or(&tag)) else {
        return invalid;
    };
    if !version.pre.is_empty() || tag.len() > 48 {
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
            has_exe: exe.is_some(),
            signed_size,
        }
    } else {
        Status::Current
    }
}

impl Status {
    pub fn can_install(&self, elevated: bool) -> bool {
        !elevated
            && crate::channel::STABLE
            && matches!(
                self,
                Self::Available {
                    signed_size: Some(_),
                    ..
                } | Self::Ready(_)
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

pub fn download(tag: &str, size: usize, mut notify: impl FnMut(Status)) -> Status {
    if !crate::channel::STABLE {
        return Status::Failed("此渠道未启用正式版更新");
    }
    let path = |file: &str| format!("/wannong719-ui/st/releases/download/{tag}/{file}");
    let fetch = |file: &str, max| network::get("github.com", &path(file), max);
    let offline = Status::Failed("无法下载更新，请检查网络后重试");
    let (Ok(Response::Body(sums)), Ok(Response::Body(sig))) = (
        fetch("SHA256SUMS.txt", 256),
        fetch("st.exe.sig", SIGNATURE_BYTES),
    ) else {
        return offline;
    };
    let Some(expected) = signed_hash(tag, &sums, &sig) else {
        return Status::Failed("发布签名无效，已停止更新");
    };
    let mut last = 0;
    let result = network::get_with_progress("github.com", &path("st.exe"), size, |n| {
        let percent = (n * 100 / size) as u8;
        if percent > last {
            last = percent;
            notify(Status::Downloading(percent));
        }
    });
    let Ok(Response::Body(bytes)) = result else {
        return offline;
    };
    if bytes.len() != size || !digest(&bytes).is_ok_and(|h| h == expected) {
        return Status::Failed("文件校验失败，已停止更新");
    }
    Status::Ready(bytes)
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
            download("v0.1.0", 1, |_| panic!()),
            Status::Failed("此渠道未启用正式版更新")
        );
        assert!(!Status::Ready(vec![]).can_install(false));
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
        assert!(signed_hash(&format!("{tag}0"), &sums, &sig).is_none());
        sums[0] ^= 1;
        assert!(signed_hash(&tag, &sums, &sig).is_none());
        sums[0] ^= 1;
        sig[0] ^= 1;
        assert!(signed_hash(&tag, &sums, &sig).is_none());
    }

    #[test]
    fn only_complete_releases_offer_installation() {
        let json = r#"{"tag_name":"v0.3.0","assets":[{"name":"st.exe","size":132,"state":"uploaded"},{"name":"SHA256SUMS.txt","state":"uploaded"},{"name":"st.exe.sig","state":"uploaded","size":384}]}"#;
        let ready = check_body(json);
        assert_eq!(ready.can_install(false), crate::channel::STABLE);
        assert!(!ready.can_install(true));
        for invalid in ["384", "132", "SHA256SUMS.txt", "st.exe.sig"] {
            assert!(!check_body(&json.replace(invalid, "0")).can_install(false));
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
            assert!(matches!(status, Status::Failed(_)));
            assert!(!status.message().contains("0x"));
            assert!(status.action().is_none());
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
            Some(("下载新版", format!("{RELEASES}/download/v0.10.0/st.exe")))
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
            assert!(matches!(check_body(json), Status::Failed(_)));
        }
    }
}
