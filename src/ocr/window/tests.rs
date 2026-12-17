use super::*;

fn export_result(hwnd: HWND, prefix: &str, light: bool, suffix: &str) -> Result<()> {
    unsafe {
        if let Some(dir) = std::env::var_os("ST_OCR_PREVIEW") {
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r)?;
            let mut outer = RECT::default();
            GetWindowRect(hwnd, &mut outer)?;
            let mut origin = POINT::default();
            ClientToScreen(hwnd, &mut origin).ok()?;
            let surface = Surface::new(SIZE {
                cx: outer.right - outer.left,
                cy: outer.bottom - outer.top,
            })?;
            SendMessageW(
                hwnd,
                WM_PRINT,
                Some(WPARAM(surface.dc.0 as usize)),
                Some(LPARAM((PRF_CLIENT | PRF_CHILDREN | PRF_NONCLIENT) as isize)),
            );
            let client = Surface::new(SIZE {
                cx: r.right,
                cy: r.bottom,
            })?;
            BitBlt(
                client.dc,
                0,
                0,
                r.right,
                r.bottom,
                Some(surface.dc),
                origin.x - outer.left,
                origin.y - outer.top,
                SRCCOPY,
            )?;
            let name = format!(
                "{prefix}-{}{suffix}.png",
                if light { "light" } else { "dark" }
            );
            crate::pin::export_preview(
                &client,
                std::path::PathBuf::from(dir).join(name).into_os_string(),
            );
        }
        Ok(())
    }
}

#[test]
#[ignore = "requires ST_OCR_FIXTURE, ST_DEV_TEST_CONFIG and Windows desktop"]
fn render_image_result() -> Result<()> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let (Ok(config), Ok(fixture)) = (
        std::env::var("ST_DEV_TEST_CONFIG"),
        std::env::var("ST_OCR_FIXTURE"),
    ) else {
        return Ok(());
    };
    crate::plugins::configure(&["st".into(), "--dev-plugins".into(), config])?;
    let manager = crate::plugins::Manager::load()?;
    let frame = Arc::new(crate::output::decode_image(
        &std::fs::read(fixture)?,
        ::image::ImageFormat::Png,
    )?);
    let text = super::super::recognize_content(&frame, |image| {
        manager
            .recognition(&Default::default())
            .text(&manager, image)
    })?;
    assert!(!text.is_empty());
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        register(instance)?;
        for light in [false, true] {
            let mut view = View::plain(light);
            view.image = Some(frame.clone());
            view.translate = true;
            let pending = PluginWindow::open(
                instance,
                HWND::default(),
                "文字识别",
                "正在本机识别文字…",
                view,
            )?;
            let hwnd = pending.0;
            let s = state(hwnd).unwrap();
            let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
            let cmd = |id| SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(id)), None);
            assert!(GetDlgItem(Some(hwnd), CLOSE as i32).is_err());
            let export = |suffix: &str| export_result(hwnd, "recognition", light, suffix);
            assert!(!IsWindowEnabled(GetDlgItem(Some(hwnd), TRANSLATE as i32)?).as_bool());
            pending.complete(&text, true)?;
            assert_eq!(result_text(hwnd)?, text);
            assert!(s.count.get() > 0);
            assert!(IsWindowEnabled(GetDlgItem(Some(hwnd), TRANSLATE as i32)?).as_bool());
            export("")?;
            cmd(LARGER);
            assert!(!s.zoom.fitted());
            cmd(FIT);
            assert!(s.zoom.fitted());
            cmd(PIN);
            assert!(!s.pinned.get());
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                730,
                410,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
            export("-small")?;
            let replace = |value: PCWSTR| {
                SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                SendMessageW(
                    edit,
                    windows::Win32::UI::Controls::EM_REPLACESEL,
                    Some(WPARAM(1)),
                    Some(LPARAM(value.0 as isize)),
                );
            };
            let long: Vec<_> = "第一行\r\n第二行\r\n"
                .repeat(40)
                .encode_utf16()
                .chain(Some(0))
                .collect();
            replace(PCWSTR(long.as_ptr()));
            assert_ne!(GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VSCROLL.0, 0);
            replace(w!("测试修改"));
            assert_eq!(GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VSCROLL.0, 0);
            assert_eq!(result_text(hwnd)?, "测试修改");
            assert_eq!(s.count.get(), 4);
            replace(w!(""));
            assert!(!IsWindowEnabled(GetDlgItem(Some(hwnd), COPY as i32)?).as_bool());
            SendMessageW(hwnd, WM_CLOSE, None, None);
            assert!(!IsWindow(Some(hwnd)).as_bool());
        }
    }
    Ok(())
}

#[test]
#[ignore = "opens native plugin result windows on the Windows desktop"]
fn plugin_progress_updates_in_place_and_respects_dismissal() -> Result<()> {
    use windows::Win32::{
        System::LibraryLoader::GetModuleHandleW, UI::Input::KeyboardAndMouse::IsWindowEnabled,
    };
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        register(instance)?;
        let open = || {
            PluginWindow::open(
                instance,
                HWND::default(),
                "截图翻译",
                "正在翻译…",
                View::plain(true),
            )
        };
        for (message, ready) in [
            ("测试译文", true),
            ("未识别到文字", false),
            ("处理失败", false),
        ] {
            let pending = open()?;
            let hwnd = pending.0;
            assert!(IsWindowVisible(hwnd).as_bool());
            assert_eq!(result_text(hwnd)?, "正在翻译…");
            let copy = GetDlgItem(Some(hwnd), COPY as i32)?;
            assert!(!IsWindowEnabled(copy).as_bool());
            pending.complete(message, ready)?;
            assert_eq!(result_text(hwnd)?, message);
            assert_eq!(IsWindowEnabled(copy).as_bool(), ready);
            SendMessageW(hwnd, WM_CLOSE, None, None);
            assert!(!IsWindow(Some(hwnd)).as_bool());
        }
        let pending = open()?;
        let hwnd = pending.0;
        SendMessageW(hwnd, WM_CLOSE, None, None);
        assert!(!IsWindowVisible(hwnd).as_bool());
        pending.complete("不应再次显示", true)?;
        assert!(!IsWindow(Some(hwnd)).as_bool());
    }
    Ok(())
}

#[test]
#[ignore = "opens compact translation windows on the Windows desktop"]
fn compact_close_handles_pending_and_ready_results() -> Result<()> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        register(instance)?;
        for light in [true, false] {
            let mut view = View::plain(light);
            view.label = "翻译结果";
            let pending = PluginWindow::open(
                instance,
                HWND::default(),
                "AI 翻译",
                "正在翻译识别文字…",
                view,
            )?;
            let hwnd = pending.0;
            let close = GetDlgItem(Some(hwnd), CLOSE as i32)?;
            let pin = GetDlgItem(Some(hwnd), PIN as i32)?;
            let mut r = RECT::default();
            let mut pin_rect = RECT::default();
            GetWindowRect(close, &mut r)?;
            GetWindowRect(pin, &mut pin_rect)?;
            assert!(r.left > pin_rect.right && r.top == pin_rect.top && r.right - r.left >= 32);
            assert_eq!(GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION.0, 0);
            let hit = |p: POINT| {
                SendMessageW(
                    hwnd,
                    WM_NCHITTEST,
                    None,
                    Some(LPARAM(((p.y as u16 as isize) << 16) | p.x as u16 as isize)),
                )
                .0
            };
            let mut title = POINT { x: 60, y: 24 };
            ClientToScreen(hwnd, &mut title).ok()?;
            assert_eq!(hit(title), HTCAPTION as isize);
            assert_eq!(
                hit(POINT {
                    x: r.left + 8,
                    y: r.top + 8
                }),
                HTCLIENT as isize
            );
            assert!(IsWindowEnabled(close).as_bool());
            export_result(hwnd, "translate", light, "")?;
            SendMessageW(close, WM_MOUSEMOVE, None, None);
            export_result(hwnd, "translate", light, "-hover")?;
            if light {
                SendMessageW(close, BM_CLICK, None, None);
                assert!(!IsWindowVisible(hwnd).as_bool());
                pending.complete("不应重新显示", true)?;
            } else {
                pending.complete("翻译已完成", true)?;
                SendMessageW(close, BM_CLICK, None, None);
            }
            assert!(!IsWindow(Some(hwnd)).as_bool());
        }
    }
    Ok(())
}
