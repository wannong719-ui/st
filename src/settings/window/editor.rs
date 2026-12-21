use super::*;
use windows::Win32::UI::Controls::EM_SETPASSWORDCHAR;

pub(super) const EDITOR_TIMER: usize = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum EditorLoad {
    #[default]
    Idle,
    Waiting,
    Slow,
}

pub(super) const CONFIGURE: usize = 230;
pub(super) const INPUT: usize = 250;
pub(super) const FIELD: usize = 260;
pub(super) const TEST: usize = 270;
pub(super) const SAVE: usize = 271;
pub(super) const CANCEL: usize = 272;
pub(super) const BACK: usize = 273;

pub(super) fn is_input(id: usize) -> bool {
    (INPUT..INPUT + MAX_FIELDS).contains(&id)
}
pub(super) fn is_edit(id: usize) -> bool {
    EDITS.contains(&id) || is_input(id)
}

fn set_text(hwnd: HWND, text: &str) -> Result<()> {
    let wide: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
    unsafe { SetWindowTextW(hwnd, PCWSTR(wide.as_ptr())) }
}

fn mask(hwnd: HWND, masked: bool) {
    unsafe {
        SendMessageW(
            hwnd,
            EM_SETPASSWORDCHAR,
            Some(WPARAM(if masked { 0x25cf } else { 0 })),
            None,
        );
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

impl Window {
    // Both the capture overlay and its translation window are topmost. Keep
    // settings above them only for the duration of this editor.
    pub fn raise_for_capture(&self) -> Result<()> {
        unsafe {
            let hwnd = self.hwnd();
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            )?;
            self.0.above_capture.set(true);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(())
    }

    pub fn begin_editor_load(&self) {
        // Block duplicate commands without changing the visible list or focus.
        self.set_plugin_activity(Some(&PluginActivity::Background));
        self.0.editor_load.set(EditorLoad::Waiting);
        unsafe {
            SetTimer(Some(self.hwnd()), EDITOR_TIMER, 200, None);
        }
    }

    pub fn edit_plugin(&self, editor: Editor) -> Result<()> {
        self.set_plugin_activity(None);
        let state = &self.0;
        state.plugin_status.borrow_mut().clear();
        state.discard_editor()?;
        state.page.set(Page::Extensions);
        let mut focus = None;
        for (i, f) in editor.schema.fields.iter().enumerate() {
            if !matches!(f.kind, Kind::Choice | Kind::Toggle) {
                let control = state.control(INPUT + i);
                mask(control, f.kind == Kind::Secret);
                set_text(control, &editor.values[&f.key])?;
                unsafe {
                    SendMessageW(control, EM_SETMODIFY, None, None);
                }
                if focus.is_none() {
                    focus = Some(control);
                }
            }
        }
        state.editor.replace(Some(editor));
        state.refresh()?;
        unsafe {
            let _ = SetFocus(Some(focus.unwrap_or_else(|| state.control(FIELD))));
        }
        Ok(())
    }

    pub fn plugin_error(&self, message: &str) {
        if let Some(e) = self.0.editor.borrow_mut().as_mut() {
            e.notice = message.into();
            e.failed = true;
        }
    }

    pub fn plugin_values(&self, action: ConfigAction) -> Option<(String, Values, Option<String>)> {
        match self.0.read_editor(action) {
            Ok((id, values)) => {
                let mut editor = self.0.editor.borrow_mut();
                let e = editor.as_mut()?;
                e.edited_while_busy = false;
                let key = match action {
                    ConfigAction::Fetch(i) => Some(e.schema.fields.get(i)?.key.clone()),
                    _ => None,
                };
                Some((id, values, key))
            }
            Err(e) => {
                self.plugin_error(&e.message());
                let _ = self.0.refresh();
                None
            }
        }
    }

    pub fn plugin_checked(&self, action: ConfigAction, options: Vec<String>) -> Result<()> {
        if self
            .0
            .editor
            .borrow()
            .as_ref()
            .is_none_or(|e| e.edited_while_busy)
        {
            return Ok(());
        }
        match action {
            ConfigAction::Fetch(i) => {
                if unsafe { GetForegroundWindow() } == self.hwnd() {
                    self.0.select_option(i, &options, true)?;
                }
            }
            ConfigAction::Test => {
                if let Some(e) = self.0.editor.borrow_mut().as_mut() {
                    e.notice = "连接测试成功".into();
                    e.failed = false;
                }
            }
            ConfigAction::Save => {}
        }
        Ok(())
    }
}

impl State {
    pub(super) fn restore_capture_order(&self) -> Result<()> {
        if self.above_capture.get() {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )?;
            }
            self.above_capture.set(false);
        }
        Ok(())
    }

    pub(super) fn discard_editor(&self) -> Result<()> {
        self.restore_capture_order()?;
        if self.editor.take().is_some() {
            for i in 0..MAX_FIELDS {
                let control = self.control(INPUT + i);
                set_text(control, "")?;
                mask(control, false);
            }
        }
        Ok(())
    }

    pub(super) fn input_changed(&self, id: usize, notification: u32) -> Result<()> {
        if notification == EN_CHANGE {
            unsafe {
                let _ = InvalidateRect(Some(self.control(id)), None, false);
            }
            let mut editor = self.editor.borrow_mut();
            if self.plugin_busy()
                && let Some(e) = editor.as_mut()
            {
                e.edited_while_busy = true;
            }
            if let Some(e) = editor.as_mut()
                && !e.notice.is_empty()
            {
                e.notice.clear();
                drop(editor);
                self.refresh()?;
            }
        }
        Ok(())
    }

    fn read_editor(&self, action: ConfigAction) -> Result<(String, Values)> {
        let editor = self.editor.borrow();
        let e = editor
            .as_ref()
            .ok_or_else(|| Error::new(E_FAIL, "请重新打开插件设置"))?;
        let mut values = e.values.clone();
        let mut changed_url = false;
        let mut cached_key = false;
        for (i, f) in e.schema.fields.iter().enumerate() {
            if matches!(f.kind, Kind::Choice | Kind::Toggle) {
                continue;
            }
            let control = self.control(INPUT + i);
            let text = control_text(control).trim().to_owned();
            if f.kind == Kind::Url && text != e.values[&f.key] {
                changed_url = true;
            }
            if f.kind == Kind::Secret
                && !e.values[&f.key].is_empty()
                && !text.is_empty()
                && unsafe { SendMessageW(control, EM_GETMODIFY, None, None).0 == 0 }
            {
                cached_key = true;
            }
            values.insert(f.key.clone(), text);
        }
        if changed_url && cached_key {
            return Err(Error::new(E_FAIL, "地址已更改，请重新输入或清空密钥"));
        }
        e.schema.validate(&values, action)?;
        Ok((e.id.clone(), values))
    }

    fn select_option(&self, i: usize, options: &[String], edit: bool) -> Result<()> {
        let current = if edit {
            control_text(self.control(INPUT + i))
        } else {
            let editor = self.editor.borrow();
            let Some(e) = editor.as_ref() else {
                return Ok(());
            };
            e.values[&e.schema.fields[i].key].clone()
        };
        let items = options
            .iter()
            .enumerate()
            .map(|(index, value)| Item::new(index + 1, "", value).checked(*value == current))
            .collect();
        let choice = menu::below(
            self.hwnd,
            self.control(FIELD + i),
            self.theme.get().light,
            items,
        )?;
        if let Some(value) = options.get(choice.wrapping_sub(1)) {
            if edit {
                set_text(self.control(INPUT + i), value)?;
            } else if let Some(e) = self.editor.borrow_mut().as_mut() {
                e.values
                    .insert(e.schema.fields[i].key.clone(), value.clone());
                e.notice.clear();
            }
        }
        Ok(())
    }

    pub(super) fn editor_command(&self, id: usize) -> Result<()> {
        if matches!(id, BACK | CANCEL | 2) {
            self.discard_editor()?;
            self.refresh()?;
            unsafe {
                let _ = SetFocus(Some(self.control(SEARCH)));
            }
            return Ok(());
        }
        if self.plugin_busy() || self.plugin_access_error.is_some() {
            return Ok(());
        }
        if id == SAVE {
            let result = self
                .read_editor(ConfigAction::Save)
                .and_then(|(plugin, values)| configuration::save(&plugin, values));
            match result {
                Ok(()) => {
                    self.discard_editor()?;
                    self.feedback
                        .replace(Some("插件设置已保存，下次调用生效".into()));
                    self.refresh()?;
                    unsafe {
                        let _ = SetFocus(Some(self.control(SEARCH)));
                    }
                    return Ok(());
                }
                Err(err) => {
                    if let Some(e) = self.editor.borrow_mut().as_mut() {
                        e.notice = err.message();
                        e.failed = true;
                    }
                }
            }
        } else if id == TEST {
            return self.send(Request::CheckPlugin(ConfigAction::Test));
        } else if (FIELD..FIELD + MAX_FIELDS).contains(&id) {
            let i = id - FIELD;
            let mut editor = self.editor.borrow_mut();
            let Some(e) = editor.as_mut() else {
                return Ok(());
            };
            let Some(field) = e.schema.fields.get(i) else {
                return Ok(());
            };
            e.notice.clear();
            match field.kind {
                Kind::Secret => {
                    let reveal = e.revealed != Some(i);
                    if let Some(old) = e.revealed.take() {
                        mask(self.control(INPUT + old), true);
                    }
                    if reveal {
                        e.revealed = Some(i);
                        mask(self.control(INPUT + i), false);
                    }
                }
                Kind::Choice => {
                    let options = field.choices.clone();
                    drop(editor);
                    self.select_option(i, &options, false)?;
                }
                Kind::Toggle => {
                    let value = e.values.get_mut(&field.key).unwrap();
                    *value = (*value != "true").to_string();
                }
                Kind::Text if field.fetch => {
                    return self.send(Request::CheckPlugin(ConfigAction::Fetch(i)));
                }
                _ => {}
            }
        }
        self.refresh()
    }
}
