//! Wire format shared by the local and signed plugin paths.
use super::{
    configuration::{self, Values},
    error,
};
use serde::Deserialize;
use serde_json::json;
use windows::core::Result;

const HEADER: usize = 65536;
const BODY: usize = 64 * 1024 * 1024;
const LAYOUT: usize = 2 * 1024 * 1024;
pub(super) const MAX_INPUT: usize = 4 + HEADER + BODY;
// Bound the entire stdout stream, including progress, independently of stdin.
pub(super) const MAX_OUTPUT: usize = LAYOUT + HEADER + 4 + 200 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Translation {
    Read,
    Input,
    Detect,
}

pub(super) enum Request<'a> {
    Image(Vec<u8>),
    Layout(Vec<u8>),
    Text(&'a str, Translation),
    Test,
    Options(&'a str),
}

impl Request<'_> {
    pub fn encode(self, settings: &Values) -> Result<Vec<u8>> {
        configuration::encode(settings)?;
        let layout = matches!(&self, Self::Layout(_));
        let (mut header, mut body) = match self {
            Self::Image(body) | Self::Layout(body) => {
                if body.is_empty() || body.len() > BODY {
                    return Err(error("请缩小图片，最多 64 MiB"));
                }
                (
                    json!({"type":if layout {"layout"} else {"image"},"mime":"image/png"}),
                    body,
                )
            }
            Self::Text(value, mode) => {
                if value.contains('\0') {
                    return Err(error("文字包含无效字符"));
                }
                (
                    json!({"type":match mode {Translation::Input=>"input",Translation::Detect=>"detect",Translation::Read=>"text"},"value":value}),
                    vec![],
                )
            }
            Self::Test => (json!({"type":"test"}), vec![]),
            Self::Options(field) => (json!({"type":"options","field":field}), vec![]),
        };
        header["bytes"] = json!(body.len());
        header["settings"] = json!(settings);
        let raw = serde_json::to_vec(&header).map_err(error)?;
        if raw.len() > HEADER {
            return Err(error("插件请求过长，请减少文字或配置内容"));
        }
        let offset = 4 + raw.len();
        let len = body.len();
        body.resize(len + offset, 0);
        body.copy_within(..len, offset);
        body[..4].copy_from_slice(&(raw.len() as u32).to_le_bytes());
        body[4..offset].copy_from_slice(&raw);
        Ok(body)
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Header {
    Progress {
        bytes: usize,
        percent: u8,
        #[serde(default, deserialize_with = "optional")]
        message: Option<String>,
    },
    Text {
        bytes: usize,
        value: String,
        #[serde(default, deserialize_with = "optional")]
        detected_source: Option<String>,
    },
    Layout {
        bytes: usize,
    },
    None {
        bytes: usize,
    },
    Options {
        bytes: usize,
        options: Vec<String>,
    },
    Error {
        bytes: usize,
        code: String,
        message: String,
        retryable: bool,
    },
}

fn optional<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}
fn short(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 100 && !s.contains(char::is_control)
}

pub(super) struct TextReply {
    pub text: String,
    pub detected_source: Option<String>,
}
pub(super) enum Reply<'a> {
    Text(TextReply),
    Layout(&'a [u8]),
    None,
    Options(Vec<String>),
    Failure(String),
}

pub(super) fn parse(mut raw: &[u8]) -> Result<Reply<'_>> {
    let invalid = || error("插件返回了无效的 v3 消息");
    let mut last = 0;
    for count in 0..=200 {
        let (prefix, rest) = raw.split_at_checked(4).ok_or_else(invalid)?;
        let len = u32::from_le_bytes(prefix.try_into().unwrap()) as usize;
        if !(1..=HEADER).contains(&len) {
            return Err(invalid());
        }
        let (head, body) = rest.split_at_checked(len).ok_or_else(invalid)?;
        let msg: Header = serde_json::from_slice(head).map_err(|_| invalid())?;
        match msg {
            Header::Progress {
                bytes: 0,
                percent,
                message,
            } if count < 200
                && (last..=100).contains(&percent)
                && len <= 1020
                && message.as_deref().is_none_or(short) =>
            {
                last = percent;
                raw = body;
            }
            Header::Layout { bytes } if (1..=LAYOUT).contains(&bytes) && bytes == body.len() => {
                return Ok(Reply::Layout(body));
            }
            _ if !body.is_empty() => return Err(invalid()),
            Header::Text {
                bytes: 0,
                value,
                detected_source,
            } if !value.contains('\0') && detected_source.as_deref().is_none_or(short) => {
                return Ok(Reply::Text(TextReply {
                    text: value,
                    detected_source,
                }));
            }
            Header::Options { bytes: 0, options } => return Ok(Reply::Options(options)),
            Header::None { bytes: 0 } => return Ok(Reply::None),
            Header::Error {
                bytes: 0,
                code,
                message,
                retryable,
            } if short(&message)
                && (1..=48).contains(&code.len())
                && code.as_bytes()[0].is_ascii_uppercase()
                && code
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_') =>
            {
                // Retrying a network operation always requires a new user action.
                let _ = retryable;
                return Ok(Reply::Failure(message));
            }
            _ => return Err(invalid()),
        }
    }
    Err(invalid())
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn frame(head: &str) -> Vec<u8> {
        [&(head.len() as u32).to_le_bytes()[..], head.as_bytes()].concat()
    }
    #[test]
    fn strict_terminal_and_progress() {
        let done = frame(r#"{"type":"text","value":"世界","bytes":0}"#);
        let progress = frame(r#"{"type":"progress","percent":70,"bytes":0}"#);
        let low = frame(r#"{"type":"progress","percent":20,"bytes":0}"#);
        assert!(matches!(
            parse(&[progress.clone(), done.clone()].concat()),
            Ok(Reply::Text(_))
        ));
        for invalid in [
            done[1..].to_vec(),
            done[..done.len() - 1].to_vec(),
            done.repeat(2),
            progress.clone(),
            [progress.clone(), low, done.clone()].concat(),
            [progress.repeat(201), done].concat(),
            frame(r#"{"type":"text","bytes":0,"value":"ok","value":"bad"}"#),
            frame(r#"{"type":"none","bytes":0,"extra":true}"#),
            frame(r#"{"type":"layout","bytes":1}"#),
            vec![255; 4],
            br#"{"text":"old"}"#.to_vec(),
        ] {
            assert!(parse(&invalid).is_err());
        }
    }
    #[test]
    fn input_sizes_include_escaping() {
        assert!(
            Request::Text(&"\n".repeat(33000), Translation::Read)
                .encode(&Values::new())
                .is_err()
        );
        let msg = Request::Image(vec![1, 2, 3])
            .encode(&Values::new())
            .unwrap();
        let n = u32::from_le_bytes(msg[..4].try_into().unwrap()) as usize;
        assert_eq!(&msg[n + 4..], &[1, 2, 3]);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&msg[4..n + 4]).unwrap(),
            json!({"type":"image","bytes":3,"mime":"image/png","settings":{}})
        );
    }
}
