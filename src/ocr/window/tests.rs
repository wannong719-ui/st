use super::*;

pub(super) fn export_result(hwnd: HWND, prefix: &str, light: bool, suffix: &str) -> Result<()> {
    if let Some(dir) = std::env::var_os("ST_OCR_PREVIEW") {
        let name = format!(
            "{prefix}-{}{suffix}.png",
            if light { "light" } else { "dark" }
        );
        crate::pin::export_preview(
            &crate::popup::client_preview(hwnd)?,
            std::path::PathBuf::from(dir).join(name).into_os_string(),
        );
    }
    Ok(())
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
            assert_ne!(GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION.0, 0);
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
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            assert_eq!(style & WS_OVERLAPPEDWINDOW.0, WS_OVERLAPPEDWINDOW.0);
            let close = || SendMessageW(hwnd, WM_SYSCOMMAND, Some(WPARAM(SC_CLOSE as usize)), None);
            export_result(hwnd, "translate", light, "")?;
            if light {
                close();
                assert!(!IsWindowVisible(hwnd).as_bool());
                pending.complete("不应重新显示", true)?;
            } else {
                pending.complete("翻译已完成", true)?;
                close();
            }
            assert!(!IsWindow(Some(hwnd)).as_bool());
        }
    }
    Ok(())
}

#[test]
fn responsive_panes_reserve_the_editor_and_keep_the_original_readable() {
    let mut frame = Frame {
        width: 724,
        height: 160,
        bounds: RECT::default(),
        pixels: vec![],
    };
    for dpi in [1., 1.25, 1.5, 2.] {
        let wide = Layout::new(824, 640, dpi, Some(&frame), Mode::Auto, None);
        assert_eq!(wide.x, 0);
        assert!(wide.y >= HEADER + 72);
        assert_eq!(
            Zoom::default().scale(&frame, wide.viewport, (20. * dpi) as i32),
            1.
        );
        for ratio in [0., 0.5, 1.] {
            let stacked = Layout::new(694, 380, dpi, Some(&frame), Mode::Stack, Some(ratio));
            assert!((128..=140).contains(&stacked.y));
            let side = Layout::new(694, 380, dpi, Some(&frame), Mode::Side, Some(ratio));
            assert!((326..=332).contains(&side.x));
        }
    }
    frame.width = 480;
    frame.height = 980;
    let tall = Layout::new(1074, 640, 1., Some(&frame), Mode::Auto, None);
    assert_eq!(tall.y, 0);
    assert!(tall.x >= 326 && tall.x < 540);
    assert_eq!(
        Layout::new(600, 400, 1., None, Mode::Auto, None).viewport,
        RECT::default()
    );
}

#[test]
fn layout_switch_and_divider_preserve_edited_text() -> Result<()> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
    register(instance)?;
    let text = "全部更新：一次确认，逐个下载安装，显示整体进度。\r\n自动更新：默认关闭，开启后每 24 小时检查一次。\r\n失败保护：保留旧版本，继续更新其他扩展。\r\n版本回退：自动跳过刚手动回退的版本。\r\n图文识别：独立管理 OCR 引擎更新。";
    let surface = Surface::new(SIZE { cx: 724, cy: 160 })?;
    let style = Style::new(1., false)?;
    {
        let c = style.draw(surface.dc);
        c.fill([0, 0, 724, 160], 0, 0x191919);
        for (i, line) in text.lines().enumerate() {
            c.text(
                &format!("•   {line}"),
                Font::Reading,
                [24, 12 + i as i32 * 27, 680, 27],
                DT_LEFT,
                0xf4f5fa,
            );
        }
    }
    let frame = Arc::new(Frame {
        width: 724,
        height: 160,
        bounds: RECT::default(),
        pixels: crate::pin::surface_pixels(&surface),
    });
    for light in [true, false] {
        let mut view = View::plain(light);
        view.image = Some(frame.clone());
        view.translate = true;
        let hwnd = create(
            instance,
            HWND::default(),
            "文字识别",
            text,
            view,
            Phase::Ready,
            true,
        )?;
        unsafe {
            let s = state(hwnd).unwrap();
            let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
            let fit = GetDlgItem(Some(hwnd), FIT as i32)?;
            let visible = || GetWindowLongW(fit, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
            let send = |msg, x: i32, y: i32| {
                SendMessageW(
                    hwnd,
                    msg,
                    None,
                    Some(LPARAM((y as isize) << 16 | x as isize)),
                )
            };
            let wide = s.layout(hwnd);
            assert!(wide.y > 0 && visible());
            export_result(hwnd, "layout", light, "-auto")?;
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            SendMessageW(
                edit,
                windows::Win32::UI::Controls::EM_REPLACESEL,
                Some(WPARAM(1)),
                Some(LPARAM(w!("校对后的文字").0 as isize)),
            );
            let y = wide.viewport.bottom;
            send(WM_LBUTTONDOWN, 100, y);
            send(WM_MOUSEMOVE, 100, y + 30);
            send(WM_LBUTTONUP, 100, y + 30);
            assert!(s.ratio.get().is_some() && s.divider_drag.get().is_none());
            send(WM_LBUTTONDBLCLK, 100, s.layout(hwnd).viewport.bottom);
            assert_eq!(s.layout(hwnd).y, wide.y);
            s.set_mode(hwnd, Mode::Side)?;
            let x = s.layout(hwnd).viewport.right;
            send(WM_LBUTTONDOWN, x, 80);
            send(WM_MOUSEMOVE, x - 42, 80);
            send(WM_LBUTTONUP, x - 42, 80);
            assert!(s.layout(hwnd).viewport.right <= x);
            s.set_mode(hwnd, Mode::Text)?;
            assert!(!visible());
            assert_eq!(s.layout(hwnd).viewport, RECT::default());
            assert_eq!(result_text(hwnd)?, "校对后的文字");
            assert_eq!(s.count.get(), 6);
            set_text(hwnd, &s, text, Phase::Ready)?;
            export_result(hwnd, "layout", light, "-text")?;
            s.set_mode(hwnd, Mode::Side)?;
            assert!(visible());
            export_result(hwnd, "layout", light, "-side")?;
            DestroyWindow(hwnd)?;
        }
    }
    Ok(())
}

fn translation_editor() -> crate::plugins::configuration::Editor {
    use crate::plugins::configuration::Editor;
    Editor {
                id: "st.translate".into(), name:"AI 翻译".into(),
                schema: serde_json::from_value(serde_json::json!({"fields":[
                    {"key":"source","label":"源语言","kind":"choice","default":"自动检测","choices":["自动检测","英语","简体中文","日语"]},
                    {"key":"target","label":"目标语言","kind":"choice","default":"英语","choices":["英语","简体中文","日语"]}
                ]})).unwrap(),
                values:[("source".into(),"自动检测".into()),("target".into(),"简体中文".into())].into(),
                notice:String::new(),failed:false,revealed:None,edited_while_busy:false,
            }
}

fn next_translation() -> TranslationRequest {
    match crate::HOST_EVENTS.with_borrow_mut(|q| q.pop_front()) {
        Some(crate::HostEvent::TranslateOcr(request)) => request,
        _ => panic!("expected a translation request"),
    }
}

#[test]
fn picked_translation_reuses_one_window_and_discards_closed_or_superseded_replies() -> Result<()> {
    use crate::plugins::Outcome;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
    register(instance)?;
    let mut picked = PickedTranslation::default();
    let mut show =
        |text: &str| picked.show(instance, HWND::default(), text, true, "st.translate".into());
    let configured = || next_translation().complete(Ok(Outcome::Editor(translation_editor())));
    let reply = |text: &str| {
        Ok(Outcome::Translation {
            text: text.into(),
            detected_source: Some("英语".into()),
        })
    };
    let close = |hwnd| unsafe { SendMessageW(hwnd, WM_CLOSE, None, None) };
    let first = show("Hello")?;
    configured();
    let closed = next_translation();
    let old_state = unsafe { state(first) }.unwrap();
    close(first);
    assert!(!closed.current() && !has_results());

    let hwnd = show("Hello")?;
    let s = unsafe { state(hwnd) }.unwrap();
    assert!(!Rc::ptr_eq(&s, &old_state));
    assert!(s.view.image.is_none() && s.translation.active());
    assert!(unsafe { GetDlgItem(Some(hwnd), BACK as i32) }.is_err());
    configured();
    let stale = next_translation();
    assert_eq!(show("Hello")?, hwnd);
    assert!(crate::HOST_EVENTS.with_borrow(|q| q.is_empty()));
    assert_eq!(show("Please select the text you want to translate.")?, hwnd);
    let current = next_translation();
    assert!(current.current() && !stale.current());
    assert_eq!(OPEN_RESULTS.get(), 1);
    current.complete(reply("请选择要翻译的文字。"));
    stale.complete(reply("过时的译文"));
    closed.complete(reply("已关闭窗口的译文"));
    assert_eq!(s.translation.label(SOURCE), "自动检测（英语）");
    assert_eq!(s.translation.label(TARGET), "简体中文");
    assert_eq!(
        result_text(hwnd)?,
        "Please select the text you want to translate."
    );
    assert_eq!(s.export_text(hwnd)?, "请选择要翻译的文字。");
    export_result(hwnd, "picked-translation", true, "")?;
    assert_eq!(show("Please select the text you want to translate.")?, hwnd);
    assert!(crate::HOST_EVENTS.with_borrow(|q| q.is_empty()));
    close(hwnd);
    assert!(!has_results());

    let reopened = show("Hello")?;
    assert_eq!(OPEN_RESULTS.get(), 1);
    let mut missing = translation_editor();
    missing.schema.fields[0].required = true;
    missing.values.remove("source");
    next_translation().complete(Ok(Outcome::Editor(missing)));
    let s = unsafe { state(reopened) }.unwrap();
    assert!(s.translation.needs_setup());
    assert_eq!(result_text(reopened)?, "Hello");
    s.command(reopened, CONFIGURE, 0)?;
    assert!(
        matches!(crate::HOST_EVENTS.with_borrow_mut(|q| q.pop_front()),
        Some(crate::HostEvent::ConfigurePlugin(id)) if id == "st.translate")
    );
    s.command(reopened, TRANSLATE, 0)?;
    configured();
    next_translation().complete(reply("你好"));
    assert_eq!(s.export_text(reopened)?, "你好");
    close(reopened);
    assert!(!has_results());
    Ok(())
}

#[test]
fn translate_in_place_tracks_languages_edits_and_late_replies() -> Result<()> {
    use crate::plugins::Outcome;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
    register(instance)?;
    let original = "Release notes\r\n\r\nYou can now update all installed extensions with one click. Your settings and pinned tools stay in place.\r\n\r\nTurn on automatic updates to check for new versions every day.";
    let translated = "版本说明\r\n\r\n现在可以一键更新所有已安装的扩展。你的设置和固定的工具都会保留。\r\n\r\n开启自动更新后，软件每天会检查一次新版本。";
    let next = next_translation;
    let reply = |v: &str| {
        Ok(Outcome::Translation {
            text: v.into(),
            detected_source: Some("英语".into()),
        })
    };
    for light in [true, false] {
        let mut view = View::plain(light);
        view.image = Some(Arc::new(Frame {
            width: 724,
            height: 160,
            pixels: vec![230; 724 * 160 * 4],
            bounds: RECT::default(),
        }));
        view.translate = true;
        let hwnd = create(
            instance,
            HWND::default(),
            "文字识别",
            original,
            view,
            Phase::Ready,
            true,
        )?;
        unsafe {
            let s = state(hwnd).unwrap();
            let control = |id| GetDlgItem(Some(hwnd), id as i32).unwrap();
            let enabled = |id| IsWindowEnabled(control(id)).as_bool();
            let visible = |id| GetWindowLongW(control(id), GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
            let cmd = |id| SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(id)), None);
            cmd(LARGER);
            let before = s.layout(hwnd);
            cmd(TRANSLATE);
            assert!(visible(OUTPUT) && visible(BACK) && !visible(LAYOUT) && !visible(FIT));
            assert!(!enabled(SAVE) && !enabled(COPY));
            next().complete(Ok(Outcome::Editor(translation_editor())));
            assert_eq!(s.translation.label(TARGET), "简体中文");
            assert!(enabled(TARGET) && !enabled(SWAP));
            let first = next();
            first.complete(reply(translated));
            assert_eq!(s.export_text(hwnd)?, translated);
            assert_eq!(result_text(hwnd)?, original);
            assert!(enabled(COPY) && enabled(SAVE));
            assert_ne!(
                GetWindowLongW(control(OUTPUT), GWL_STYLE) as u32 & ES_READONLY as u32,
                0
            );
            assert_eq!(s.translation.label(SOURCE), "自动检测（英语）");
            assert!(enabled(SWAP));
            export_result(hwnd, "comparison", light, "")?;
            cmd(BACK);
            assert!(visible(FIT) && s.translation.has_preview());
            cmd(TRANSLATE);
            assert!(crate::HOST_EVENTS.with_borrow(|q| q.is_empty()));
            assert_eq!(s.export_text(hwnd)?, translated);
            assert_eq!(s.translation.label(SOURCE), "自动检测（英语）");
            s.select_language(hwnd, TARGET, Some(2))?;
            let stale = next();
            s.select_language(hwnd, SOURCE, Some(1))?;
            let newer = next();
            assert_eq!(s.translation.label(SOURCE), "英语");
            assert!(!stale.current() && newer.current());
            stale.complete(reply("stale"));
            assert!(!enabled(COPY));
            newer.complete(reply("最新译文"));
            assert_eq!(s.export_text(hwnd)?, "最新译文");
            assert!(enabled(SWAP));
            cmd(SWAP);
            assert_eq!(s.translation.label(SOURCE), "日语");
            assert_eq!(s.translation.label(TARGET), "英语");
            let stale = next();
            let edit = control(EDIT);
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            SendMessageW(
                edit,
                windows::Win32::UI::Controls::EM_REPLACESEL,
                Some(WPARAM(1)),
                Some(LPARAM(w!("編集後の原文").0 as isize)),
            );
            assert!(!stale.current());
            stale.complete(reply("stale"));
            assert!(!enabled(COPY) && enabled(TRANSLATE));
            cmd(TRANSLATE);
            next().complete(Err(Error::new(
                windows::Win32::Foundation::E_FAIL,
                "测试错误",
            )));
            assert!(edit_text(hwnd, OUTPUT)?.contains("测试错误"));
            assert!(!enabled(COPY) && !enabled(SAVE));
            cmd(TRANSLATE);
            let stale = next();
            cmd(BACK);
            stale.complete(reply("ignored"));
            assert!(visible(FIT) && !visible(OUTPUT) && !s.zoom.fitted());
            assert_eq!(s.layout(hwnd).viewport, before.viewport);
            assert_eq!(s.export_text(hwnd)?, "編集後の原文");
            assert!(enabled(COPY));
            cmd(TRANSLATE);
            let stale = next();
            DestroyWindow(hwnd)?;
            assert!(!stale.current());
            stale.complete(reply("ignored"));
        }
    }
    Ok(())
}

#[test]
fn capture_translation_setup_keeps_image_and_retries_in_place() -> Result<()> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
    register(instance)?;
    let image = Arc::new(
        if let Some(path) = std::env::var_os("ST_IMAGE_TRANSLATION_FIXTURE") {
            crate::output::decode_image(&std::fs::read(path)?, ::image::ImageFormat::Png)?
        } else {
            Frame {
                width: 480,
                height: 300,
                pixels: vec![245; 480 * 300 * 4],
                bounds: RECT::default(),
            }
        },
    );
    for light in [true, false] {
        let mut view = View::plain(light);
        view.image = Some(image.clone());
        view.image_translation = true;
        view.translator = Some("st.translate".into());
        view.translate = true;
        view.label = "翻译结果";
        let hwnd = create(
            instance,
            HWND::default(),
            "AI 翻译",
            "正在识别…",
            view,
            Phase::Pending,
            true,
        )?;
        unsafe {
            // Exercise the real completion guard offscreen without activating the window.
            SetWindowPos(
                hwnd,
                None,
                GetSystemMetrics(SM_XVIRTUALSCREEN) - 3000,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER | SWP_SHOWWINDOW,
            )?;
            let visible =
                |id| IsWindowVisible(GetDlgItem(Some(hwnd), id as i32).unwrap()).as_bool();
            let click = |id| SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(id)), None);
            let next = || crate::HOST_EVENTS.with_borrow_mut(|q| q.pop_front());
            assert!(!visible(CONFIGURE) && !visible(RETRY));
            PluginWindow(hwnd).needs_setup(None)?;
            assert!(IsWindowVisible(hwnd).as_bool());
            assert!(visible(CONFIGURE) && visible(RETRY));
            assert!(!visible(COPY) && !visible(SAVE) && !visible(TRANSLATE));
            assert_eq!(result_text(hwnd)?, SETUP_MESSAGE);
            assert_ne!(
                GetWindowLongW(GetDlgItem(Some(hwnd), EDIT as i32)?, GWL_STYLE) as u32
                    & ES_READONLY as u32,
                0
            );
            export_result(hwnd, "translation-setup", light, "")?;
            click(CONFIGURE);
            assert!(matches!(
                next(),
                Some(crate::HostEvent::ConfigurePlugin(id)) if id == "st.translate"
            ));
            assert!(next().is_none());
            for ready in [false, true] {
                click(RETRY);
                click(RETRY);
                let Some(crate::HostEvent::RetryTranslation(window, frame)) = next() else {
                    panic!()
                };
                assert!(Arc::ptr_eq(&image, &frame));
                assert!(next().is_none());
                assert!(!visible(RETRY));
                if ready {
                    window.text_result("Hello world")?;
                } else {
                    window.needs_setup(None)?;
                    assert!(visible(RETRY));
                }
            }
            assert!(visible(COPY) && visible(SAVE));
            assert!(!visible(RETRY) && !visible(CONFIGURE));
            use crate::plugins::Outcome;
            let s = state(hwnd).unwrap();
            let pending = || match next() {
                Some(crate::HostEvent::TranslateOcr(r)) => r,
                _ => panic!("missing translation request"),
            };
            assert!(visible(OUTPUT) && visible(BACK) && !visible(LAYOUT));
            assert_eq!(result_text(hwnd)?, "Hello world");
            pending().complete(Ok(Outcome::Editor(translation_editor())));
            pending().complete(Ok(Outcome::Translation {
                text: "你好，世界".into(),
                detected_source: Some("英语".into()),
            }));
            assert_eq!(s.translation.label(SOURCE), "自动检测（英语）");
            assert_eq!(s.export_text(hwnd)?, "你好，世界");
            export_result(hwnd, "capture", light, "")?;
            click(BACK);
            assert!(visible(FIT) && !visible(OUTPUT));
            assert_eq!(s.export_text(hwnd)?, "Hello world");
            export_result(hwnd, "original", light, "")?;
            click(TRANSLATE);
            assert!(next().is_none());
            click(SWAP);
            assert_eq!(result_text(hwnd)?, "你好，世界");
            assert_eq!(s.translation.label(SOURCE), "简体中文");
            assert_eq!(s.translation.label(TARGET), "英语");
            pending().complete(Ok(Outcome::Translation {
                text: "Hello world".into(),
                detected_source: None,
            }));
            s.select_language(hwnd, SOURCE, Some(0))?;
            pending().complete(Ok(Outcome::Translation {
                text: "plain".into(),
                detected_source: None,
            }));
            assert_eq!(s.translation.label(SOURCE), "自动检测");
            assert_eq!(s.export_text(hwnd)?, "plain");
            click(BACK);
            let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
            SendMessageW(
                edit,
                windows::Win32::UI::Controls::EM_REPLACESEL,
                Some(WPARAM(1)),
                Some(LPARAM(w!("new").0 as isize)),
            );
            assert!(!s.translation.has_preview());
            click(TRANSLATE);
            pending().complete(Ok(Outcome::Translation {
                text: "new".into(),
                detected_source: Some("无效语种".into()),
            }));
            assert_eq!(s.translation.label(SOURCE), "自动检测");
            DestroyWindow(hwnd)?;
        }
    }
    Ok(())
}

#[test]
fn image_result_actions_keep_original_for_retry() -> Result<()> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
    register(instance)?;
    let original = Arc::new(crate::output::from_image(
        ::image::DynamicImage::new_rgba8(640, 360),
    )?);
    let result = if let Some(fixture) = std::env::var_os("ST_WATERMARK_FIXTURE") {
        crate::output::decode_image(&std::fs::read(fixture)?, ::image::ImageFormat::Png)?
    } else {
        (*original).clone()
    };
    for light in [true, false] {
        let mut view = View::plain(light);
        view.image_source = Some(("st.watermark".into(), original.clone()));
        let variation = if light { None } else { Some(4) };
        view.set_output(result.clone(), Default::default(), variation);
        assert_eq!(view.actions.as_ref().unwrap().output.pixels, result.pixels);
        assert!(
            view.image
                .as_ref()
                .unwrap()
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[3] == 255)
        );
        let hwnd = create(
            instance,
            HWND::default(),
            "添加水印",
            "",
            view,
            Phase::Ready,
            true,
        )?;
        unsafe {
            let s = state(hwnd).unwrap();
            let child = |id| GetDlgItem(Some(hwnd), id as i32);
            assert!(child(EDIT).is_err() && child(LAYOUT).is_err());
            assert_eq!(child(SHUFFLE).is_ok(), variation.is_some());
            let mut prev = i32::MIN;
            for id in [IMAGE_SETTINGS, REGENERATE, SHUFFLE, PIN_IMAGE, SAVE, COPY] {
                if id == SHUFFLE && variation.is_none() {
                    continue;
                }
                let mut rect = RECT::default();
                GetWindowRect(child(id)?, &mut rect)?;
                assert!(rect.left > prev && rect.right > rect.left);
                prev = rect.right;
            }
            export_result(hwnd, "watermark", light, "")?;
            let click = |id| SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(id)), None);
            click(LARGER);
            assert!(!s.zoom.fitted());
            click(FIT);
            assert!(s.zoom.fitted());
            click(IMAGE_SETTINGS);
            let next = || crate::HOST_EVENTS.with_borrow_mut(|q| q.pop_front());
            assert!(
                matches!(next(),Some(crate::HostEvent::ConfigurePlugin(id)) if id=="st.watermark")
            );
            click(if variation.is_some() {
                SHUFFLE
            } else {
                REGENERATE
            });
            click(REGENERATE);
            let Some(crate::HostEvent::RetryImage(pending, id, source, index)) = next() else {
                panic!()
            };
            assert_eq!(id, "st.watermark");
            assert_eq!(index, if variation.is_some() { 5 } else { 0 });
            assert!(Arc::ptr_eq(&source, &original));
            assert!(next().is_none() && !IsWindowEnabled(child(REGENERATE)?).as_bool());
            SendMessageW(hwnd, WM_CLOSE, None, None);
            drop(pending);
            assert!(!IsWindow(Some(hwnd)).as_bool());
        }
    }
    Ok(())
}
