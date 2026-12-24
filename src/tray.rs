use super::*;
use crate::popup::menu::{self, Item};

pub(super) fn show(
    hwnd: HWND,
    options: &settings::Settings,
    session: Option<&plugins::interactive::Control>,
) -> Result<usize> {
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    let mut menu = items(options);
    if let Some(control) = session {
        if control.stopped() {
            menu.insert(1, Item::new(MENU_CANCEL, "\u{e711}", "丢弃采集结果…"));
        } else {
            menu.splice(
                ..1,
                [
                    Item::new(MENU_STOP, "\u{e71a}", "停止采集并预览"),
                    Item::new(MENU_CANCEL, "\u{e711}", "取消屏幕采集"),
                ],
            );
        }
    }
    menu::at_cursor(hwnd, options.appearance.light(), menu)
}

pub(super) fn items(options: &settings::Settings) -> Vec<Item> {
    let key = |id, icon, label, shortcut: &str| {
        let item = Item::new(id, icon, label);
        if crate::channel::hotkeys_enabled() {
            item.shortcut(shortcut)
        } else {
            item
        }
    };
    let mut items = vec![
        key(MENU_SNIP, "\u{e8c6}", "截图", &options.capture_hotkey),
        key(MENU_PIN, "\u{e718}", "贴图", &options.pin_hotkey),
        key(
            MENU_HISTORY,
            "\u{e81c}",
            "截图历史",
            &options.history_hotkey,
        ),
    ];
    if options.clipboard_history {
        items.push(key(
            MENU_CLIPBOARD,
            "\u{e77f}",
            "剪贴板历史",
            crate::channel::ID.clipboard,
        ));
    }
    items.extend([
        Item::separator(),
        Item::group(
            "\u{e740}",
            "更多截图",
            vec![
                Item::new(MENU_FULLSCREEN, "\u{e7f4}", "当前显示器全屏"),
                Item::new(MENU_DESKTOP, "\u{e7f8}", "全部显示器"),
                Item::new(MENU_PREVIOUS, "\u{e7a7}", "恢复上次选区"),
            ],
        ),
        Item::group(
            "\u{e8b9}",
            "贴图管理",
            vec![
                Item::new(MENU_OPEN_IMAGE, "\u{e8e5}", "从文件贴图…"),
                Item::new(MENU_REVEAL_PINS, "\u{e7b3}", "显示所有贴图"),
                Item::new(MENU_RESTORE_PINS, "\u{e962}", "取消鼠标穿透"),
            ],
        ),
    ]);
    if options.extensions.canvas {
        items.push(Item::group(
            "\u{e70f}",
            "演示画布",
            vec![
                Item::new(MENU_DESKTOP_CANVAS, "\u{e7f4}", "桌面画布"),
                Item::new(MENU_WHITEBOARD, "\u{e7c3}", "白板"),
                Item::new(MENU_IMAGE_CANVAS, "\u{e91b}", "图片画布…"),
            ],
        ));
    }
    if options.extensions.ocr.enabled {
        items.push(Item::new(MENU_OCR_IMAGE, "\u{e8d2}", "图片文字识别…"));
    }
    items.extend([
        Item::separator(),
        Item::new(MENU_EXTENSIONS, "\u{e74c}", "扩展管理"),
        Item::new(MENU_SETTINGS, "\u{e713}", "设置"),
        Item::separator(),
        Item::new(MENU_EXIT, "\u{e7e8}", "退出"),
    ]);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_preserve_commands_and_follow_preferences() -> Result<()> {
        let mut options = settings::Settings {
            capture_hotkey: "Ctrl+Shift+A".into(),
            pin_hotkey: String::new(),
            history_hotkey: "Alt+F9".into(),
            ..Default::default()
        };
        options.extensions.ocr.enabled = false;
        let menu = menu::Menu::new(items(&options), 1., true)?;
        let root = menu.handle();
        assert_eq!(menu.shortcut(0), "Ctrl+Shift+A");
        assert!(menu.shortcut(1).is_empty());
        assert_eq!(menu.shortcut(2), "Alt+F9");
        unsafe {
            // Nine visible rows plus three separators.
            assert_eq!(GetMenuItemCount(Some(root)), 12);
            assert_eq!(GetMenuItemID(root, 2), MENU_HISTORY as u32);
            for (pos, ids) in [
                (4, [MENU_FULLSCREEN, MENU_DESKTOP, MENU_PREVIOUS]),
                (5, [MENU_OPEN_IMAGE, MENU_REVEAL_PINS, MENU_RESTORE_PINS]),
                (6, [MENU_DESKTOP_CANVAS, MENU_WHITEBOARD, MENU_IMAGE_CANVAS]),
            ] {
                let child = GetSubMenu(root, pos);
                assert_eq!(GetMenuItemCount(Some(child)), 3);
                for (i, id) in ids.into_iter().enumerate() {
                    assert_eq!(GetMenuItemID(child, i as i32), id as u32);
                }
            }
        }
        options.extensions.canvas = false;
        options.extensions.ocr.enabled = true;
        options.clipboard_history = true;
        let menu = menu::Menu::new(items(&options), 1.5, false)?;
        unsafe {
            let root = menu.handle();
            assert!(GetSubMenu(root, 7).is_invalid());
            assert_eq!(GetMenuItemID(root, 7), MENU_OCR_IMAGE as u32);
        }
        assert_eq!(menu.shortcut(3), crate::channel::ID.clipboard);
        Ok(())
    }
}
