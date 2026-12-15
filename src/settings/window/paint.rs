use super::*;
use crate::toolbar::{color, round_fill};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, RECT},
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::HDC,
        },
        UI::WindowsAndMessaging::{
            DI_NORMAL, DrawIconEx, HICON, IMAGE_ICON, LR_SHARED, LoadImageW,
        },
    },
    core::{PCWSTR, Result, w},
};

const WHITE: u32 = 0xffffff;
const INK: u32 = 0x192338;
const GRAY: u32 = 0x606d86;
const BLUE: u32 = 0x4157e5;
const BORDER: u32 = 0xe0e6f0;

fn rgb(hex: u32) -> D2D1_COLOR_F {
    color((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

type Button = (usize, RECT, String);

pub(super) struct Canvas {
    icon: HICON,
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    formats: [IDWriteTextFormat; 7],
    scale: f32,
    controls: Vec<Button>,
}

impl Canvas {
    fn fill(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32) {
        round_fill(
            &self.target,
            &self.brush,
            D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            r,
            rgb(c),
        );
    }

    fn text(&self, s: &str, style: usize, x: f32, y: f32, w: f32, c: u32) {
        let text: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            self.brush.SetColor(&rgb(c));
            self.target.DrawText(
                &text,
                &self.formats[style],
                &D2D_RECT_F {
                    left: x,
                    top: y - 16.,
                    right: x + w,
                    bottom: y + 16.,
                },
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    fn button(&mut self, id: usize, label: &str, x: f32, y: f32, w: f32, h: f32) {
        let px = |v: f32| (v * self.scale).round() as i32;
        self.controls.push((
            id,
            RECT {
                left: px(x),
                top: px(y),
                right: px(x + w),
                bottom: px(y + h),
            },
            label.to_owned(),
        ));
    }

    fn row(&mut self, item: &Entry, y: f32) {
        // Native Segoe MDL2 Assets glyphs keep icon rendering independent of image decoders.
        let (glyph, tint, fg) = match item.id {
            0 => ("\u{e8d2}", 0xe8efff, 0x345ee7),
            1 => ("\u{e8a5}", 0xe4f8f4, 0x008575),
            2 => ("\u{e714}", 0xffebf0, 0xdb3963),
            3 => ("\u{e775}", 0xeeeaff, 0x7451ce),
            4 => ("\u{e77f}", 0xfff2dc, 0xb66809),
            5 => ("\u{e7f4}", 0xe5f4ff, 0x197cc4),
            _ => ("\u{ed14}", 0xf1ecfc, 0x7644b5),
        };

        let fg = if item.installed && !item.active {
            GRAY
        } else {
            fg
        };
        self.fill(
            226.,
            y - 18.,
            36.,
            36.,
            10.,
            if item.installed && !item.active {
                0xeff2f7
            } else {
                tint
            },
        );
        self.text(glyph, 5, 226., y, 36., fg);
        self.text(item.label, 1, 276., y - 10., 140., INK);
        if !item.shortcut.is_empty() {
            let x = if item.id == 4 { 364. } else { 354. };
            self.fill(x, y - 20., 52., 20., 5., 0xf1f4fa);
            self.text(item.shortcut, 4, x, y - 10., 52., GRAY);
        }
        self.text(item.description, 0, 276., y + 11., 346., GRAY);
        if item.installed {
            if item.active && item.pinnable {
                let (glyph, label, tone) = if item.pinned {
                    ("\u{e718}", "已固定到工具栏", BLUE)
                } else {
                    ("\u{e712}", "在更多菜单中", GRAY)
                };
                self.text(glyph, 5, 619., y, 24., tone);
                self.text(label, 0, 650., y, 100., tone);
                self.button(
                    PIN + item.id,
                    &format!("{}，{}", item.label, label),
                    617.,
                    y - 16.,
                    132.,
                    32.,
                );
            }
            self.switch(TOGGLE + item.id, item.label, y, item.active);
        } else {
            self.fill(718., y - 14., 81., 28., 7., 0xf0f3fa);
            self.text("\u{e896}", 5, 724., y, 22., GRAY);
            self.text("待下载", 0, 750., y, 46., GRAY);
        }
    }

    fn card(&self, y: f32, h: f32) {
        self.fill(208., y, 610., h, 12., BORDER);
        self.fill(209., y + 1., 608., h - 2., 11., WHITE);
    }

    fn line(&self, y: f32) {
        self.fill(230., y, 566., 1., 0., 0xeaeef5);
    }

    fn switch(&mut self, id: usize, label: &str, y: f32, on: bool) {
        self.fill(
            756.,
            y - 11.,
            40.,
            22.,
            11.,
            if on { BLUE } else { 0xb3bfd2 },
        );
        self.fill(if on { 777. } else { 759. }, y - 8., 16., 16., 8., WHITE);
        self.button(
            id,
            &format!("{}{}", if on { "关闭" } else { "开启" }, label),
            750.,
            y - 18.,
            52.,
            36.,
        );
    }

    fn label(&self, title: &str, detail: &str, y: f32) {
        self.text(title, 1, 230., y - 11., 330., INK);
        self.text(detail, 0, 230., y + 13., 338., GRAY);
    }

    fn tabs(&mut self, base: usize, labels: &[&str], active: usize, x: f32, y: f32, w: f32) {
        let width = (w - 6.) / labels.len() as f32;
        self.fill(x, y - 19., w, 38., 9., 0xe9edf6);
        for (i, label) in labels.iter().enumerate() {
            let left = x + 3. + i as f32 * width;
            if i == active {
                self.fill(left, y - 16., width, 32., 7., WHITE);
            }
            self.text(
                label,
                3,
                left,
                y,
                width,
                if i == active { BLUE } else { GRAY },
            );
            self.button(base + i, label, left, y - 16., width, 32.);
        }
    }

    fn general(&mut self, s: &Settings) {
        self.text("截图保存", 6, 209., 95., 260., GRAY);
        self.card(117., 203.);
        self.text("默认保存目录", 1, 230., 149., 240., INK);
        self.text("留空时使用系统默认位置", 0, 230., 174., 400., GRAY);
        self.fill(230., 195., 466., 37., 7., 0xd6ddeb);
        self.fill(231., 196., 464., 35., 6., WHITE);
        if s.save_directory.is_empty() {
            self.text("系统默认位置", 0, 243., 213., 414., 0x8895ab);
        }
        self.button(DIRECTORY, "默认保存目录", 242., 203., 442., 22.);
        self.fill(706., 195., 90., 37., 7., BLUE);
        self.fill(719., 206., 8., 5., 1.5, WHITE);
        self.fill(719., 208., 18., 13., 2., WHITE);
        self.fill(720.5, 209.5, 15., 10., 1., BLUE);
        self.text("浏览", 3, 741., 213., 42., WHITE);
        self.button(BROWSE, "浏览文件夹", 706., 195., 90., 37.);
        self.line(252.);
        self.text("默认图片格式", 1, 230., 286., 275., INK);
        self.tabs(
            FORMAT,
            &Format::ALL.map(Format::label),
            s.format.index() as usize - 1,
            646.,
            286.,
            150.,
        );
        self.text("贴图", 6, 209., 356., 300., GRAY);
        self.card(378., 88.);
        self.label(
            "启动时恢复贴图",
            "重新打开 ST 时，恢复上次退出时的贴图和位置",
            422.,
        );
        self.switch(RESTORE, "启动时恢复贴图", 422., s.restore_pins);
        self.fill(208., 514., 610., 1., 0., 0xe0e6f0);
        self.text(
            "重置所有设置，包括快捷键和扩展开关",
            0,
            209.,
            553.,
            400.,
            GRAY,
        );
        self.fill(697., 535., 121., 36., 8., BORDER);
        self.fill(698., 536., 119., 34., 7., WHITE);
        self.text("恢复默认设置", 3, 697., 553., 121., INK);
        self.button(DEFAULTS, "恢复默认设置", 697., 535., 121., 36.);
    }

    fn keys(&mut self, s: &Settings, recording: Option<usize>) {
        self.text("全局快捷键", 6, 209., 95., 300., GRAY);
        self.card(117., 164.);
        self.line(199.);
        for (i, (title, detail, value)) in [
            ("截图", "框选屏幕区域并标注", &s.capture_hotkey),
            ("贴图", "将剪贴板图片置顶显示", &s.pin_hotkey),
        ]
        .iter()
        .enumerate()
        {
            let y = 158. + 82. * i as f32;
            self.label(title, detail, y);
            let active = recording == Some(i);
            let key = if active {
                "请按下快捷键"
            } else if value.is_empty() {
                "未设置"
            } else {
                value.as_str()
            };
            self.fill(
                455.,
                y - 19.,
                185.,
                38.,
                8.,
                if active { BLUE } else { BORDER },
            );
            self.fill(
                456.,
                y - 18.,
                183.,
                36.,
                7.,
                if active { 0xeef1ff } else { 0xf9faff },
            );
            self.text(key, 3, 455., y, 185., BLUE);
            self.button(
                RECORD + i,
                &format!("录制{title}快捷键，{key}"),
                455.,
                y - 19.,
                185.,
                38.,
            );
            self.text("清除", 3, 649., y, 54., GRAY);
            self.button(
                CLEAR_KEY + i,
                &format!("清除{title}快捷键"),
                649.,
                y - 17.,
                54.,
                34.,
            );
            self.text("恢复默认", 3, 715., y, 81., BLUE);
            self.button(
                DEFAULT_KEY + i,
                &format!("恢复默认{title}快捷键"),
                715.,
                y - 17.,
                81.,
                34.,
            );
        }
        self.text(
            "点击快捷键框，再按 F1–F24 或组合键，例如 Ctrl + Shift + A。按 Esc 取消录制。",
            0,
            210.,
            308.,
            608.,
            GRAY,
        );
        self.text("扩展快捷键", 6, 209., 362., 300., GRAY);
        self.card(384., 144.);
        self.line(456.);
        for (i, (title, detail, key, on)) in [
            (
                "系统 OCR",
                "在截图选区内识别文字",
                "F7",
                s.extensions.ocr.enabled,
            ),
            (
                "剪贴板历史",
                "打开本机剪贴板历史",
                "Alt + V",
                s.clipboard_history,
            ),
        ]
        .iter()
        .enumerate()
        {
            let y = 420. + 72. * i as f32;
            self.label(title, detail, y);
            self.text(
                if *on { key } else { "已停用" },
                3,
                700.,
                y,
                96.,
                if *on { BLUE } else { GRAY },
            );
        }
        self.text(
            "扩展快捷键由工具提供，可在扩展管理中启停对应工具。",
            0,
            210.,
            555.,
            608.,
            GRAY,
        );
    }

    fn history(&mut self, s: &Settings, usage: Option<(usize, u64)>) {
        self.card(84., 146.);
        self.label(
            "记录截图历史",
            "保留截图副本，方便再次复制、保存和贴图",
            121.,
        );
        self.switch(HISTORY, "记录截图历史", 121., s.history_enabled);
        self.line(157.);
        self.label("记录剪贴板历史", "在本机加密保存文字、图片和文件列表", 193.);
        self.switch(CLIPBOARD, "记录剪贴板历史", 193., s.clipboard_history);
        self.text("保留规则", 6, 209., 265., 100., GRAY);
        self.text(
            "两类历史分别计算，剪贴板最多占用 128 MB",
            0,
            300.,
            265.,
            510.,
            GRAY,
        );
        self.card(287., 180.);
        let enabled = s.history_enabled || s.clipboard_history;
        for (i, (id, title, range, unit, value)) in [
            (LIMIT, "最大条数", "1–500", "条", s.history_limit as u64),
            (DAYS, "保留天数", "1–3650", "天", s.history_days),
            (CAPACITY, "最大容量", "1–16384", "MB", s.history_max_mb),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 317. + 60. * i as f32;
            if i != 0 {
                self.line(y - 30.);
            }
            self.text(
                title,
                1,
                230.,
                y,
                135.,
                if enabled { INK } else { 0x9faac0 },
            );
            self.text(range, 0, 342., y, 150., GRAY);
            self.fill(652., y - 17., 96., 34., 7., BORDER);
            self.fill(
                653.,
                y - 16.,
                94.,
                32.,
                6.,
                if enabled { WHITE } else { 0xf5f7fb },
            );
            self.text(
                &value.to_string(),
                4,
                652.,
                y,
                96.,
                if enabled { INK } else { 0x9faac0 },
            );
            if enabled {
                self.button(id, title, 659., y - 10., 82., 22.);
            }
            self.text(unit, 0, 762., y, 48., GRAY);
        }
        self.card(488., 83.);
        let detail = usage.map_or_else(
            || "截图历史暂不可用".to_string(),
            |(count, bytes)| format!("共 {count} 条，占用 {:.2} MB", bytes as f64 / 1048576.),
        );
        self.label("截图历史占用", &detail, 529.);
        let clear = usage.is_some_and(|u| u.0 > 0);
        self.text(
            "清空截图历史",
            3,
            682.,
            529.,
            119.,
            if clear { 0xc03b4f } else { 0xa0adc1 },
        );
        if clear {
            self.button(CLEAR_HISTORY, "清空截图历史", 682., 510., 119., 38.);
        }
    }

    fn extensions(&mut self, state: &State, rows: &[&Entry], empty: bool) {
        let items = state.items.borrow();
        let enabled = items.iter().filter(|e| e.active).count();
        let installed = items.iter().filter(|e| e.installed).count();
        self.text(
            &format!("已启用 {enabled} / {installed} 项内置工具"),
            0,
            326.,
            45.,
            240.,
            GRAY,
        );
        self.tabs(TAB, &TABS, state.filter.get() as usize, 208., 100., 322.);
        self.fill(587., 81., 231., 38., 9., BORDER);
        self.fill(588., 82., 229., 36., 8., WHITE);
        self.text("\u{e721}", 5, 594., 100., 28., GRAY);
        if empty {
            self.text("搜索扩展或快捷键", 0, 628., 100., 182., 0x838da1);
        }
        self.button(SEARCH, "搜索扩展或快捷键", 627., 90., 180., 22.);
        self.card(135., 412.);
        for (i, item) in rows.iter().enumerate() {
            let y = 167. + 58. * i as f32;
            if i > 0 {
                self.line(y - 29.);
            }
            self.row(item, y)
        }
        if rows.is_empty() {
            self.text("没有符合条件的扩展", 3, 208., 312., 610., GRAY);
            self.fill(455., 339., 116., 34., 7., 0xedf0ff);
            self.text("查看全部扩展", 3, 455., 356., 116., BLUE);
            self.button(RESET, "查看全部扩展", 455., 339., 116., 34.);
        }
        self.text(
            "待下载扩展需要联网安装，下载服务暂未开放。",
            0,
            210.,
            573.,
            605.,
            GRAY,
        );
    }

    fn about(&self) {
        self.card(88., 156.);
        self.text("ST", 2, 234., 131., 400., INK);
        self.text(
            concat!("版本  ", env!("CARGO_PKG_VERSION")),
            0,
            235.,
            166.,
            460.,
            GRAY,
        );
        self.text("Windows 桌面截图、标注与贴图工具", 6, 235., 207., 530., INK);
        self.text("本地数据", 6, 209., 288., 400., GRAY);
        self.card(312., 190.);
        for (i, (name, path)) in [
            ("配置文件", r"%APPDATA%\ST\settings.toml"),
            ("截图历史", r"%LOCALAPPDATA%\ST\history"),
            ("贴图备份", r"%LOCALAPPDATA%\ST\pins"),
            ("剪贴板历史", r"%LOCALAPPDATA%\ST\clipboard"),
        ]
        .iter()
        .enumerate()
        {
            let y = 338. + 46. * i as f32;
            if i != 0 {
                self.line(y - 23.);
            }
            self.text(name, 6, 232., y, 145., INK);
            self.text(path, 0, 386., y, 411., GRAY);
        }
    }

    fn panel(&mut self, state: &State, rows: &[&Entry], empty: bool) {
        let page = state.page.get();
        let s = state.settings.borrow();
        unsafe {
            self.target.Clear(Some(&rgb(0xf5f7fb)));
        }
        self.fill(0., 0., 178., 600., 0., WHITE);
        self.fill(177., 0., 1., 600., 0., BORDER);
        self.text("ST", 2, 78., 42., 86., INK);
        self.text("截图工具", 0, 79., 66., 91., GRAY);
        let nav = [
            ("\u{e713}", "常规"),
            ("\u{e765}", "快捷键"),
            ("\u{e81c}", "历史记录"),
            ("\u{e74c}", "扩展管理"),
            ("\u{e946}", "关于"),
        ];
        for (i, (glyph, name)) in nav.iter().enumerate() {
            let y = if i == Page::About as usize {
                555.
            } else {
                129. + 51. * i as f32
            };
            let selected = i == page as usize;
            if selected {
                self.fill(13., y - 21., 151., 42., 9., 0xecefff);
                self.fill(13., y - 10., 3., 20., 1.5, BLUE);
            }
            self.text(glyph, 5, 26., y, 28., if selected { BLUE } else { GRAY });
            self.text(
                name,
                if selected { 1 } else { 6 },
                64.,
                y,
                98.,
                if selected { BLUE } else { 0x38445b },
            );
            self.button(NAV + i, name, 13., y - 21., 151., 42.);
        }
        self.fill(21., 513., 135., 1., 0., 0xeaeef5);
        self.text(nav[page as usize].1, 2, 208., 44., 280., INK);
        if page != Page::About {
            self.text("\u{e73e}", 5, 704., 44., 24., 0x168865);
            self.text("更改自动保存", 0, 734., 44., 89., GRAY);
        }
        match page {
            Page::General => self.general(&s),
            Page::Keys => self.keys(&s, state.recording.get()),
            Page::History => self.history(&s, state.usage.get()),
            Page::Extensions => self.extensions(state, rows, empty),
            Page::About => self.about(),
        }
    }

    pub(super) fn new(instance: HINSTANCE, scale: f32) -> Result<Self> {
        unsafe {
            let size = (44. * scale).round() as i32;
            let icon = HICON(
                LoadImageW(
                    Some(instance),
                    PCWSTR(1_usize as _),
                    IMAGE_ICON,
                    size,
                    size,
                    LR_SHARED,
                )?
                .0,
            );
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96. * scale,
                dpiY: 96. * scale,
                ..Default::default()
            })?;
            let brush = target.CreateSolidColorBrush(&rgb(INK), None)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format =
                |size, bold: bool, center: bool, symbols: bool| -> Result<IDWriteTextFormat> {
                    let face = if symbols {
                        w!("Segoe MDL2 Assets")
                    } else {
                        w!("Microsoft YaHei UI")
                    };
                    let font = write.CreateTextFormat(
                        face,
                        None,
                        if bold {
                            DWRITE_FONT_WEIGHT_BOLD
                        } else {
                            DWRITE_FONT_WEIGHT_NORMAL
                        },
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!("zh-CN"),
                    )?;
                    font.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                    font.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    if center {
                        font.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                    }
                    Ok(font)
                };
            let formats = [
                format(13., false, false, false)?,
                format(15., true, false, false)?,
                format(22., true, false, false)?,
                format(13., true, true, false)?,
                format(12., false, true, false)?,
                format(18., false, true, true)?,
                format(15., false, false, false)?,
            ];
            Ok(Self {
                icon,
                target,
                brush,
                formats,
                scale,
                controls: Vec::new(),
            })
        }
    }

    pub(super) fn render(
        &mut self,
        state: &State,
        dc: HDC,
        area: RECT,
        rows: &[&Entry],
        empty: bool,
    ) -> Result<Vec<Button>> {
        unsafe {
            self.target.BindDC(dc, &area)?;
            self.target.BeginDraw();
            self.panel(state, rows, empty);
            self.target.EndDraw(None, None)?;
            let px = |v: f32| (v * self.scale).round() as i32;
            DrawIconEx(
                dc,
                px(22.),
                px(30.),
                self.icon,
                px(44.),
                px(44.),
                0,
                None,
                DI_NORMAL,
            )?;
            Ok(std::mem::take(&mut self.controls))
        }
    }
}
