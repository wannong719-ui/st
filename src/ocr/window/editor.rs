//! Per-image draft. Only an explicit save changes plugin defaults.
use super::*;
use crate::plugins::{
    Manager, WATERMARK,
    configuration::{self, ChoiceDisplay, Editor, Kind, MAX_FIELDS, Values},
};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use windows::Win32::Foundation::E_FAIL;

pub(super) const WIDTH: i32 = 292;
pub(super) const TIMER: usize = 7;
const DEFAULT: usize = 50;
const EXTRACT: usize = 51;
const REVEAL: usize = 52;
const BASE: usize = 60;
const INPUT: usize = BASE + MAX_FIELDS;
pub(super) const INPUTS: std::ops::Range<usize> = INPUT..INPUT + MAX_FIELDS;

pub(super) fn is_control(id: usize) -> bool {
    matches!(id, DEFAULT | EXTRACT | REVEAL) || (BASE..INPUTS.end).contains(&id)
}

struct Rendered {
    output: Arc<Frame>,
    display: Arc<Frame>,
}

struct Render {
    rx: Receiver<Result<Rendered>>,
    revision: u64,
}
pub(super) struct ImageEditor {
    manager: Manager,
    editor: Editor,
    values: RefCell<Values>,
    revision: Cell<u64>,
    worker: RefCell<Option<Render>>,
    result: RefCell<Option<Rendered>>,
    reveal: Cell<bool>,
    status: RefCell<String>,
    failed: Cell<bool>,
}

pub fn edit_image(
    instance: HINSTANCE,
    owner: HWND,
    manager: Manager,
    editor: Editor,
    frame: Frame,
    options: Rc<RefCell<crate::settings::Settings>>,
) -> Result<()> {
    let light = options.borrow().appearance.light();
    let name = editor.name.clone();
    let view = ImageEditor::view(manager, editor, frame, options, light)?;
    create(instance, owner, &name, "", view, Phase::Ready, false).map(|_| ())
}

impl ImageEditor {
    fn view(
        manager: Manager,
        editor: Editor,
        frame: Frame,
        options: Rc<RefCell<crate::settings::Settings>>,
        light: bool,
    ) -> Result<View> {
        if editor.failed {
            return Err(Error::new(E_FAIL, "请先在扩展管理中检查插件设置"));
        }
        let mut view = View::plain(light);
        let source = Arc::new(frame);
        view.image = Some(source.clone());
        view.actions = Some(ImageActions {
            variation: None,
            output: source,
            options,
        });
        view.editor = Some(Box::new(Self {
            manager,
            values: RefCell::new(editor.values.clone()),
            editor,
            revision: Cell::default(),
            worker: RefCell::default(),
            result: RefCell::default(),
            reveal: Cell::default(),
            status: RefCell::default(),
            failed: Cell::default(),
        }));
        Ok(view)
    }

    pub(super) fn display(&self) -> Option<Arc<Frame>> {
        self.result.borrow().as_ref().map(|r| r.display.clone())
    }
    pub(super) fn output(&self) -> Option<Arc<Frame>> {
        self.result.borrow().as_ref().map(|r| r.output.clone())
    }

    fn hidden(&self) -> bool {
        self.editor.id == WATERMARK
            && self
                .values
                .borrow()
                .get("hidden")
                .is_some_and(|v| v == "true")
    }

    pub(super) fn controls(&self) -> Vec<(usize, &str)> {
        let mut controls = Vec::new();
        for (i, f) in self
            .editor
            .schema
            .fields
            .iter()
            .enumerate()
            .filter(|(_, f)| f.preview)
        {
            if f.kind == Kind::Text {
                controls.push((INPUT + i, self.editor.values[&f.key].as_str()));
                if f.choices.is_empty() {
                    continue;
                }
            }
            controls.push((BASE + i, f.label.as_str()));
        }
        controls.push((DEFAULT, "设为默认"));
        if self.editor.id == WATERMARK {
            controls.push((EXTRACT, "提取原图水印"));
            controls.push((REVEAL, "显示水印"));
        }
        controls
    }

    pub(super) fn focus(&self) -> usize {
        self.editor
            .schema
            .fields
            .iter()
            .enumerate()
            .find(|(i, f)| f.preview && self.editor.schema.visible(*i, &self.editor.values))
            .map_or(FIT, |(i, f)| {
                if f.kind == Kind::Text {
                    INPUT + i
                } else {
                    BASE + i
                }
            })
    }

    // Both drawing and Win32 hit targets use the same row coordinates.
    fn rows(&self, h: i32, mut row: impl FnMut(usize, &configuration::Field, i32, bool)) {
        let v = self.values.borrow();
        let fields = self
            .editor
            .schema
            .fields
            .iter()
            .enumerate()
            .filter(|(_, f)| f.preview);
        let count = fields.clone().count().max(1) as i32;
        let pitch = ((h - HEADER - FOOTER - 48) / count).clamp(33, 48);
        let mut y = HEADER + 12;
        for (i, f) in fields {
            let shown = self.editor.schema.visible(i, &v);
            row(i, f, y, shown);
            if shown {
                y += pitch;
            }
        }
    }

    pub(super) fn position(
        &self,
        w: i32,
        h: i32,
        mut place: impl FnMut(usize, i32, i32, i32, i32) -> Result<()>,
    ) -> Result<()> {
        let left = w - WIDTH;
        place(DEFAULT, 16, h - 55, 112, 38)?;
        place(EXTRACT, 138, h - 55, 144, 38)?;
        place(REVEAL, w - 398, 11, 106, if self.hidden() { 34 } else { 0 })?;
        let mut result = Ok(());
        self.rows(h, |i, f, y, show| {
            if result.is_err() {
                return;
            }
            let height = if show { 32 } else { 0 };
            let x = left + 102;
            let width = WIDTH - 118;
            if f.kind == Kind::Text {
                let menu = !f.choices.is_empty();
                result = place(
                    INPUT + i,
                    x + 9,
                    y + 5,
                    width - if menu { 48 } else { 18 },
                    if show { 21 } else { 0 },
                );
                if menu && result.is_ok() {
                    result = place(BASE + i, w - 50, y, 34, height);
                }
            } else if f.kind == Kind::Toggle {
                result = place(BASE + i, left + 16, y, WIDTH - 32, height);
            } else {
                result = place(BASE + i, x, y, width, height);
            }
        });
        result
    }

    pub(super) fn paint(&self, c: &popup::Canvas<'_>, t: popup::Theme, w: i32, h: i32) {
        let left = w - WIDTH;
        c.fill([left, HEADER, 1, h - HEADER - FOOTER], 0, t.line);
        self.rows(h, |_i, f, y, shown| {
            if !shown || f.kind == Kind::Toggle {
                return;
            }
            c.text(
                &f.label,
                Font::Body,
                [left + 16, y, 84, 32],
                DT_LEFT,
                t.text,
            );
            if f.kind == Kind::Text {
                c.fill([left + 102, y, WIDTH - 118, 32], 6, t.line);
                c.fill([left + 103, y + 1, WIDTH - 120, 30], 5, t.bg);
                #[cfg(test)]
                c.text(
                    &self.values.borrow()[&f.key],
                    Font::Body,
                    [left + 111, y, WIDTH - 164, 32],
                    DT_LEFT,
                    t.text,
                );
            }
        });
        let status = self.status.borrow();
        c.text(
            &status,
            Font::Small,
            [left + 16, h - FOOTER - 37, WIDTH - 32, 30],
            DT_LEFT,
            if self.failed.get() { t.danger } else { t.muted },
        );
    }

    pub(super) fn button(
        &self,
        c: &popup::Canvas<'_>,
        t: popup::Theme,
        item: &DRAWITEMSTRUCT,
        (w, h): (i32, i32),
        focus: bool,
        hot: bool,
    ) {
        let id = item.CtlID as usize;
        let v = self.values.borrow();
        if id < BASE {
            let active = id == REVEAL && self.reveal.get();
            c.button_face(
                item.rcItem,
                if hot || active { t.tint } else { t.hover },
                focus,
                false,
            );
            c.text(
                match id {
                    EXTRACT => "提取原图水印",
                    REVEAL if active => "返回实际效果",
                    REVEAL => "显示水印",
                    _ => "设为默认",
                },
                Font::Body,
                [0, 0, w, h],
                DT_CENTER,
                if active { t.accent } else { t.text },
            );
            return;
        }

        let field = &self.editor.schema.fields[id - BASE];
        let value = &v[&field.key];
        let switch = field.kind == Kind::Toggle;
        let active = switch && value == "true";
        c.button_face(
            item.rcItem,
            if active || hot { t.tint } else { t.bg },
            focus,
            true,
        );
        if switch {
            c.text(
                &field.label,
                Font::Body,
                [10, 0, w - 60, h],
                DT_LEFT,
                t.text,
            );
            c.fill(
                [w - 42, h / 2 - 9, 32, 18],
                9,
                if active { t.accent } else { t.muted },
            );
            c.fill(
                [w - if active { 26 } else { 40 }, h / 2 - 7, 14, 14],
                7,
                0xffffff,
            );
        } else {
            if field.kind != Kind::Text {
                let mut x = 12;
                if let ChoiceDisplay::Colors(palette) = &field.display
                    && let Some(index) = field.choices.iter().position(|s| s == value)
                {
                    let rgb = u32::from_str_radix(&palette[index], 16).unwrap();
                    c.fill([11, h / 2 - 8, 16, 16], 8, t.line);
                    c.fill([12, h / 2 - 7, 14, 14], 7, rgb);
                    x = 34;
                }
                c.text(value, Font::Body, [x, 0, w - x - 30, h], DT_LEFT, t.text);
            }
            c.text(
                "\u{e70d}",
                Font::Chevron,
                [w - 32, 0, 26, h],
                DT_CENTER,
                t.muted,
            );
        }
    }

    fn status(&self, hwnd: HWND, text: &str, failed: bool) {
        self.status.replace(text.into());
        self.failed.set(failed);
        let ready = self.result.borrow().is_some();
        unsafe {
            for id in [COPY, SAVE, PIN_IMAGE, DEFAULT] {
                if let Ok(child) = GetDlgItem(Some(hwnd), id as i32) {
                    let _ = EnableWindow(child, ready);
                    refresh(child);
                }
            }
        }
        refresh(hwnd);
    }
    pub(super) fn dirty(&self, hwnd: HWND, delay: u32) {
        self.result.take();
        if !self.hidden() {
            self.reveal.set(false);
        }
        self.schedule(hwnd, delay);
    }

    fn schedule(&self, hwnd: HWND, delay: u32) {
        self.revision.set(self.revision.get() + 1);
        self.status(hwnd, "正在生成预览…", false);
        unsafe {
            SetTimer(Some(hwnd), TIMER, delay, None);
        }
    }
    pub(super) fn tick(&self, state: &State, hwnd: HWND) -> Result<()> {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER);
        }
        if let Some(render) = self.worker.take() {
            match render.rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.worker.replace(Some(render));
                }
                reply if render.revision == self.revision.get() => {
                    match reply.unwrap_or_else(|_| Err(Error::new(E_FAIL, "图片处理意外中止")))
                    {
                        Ok(rendered) => {
                            self.result.replace(Some(rendered));
                            self.status(
                                hwnd,
                                if self.reveal.get() {
                                    "仅预览排版，导出时水印不可见"
                                } else if self.hidden() {
                                    "已嵌入隐藏水印，建议保存为 PNG"
                                } else {
                                    "仅应用于当前图片"
                                },
                                false,
                            );
                            state.position(hwnd)?;
                        }
                        Err(e) => self.status(hwnd, &e.message(), true),
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        if self.worker.borrow().is_none() {
            let mut values = self.values.borrow().clone();
            if let Err(e) = self
                .editor
                .schema
                .validate(&values, configuration::Action::Save)
            {
                self.status(hwnd, &e.message(), true);
                return Ok(());
            }
            let id = self.editor.id.clone();
            let manager = self.manager.clone();
            let source = state.view.image.clone().unwrap();
            // A display toggle reuses the completed output. Draft edits always
            // invalidate it and re-render from the untouched input.
            let existing = self.output();
            let reveal = self.reveal.get() && self.hidden();
            let (tx, rx) = channel();
            if std::thread::Builder::new()
                .name("image-preview".into())
                .spawn(move || {
                    let render = move || {
                        let output = match existing {
                            Some(output) => output,
                            None => Arc::new(manager.render_image(&id, &source, &values)?),
                        };
                        let display = if reveal {
                            // Temporary visible layer for placement only. Never export it.
                            for (key, value) in
                                [("hidden", "false"), ("color", "灰色"), ("opacity", "60%")]
                            {
                                values.insert(key.into(), value.into());
                            }
                            View::display_pixels(&Arc::new(
                                manager.apply_watermark(&source, &values)?,
                            ))
                        } else {
                            View::display_pixels(&output)
                        };
                        Ok(Rendered { output, display })
                    };
                    let _ = tx.send(render());
                })
                .is_err()
            {
                self.status(hwnd, "无法启动预览任务", true);
                return Ok(());
            }
            self.worker.replace(Some(Render {
                rx,
                revision: self.revision.get(),
            }));
        }
        unsafe {
            SetTimer(Some(hwnd), TIMER, 20, None);
        }
        Ok(())
    }

    pub(super) fn command(&self, state: &State, hwnd: HWND, id: usize, code: u32) -> Result<()> {
        if INPUTS.contains(&id) {
            if code == EN_CHANGE
                && let Some(f) = self.editor.schema.fields.get(id - INPUT)
                && f.preview
                && f.kind == Kind::Text
            {
                let text = edit_text(hwnd, id)?;
                self.values
                    .borrow_mut()
                    .insert(f.key.clone(), text.trim().into());
                self.dirty(hwnd, 220);
            }
            return Ok(());
        }
        if code != 0 {
            return Ok(());
        }
        if id == REVEAL && self.hidden() {
            self.reveal.set(!self.reveal.get());
            unsafe {
                let button = GetDlgItem(Some(hwnd), REVEAL as i32)?;
                SetWindowTextW(
                    button,
                    if self.reveal.get() {
                        w!("返回实际效果")
                    } else {
                        w!("显示水印")
                    },
                )?;
                refresh(button);
            }
            self.schedule(hwnd, 1);
            return Ok(());
        }
        if id == EXTRACT && self.editor.id == WATERMARK {
            let source = state.view.image.clone().unwrap();
            crate::HOST_EVENTS
                .with_borrow_mut(|q| q.push_back(crate::HostEvent::ExtractWatermark(source)));
            return Ok(());
        }
        if id == DEFAULT {
            if self.result.borrow().is_some() {
                let id = &self.editor.id;
                let saved = configuration::load(id)?.unwrap_or_default();
                let draft = self.values.borrow();
                let mut values = Values::new();
                for (i, f) in self.editor.schema.fields.iter().enumerate() {
                    let value = if f.preview && self.editor.schema.visible(i, &draft) {
                        &draft[&f.key]
                    } else {
                        saved.get(&f.key).unwrap_or(&f.default)
                    };
                    values.insert(f.key.clone(), value.clone());
                }
                self.editor
                    .schema
                    .validate(&values, configuration::Action::Save)?;
                configuration::save(id, values)?;
                self.status(hwnd, "已保存为默认设置", false);
            }
            return Ok(());
        }
        let i = id.wrapping_sub(BASE);
        let Some(field) = self.editor.schema.fields.get(i) else {
            return Ok(());
        };
        if !field.preview || !self.editor.schema.visible(i, &self.values.borrow()) {
            return Ok(());
        }
        let current = self.values.borrow()[&field.key].clone();
        let value = if field.kind == Kind::Toggle {
            (current != "true").to_string()
        } else {
            let child = unsafe { GetDlgItem(Some(hwnd), id as i32)? };
            let Some(value) =
                popup::menu::choose(hwnd, child, state.view.light, &field.choices, &current)?
            else {
                return Ok(());
            };
            if field.kind == Kind::Text {
                unsafe {
                    SetWindowTextW(
                        GetDlgItem(Some(hwnd), (INPUT + i) as i32)?,
                        PCWSTR(edit_value(value).as_ptr()),
                    )?;
                }
                return Ok(());
            }
            value.clone()
        };
        self.values.borrow_mut().insert(field.key.clone(), value);
        self.dirty(hwnd, 60);
        state.position(hwnd)
    }
}
#[cfg(all(test, st_channel = "dev"))]
#[test]
#[ignore = "requires a local watermark plugin"]
fn edit_watermark_in_place() -> Result<()> {
    use crate::plugins::{Manager, WATERMARK, configuration, configure};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
    register(instance)?;
    configure(&[
        "st".into(),
        "--dev-plugins".into(),
        std::env::var("ST_DEV_TEST_CONFIG").unwrap(),
    ])?;
    let manager = Manager::load()?;
    let source = crate::output::from_image(::image::DynamicImage::ImageRgba8(
        ::image::RgbaImage::from_fn(840, 530, |x, y| {
            let bg = if x < 146 {
                [232, 237, 247, 255]
            } else if y < 66 {
                [249, 250, 253, 255]
            } else {
                [255; 4]
            };
            ::image::Rgba(
                if (70..790).contains(&x) && y > 90 && y % 65 < 10 && x % 260 < 140 {
                    [193, 204, 225, 255]
                } else {
                    bg
                },
            )
        }),
    ))?;
    for light in [true, false] {
        let v = ImageEditor::view(
            manager.clone(),
            manager.preview_editor(WATERMARK)?.unwrap(),
            source.clone(),
            Default::default(),
            light,
        )?;
        let hwnd = create(instance, HWND::default(), "水印", "", v, Phase::Ready, true)?;
        unsafe {
            let state = state(hwnd).unwrap();
            let mark = state.view.editor.as_ref().unwrap();
            let child = |id| GetDlgItem(Some(hwnd), id as i32).unwrap();
            let click = |id| SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(id)), None);
            SetWindowTextW(child(INPUT), w!("第一次"))?;
            mark.tick(&state, hwnd)?;
            SetWindowTextW(child(INPUT), w!("内部资料"))?;
            SetWindowTextW(child(INPUT + 6), w!("32"))?;
            if mark.values.borrow()["hidden"] == "false" {
                click(BASE + 1);
            }
            assert!(!IsWindowEnabled(child(COPY)).as_bool());
            wait_for_preview(&state, hwnd)?;
            assert!(
                IsWindowEnabled(child(COPY)).as_bool(),
                "{}",
                mark.status.borrow()
            );
            let image = mark.output().unwrap();
            let crate::plugins::Outcome::Image(_, mask, None) =
                manager.extract_watermark(&image)?
            else {
                panic!()
            };
            assert_eq!((mask.width, mask.height), (source.width, source.height));
            assert!(mask.pixels.as_chunks::<4>().0.contains(&[0, 0, 0, 255]));
            let shown = |id| GetWindowLongW(child(id), GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
            assert!(shown(REVEAL) && shown(INPUT + 6) && shown(BASE + 3) && shown(BASE + 5));
            assert!(!shown(BASE + 7) && !shown(BASE + 8));
            assert!(Arc::ptr_eq(&image, &mark.display().unwrap()));
            super::tests::export_result(hwnd, "watermark-editor", light, "-hidden")?;
            click(REVEAL);
            wait_for_preview(&state, hwnd)?;
            assert!(Arc::ptr_eq(&image, &mark.output().unwrap()));
            assert!(image.pixels != mark.display().unwrap().pixels);
            super::tests::export_result(hwnd, "watermark-editor", light, "-reveal")?;
            click(REVEAL);
            wait_for_preview(&state, hwnd)?;
            assert!(Arc::ptr_eq(&image, &mark.display().unwrap()));
            assert_eq!(source.pixels, state.view.image.as_ref().unwrap().pixels);
            if light {
                assert!(configuration::load(WATERMARK)?.is_none());
                assert!(GetDlgItem(Some(hwnd), (BASE + 2) as i32).is_err());
                let mut defaults = mark.editor.values.clone();
                defaults.insert("auto".into(), "true".into());
                configuration::save(WATERMARK, defaults)?;
                click(DEFAULT);
                assert_eq!(configuration::load(WATERMARK)?.unwrap()["auto"], "true");
                assert_eq!(configuration::load(WATERMARK)?.unwrap()["text"], "内部资料");
            }
            click(EXTRACT);
            assert!(
                matches!(crate::HOST_EVENTS.with_borrow_mut(|q|q.pop_front()),Some(crate::HostEvent::ExtractWatermark(frame)) if frame.pixels==source.pixels)
            );
            click(BASE + 1);
            wait_for_preview(&state, hwnd)?;
            assert!(mark.output().is_some());
            assert!(!shown(REVEAL) && shown(INPUT + 6) && shown(BASE + 7) && shown(BASE + 8));
            assert!(manager.extract_watermark(&mark.output().unwrap()).is_err());
            super::tests::export_result(hwnd, "watermark-editor", light, "")?;
            click(BASE + 1);
            click(REVEAL);
            SetWindowTextW(child(INPUT), w!(""))?;
            wait_for_preview(&state, hwnd)?;
            assert!(mark.output().is_none() && !IsWindowEnabled(child(SAVE)).as_bool());
            DestroyWindow(hwnd)?;
        }
    }
    Ok(())
}

#[cfg(all(test, st_channel = "dev"))]
fn wait_for_preview(state: &State, hwnd: HWND) -> Result<()> {
    let editor = state.view.editor.as_ref().unwrap();
    let start = std::time::Instant::now();
    loop {
        editor.tick(state, hwnd)?;
        if editor.worker.borrow().is_none() {
            return Ok(());
        }
        assert!(start.elapsed().as_secs() < 20);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(all(test, st_channel = "dev"))]
#[test]
#[ignore = "run with the local image-to-image example"]
fn preview_flip_in_place() -> Result<()> {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None)?.0) };
    register(instance)?;
    crate::plugins::configure(&[
        "st".into(),
        "--dev-plugins".into(),
        std::env::var("ST_FLIP_CONFIG").unwrap(),
    ])?;
    let manager = Manager::load()?;
    let editor = manager.preview_editor("st.flip").unwrap().unwrap();
    let src = crate::output::from_image(::image::DynamicImage::ImageRgba8(
        ::image::RgbaImage::from_fn(3, 2, |x, y| ::image::Rgba([0, 0, (x + 3 * y) as u8, 255])),
    ))?;
    let view = ImageEditor::view(manager, editor, src, Default::default(), true)?;
    let hwnd = create(
        instance,
        HWND::default(),
        "图片翻转",
        "",
        view,
        Phase::Ready,
        true,
    )?;
    unsafe {
        let s = state(hwnd).unwrap();
        let editor = s.view.editor.as_ref().unwrap();
        assert!(GetDlgItem(Some(hwnd), EXTRACT as i32).is_err());
        assert_eq!(editor.focus(), BASE);
        for (axis, first) in [("水平", 2), ("垂直", 3)] {
            editor
                .values
                .borrow_mut()
                .insert("axis".into(), axis.into());
            editor.dirty(hwnd, 1);
            wait_for_preview(&s, hwnd)?;
            assert_eq!(editor.output().unwrap().pixels[0], first);
            assert_eq!(s.view.image.as_ref().unwrap().pixels[0], 0);
            assert!(configuration::load("st.flip")?.is_none());
        }
        editor.command(&s, hwnd, DEFAULT, 0)?;
        assert_eq!(configuration::load("st.flip")?.unwrap()["axis"], "垂直");
        DestroyWindow(hwnd)?;
    }
    Ok(())
}
