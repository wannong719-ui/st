//! Bindings belong to ST. Never hand a shortcut registration or a window handle to a plugin.
use crate::{
    channel,
    plugins::{Capability, Manager},
    settings::{Hotkey, Settings, parse_hotkey},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND},
        UI::Input::KeyboardAndMouse::*,
    },
    core::{Error, Result},
};

const BASE: i32 = 0x3000;
fn fail(msg: impl AsRef<str>) -> Error {
    Error::new(E_FAIL, msg.as_ref())
}
pub(crate) fn key(settings: &Settings, id: &str, global: bool) -> String {
    let b = settings.binding(id);
    if global { b.global } else { b.capture }
}
pub(crate) fn reserved(s: &Settings, k: Hotkey, global: bool) -> Result<()> {
    if global {
        if s.hotkeys()?.contains(&Some(k))
            || (s.clipboard_history
                && k.modifiers == channel::extension_modifiers()
                && k.key == u32::from(b'V'))
        {
            return Err(fail("与 ST 全局快捷键冲突，请先在快捷键设置中修改"));
        }
    } else if (k.key == VK_F7.0 as u32 && k.modifiers == MOD_NOREPEAT)
        || (k.modifiers.contains(MOD_CONTROL) && b"ABCSYZ".contains(&(k.key as u8)))
    {
        return Err(fail("与截图内置操作冲突，请更换快捷键"));
    }
    if k.modifiers.contains(MOD_ALT) && k.key == VK_F4.0 as u32 {
        return Err(fail("请勿使用关闭窗口的快捷键"));
    }
    Ok(())
}

impl Settings {
    pub(crate) fn bind(&mut self, id: &str, global: bool, value: String) {
        let mut binding = self.binding(id);
        if global {
            binding.global = value;
        } else {
            binding.capture = value;
        }
        self.bindings.insert(id.into(), binding);
    }
}

impl Manager {
    pub(crate) fn can_bind(&self, s: &Settings, id: &str, global: bool) -> bool {
        if !self.enabled(id, s) || self.is_engine(id) {
            return false;
        }
        if self.is(id, Capability::Text) {
            return global;
        }
        self.can_capture(id)
    }

    pub(crate) fn bindings(&self, s: &Settings, global: bool) -> Result<Vec<(String, Hotkey)>> {
        let mut result: Vec<(String, Hotkey)> = Vec::new();
        for id in self
            .extension_ids()
            .filter(|id| self.can_bind(s, id, global))
        {
            let Some(k) = parse_hotkey(&key(s, id, global))? else {
                continue;
            };
            reserved(s, k, global)?;
            if let Some((other, _)) = result.iter().find(|(_, a)| *a == k) {
                return Err(fail(format!(
                    "{} 和 {} 的快捷键冲突，请先修改绑定",
                    self.plugin_name(other)?,
                    self.plugin_name(id)?
                )));
            }
            result.push((id.to_string(), k));
        }
        Ok(result)
    }
}

// Reuse registrations for unchanged keys, including explicit transfers. A failed
// registration never drops an unrelated binding.
#[derive(Default)]
pub(crate) struct Global {
    slots: Vec<(i32, String, Hotkey)>,
    next: i32,
}
impl Global {
    pub(crate) fn resolve(&self, slot: i32) -> Option<String> {
        self.slots.iter().find(|s| s.0 == slot).map(|s| s.1.clone())
    }
    pub(crate) fn clear(&mut self, hwnd: HWND) {
        for (n, _, _) in self.slots.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), n);
            }
        }
    }
    pub(crate) fn sync(
        &mut self,
        hwnd: HWND,
        keys: &[(String, Hotkey)],
        strict: bool,
    ) -> Result<()> {
        if !channel::hotkeys_enabled() {
            return Ok(());
        }
        if keys.len() + self.slots.len() > 0x8000 {
            return Err(fail("全局快捷键数量超出限制"));
        }
        let start = self.slots.len();
        let mut failure = None;
        for (id, k) in keys {
            if self.slots.iter().any(|a| a.2 == *k) {
                continue;
            }
            let slot = loop {
                let slot = BASE + self.next;
                self.next = (self.next + 1) % 0x8000;
                if !self.slots.iter().any(|a| a.0 == slot) {
                    break slot;
                }
            };
            if unsafe { RegisterHotKey(Some(hwnd), slot, k.modifiers, k.key) }.is_err() {
                let err = fail(format!(
                    "{} 的全局快捷键已被占用，请更换",
                    id.split('@').next().unwrap_or(id)
                ));
                if strict {
                    for (slot, _, _) in self.slots.drain(start..) {
                        unsafe {
                            let _ = UnregisterHotKey(Some(hwnd), slot);
                        }
                    }
                    return Err(err);
                }
                failure = Some(err);
                continue;
            }
            self.slots.push((slot, id.clone(), *k));
        }
        self.slots.retain_mut(|(slot, id, k)| {
            if let Some((owner, _)) = keys.iter().find(|x| x.1 == *k) {
                id.clone_from(owner);
                true
            } else {
                unsafe {
                    let _ = UnregisterHotKey(Some(hwnd), *slot);
                }
                false
            }
        });
        failure.map_or(Ok(()), Err)
    }
}
