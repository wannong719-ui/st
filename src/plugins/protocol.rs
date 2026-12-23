//! Wire format shared by the local and signed plugin paths.
use super::{
    configuration::{self, Values},
    error,
};
use serde::Deserialize;
#[cfg(test)]
use serde_json::json;
use windows::core::Result;

pub(super) const HEADER: usize = 65536;
const BODY: usize = 64 * 1024 * 1024;
const LAYOUT: usize = 2 * 1024 * 1024;
pub(super) const MAX_INPUT: usize = 4 + HEADER + BODY;
// Bound the entire stdout stream, including progress, independently of stdin.
pub(super) fn max_output(image: bool) -> usize {
    let body = if image { BODY } else { LAYOUT };
    body + HEADER + 4 + 200 * 1024
}

#[derive(Clone, Copy)]
pub(super) enum Translation {
    Read,
    Input,
    Detect,
}

pub(super) enum Request<'a> {
    Image(Vec<u8>),
    Layer(u32, u32),
    Bgra(&'a crate::capture::Frame),
    Layout(Vec<u8>),
    Text(&'a str, Translation),
    Test,
    Options(&'a str),
}

impl Request<'_> {
    pub fn encode(self, settings: &Values) -> Result<Vec<u8>> {
        configuration::encode(settings)?;
        #[derive(serde::Serialize)]
        struct Input<'a> {
            #[serde(rename = "type")]
            kind: &'static str,
            bytes: usize,
            settings: &'a Values,
            #[serde(skip_serializing_if = "Option::is_none")]
            mime: Option<&'static str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            field: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            value: Option<&'a str>,
        }
        let dimensions;
        let mut header = Input {
            kind: "test",
            bytes: 0,
            settings,
            mime: None,
            field: None,
            value: None,
        };
        let mut body = Vec::new();
        let mut pixels = None;
        let layout = matches!(self, Self::Layout(_));
        match self {
            Self::Image(data) | Self::Layout(data) => {
                if data.is_empty() || data.len() > BODY {
                    return Err(error("请缩小图片，最多 64 MiB"));
                }
                header.kind = if layout { "layout" } else { "image" };
                header.mime = Some("image/png");
                body = data;
            }
            Self::Layer(w, h) => {
                header.kind = "layer";
                dimensions = format!("{w}x{h}");
                header.value = Some(&dimensions);
            }
            Self::Bgra(frame) => {
                if frame.pixels.is_empty() || frame.pixels.len() > BODY {
                    return Err(error("位图大小超出限制"));
                }
                header.kind = "bgra";
                dimensions = format!("{}x{}", frame.width, frame.height);
                header.value = Some(&dimensions);
                pixels = Some(&frame.pixels);
            }
            Self::Text(value, mode) => {
                if value.contains('\0') {
                    return Err(error("文字包含无效字符"));
                }
                header.kind = match mode {
                    Translation::Input => "input",
                    Translation::Detect => "detect",
                    Translation::Read => "text",
                };
                header.value = Some(value);
            }
            Self::Test => {}
            Self::Options(field) => {
                header.kind = "options";
                header.field = Some(field);
            }
        }
        header.bytes = pixels.map_or(body.len(), Vec::len);
        let raw = serde_json::to_vec(&header).map_err(error)?;
        if raw.len() > HEADER {
            return Err(error("插件请求过长，请减少文字或配置内容"));
        }
        let offset = 4 + raw.len();
        if let Some(pixels) = pixels {
            // The original BGRA frame stays borrowed. Copy it just once, after the header.
            body.reserve_exact(offset + pixels.len());
            body.resize(offset, 0);
            body.extend_from_slice(pixels);
        } else {
            let len = body.len();
            body.resize(len + offset, 0);
            body.copy_within(..len, offset);
        }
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
    Layer {
        bytes: usize,
    },
    Bgra {
        bytes: usize,
    },
    Image {
        bytes: usize,
        mime: String,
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
    Layer(&'a [u8]),
    Bgra(&'a [u8]),
    Image(&'a [u8], image::ImageFormat),
    Layout(&'a [u8]),
    None,
    Options(Vec<String>),
    Failure(String),
}

// A persistent process cannot use EOF to delimit its response. Check
// the same strict v3 header before allocating or reading any body bytes.
pub(super) fn stream_size(header: &[u8]) -> Option<usize> {
    match serde_json::from_slice::<Header>(header).ok()? {
        Header::Image { bytes, .. } | Header::Bgra { bytes } | Header::Layer { bytes }
            if (1..=BODY).contains(&bytes) =>
        {
            Some(bytes)
        }
        Header::Text { bytes: 0, .. } | Header::Error { bytes: 0, .. } => Some(0),
        _ => None,
    }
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
            Header::Image { bytes, mime } if (1..=BODY).contains(&bytes) && bytes == body.len() => {
                let format = match mime.as_str() {
                    "image/png" => image::ImageFormat::Png,
                    "image/jpeg" => image::ImageFormat::Jpeg,
                    _ => return Err(invalid()),
                };
                if image::guess_format(body).ok() != Some(format) {
                    return Err(invalid());
                }
                return Ok(Reply::Image(body, format));
            }
            Header::Layer { bytes } if (1..=BODY).contains(&bytes) && bytes == body.len() => {
                return Ok(Reply::Layer(body));
            }
            Header::Bgra { bytes } if (1..=BODY).contains(&bytes) && bytes == body.len() => {
                return Ok(Reply::Bgra(body));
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
    fn image_results_are_typed_and_bounded() {
        let png = b"\x89PNG\r\n\x1a\n";
        let raw = |mime: &str, bytes: usize| {
            let mut buf = frame(&json!({"type":"image","mime":mime,"bytes":bytes}).to_string());
            buf.extend(png);
            buf
        };
        let buf = raw("image/png", png.len());
        assert!(
            matches!(parse(&buf),Ok(Reply::Image(bytes, image::ImageFormat::Png)) if bytes==png)
        );
        assert!(super::super::runtime::text(&buf).is_err());
        assert!(crate::output::decode_image(png, image::ImageFormat::Png).is_err());
        for invalid in [
            raw("image/jpeg", 8),
            raw("image/svg+xml", 8),
            raw("image/png", 0),
            raw("image/png", 7),
            raw("image/png", BODY + 1),
            buf.repeat(2),
        ] {
            assert!(parse(&invalid).is_err());
        }
        assert_eq!(max_output(true) - max_output(false), BODY - LAYOUT);
    }

    #[test]
    fn raw_frame_follows_the_declared_header_without_altering_pixels() {
        let frame = crate::capture::Frame {
            width: 2,
            height: 1,
            bounds: Default::default(),
            pixels: vec![3, 2, 1, 255, 6, 5, 4, 0],
        };
        let settings = Values::from([("text".into(), "换行\\水印".into())]);
        let msg = Request::Bgra(&frame).encode(&settings).unwrap();
        let n = u32::from_le_bytes(msg[..4].try_into().unwrap()) as usize;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&msg[4..4 + n]).unwrap(),
            json!({
                "type":"bgra","bytes":8,"settings":settings,"value":"2x1"
            })
        );
        assert_eq!(&msg[4 + n..], frame.pixels);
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
