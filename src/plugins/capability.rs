//! A capability selects the host workflow. Package provenance is checked separately.
use super::*;

#[derive(Clone, Copy, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Capability {
    Image,
    Text,
    Ocr,
    Textpick,
    Translate,
    Watermark,
    Interactive,
}
impl Capability {
    #[cfg(test)]
    pub(crate) fn fixture(id: &str) -> Self {
        match id {
            PADDLE | PADDLE_TINY | PADDLE_MEDIUM => Self::Ocr,
            "st.textpick" => Self::Textpick,
            "st.translate" => Self::Translate,
            "st.watermark" => Self::Watermark,
            "st.scroll" | "st.recording" => Self::Interactive,
            _ => Self::Image,
        }
    }

    pub(super) fn valid(
        self,
        category: Category,
        mode: &str,
        input: &str,
        output: &str,
        permissions: &[String],
    ) -> bool {
        if self == Self::Interactive {
            return category == Category::Extension
                && mode == "interactive"
                && input == "region"
                && output == "file"
                && permissions == ["screen_capture", "own_window", "save_file"];
        }
        mode == "once"
            && permissions.is_empty()
            && (category == Category::Ocr) == (self == Self::Ocr)
            && match self {
                Self::Ocr | Self::Textpick => (input, output) == ("image", "text"),
                Self::Translate | Self::Text => (input, output) == ("text", "text"),
                Self::Image => input == "image" && matches!(output, "text" | "image"),
                Self::Watermark => (input, output) == ("image", "image"),
                Self::Interactive => false,
            }
    }

    pub(super) fn entries(self, entries: &[String]) -> bool {
        match self {
            Self::Translate | Self::Text => entries == ["text-result"],
            Self::Interactive | Self::Ocr => entries == ["screenshot"],
            _ => {
                !entries.is_empty()
                    && entries.len() <= 2
                    && entries
                        .iter()
                        .all(|s| matches!(s.as_str(), "screenshot" | "image-file"))
                    && (entries.len() == 1 || entries[0] != entries[1])
                    && (self != Self::Textpick || entries.iter().any(|e| e == "screenshot"))
            }
        }
    }

    pub(super) fn schema(self, schema: &configuration::Schema) -> Result<()> {
        if self == Self::Interactive && (schema.test || schema.fields.iter().any(|f| f.fetch)) {
            return Err(error("交互扩展不支持连接测试或动态选项"));
        }
        if self == Self::Translate
            && !["source", "target"].iter().all(|&key| {
                schema
                    .fields
                    .iter()
                    .any(|f| f.key == key && f.kind == configuration::Kind::Choice)
            })
        {
            return Err(error("翻译扩展需提供 source、target 语言选项"));
        }
        Ok(())
    }
}
impl Manager {
    pub(crate) fn tools(&self, id: &str) -> Option<&'static super::layers::ImageTools> {
        image_tools(self.profile(id)?.capability)
    }
    pub(crate) fn is(&self, id: &str, capability: Capability) -> bool {
        self.profile(id).is_some_and(|p| p.capability == capability)
    }
}
