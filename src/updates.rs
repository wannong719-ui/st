use crate::network::{self, Response};
use semver::Version;
use serde::Deserialize;
use windows::core::Result;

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
    },
    Failed(&'static str),
}

impl Status {
    pub fn message(&self) -> String {
        match self {
            Self::Idle => "检查 GitHub 上的最新正式版本".into(),
            Self::Unpublished => "暂无可用的正式版本".into(),
            Self::Current => "当前已是最新版本".into(),
            Self::Available { tag, .. } => format!("发现新版本 {tag}"),
            Self::Failed(text) => (*text).into(),
        }
    }

    pub fn action(&self) -> Option<(&'static str, String)> {
        // Only open a fixed GitHub origin and a validated release tag.
        match self {
            Self::Available { tag, has_exe: true } => {
                Some(("下载新版", format!("{RELEASES}/download/{tag}/st.exe")))
            }
            Self::Available {
                tag,
                has_exe: false,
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
        let has_exe = release
            .assets
            .iter()
            .any(|a| a.name == "st.exe" && a.state == "uploaded");
        Status::Available { tag, has_exe }
    } else {
        Status::Current
    }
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
