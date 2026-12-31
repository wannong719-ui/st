use super::{
    Manager, Settings, error, output,
    protocol::{self, Request},
    runtime,
};
use crate::capture::Frame;
use windows::core::Result;

pub(crate) const PADDLE_TINY: &str = "st.paddleocr-tiny";
// Small inherits the original ID so updates and saved engine choices still work.
pub(crate) const PADDLE: &str = "st.paddleocr";
pub(crate) const PADDLE_MEDIUM: &str = "st.paddleocr-medium";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Recognition {
    Windows,
    Plugin { id: String, fallback: bool },
}

impl Manager {
    pub fn recognition(&self, settings: &Settings) -> Recognition {
        if let Some(id) = settings.ocr_engine.id()
            && self.is_engine(id)
            && self.enabled(id, settings)
        {
            Recognition::Plugin {
                id: id.into(),
                fallback: settings.ocr_fallback,
            }
        } else {
            Recognition::Windows
        }
    }

    #[cfg(test)]
    pub fn text_layout(
        &self,
        provider: &str,
        frame: Frame,
        engine: Recognition,
    ) -> Result<LayoutReply> {
        self.pick_layout(provider, frame, engine, None)
    }

    pub(crate) fn pick_layout(
        &self,
        provider: &str,
        frame: Frame,
        engine: Recognition,
        check: runtime::Check,
    ) -> Result<LayoutReply> {
        runtime::check(check)?;
        let request = Request::Layout(output::png_bytes(&frame)?).encode(&Default::default())?;
        let (width, height) = (frame.width, frame.height);
        drop(frame);
        let layout = |id: &str, bytes| {
            runtime::check(check)?;
            let raw = self.invoke_checked(id, bytes, check)?;
            let protocol::Reply::Layout(bytes) = protocol::parse(&raw)? else {
                return Err(error("插件未返回文字位置"));
            };
            LayoutReply::parse(bytes, width as i32, height as i32)
        };
        if let Recognition::Plugin { id, fallback } = &engine {
            if !fallback {
                return layout(id, request);
            }
            // Only keep a second encoded request when fallback is enabled.
            if let Ok(reply) = layout(id, request.clone())
                && reply.lines.iter().any(|row| !row.is_empty())
            {
                return Ok(reply);
            }
        }
        if !self.is(provider, super::Capability::Textpick) {
            return Err(error("取词扩展不可用"));
        }
        let mut result = layout(provider, request)?;
        // Never pin a transient fallback as the selected engine's result.
        result.fallback = !matches!(engine, Recognition::Windows);
        Ok(result)
    }
}

impl Recognition {
    // None delegates to the caller's existing Windows OCR path, which
    // remains usable even when the optional engine cannot start.
    fn attempt<T>(&self, run: impl FnOnce(&str) -> Result<(T, bool)>) -> Result<Option<T>> {
        let Self::Plugin { id, fallback } = self else {
            return Ok(None);
        };
        match run(id) {
            Ok((_, false)) | Err(_) if *fallback => Ok(None),
            Ok((value, _)) => Ok(Some(value)),
            Err(err) => Err(err),
        }
    }

    pub fn text(&self, manager: &Manager, frame: &Frame) -> Result<Option<String>> {
        self.attempt(|id| {
            let text = runtime::text(&manager.invoke_image(id, frame, &Default::default())?)?;
            let found = !text.trim().is_empty();
            Ok((text, found))
        })
    }
}

type LayoutWord = (i32, i32, i32, i32, bool, String);
#[derive(serde::Deserialize)]
pub(crate) struct LayoutReply {
    pub lines: Vec<Vec<LayoutWord>>,
    #[serde(skip)]
    pub(crate) fallback: bool,
}

impl LayoutReply {
    pub fn parse(bytes: &[u8], width: i32, height: i32) -> Result<Self> {
        let invalid = || error("取词插件返回的文字位置无效");
        let reply: Self = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        for (i, (l, t, r, b, _, text)) in reply.lines.iter().flatten().enumerate() {
            if *l < 0
                || *t < 0
                || r <= l
                || b <= t
                || *r > width
                || *b > height
                || text.trim().is_empty()
                || text.contains(char::is_control)
                || text.len() > 4096
                || i >= 32768
            {
                return Err(invalid());
            }
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_retry_failed_or_empty_ocr_when_enabled() -> Result<()> {
        let auto = Recognition::Plugin {
            id: PADDLE.into(),
            fallback: true,
        };
        let strict = Recognition::Plugin {
            id: PADDLE.into(),
            fallback: false,
        };
        assert_eq!(
            Recognition::Windows.attempt::<u8>(|_| unreachable!())?,
            None
        );
        assert_eq!(auto.attempt(|_| Ok((7, true)))?, Some(7));
        assert_eq!(auto.attempt(|_| Ok((0, false)))?, None);
        assert_eq!(auto.attempt::<u8>(|_| Err(error("failed")))?, None);
        assert_eq!(strict.attempt(|_| Ok((0, false)))?, Some(0));
        assert!(strict.attempt::<u8>(|_| Err(error("failed"))).is_err());
        assert!(LayoutReply::parse(br#"{"lines":[[[0,0,100,80,false,"Hi"]]]}"#, 50, 80).is_err());
        Ok(())
    }
}
