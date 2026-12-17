use super::{Manager, Settings, error, output, runtime};
use crate::{capture::Frame, settings::OcrEngine};
use windows::core::Result;

pub(crate) const PADDLE: &str = "st.paddleocr";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recognition {
    Windows,
    Paddle { fallback: bool },
}

impl Manager {
    pub fn recognition(&self, settings: &Settings) -> Recognition {
        if settings.ocr_engine == OcrEngine::PaddleOcr
            && !crate::admin::elevated()
            && settings.plugins.get(PADDLE).is_none_or(|t| t.enabled)
            && self.plugin_name(PADDLE).is_ok()
        {
            Recognition::Paddle {
                fallback: settings.ocr_fallback,
            }
        } else {
            Recognition::Windows
        }
    }

    pub fn text_layout(&self, frame: Frame, engine: Recognition) -> Result<LayoutReply> {
        let layout = |id| {
            let bytes = self.invoke(id, Some("--st-layout"), output::png_bytes(&frame)?)?;
            LayoutReply::parse(&bytes, frame.width as i32, frame.height as i32)
        };
        if let Some(reply) = engine.attempt(|| {
            let result = layout(PADDLE)?;
            let found = result.lines.iter().any(|row| !row.is_empty());
            Ok((result, found))
        })? {
            return Ok(reply);
        }
        layout("st.textpick")
    }
}

impl Recognition {
    // None delegates to the caller's existing Windows OCR path, which
    // remains usable even when the optional engine cannot start.
    fn attempt<T>(self, run: impl FnOnce() -> Result<(T, bool)>) -> Result<Option<T>> {
        let Self::Paddle { fallback } = self else {
            return Ok(None);
        };
        match run() {
            Ok((_, false)) | Err(_) if fallback => Ok(None),
            Ok((value, _)) => Ok(Some(value)),
            Err(err) => Err(err),
        }
    }

    pub fn text(self, manager: &Manager, frame: &Frame) -> Result<Option<String>> {
        self.attempt(|| {
            let text = runtime::text(&manager.invoke(PADDLE, None, output::png_bytes(frame)?)?)?;
            let found = !text.trim().is_empty();
            Ok((text, found))
        })
    }
}

type LayoutWord = (i32, i32, i32, i32, bool, String);
#[derive(serde::Deserialize)]
pub(crate) struct LayoutReply {
    pub lines: Vec<Vec<LayoutWord>>,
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
        let auto = Recognition::Paddle { fallback: true };
        let strict = Recognition::Paddle { fallback: false };
        assert_eq!(Recognition::Windows.attempt::<u8>(|| unreachable!())?, None);
        assert_eq!(auto.attempt(|| Ok((7, true)))?, Some(7));
        assert_eq!(auto.attempt(|| Ok((0, false)))?, None);
        assert_eq!(auto.attempt::<u8>(|| Err(error("failed")))?, None);
        assert_eq!(strict.attempt(|| Ok((0, false)))?, Some(0));
        assert!(strict.attempt::<u8>(|| Err(error("failed"))).is_err());
        assert!(LayoutReply::parse(br#"{"lines":[[[0,0,100,80,false,"Hi"]]]}"#, 50, 80).is_err());
        Ok(())
    }
}
