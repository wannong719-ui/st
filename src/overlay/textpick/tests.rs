use super::*;
use crate::overlay::tests::{send_mouse, test_overlay};

fn enabled_overlay(translate: bool) -> Result<Overlay> {
    let screen = RECT {
        left: 0,
        top: 0,
        right: 1000,
        bottom: 600,
    };
    let overlay = test_overlay(screen, screen, screen)?;
    let mut plugins = vec!["st.textpick"];
    if translate {
        plugins.push("st.translate");
    }
    overlay.set_extensions(
        &Default::default(),
        plugins
            .into_iter()
            .map(|id| crate::plugins::Shortcut {
                capability: crate::plugins::Capability::fixture(id),
                bitmap: None,
                key: crate::settings::Settings::default().binding(id).capture,
                icon: crate::plugins::Profile::fixture(id).icon,
                id: id.into(),
                name: id.into(),
                pinned: true,
            })
            .collect(),
    );
    Ok(overlay)
}

fn fixture(translate: bool, multi_pick: bool) -> Result<Overlay> {
    let overlay = enabled_overlay(translate)?;
    let (id, _) = overlay.start_text_pick_with(|| {
        Ok(multi_pick.then(|| configuration::Values::from([("multi_pick".into(), "true".into())])))
    })?;
    let bytes = r#"{"lines":[[[10,10,60,30,false,"Hello"],[70,10,120,30,true,"world"]],[[10,45,30,65,false,"中"],[30,45,50,65,false,"文"]]]}"#;
    overlay.text_pick_ready(id, LayoutReply::parse(bytes.as_bytes(), 1000, 600));
    Ok(overlay)
}

fn event() -> Option<usize> {
    let mut msg = MSG::default();
    unsafe { PeekMessageW(&mut msg, None, WM_SNIP_DONE, WM_SNIP_DONE, PM_REMOVE) }
        .as_bool()
        .then_some(msg.wParam.0)
}

fn has_append(bar: &Bar) -> bool {
    (bar.rect.left..bar.rect.right).any(|x| {
        bar.at(POINT {
            x,
            y: bar.rect.top + 20,
        }) == Some(Button::Append)
    })
}

#[test]
fn scan_rate_follows_the_selected_monitor() {
    let screen = RECT {
        left: 1920,
        top: 0,
        right: 3840,
        bottom: 1080,
    };
    assert_eq!(scan_interval(screen, screen), 33);
    assert_eq!(
        scan_interval(
            RECT {
                left: 1921,
                ..screen
            },
            screen
        ),
        16
    );
}

#[test]
fn only_the_same_frozen_area_and_engine_reuse_successful_words() -> Result<()> {
    let overlay = enabled_overlay(false)?;
    let state = unsafe { overlay.state.as_ref() };
    let start = |provider: &str, engine: Recognition| {
        overlay.begin_pick(
            Some(Source {
                provider: provider.into(),
                engine,
            }),
            || Ok(None),
        )
    };
    let begin = || start("st.textpick", Recognition::Windows);
    let back = || state.pick_action(Button::Back, |_| unreachable!());
    let sample = || LayoutReply::parse(br#"{"lines":[[[10,10,60,30,false,"Hello"]]]}"#, 1000, 600);
    let (id, _) = begin()?.unwrap();
    assert!(overlay.scanning(id));
    overlay.text_pick_ready(id, sample());
    assert!(!overlay.scanning(id));
    state.text_pick.borrow_mut().as_mut().unwrap().select_all();
    back();
    assert!(begin()?.is_none());
    overlay.text_pick_ready(id, Err(Error::new(E_FAIL, "old")));
    {
        let slot = state.text_pick.borrow();
        let pick = slot.as_ref().unwrap();
        assert_eq!(pick.words[0].text, "Hello");
        assert!(pick.text().is_empty() && pick.scanning_since.is_none());
    }
    back();
    let (id, _) = start("other", Recognition::Windows)?.unwrap();
    overlay.text_pick_ready(id, sample());
    back();
    let (id, _) = start(
        "other",
        Recognition::Plugin {
            id: "test".into(),
            fallback: true,
        },
    )?
    .unwrap();
    let mut fallback = sample()?;
    fallback.fallback = true;
    overlay.text_pick_ready(id, Ok(fallback));
    back();
    assert!(state.last_pick.borrow().is_none());
    let (id, _) = begin()?.unwrap();
    overlay.text_pick_ready(id, sample());
    overlay.clear_pick_cache();
    back();
    let (id, _) = begin()?.unwrap();
    overlay.text_pick_ready(id, sample());
    back();
    send_mouse(&overlay, WM_LBUTTONDOWN, 100, 100);
    send_mouse(&overlay, WM_MOUSEMOVE, 800, 400);
    send_mouse(&overlay, WM_LBUTTONUP, 800, 400);
    let (id, crop) = begin()?.unwrap();
    assert_eq!(crop.width, 700);
    back();
    assert!(!overlay.scanning(id));
    let (next, _) = begin()?.unwrap();
    overlay.text_pick_ready(id, sample());
    assert!(overlay.scanning(next));
    overlay.text_pick_ready(next, LayoutReply::parse(br#"{"lines":[]}"#, 700, 300));
    back();
    assert!(begin()?.is_some());
    Ok(())
}

#[test]
fn bar_prefers_outside_selection_and_clamps_to_monitor_work_area() {
    let work = RECT {
        left: 1000,
        top: 20,
        right: 2000,
        bottom: 800,
    };
    let area = RECT {
        left: 1200,
        top: 100,
        right: 1600,
        bottom: 400,
    };
    let below = Bar::new(work, area, 96, true, false);
    assert_eq!(below.rect.top, 408);
    assert_eq!(below.rect.bottom, 446);
    assert_eq!(below.rect.right, area.right);
    assert_eq!(below.rect.right - below.rect.left, 261);
    let above = Bar::new(
        work,
        RECT {
            top: 120,
            bottom: 780,
            ..area
        },
        144,
        true,
        true,
    );
    assert_eq!(above.rect.bottom, 108);
    assert_eq!(above.rect.top, 51);
    let mut inside = Bar::new(work, work, 192, true, false);
    assert_eq!(inside.rect.bottom, 768);
    inside.move_to(0, 900);
    assert_eq!(inside.rect.left, work.left);
    assert_eq!(inside.rect.bottom, work.bottom);
    let narrow = RECT {
        right: 1300,
        ..work
    };
    let small = Bar::new(narrow, area, 192, false, true);
    assert!(small.rect.left >= narrow.left && small.rect.right <= narrow.right);
    let mut order = vec![];
    for x in small.rect.left..small.rect.right {
        let b = small
            .at(POINT {
                x,
                y: small.rect.top + 1,
            })
            .unwrap();
        if b != Button::Handle && order.last() != Some(&b) {
            order.push(b);
        }
    }
    assert_eq!(
        order,
        [Button::All, Button::Copy, Button::Append, Button::Back]
    );
}

#[test]
fn bar_tips_clear_on_timeout_motion_and_return() -> Result<()> {
    let overlay = fixture(true, false)?;
    let state = unsafe { overlay.state.as_ref() };
    let timer = |id| state.pick_message(WM_TIMER, WPARAM(id), LPARAM(0));
    let bar = {
        let mut slot = state.text_pick.borrow_mut();
        let pick = slot.as_mut().unwrap();
        pick.intro = true;
        pick.bar.rect
    };
    assert!(timer(NOTICE_TIMER));
    assert!(!state.text_pick.borrow().as_ref().unwrap().intro);
    let (x, y) = ((bar.right - 24) as u16, (bar.top + 20) as u16);
    send_mouse(&overlay, WM_MOUSEMOVE, x, y);
    assert!(timer(TIP_TIMER));
    {
        let slot = state.text_pick.borrow();
        let pick = slot.as_ref().unwrap();
        assert_eq!(pick.bar.tip, Some(Button::Back));
        assert!(pick.bar.tip_text(pick).unwrap().contains("Esc"));
    }
    send_mouse(&overlay, WM_MOUSEMOVE, 1, 1);
    assert!(state.text_pick.borrow().as_ref().unwrap().bar.tip.is_none());
    send_mouse(&overlay, WM_LBUTTONDOWN, x, y);
    send_mouse(&overlay, WM_LBUTTONUP, x, y);
    assert!(state.text_pick.borrow().is_none());
    Ok(())
}

#[test]
fn configuration_error_stops_text_pick_before_scanning() -> Result<()> {
    let overlay = enabled_overlay(false)?;
    let result = overlay.start_text_pick_with(|| Err(Error::new(E_FAIL, "configuration failed")));
    assert_eq!(result.err().unwrap().message(), "configuration failed");
    assert!(
        unsafe { overlay.state.as_ref() }
            .text_pick
            .borrow()
            .is_none()
    );
    Ok(())
}

#[test]
fn single_pick_by_default_replaces_selection_and_exits_only_after_success() -> Result<()> {
    let overlay = fixture(false, false)?;
    let state = unsafe { overlay.state.as_ref() };
    {
        let mut slot = state.text_pick.borrow_mut();
        let pick = slot.as_mut().unwrap();
        assert!(!pick.options.multi_pick && !has_append(&pick.bar));
        assert!(!pick.status.contains("Ctrl 多选"));
        for x in [15, 80] {
            let p = POINT { x, y: 20 };
            pick.press(p, false, true);
            assert_eq!(pick.release(p), None);
        }
        assert_eq!(pick.text(), "world");
    }
    state.pick_action(Button::Append, |_| panic!("single pick must not append"));
    assert!(
        state
            .copy_picked_text(CopyMode::Copy, |_| Err(Error::new(E_FAIL, "busy")))
            .is_err()
    );
    assert_eq!(event(), None);
    state.copy_picked_text(CopyMode::Copy, |text| {
        assert_eq!(text, "world");
        Ok(())
    })?;
    assert_eq!(event(), Some(0));
    Ok(())
}

#[test]
fn single_pick_auto_copy_exits_on_release() -> Result<()> {
    let overlay = fixture(false, false)?;
    let state = unsafe { overlay.state.as_ref() };
    let action = {
        let mut slot = state.text_pick.borrow_mut();
        let pick = slot.as_mut().unwrap();
        pick.options.auto_copy = true;
        pick.press(POINT { x: 10, y: 20 }, false, false);
        pick.release(POINT { x: 25, y: 20 }).unwrap()
    };
    assert_eq!(action, Button::Auto);
    state.pick_action(action, |text| {
        assert_eq!(text, "He");
        Ok(())
    });
    assert_eq!(event(), Some(0));
    Ok(())
}

#[test]
fn multi_pick_merges_overlaps_preserves_gaps_and_reading_order() -> Result<()> {
    let overlay = fixture(false, true)?;
    let state = unsafe { overlay.state.as_ref() };
    let mut slot = state.text_pick.borrow_mut();
    let pick = slot.as_mut().unwrap();
    assert!(has_append(&pick.bar));
    assert!(pick.status.contains("Ctrl 多选"));
    let drag = |pick: &mut Pick, x1, x2, ctrl| {
        pick.press(POINT { x: x1, y: 20 }, false, ctrl);
        pick.release(POINT { x: x2, y: 20 });
    };
    drag(pick, 59, 43, false);
    drag(pick, 10, 25, true);
    assert_eq!(pick.text(), "He\r\nlo");
    assert_eq!(pick.selected_count(), 4);
    assert_eq!(pick.parts(0).count(), 2);
    drag(pick, 49, 24, true);
    assert_eq!(pick.text(), "Hello");
    assert_eq!(pick.parts(0).count(), 1);
    pick.options.separator = "，";
    pick.press(POINT { x: 15, y: 55 }, true, true);
    assert_eq!(pick.text(), "Hello，中文");
    pick.select_all();
    assert_eq!(pick.text(), "Hello world\r\n中文");
    assert_eq!(pick.selected_count(), 12);
    Ok(())
}

#[test]
fn multiple_copies_append_and_recover_from_busy_clipboard() -> Result<()> {
    let overlay = fixture(false, true)?;
    let state = unsafe { overlay.state.as_ref() };
    let click = |x, y| {
        send_mouse(&overlay, WM_LBUTTONDOWN, x, y);
        send_mouse(&overlay, WM_LBUTTONUP, x, y);
    };
    let copy = |button| {
        let mut captured = String::new();
        state.pick_action(button, |text| {
            captured = text.into();
            Ok(())
        });
        captured
    };
    click(15, 20);
    assert_eq!(copy(Button::Copy), "Hello");
    assert_eq!(event(), None);
    assert!(state.text_pick.borrow().as_ref().unwrap().notice.is_some());
    click(80, 20);
    assert!(
        state
            .copy_picked_text(CopyMode::Append, |_| Err(Error::new(E_FAIL, "busy")))
            .is_err()
    );
    assert_eq!(copy(Button::Append), "Hello\r\nworld");
    click(15, 55);
    assert_eq!(copy(Button::Append), "Hello\r\nworld\r\n中");
    assert_eq!(copy(Button::Copy), "中");
    click(42, 55);
    assert_eq!(copy(Button::Append), "中\r\n文");
    assert_eq!(event(), None);
    {
        let mut slot = state.text_pick.borrow_mut();
        let pick = slot.as_mut().unwrap();
        pick.options.notify = false;
        pick.options.auto_copy = true;
        let p = POINT { x: 80, y: 20 };
        pick.press(p, false, false);
        assert_eq!(pick.release(p), Some(Button::Auto));
    }
    assert_eq!(copy(Button::Auto), "world");
    assert_eq!(event(), None);
    assert!(state.text_pick.borrow().as_ref().unwrap().notice.is_none());
    assert_eq!(copy(Button::Copy), "world");
    assert_eq!(event(), None);
    assert_eq!(copy(Button::Exit), "world");
    assert_eq!(event(), Some(0));
    Ok(())
}

#[test]
fn bar_moves_and_translation_only_gets_selected_text() -> Result<()> {
    let overlay = fixture(true, false)?;
    let state = unsafe { overlay.state.as_ref() };
    let locate = |button| {
        let slot = state.text_pick.borrow();
        let bar = &slot.as_ref().unwrap().bar;
        let y = bar.rect.top + 20;
        let x = (bar.rect.left..bar.rect.right)
            .find(|&x| bar.at(POINT { x, y }) == Some(button))
            .unwrap();
        (x as u16 + 6, y as u16)
    };
    let (x, y) = locate(Button::Handle);
    send_mouse(&overlay, WM_LBUTTONDOWN, x, y);
    send_mouse(&overlay, WM_MOUSEMOVE, 200, 400);
    send_mouse(&overlay, WM_LBUTTONUP, 200, 400);
    assert_ne!(locate(Button::Handle), (x, y));
    let click = |button| {
        let (x, y) = locate(button);
        send_mouse(&overlay, WM_LBUTTONDOWN, x, y);
        send_mouse(&overlay, WM_LBUTTONUP, x, y);
    };
    click(Button::Translate);
    assert_eq!(event(), None);
    click(Button::All);
    assert_eq!(
        state.text_pick.borrow().as_ref().unwrap().text(),
        "Hello world\r\n中文"
    );
    send_mouse(&overlay, WM_LBUTTONDOWN, 72, 20);
    send_mouse(&overlay, WM_LBUTTONUP, 72, 20);
    click(Button::Translate);
    assert_eq!(event(), Some(TRANSLATE_PICKED));
    assert_eq!(overlay.take_picked_translation().as_deref(), Some("world"));
    assert!(overlay.take_picked_translation().is_none());
    click(Button::Back);
    assert!(state.text_pick.borrow().is_none());
    assert_eq!(event(), None);
    Ok(())
}

#[test]
fn closing_translation_then_reentering_pick_only_opens_one_result() -> Result<()> {
    use crate::{HOST_EVENTS, HostEvent, ocr};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
    ocr::register(instance)?;
    let mut picked = ocr::PickedTranslation::default();
    let overlay = enabled_overlay(true)?;
    let state = unsafe { overlay.state.as_ref() };
    for _ in 0..2 {
        let (id, _) = overlay.start_text_pick_with(|| Ok(None))?;
        let words = br#"{"lines":[[[70,10,120,30,false,"world"]]]}"#;
        overlay.text_pick_ready(id, LayoutReply::parse(words, 1000, 600));
        send_mouse(&overlay, WM_LBUTTONDOWN, 72, 20);
        send_mouse(&overlay, WM_LBUTTONUP, 72, 20);
        state.pick_action(Button::Translate, |_| unreachable!());
        assert_eq!(event(), Some(TRANSLATE_PICKED));
        let text = overlay.take_picked_translation().unwrap();
        assert_eq!(text, "world");
        let hwnd = picked.show(
            instance,
            HWND::default(),
            &text,
            true,
            "st.translate".into(),
        )?;
        let Some(HostEvent::TranslateOcr(request)) = HOST_EVENTS.with_borrow_mut(|q| q.pop_front())
        else {
            panic!("expected the shared translation window");
        };
        assert!(request.current() && ocr::has_results());
        assert!(HOST_EVENTS.with_borrow(|q| q.is_empty()));
        unsafe {
            SendMessageW(hwnd, WM_SYSCOMMAND, Some(WPARAM(SC_CLOSE as usize)), None);
        }
        state.pick_action(Button::Back, |_| unreachable!());
        assert!(!request.current() && !ocr::has_results());
        assert!(event().is_none());
    }
    Ok(())
}

#[test]
fn scan_moves_inside_the_region_and_leaves_the_border_after_ocr() -> Result<()> {
    use std::time::Duration;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let _apartment = crate::ComApartment;
    let overlay = enabled_overlay(false)?;
    let state = unsafe { overlay.state.as_ref() };
    send_mouse(&overlay, WM_LBUTTONDOWN, 100, 100);
    send_mouse(&overlay, WM_MOUSEMOVE, 800, 400);
    send_mouse(&overlay, WM_LBUTTONUP, 800, 400);
    let (id, original) = overlay.start_text_pick_with(|| Ok(None))?;
    let start = state
        .text_pick
        .borrow()
        .as_ref()
        .unwrap()
        .scanning_since
        .unwrap();
    let (surface, target) = output::surface_target(state.frame.width, state.frame.height)?;
    let renderer = Renderer::from_target(target, &state.frame)?;
    let sample = |ms| -> Result<Vec<u8>> {
        let pick = state.text_pick.borrow();
        pick.as_ref().unwrap().draw_at(
            &renderer,
            &state.regions,
            start + Duration::from_millis(ms),
        )?;
        let mut pixels = vec![0; state.frame.pixels.len()];
        unsafe {
            surface.CopyPixels(std::ptr::null(), state.frame.width * 4, &mut pixels)?;
        }
        Ok(pixels)
    };
    let early = sample(250)?;
    let late = sample(750)?;
    let pixel = |pixels: &[u8], x: usize, y: usize| {
        let i = (y * state.frame.width as usize + x) * 4;
        [pixels[i + 2], pixels[i + 1], pixels[i]]
    };
    let green = |[r, g, b]: [u8; 3]| g > r && g > b;
    assert!(green(pixel(&early, 300, 176)));
    assert!(!green(pixel(&early, 300, 323)));
    assert!(green(pixel(&late, 300, 323)));
    assert!(!green(pixel(&late, 300, 176)));
    assert_eq!(pixel(&early, 99, 176), pixel(&late, 99, 176));
    assert_eq!(pixel(&early, 800, 176), pixel(&late, 800, 176));
    assert!(early == sample(1250)?);
    overlay.text_pick_ready(
        id,
        LayoutReply::parse(br#"{"lines":[[[10,10,60,30,false,"Hello"]]]}"#, 700, 300),
    );
    let ready = sample(250)?;
    assert!(ready == sample(750)?);
    assert!(!green(pixel(&ready, 300, 176)));
    for (x, y) in [(100, 200), (799, 200), (300, 100), (300, 399)] {
        assert!(green(pixel(&ready, x, y)));
    }
    assert!(overlay.image()?.unwrap().pixels == original.pixels);
    Ok(())
}

#[test]
fn scan_stops_on_cancel_empty_and_error_and_ignores_stale_results() -> Result<()> {
    let overlay = enabled_overlay(false)?;
    let state = unsafe { overlay.state.as_ref() };
    let scanning = || {
        state
            .text_pick
            .borrow()
            .as_ref()
            .is_some_and(|p| p.scanning_since.is_some())
    };
    let (old, _) = overlay.start_text_pick_with(|| Ok(None))?;
    state.pick_action(Button::Back, |_| unreachable!());
    assert!(!scanning());
    let (id, _) = overlay.start_text_pick_with(|| Ok(None))?;
    overlay.text_pick_ready(old, Err(Error::new(E_FAIL, "old")));
    assert!(scanning());
    overlay.text_pick_ready(id, LayoutReply::parse(br#"{"lines":[]}"#, 1000, 600));
    assert!(!scanning());
    let (id, _) = overlay.start_text_pick_with(|| Ok(None))?;
    overlay.text_pick_ready(id, Err(Error::new(E_FAIL, "failed")));
    assert!(!scanning());
    Ok(())
}

#[test]
fn dragging_beyond_short_line_does_not_jump_to_longer_neighbor() -> Result<()> {
    let overlay = fixture(false, false)?;
    let state = unsafe { overlay.state.as_ref() };
    let mut slot = state.text_pick.borrow_mut();
    let pick = slot.as_mut().unwrap();
    pick.press(POINT { x: 12, y: 55 }, false, false);
    pick.move_to(POINT { x: 125, y: 55 });
    assert_eq!(pick.text(), "中文");
    pick.move_to(POINT { x: 125, y: 250 });
    assert_eq!(pick.text(), "中文");
    pick.move_to(POINT { x: 80, y: 20 });
    assert_eq!(pick.text(), "orld\r\n中");
    Ok(())
}

#[test]
fn narrow_latin_glyphs_use_visible_gaps_and_fall_back_on_ambiguous_ink() -> Result<()> {
    let area = RECT {
        left: 0,
        top: 0,
        right: 80,
        bottom: 40,
    };
    let mut frame = Frame {
        bounds: area,
        width: 80,
        height: 40,
        pixels: vec![255; 80 * 40 * 4],
    };
    let data = br#"{"lines":[[[4,5,24,19,false,"Wi"]]]}"#;
    let words = Word::from_layout(LayoutReply::parse(data, 80, 40)?, area, &frame);
    assert_eq!(words[0].edge(1), 14);
    for y in 7..17 {
        for x in (4..18).chain(22..24) {
            let offset = (y * 80 + x) * 4;
            frame.pixels[offset..offset + 3].fill(0);
        }
    }
    let words = Word::from_layout(LayoutReply::parse(data, 80, 40)?, area, &frame);
    assert_eq!(words[0].edge(1), 20);
    assert_eq!(words[0].offset(17), 0);
    assert_eq!(words[0].offset(21), 1);
    let mut budget = 0;
    assert!(glyph_breaks(&frame, area, 2, &mut budget).is_empty());
    Ok(())
}
