use super::*;
use crate::extension_keys;
use crate::plugins::{Capability, Row};

fn available(p: &Row, global: bool) -> bool {
    p.installed
        && p.profile.category == Category::Extension
        && (p.local.as_ref().is_none_or(|l| l.screenshot)
            || global && p.profile.capability == Capability::Text)
}
fn keys(p: &Row, s: &Settings, offset: usize) -> Vec<Item> {
    let bindings = s.binding(&p.id);
    let mut items = vec![];
    for (global, label, value) in [
        (false, "截图内快捷键", &bindings.capture),
        (true, "全局快捷键", &bindings.global),
    ] {
        if available(p, global) {
            let key = if value.is_empty() { "未设置" } else { value };
            items.push(Item::new(offset + usize::from(global), "\u{e765}", label).shortcut(key));
        }
    }
    items
}

impl State {
    fn bindable(&self) -> Vec<Row> {
        self.items
            .borrow()
            .iter()
            .filter_map(|e| e.plugin.clone())
            .filter(|p| available(p, true))
            .collect()
    }

    pub(super) fn managed_menu(&self, p: &Row, dev: bool) -> Vec<Item> {
        let s = self.settings.borrow();
        let mut items = keys(p, &s, 6);
        if p.profile.capability == Capability::Translate && p.tool.enabled {
            let active = s.translator.as_deref() == Some(&p.id)
                || (s.translator.is_none()
                    && self
                        .bindable()
                        .iter()
                        .filter(|r| r.tool.enabled && r.profile.capability == Capability::Translate)
                        .count()
                        == 1);
            items.push(Item::new(8, "\u{e8c1}", "设为默认翻译").checked(active));
        }
        if p.profile.image_output {
            let pos = s.automatic.iter().position(|x| *x == p.id);
            let label = pos.map_or("自动处理截图".into(), |n| {
                format!("自动处理截图 · 第 {} 步", n + 1)
            });
            items.push(
                Item::new(9, "\u{e945}", label)
                    .checked(pos.is_some())
                    .enabled(p.tool.enabled || pos.is_some()),
            );
            if let Some(n) = pos
                && s.automatic.len() > 1
            {
                items.push(Item::new(10, "\u{e74a}", "提前一步").enabled(n > 0));
                items
                    .push(Item::new(11, "\u{e74b}", "推后一步").enabled(n + 1 < s.automatic.len()));
            }
        }
        let rest = plugin_menu(p, dev);
        if !items.is_empty() && !rest.is_empty() {
            items.push(Item::separator());
        }
        items.extend(rest);
        items
    }

    pub(super) fn pick_binding(&self) -> Result<()> {
        let rows = self.bindable();
        let mut items = rows
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let label = if p.local.is_some() {
                    format!("{} · 本地", p.name)
                } else {
                    p.name.clone()
                };
                Item::group("", &label, keys(p, &self.settings.borrow(), 1 + i * 2))
            })
            .collect::<Vec<_>>();
        if rows.is_empty() {
            items.push(Item::new(1, "", "暂无可绑定的扩展").enabled(false));
        }
        let choice = menu::below(
            self.hwnd,
            self.control(EXTENSION_KEYS),
            self.theme.get().light,
            items,
        )?;
        if let Some(i) = choice.checked_sub(1)
            && let Some(p) = rows.get(i / 2)
        {
            return self.record_binding(p, i % 2 != 0);
        }
        Ok(())
    }

    pub(super) fn record_binding(&self, p: &Row, global: bool) -> Result<()> {
        if !available(p, global) {
            return Ok(());
        }
        self.feedback.take();
        self.binding.replace(Some((p.id.clone(), global)));
        self.recording.set(Some(HOTKEY_COUNT));
        self.refresh()
    }

    pub(super) fn finish_binding(&self, id: String, global: bool, value: String) -> Result<()> {
        let rows = self.bindable();
        if !rows.iter().any(|p| p.id == id && available(p, global)) {
            return Ok(());
        }
        let mut replace = None;
        if let Some(k) = super::super::parse_hotkey(&value)? {
            let other = {
                let s = self.settings.borrow();
                extension_keys::reserved(&s, k, global)?;
                rows.iter().find(|p| {
                    p.id != id
                        && p.tool.enabled
                        && available(p, global)
                        && super::super::parse_hotkey(&extension_keys::key(&s, &p.id, global))
                            .ok()
                            .flatten()
                            == Some(k)
                })
            };
            if let Some(other) = other {
                if !crate::popup::dialog::confirm(
                    self.hwnd,
                    "替换快捷键？",
                    &format!(
                        "{} 已绑定到「{}」。替换后，原扩展的此项快捷键将被清除。",
                        value, other.name
                    ),
                    "替换绑定",
                    true,
                ) {
                    return Ok(());
                }
                replace = Some(other.id.clone());
            }
        }
        self.send(Request::Binding {
            id,
            global,
            value,
            replace,
        })
    }
}
