use crate::settings::Settings;
use serde::{Deserialize, Serialize};
pub(crate) struct Entry {
    pub(crate) plugin: Option<crate::plugins::Row>,
    pub(crate) id: usize,
    pub(crate) label: &'static str,
    pub(crate) description: &'static str,
    pub(crate) shortcut: &'static str,
    pub(crate) active: bool,
    pub(crate) installed: bool,
    pub(crate) pinnable: bool,
    pub(crate) pinned: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Tool {
    pub enabled: bool,
    pub pinned: bool,
}

impl Default for Tool {
    fn default() -> Self {
        Self {
            enabled: true,
            pinned: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Preferences {
    pub ocr: Tool,
    #[cfg_attr(not(feature = "legacy-tools"), serde(skip))]
    pub scroll: Tool,
    #[cfg_attr(not(feature = "legacy-tools"), serde(skip))]
    pub recording: Tool,
    #[cfg_attr(not(feature = "legacy-tools"), serde(skip))]
    pub translation: bool,
    #[cfg_attr(not(feature = "legacy-tools"), serde(skip))]
    pub translation_pinned: bool,
    pub canvas: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            ocr: Tool::default(),
            scroll: Tool::default(),
            recording: Tool::default(),
            translation: true,
            translation_pinned: true,
            canvas: true,
        }
    }
}

// Saved preferences cannot enable a built-in tool missing from this build.
pub fn installed(id: usize) -> bool {
    matches!(id, 0 | 4 | 5) || (cfg!(feature = "legacy-tools") && (1..=3).contains(&id))
}

// Keep clipboard recording in its original setting. Existing installs remain opt-in.
pub fn change(settings: &mut Settings, id: usize, pin: bool) -> bool {
    if !installed(id) {
        return false;
    }
    let prefs = &mut settings.extensions;
    let field = match id {
        0..=2 => {
            let tool = match id {
                0 => &mut prefs.ocr,
                1 => &mut prefs.scroll,
                _ => &mut prefs.recording,
            };
            if pin {
                if !tool.enabled {
                    return false;
                }
                &mut tool.pinned
            } else {
                &mut tool.enabled
            }
        }
        3 if !pin => &mut prefs.translation,
        3 if prefs.translation => &mut prefs.translation_pinned,
        4 if !pin => &mut settings.clipboard_history,
        5 if !pin => &mut prefs.canvas,
        _ => return false,
    };
    *field = !*field;
    true
}

pub(crate) fn ocr_entry(p: Preferences) -> Entry {
    Entry {
        plugin: None,
        id: 0,
        label: "文字识别",
        description: if cfg!(feature = "legacy-tools") {
            "在本机识别文字和二维码"
        } else {
            "使用默认引擎离线识别截图和图片中的文字"
        },
        shortcut: "F7",
        active: p.ocr.enabled,
        installed: true,
        pinnable: true,
        pinned: p.ocr.pinned,
    }
}

pub(crate) fn entries(p: Preferences, clipboard: bool) -> Vec<Entry> {
    let row = |id, label, description, shortcut, active, pinned: Option<bool>| Entry {
        plugin: None,
        id,
        label,
        description,
        shortcut,
        active,
        installed: true,
        pinnable: pinned.is_some(),
        pinned: pinned.unwrap_or(false),
    };
    let mut items = vec![
        row(
            4,
            "剪贴板历史",
            "在本机加密记录复制的文字、图片和文件列表",
            crate::channel::ID.clipboard,
            clipboard,
            None,
        ),
        row(
            5,
            "演示画布",
            "从托盘打开桌面画布、白板或图片画布",
            "",
            p.canvas,
            None,
        ),
    ];
    if cfg!(feature = "legacy-tools") {
        items.extend([
            row(
                1,
                "滚动长截图",
                "手动滚动，拼接网页或文档的多屏内容",
                "F8",
                p.scroll.enabled,
                Some(p.scroll.pinned),
            ),
            row(
                2,
                "GIF 录屏",
                "录制选区并导出 GIF 动图",
                "F9",
                p.recording.enabled,
                Some(p.recording.pinned),
            ),
            row(
                3,
                "快捷翻译",
                "点击翻译后，将文本发送到指定的翻译服务",
                crate::channel::ID.translation,
                p.translation,
                Some(p.translation_pinned),
            ),
        ]);
    }
    items
}

pub(crate) fn add_plugins(entries: &mut Vec<Entry>, rows: Vec<crate::plugins::Row>) {
    for row in rows {
        debug_assert_eq!(row.profile.category, crate::plugins::Category::Extension);
        let e = Entry {
            id: 7,
            label: "",
            description: "",
            shortcut: "",
            active: row.installed && row.tool.enabled,
            pinned: row.tool.pinned,
            pinnable: true,
            installed: row.installed,
            plugin: Some(row),
        };
        entries.push(e);
    }
}

pub(crate) fn sort_entries(items: &mut [Entry], development: bool) {
    // Stable within each group, including the original order of local plugins.
    items.sort_by_key(|item| {
        let group = if item.active {
            0
        } else if item.installed {
            1
        } else {
            2
        };
        (group, development && item.plugin.is_none())
    });
}

pub(crate) fn matches(entry: &Entry, filter: i32, query: &str) -> bool {
    if (filter == 1 && !entry.active)
        || (filter == 2 && (!entry.installed || entry.active))
        || (filter == 3 && entry.installed)
    {
        return false;
    }
    let alias = [
        "ocr 文字识别",
        "scroll",
        "record",
        "translate",
        "clipboard",
        "canvas",
    ];
    let keyword = query.trim().to_ascii_lowercase().replace(' ', "");
    if let Some(p) = &entry.plugin {
        return [&p.name, &p.description, &p.id]
            .iter()
            .any(|s| s.to_ascii_lowercase().replace(' ', "").contains(&keyword));
    }
    [
        entry.label,
        entry.description,
        entry.shortcut,
        alias[entry.id],
    ]
    .iter()
    .any(|s| s.to_ascii_lowercase().replace(' ', "").contains(&keyword))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(feature = "legacy-tools"))]
    #[test]
    fn enabled_then_disabled_then_catalog_downloads() {
        let plugin = |id: &str, installed, enabled| crate::plugins::Row {
            profile: crate::plugins::Profile::legacy(id),
            id: id.into(),
            name: id.into(),
            description: String::new(),
            version: semver::Version::new(1, 0, 0),
            installed,
            configurable: false,
            update: false,
            rollback: false,
            tool: Tool {
                enabled,
                pinned: false,
            },
        };
        let mut items = entries(Preferences::default(), false);
        add_plugins(
            &mut items,
            vec![
                plugin("st.translate", false, true),
                plugin("st.textpick", true, false),
                plugin("st.demo", true, true),
                plugin("st.qrcode", true, true),
            ],
        );
        sort_entries(&mut items, false);
        let names = |filter| {
            items
                .iter()
                .filter(|item| matches(item, filter, ""))
                .map(|item| item.plugin.as_ref().map_or(item.label, |p| p.id.as_str()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(0),
            [
                "演示画布",
                "st.demo",
                "st.qrcode",
                "剪贴板历史",
                "st.textpick",
                "st.translate",
            ]
        );
        assert_eq!(names(3), ["st.translate"]);
        sort_entries(&mut items, true);
        assert_eq!(items[0].plugin.as_ref().unwrap().id, "st.demo");
        assert!(items[..3].iter().all(|item| item.active));
    }

    #[cfg(not(feature = "legacy-tools"))]
    #[test]
    fn unavailable_tools_are_absent_even_with_saved_preferences() {
        let mut s: Settings =
            toml::from_str("[extensions]\ntranslation=true\n[extensions.scroll]\nenabled=true")
                .unwrap();
        let items = entries(s.extensions, s.clipboard_history);
        assert_eq!(items.iter().map(|row| row.id).collect::<Vec<_>>(), [4, 5]);
        assert!(!items.iter().any(|row| matches(row, 3, "")));
        for id in [1, 2, 3, 6] {
            assert!(!change(&mut s, id, false));
            assert!(!change(&mut s, id, true));
        }
    }

    #[test]
    fn search_and_toggle_respect_defaults() {
        let mut settings: Settings = toml::from_str("format = 'png'").unwrap();
        let items = entries(settings.extensions, settings.clipboard_history);
        assert!(!items.iter().any(|e| matches(e, 0, "OCR")));
        assert!(matches(&items[0], 2, "Alt + V"));
        assert!(!matches(&items[0], 1, ""));
        assert!(change(&mut settings, 0, true));
        assert!(change(&mut settings, 0, false));
        assert!(!change(&mut settings, 0, true));
        assert!(!change(&mut settings, 4, true));
        assert!(!settings.clipboard_history);
        let saved: Settings = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            saved.extensions.ocr,
            Tool {
                enabled: false,
                pinned: false
            }
        );
        assert!(saved.extensions.scroll.enabled);
    }
}
