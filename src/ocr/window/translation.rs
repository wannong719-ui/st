use super::*;
use crate::plugins::{
    Manager, Outcome,
    configuration::{Editor, Kind},
};
use std::rc::Weak;
use windows::Win32::Foundation::E_FAIL;

// The result can outlive the snip. Only track the text-pick window, never
// other OCR results, and don't keep a dismissed window or its text alive.
#[derive(Default)]
pub(crate) struct PickedTranslation {
    hwnd: HWND,
    window: Weak<State>,
}

impl PickedTranslation {
    pub fn show(
        &mut self,
        instance: HINSTANCE,
        owner: HWND,
        text: &str,
        light: bool,
        provider: String,
    ) -> Result<HWND> {
        if text.trim().is_empty() {
            return Err(Error::new(E_FAIL, "请选择有效文字"));
        }
        let hwnd = self.hwnd;
        if let Some(s) = self.window.upgrade()
            && s.view.translator.as_ref() == Some(&provider)
            && unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } == Rc::as_ptr(&s) as isize
        {
            if !matches!(s.translation.status.get(), Status::Ready | Status::Pending)
                || result_text(hwnd)? != text
            {
                set_text(hwnd, &s, text, Phase::Ready)?;
                s.start_translation(hwnd)?;
            }
            unsafe {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
            return Ok(hwnd);
        }
        let view = View {
            translate: true,
            translator: Some(provider),
            ..View::plain(light)
        };
        let hwnd = create(
            instance,
            owner,
            "取词翻译",
            text,
            view,
            Phase::Ready,
            cfg!(test),
        )?;
        let s = unsafe { state(hwnd) }.ok_or_else(Error::from_thread)?;
        self.hwnd = hwnd;
        self.window = Rc::downgrade(&s);
        Ok(hwnd)
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Status {
    #[default]
    Off,
    Pending,
    Setup,
    Ready,
    Edited,
    Failed,
}

struct Language {
    choices: Vec<String>,
    selected: String,
}

impl Language {
    fn from_editor(editor: &Editor, key: &str) -> Result<Self> {
        let field = editor
            .schema
            .fields
            .iter()
            .find(|f| f.key == key && f.kind == Kind::Choice)
            .ok_or_else(|| Error::new(E_FAIL, "当前 翻译扩展不支持语言选择，请更新插件。"))?;
        Ok(Self {
            choices: field.choices.clone(),
            selected: editor.values.get(key).unwrap_or(&field.default).clone(),
        })
    }
}

struct Languages {
    source: Language,
    target: Language,
    detected: Option<String>,
}

impl Languages {
    fn resolved(&self) -> &String {
        self.detected.as_ref().unwrap_or(&self.source.selected)
    }

    fn can_swap(&self) -> bool {
        self.resolved() != &self.target.selected
            && self.target.choices.contains(self.resolved())
            && self.source.choices.contains(&self.target.selected)
    }
}

#[derive(Default)]
pub(super) struct Translation {
    status: Cell<Status>,
    generation: Cell<u64>,
    languages: RefCell<Option<Languages>>,
    count: Cell<usize>,
    preview: Cell<bool>,
}

impl Translation {
    pub fn active(&self) -> bool {
        self.status.get() != Status::Off
    }
    pub fn needs_setup(&self) -> bool {
        self.status.get() == Status::Setup
    }
    pub fn edited(&self) -> bool {
        self.status.get() == Status::Edited
    }
    pub fn ready(&self) -> bool {
        self.status.get() == Status::Ready
    }
    pub fn invalidate(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
    }
    pub fn has_preview(&self) -> bool {
        self.preview.get()
    }
    pub fn clear_preview(&self, hwnd: HWND) {
        if self.preview.replace(false) {
            self.display(hwnd, Status::Off, "");
            if let Ok(button) = unsafe { GetDlgItem(Some(hwnd), TRANSLATE as i32) } {
                unsafe {
                    let _ = SetWindowTextW(button, w!("翻译"));
                }
            }
        }
    }
    fn detected_source(&self, detected: Option<String>) {
        if let Some(l) = self.languages.borrow_mut().as_mut() {
            l.detected = detected.filter(|name| {
                l.source.selected == "自动检测"
                    && name != "自动检测"
                    && l.source.choices.contains(name)
            });
        }
    }
    pub fn color(&self, t: popup::Theme) -> u32 {
        match self.status.get() {
            Status::Ready => t.text,
            Status::Failed => t.danger,
            _ => t.muted,
        }
    }
    pub fn label(&self, id: usize) -> String {
        match (&*self.languages.borrow(), id) {
            (Some(l), SOURCE) => match &l.detected {
                Some(name) => format!("自动检测（{name}）"),
                None => l.source.selected.clone(),
            },
            (Some(l), _) => l.target.selected.clone(),
            (None, SOURCE) => "源语言".into(),
            (None, _) => "目标语言".into(),
        }
    }
    pub fn display(&self, hwnd: HWND, status: Status, text: &str) {
        self.status.set(status);
        if status != Status::Ready {
            self.detected_source(None);
        }
        self.count
            .set(if self.ready() { text_count(text) } else { 0 });
        unsafe {
            if let Ok(edit) = GetDlgItem(Some(hwnd), OUTPUT as i32) {
                let _ = SetWindowTextW(edit, PCWSTR(edit_value(text).as_ptr()));
                SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(0)));
                refresh(edit);
            }
        }
    }
}

// A worker holds neither an HWND nor the editable control. An edit, another
// language selection, Back or destruction all invalidate pending replies.
pub(crate) struct TranslationRequest {
    window: Weak<State>,
    hwnd: HWND,
    generation: u64,
}

impl TranslationRequest {
    fn owner(&self) -> Option<Rc<State>> {
        self.window
            .upgrade()
            .filter(|s| s.translation.generation.get() == self.generation && s.translation.active())
    }

    pub fn current(&self) -> bool {
        self.owner().is_some()
    }

    pub fn provider(&self) -> Option<String> {
        self.owner()?.view.translator.clone()
    }
    pub fn work(
        &self,
        id: String,
    ) -> Result<impl FnOnce(Manager) -> Result<Outcome> + Send + 'static + use<>> {
        let state = self
            .owner()
            .ok_or_else(|| Error::new(E_FAIL, "翻译已取消"))?;
        let languages = state
            .translation
            .languages
            .borrow()
            .as_ref()
            .map(|l| (l.source.selected.clone(), l.target.selected.clone()));
        let text = result_text(self.hwnd)?;
        Ok(move |manager: Manager| match languages {
            None => manager.open_editor(&id),
            Some((source, target)) => manager.translate_ocr(&id, &text, source, target),
        })
    }

    pub fn complete(self, result: Result<Outcome>) {
        let Some(state) = self.owner() else {
            return;
        };
        let result = result.and_then(|outcome| match outcome {
            Outcome::Editor(editor) => {
                if editor.failed {
                    return Err(Error::new(
                        E_FAIL,
                        "无法读取 翻译配置，请在扩展管理中重新保存。",
                    ));
                }
                if editor.schema.fields.iter().any(|field| {
                    field.required
                        && editor
                            .values
                            .get(&field.key)
                            .is_none_or(|v| v.trim().is_empty())
                }) {
                    state
                        .translation
                        .display(self.hwnd, Status::Setup, SETUP_MESSAGE);
                    return state.position(self.hwnd);
                }
                state.translation.languages.replace(Some(Languages {
                    source: Language::from_editor(&editor, "source")?,
                    target: Language::from_editor(&editor, "target")?,
                    detected: None,
                }));
                state.start_translation(self.hwnd)
            }
            Outcome::Translation {
                text,
                detected_source,
            } if !text.trim().is_empty() => {
                state.translation.detected_source(detected_source);
                state.translation.display(self.hwnd, Status::Ready, &text);
                Ok(())
            }
            _ => Err(Error::new(E_FAIL, "未收到译文，请重新翻译。")),
        });
        if let Err(error) = result {
            state
                .translation
                .display(self.hwnd, Status::Failed, &crate::user_message(&error));
        }
        state.sync_translation_controls(self.hwnd);
    }
}

impl State {
    pub(super) fn paint_translation(&self, c: &popup::Canvas<'_>, w: i32, h: i32, t: popup::Theme) {
        let mid = w / 2;
        c.fill([0, HEADER - 1, w + 1, 1], 0, t.line);
        c.fill([mid, HEADER, 1, h - HEADER - FOOTER], 0, t.line);
        c.fill([0, h - FOOTER, w + 1, 1], 0, t.line);
        c.fill([w - 56, 18, 1, 20], 0, t.line);
        c.text("原文", Font::Title, [22, HEADER, 64, 56], DT_LEFT, t.text);
        c.text(
            "译文",
            Font::Title,
            [mid + 22, HEADER, 64, 56],
            DT_LEFT,
            t.text,
        );
        if !self.selection.paint(c, mid - 22, HEADER, t) {
            c.text(
                &format!("{} 字", self.count.get()),
                Font::Small,
                [mid - 126, HEADER, 104, 56],
                DT_RIGHT,
                t.muted,
            );
        }
        if self.output_selection.paint(c, w - 22, HEADER, t) {
            return;
        }
        let (label, color) = match self.translation.status.get() {
            Status::Pending => ("翻译中…".into(), t.accent),
            Status::Setup => ("待配置".into(), t.accent),
            Status::Failed => ("翻译失败".into(), t.danger),
            Status::Edited => ("待翻译".into(), t.muted),
            _ => (format!("{} 字", self.translation.count.get()), t.muted),
        };
        c.text(
            &label,
            Font::Small,
            [w - 126, HEADER, 104, 56],
            DT_RIGHT,
            color,
        );
    }

    fn translation_labels(&self, hwnd: HWND, active: bool) {
        unsafe {
            for (id, label) in [
                (
                    TRANSLATE,
                    if active {
                        w!("重新翻译")
                    } else if self.translation.has_preview() {
                        w!("返回翻译")
                    } else {
                        w!("翻译")
                    },
                ),
                (
                    SAVE,
                    if active {
                        w!("保存译文")
                    } else {
                        w!("保存文本")
                    },
                ),
                (
                    COPY,
                    if active {
                        w!("复制译文")
                    } else {
                        w!("复制全文")
                    },
                ),
            ] {
                if let Ok(button) = GetDlgItem(Some(hwnd), id as i32) {
                    let _ = SetWindowTextW(button, label);
                }
            }
        }
    }

    pub(super) fn sync_translation_controls(&self, hwnd: HWND) {
        self.copied.set(false);
        self.scrollbar(hwnd);
        let t = &self.translation;
        let loaded = t.languages.borrow().is_some();
        let swap = t
            .languages
            .borrow()
            .as_ref()
            .is_some_and(Languages::can_swap);
        for (id, enabled) in [
            (COPY, t.ready()),
            (SAVE, t.ready()),
            (
                TRANSLATE,
                self.count.get() > 0 && t.status.get() != Status::Pending,
            ),
            (SOURCE, loaded),
            (TARGET, loaded),
            (SWAP, swap),
        ] {
            unsafe {
                if let Ok(button) = GetDlgItem(Some(hwnd), id as i32) {
                    let _ = EnableWindow(button, enabled);
                    if matches!(id, SOURCE | TARGET) {
                        let name = if id == SOURCE {
                            "源语言"
                        } else {
                            "目标语言"
                        };
                        let label = edit_value(&format!("{}，{}", name, t.label(id)));
                        let _ = SetWindowTextW(button, PCWSTR(label.as_ptr()));
                    }
                    refresh(button);
                }
            }
        }
        refresh(hwnd);
    }

    pub(super) fn start_translation(self: &Rc<Self>, hwnd: HWND) -> Result<()> {
        if self.count.get() == 0 || !self.view.translate {
            return Ok(());
        }
        let t = &self.translation;
        let opening = !t.active() || t.needs_setup();
        t.invalidate();
        let resume = t.preview.replace(false);
        if resume {
            t.status.set(Status::Ready);
        } else {
            let loaded = t.languages.borrow().is_some();
            t.display(
                hwnd,
                Status::Pending,
                if loaded {
                    "正在翻译…"
                } else {
                    "正在读取翻译设置…"
                },
            );
        }
        if opening {
            self.translation_labels(hwnd, true);
            self.position(hwnd)?;
            unsafe {
                let _ = SetFocus(Some(GetDlgItem(Some(hwnd), EDIT as i32)?));
            }
        }
        self.sync_translation_controls(hwnd);
        if resume {
            return Ok(());
        }
        let request = TranslationRequest {
            window: Rc::downgrade(self),
            hwnd,
            generation: t.generation.get(),
        };
        crate::HOST_EVENTS
            .with_borrow_mut(|q| q.push_back(crate::HostEvent::TranslateOcr(request)));
        Ok(())
    }

    pub(super) fn back_to_ocr(&self, hwnd: HWND) -> Result<()> {
        self.translation.invalidate();
        if self.translation.ready() {
            // Keep the output in its read-only control while inspecting the image.
            self.translation.preview.set(true);
            self.translation.status.set(Status::Off);
        } else {
            self.translation.display(hwnd, Status::Off, "");
        }
        self.translation_labels(hwnd, false);
        self.position(hwnd)?;
        self.sync_text(hwnd);
        unsafe {
            let _ = SetFocus(Some(GetDlgItem(Some(hwnd), EDIT as i32)?));
        }
        Ok(())
    }

    pub(super) fn export_text(&self, hwnd: HWND) -> Result<String> {
        edit_text(
            hwnd,
            if self.translation.active() {
                OUTPUT
            } else {
                EDIT
            },
        )
    }

    pub(super) fn change_language(self: &Rc<Self>, hwnd: HWND, id: usize) -> Result<()> {
        use popup::menu;
        let choices = {
            let languages = self.translation.languages.borrow();
            let Some(l) = languages.as_ref() else {
                return Ok(());
            };
            if id == SWAP {
                if !l.can_swap() {
                    return Ok(());
                }
                Vec::new()
            } else {
                let lang = if id == SOURCE { &l.source } else { &l.target };
                menu::choices(&lang.choices, &lang.selected)
            }
        };
        let choice = if id == SWAP {
            None
        } else {
            let button = unsafe { GetDlgItem(Some(hwnd), id as i32)? };
            let selected = menu::below(hwnd, button, self.view.light, choices)?;
            let Some(index) = selected.checked_sub(1) else {
                return Ok(());
            };
            Some(index)
        };
        self.select_language(hwnd, id, choice)
    }

    pub(super) fn select_language(
        self: &Rc<Self>,
        hwnd: HWND,
        id: usize,
        choice: Option<usize>,
    ) -> Result<()> {
        {
            let mut languages = self.translation.languages.borrow_mut();
            let Some(l) = languages.as_mut() else {
                return Ok(());
            };
            if let Some(index) = choice {
                let lang = if id == SOURCE {
                    &mut l.source
                } else {
                    &mut l.target
                };
                let Some(next) = lang.choices.get(index) else {
                    return Ok(());
                };
                if *next == lang.selected {
                    return Ok(());
                }
                lang.selected.clone_from(next);
            } else if id == SWAP && l.can_swap() {
                if let Some(detected) = l.detected.take() {
                    l.source.selected = detected;
                }
                std::mem::swap(&mut l.source.selected, &mut l.target.selected);
            } else {
                return Ok(());
            }
        }
        if id == SWAP && self.translation.ready() {
            // Reverse the direction using the translated text as the new source.
            // Leave replacement undoable, just like editing the left pane.
            let text = edit_value(&edit_text(hwnd, OUTPUT)?);
            unsafe {
                let edit = GetDlgItem(Some(hwnd), EDIT as i32)?;
                SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                SendMessageW(
                    edit,
                    windows::Win32::UI::Controls::EM_REPLACESEL,
                    Some(WPARAM(1)),
                    Some(LPARAM(text.as_ptr() as isize)),
                );
                SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(0)));
                SendMessageW(
                    edit,
                    windows::Win32::UI::Controls::EM_SCROLLCARET,
                    None,
                    None,
                );
            }
        }
        if self.count.get() == 0 {
            self.sync_translation_controls(hwnd);
            return Ok(());
        }
        self.start_translation(hwnd)
    }
}
