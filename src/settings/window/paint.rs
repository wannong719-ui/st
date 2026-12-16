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
const PRIMARY: u32 = 0x4157e5;
pub(super) const FOCUS: u32 = 0x7489ee;
const PATH_STYLE: usize = 7;

fn rgb(hex: u32) -> D2D1_COLOR_F {
    color((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

type Button = (usize, RECT, String);

const GITHUB_X: f32 = 753.;
const GITHUB_Y: f32 = 114.;

fn github_mark(factory: &ID2D1Factory) -> Result<ID2D1PathGeometry> {
    use windows_numerics::Vector2;
    const CURVES: &[[[f32; 2]; 4]] = &include!(concat!(env!("OUT_DIR"), "/github_path.rs"));
    // Centre the 24 DIP SVG inside a 40 DIP button.
    let point = |[x, y]: [f32; 2]| Vector2 {
        X: GITHUB_X + 8. + x,
        Y: GITHUB_Y + 8. + y,
    };
    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.BeginFigure(point(CURVES[0][0]), D2D1_FIGURE_BEGIN_FILLED);
        for &[_, a, b, end] in CURVES {
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: point(a),
                point2: point(b),
                point3: point(end),
            });
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(path)
    }
}

pub(super) struct Canvas {
    theme: Theme,
    icon: HICON,
    github: ID2D1PathGeometry,
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    formats: [IDWriteTextFormat; 8],
    scale: f32,
    controls: Vec<Button>,
}

impl Canvas {
    pub(super) fn focus_ring(&self, dc: HDC, r: RECT) {
        let px = |dip: f32| (dip * self.scale).round().max(1.) as i32;
        let inset = px(1.);
        let diameter = px(14.);
        unsafe {
            let pen = CreatePen(PS_SOLID, px(2.), crate::popup::color(FOCUS));
            if pen.is_invalid() {
                return;
            }
            let previous_pen = SelectObject(dc, pen.into());
            let previous_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
            let _ = RoundRect(
                dc,
                r.left + inset,
                r.top + inset,
                r.right - inset,
                r.bottom - inset,
                diameter,
                diameter,
            );
            SelectObject(dc, previous_brush);
            SelectObject(dc, previous_pen);
            let _ = DeleteObject(pen.into());
        }
    }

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
        let half_height = if style == PATH_STYLE { 21. } else { 16. };
        unsafe {
            self.brush.SetColor(&rgb(c));
            self.target.DrawText(
                &text,
                &self.formats[style],
                &D2D_RECT_F {
                    left: x,
                    top: y - half_height,
                    right: x + w,
                    bottom: y + half_height,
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

    fn link(&mut self, id: usize, label: &str, x: f32, y: f32, w: f32) {
        let t = self.theme;
        self.fill(x, y - 15., w, 30., 7., t.tint);
        self.text(label, 4, x, y, w, t.accent);
        self.button(id, label, x, y - 15., w, 30.);
    }

    fn row(&mut self, item: &Entry, y: f32, index: usize, busy: bool) {
        let t = self.theme;
        // Native Segoe MDL2 Assets glyphs keep icon rendering independent of image decoders.
        let (glyph, tint, fg) = match item.id {
            0 => (
                "\u{e8d2}",
                t.tone(0xe8efff, 0x243860),
                t.tone(0x345ee7, 0x91b3ff),
            ),
            1 => (
                "\u{e8a5}",
                t.tone(0xe4f8f4, 0x193e3b),
                t.tone(0x008575, 0x64d8b9),
            ),
            2 => (
                "\u{e714}",
                t.tone(0xffebf0, 0x4d293a),
                t.tone(0xdb3963, 0xff90ae),
            ),
            3 => (
                "\u{e775}",
                t.tone(0xeeeaff, 0x382e54),
                t.tone(0x7451ce, 0xbdabff),
            ),
            4 => (
                "\u{e77f}",
                t.tone(0xfff2dc, 0x46351f),
                t.tone(0xb66809, 0xffbf73),
            ),
            5 => (
                "\u{e7f4}",
                t.tone(0xe5f4ff, 0x1b3c55),
                t.tone(0x197cc4, 0x88ceff),
            ),
            _ => (
                "\u{ed14}",
                t.tone(0xf1ecfc, 0x3c2d50),
                t.tone(0x7644b5, 0xc8a4ff),
            ),
        };

        let fg = if item.installed && !item.active {
            t.muted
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
                t.hover
            } else {
                tint
            },
        );
        self.text(glyph, 5, 226., y, 36., fg);
        if let Some(p) = &item.plugin {
            let base = PLUGIN + index * 3;
            self.text(
                &format!("{}  v{}", p.name, p.version),
                1,
                276.,
                y - 10.,
                272.,
                t.text,
            );
            self.text(&p.description, 0, 276., y + 11., 272., t.muted);
            if busy {
                self.text("任务进行中", 3, 674., y, 122., t.muted);
                return;
            }
            if p.installed {
                if crate::plugins::development() {
                    if p.tool.enabled {
                        self.link(base, "选图运行", 553., y, 72.);
                    }
                } else {
                    self.link(base, if p.update { "有更新" } else { "管理" }, 553., y, 72.);
                }
                if p.tool.enabled {
                    self.link(
                        base + 1,
                        if p.tool.pinned {
                            "已固定"
                        } else {
                            "更多菜单"
                        },
                        636.,
                        y,
                        92.,
                    );
                }
                self.switch(base + 2, &p.name, y, p.tool.enabled);
            } else {
                self.link(base, "下载安装", 705., y, 93.);
            }
            return;
        }
        self.text(item.label, 1, 276., y - 10., 140., t.text);
        if !item.shortcut.is_empty() {
            let x = if item.id == 4 { 364. } else { 354. };
            let width = if item.shortcut.len() > 6 { 92. } else { 52. };
            self.fill(x, y - 20., width, 20., 5., t.hover);
            self.text(item.shortcut, 4, x, y - 10., width, t.muted);
        }
        self.text(item.description, 0, 276., y + 11., 346., t.muted);
        if item.installed {
            if item.active && item.pinnable {
                let (glyph, label, tone) = if item.pinned {
                    ("\u{e718}", "已固定到工具栏", t.accent)
                } else {
                    ("\u{e712}", "在更多菜单中", t.muted)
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
            self.fill(718., y - 14., 81., 28., 7., t.hover);
            self.text("\u{e896}", 5, 724., y, 22., t.muted);
            self.text("待发布", 0, 750., y, 46., t.muted);
        }
    }

    fn card(&self, y: f32, h: f32) {
        let t = self.theme;
        self.fill(208., y, 610., h, 12., t.line);
        self.fill(209., y + 1., 608., h - 2., 11., t.bg);
    }

    fn line(&self, y: f32) {
        let t = self.theme;
        self.fill(230., y, 566., 1., 0., t.tone(0xeaeef5, 0x353943));
    }

    fn switch(&mut self, id: usize, label: &str, y: f32, on: bool) {
        let t = self.theme;
        self.fill(
            756.,
            y - 11.,
            40.,
            22.,
            11.,
            if on {
                t.tone(PRIMARY, 0x596fee)
            } else {
                t.tone(0xb3bfd2, 0x606d86)
            },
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
        let t = self.theme;
        self.text(title, 1, 230., y - 11., 330., t.text);
        self.text(detail, 0, 230., y + 13., 338., t.muted);
    }

    fn tabs(&mut self, base: usize, labels: &[&str], active: usize, x: f32, y: f32, w: f32) {
        let t = self.theme;
        let width = (w - 6.) / labels.len() as f32;
        self.fill(x, y - 19., w, 38., 9., t.tone(0xe9edf6, 0x15171d));
        for (i, label) in labels.iter().enumerate() {
            let left = x + 3. + i as f32 * width;
            if i == active {
                self.fill(left, y - 16., width, 32., 7., t.tone(WHITE, t.tint));
            }
            self.text(
                label,
                3,
                left,
                y,
                width,
                if i == active { t.accent } else { t.muted },
            );
            self.button(base + i, label, left, y - 16., width, 32.);
        }
    }

    fn general(&mut self, s: &Settings, state: &State) {
        let t = self.theme;
        let elevated = state.elevated;
        self.card(78., 197.);
        self.text("外观主题", 1, 230., 106., 120., t.text);
        self.tabs(
            APPEARANCE,
            &["浅色", "深色", "跟随系统"],
            s.appearance as usize,
            539.,
            106.,
            257.,
        );
        self.line(134.);
        self.text("默认保存目录", 1, 230., 154., 115., t.text);
        self.text("留空时使用系统默认位置", 0, 345., 154., 400., t.muted);
        self.fill(230., 172., 466., 37., 7., t.tone(0xd6ddeb, 0x454b59));
        self.fill(231., 173., 464., 35., 6., t.bg);
        if s.save_directory.is_empty() {
            self.text(
                "系统默认位置",
                0,
                243.,
                190.,
                414.,
                t.tone(0x8895ab, 0x99a5bb),
            );
        }
        self.button(DIRECTORY, "默认保存目录", 242., 180., 442., 22.);
        self.fill(706., 172., 90., 37., 7., PRIMARY);
        self.fill(719., 183., 8., 5., 1.5, WHITE);
        self.fill(719., 185., 18., 13., 2., WHITE);
        self.fill(720.5, 186.5, 15., 10., 1., PRIMARY);
        self.text("浏览", 3, 741., 190., 42., WHITE);
        self.button(BROWSE, "浏览文件夹", 706., 172., 90., 37.);
        self.line(219.);
        self.text("默认图片格式", 1, 230., 247., 275., t.text);
        self.tabs(
            FORMAT,
            &Format::ALL.map(Format::label),
            s.format.index() as usize - 1,
            646.,
            247.,
            150.,
        );

        self.text("启动与权限", 6, 209., 293., 300., t.muted);
        self.card(312., 220.);
        let dev = crate::plugins::development();
        if crate::channel::DEV {
            self.label(
                if dev {
                    "本地插件开发模式"
                } else {
                    "ST Dev 开发版"
                },
                "开发版不设置开机启动，不影响其他版本的启动项",
                339.,
            );
        } else {
            let startup = state.startup.get();
            self.label(
                "开机时启动",
                match startup {
                    Some(startup::Status::Moved) => "启动项指向其他位置，开启后将改用当前 ST",
                    None => "无法读取 Windows 启动项，请检查系统设置",
                    Some(startup::Status::On) if s.run_as_admin => {
                        "登录 Windows 后启动 ST，并请求管理员授权"
                    }
                    _ => "当前用户登录 Windows 后，ST 自动驻留系统托盘",
                },
                339.,
            );
            if let Some(status) = startup {
                self.switch(
                    AUTO_START,
                    "开机时启动",
                    339.,
                    status == startup::Status::On,
                );
            } else {
                self.text("不可用", 3, 735., 339., 66., t.muted);
            }
        }
        self.line(367.);
        self.label(
            "启动时恢复贴图",
            "重新打开 ST 时，恢复上次退出时的贴图和位置",
            394.,
        );
        self.switch(RESTORE, "启动时恢复贴图", 394., s.restore_pins);
        self.line(422.);
        self.text("当前权限", 1, 230., 439., 78., t.text);
        let (role, tint, tone) = if elevated {
            (
                "管理员",
                t.tone(0xe4f8f4, 0x193e3b),
                t.tone(0x008575, 0x64d8b9),
            )
        } else {
            ("普通用户", t.tint, t.accent)
        };
        self.fill(307., 428., 70., 22., 6., tint);
        self.text(role, 4, 307., 439., 70., tone);
        self.text(
            if elevated {
                "外部插件和自动更新需要普通权限"
            } else {
                "管理员权限可改善任务管理器等窗口中的快捷键响应"
            },
            0,
            230.,
            461.,
            370.,
            t.muted,
        );
        if !dev {
            let label = if elevated {
                "以普通用户身份重启"
            } else {
                "以管理员身份重新启动"
            };
            self.fill(614., 432., 182., 36., 7., t.tint);
            self.text("\u{ea18}", 5, 624., 450., 24., t.accent);
            self.text(label, 3, 649., 450., 137., t.accent);
            self.button(RESTART_ADMIN, label, 614., 432., 182., 36.);
        }
        self.line(477.);
        if dev {
            self.label(
                "管理员权限已禁用",
                "本地开发插件仅允许以普通用户身份运行",
                504.,
            );
        } else {
            self.label(
                "始终以管理员身份运行",
                if s.run_as_admin {
                    "下次启动时请求授权，取消后以普通权限运行"
                } else if elevated {
                    "本次已提升权限，下次正常启动时使用普通权限"
                } else {
                    "开启后从下次启动生效，Windows 可能提示授权"
                },
                504.,
            );
            self.switch(ALWAYS_ADMIN, "始终以管理员身份运行", 504., s.run_as_admin);
        }
        self.text(
            if crate::channel::DEV {
                "仅重置开发版的设置"
            } else {
                "恢复默认设置会关闭开机启动和管理员启动"
            },
            0,
            209.,
            564.,
            400.,
            t.muted,
        );
        self.fill(697., 546., 121., 36., 8., t.line);
        self.fill(698., 547., 119., 34., 7., t.bg);
        self.text("恢复默认设置", 3, 697., 564., 121., t.text);
        self.button(DEFAULTS, "恢复默认设置", 697., 546., 121., 36.);
    }

    fn keys(&mut self, s: &Settings, recording: Option<usize>) {
        let t = self.theme;
        self.text("全局快捷键", 6, 209., 95., 300., t.muted);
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
                if active { t.accent } else { t.line },
            );
            self.fill(
                456.,
                y - 18.,
                183.,
                36.,
                7.,
                if active {
                    t.tint
                } else {
                    t.tone(0xf9faff, 0x2d3039)
                },
            );
            self.text(key, 3, 455., y, 185., t.accent);
            self.button(
                RECORD + i,
                &format!("录制{title}快捷键，{key}"),
                455.,
                y - 19.,
                185.,
                38.,
            );
            self.text("清除", 3, 649., y, 54., t.muted);
            self.button(
                CLEAR_KEY + i,
                &format!("清除{title}快捷键"),
                649.,
                y - 17.,
                54.,
                34.,
            );
            self.text("恢复默认", 3, 715., y, 81., t.accent);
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
            if crate::channel::hotkeys_enabled() {
                "点击快捷键框，再按 F1–F24 或组合键，例如 Ctrl + Shift + A。按 Esc 取消录制。"
            } else {
                "本次启动已关闭全局快捷键。快捷键设置将在下次正常启动时生效。"
            },
            0,
            210.,
            308.,
            608.,
            t.muted,
        );
        self.text("扩展快捷键", 6, 209., 362., 300., t.muted);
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
                if *on { t.accent } else { t.muted },
            );
        }
        self.text(
            "扩展快捷键由工具提供，可在扩展管理中启停对应工具。",
            0,
            210.,
            555.,
            608.,
            t.muted,
        );
    }

    fn history(&mut self, s: &Settings, usage: Option<(usize, u64)>) {
        let t = self.theme;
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
        self.text("保留规则", 6, 209., 265., 100., t.muted);
        self.text(
            "两类历史分别计算，剪贴板最多占用 128 MB",
            0,
            300.,
            265.,
            510.,
            t.muted,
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
                if enabled {
                    t.text
                } else {
                    t.tone(0x9faac0, 0x8792a6)
                },
            );
            self.text(range, 0, 342., y, 150., t.muted);
            self.fill(652., y - 17., 96., 34., 7., t.line);
            self.fill(
                653.,
                y - 16.,
                94.,
                32.,
                6.,
                if enabled {
                    t.bg
                } else {
                    t.tone(0xf5f7fb, 0x191b20)
                },
            );
            self.text(
                &value.to_string(),
                4,
                652.,
                y,
                96.,
                if enabled {
                    t.text
                } else {
                    t.tone(0x9faac0, 0x8792a6)
                },
            );
            if enabled {
                self.button(id, title, 659., y - 10., 82., 22.);
            }
            self.text(unit, 0, 762., y, 48., t.muted);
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
            if clear {
                t.danger
            } else {
                t.tone(0xa0adc1, 0x8994aa)
            },
        );
        if clear {
            self.button(CLEAR_HISTORY, "清空截图历史", 682., 510., 119., 38.);
        }
    }

    fn extensions(&mut self, state: &State, rows: &[&Entry], empty: bool) {
        let t = self.theme;
        let items = state.items.borrow();
        let enabled = items.iter().filter(|e| e.active).count();
        let installed = items.iter().filter(|e| e.installed).count();
        self.text(
            &format!("已启用 {enabled} / {installed} 项"),
            0,
            326.,
            45.,
            240.,
            t.muted,
        );
        let dev = crate::plugins::development();
        if state.elevated || state.plugin_busy.get() {
            for (label, x, w) in [
                (if dev { "本地开发" } else { "导入插件" }, 605., 99.),
                (if dev { "重载配置" } else { "刷新目录" }, 715., 103.),
            ] {
                self.fill(x, 29., w, 30., 7., t.hover);
                self.text(label, 4, x, 44., w, t.muted);
            }
        } else if dev {
            self.text("本地开发", 3, 605., 44., 99., t.accent);
            self.link(REFRESH, "重载配置", 715., 44., 103.);
        } else {
            self.link(IMPORT, "导入插件", 605., 44., 99.);
            self.link(REFRESH, "刷新目录", 715., 44., 103.);
        }
        self.tabs(TAB, &TABS, state.filter.get() as usize, 208., 100., 322.);
        self.fill(587., 81., 231., 38., 9., t.line);
        self.fill(588., 82., 229., 36., 8., t.bg);
        self.text("\u{e721}", 5, 594., 100., 28., t.muted);
        if empty {
            self.text(
                "搜索扩展或快捷键",
                0,
                628.,
                100.,
                182.,
                t.tone(0x838da1, 0x99a5bb),
            );
        }
        self.button(SEARCH, "搜索扩展或快捷键", 627., 90., 180., 22.);
        self.card(135., 412.);
        let pages = rows.len().div_ceil(PER_PAGE).max(1);
        let page = state.plugin_page.get().min(pages - 1);
        state.plugin_page.set(page);
        let rows = &rows[page * PER_PAGE..rows.len().min((page + 1) * PER_PAGE)];
        state
            .plugin_rows
            .replace(rows.iter().map(|e| e.plugin.clone()).collect());
        for (i, item) in rows.iter().enumerate() {
            let y = 167. + 58. * i as f32;
            if i > 0 {
                self.line(y - 29.);
            }
            self.row(item, y, i, state.plugin_busy.get())
        }
        if rows.is_empty() {
            self.text("没有符合条件的扩展", 3, 208., 312., 610., t.muted);
            self.fill(455., 339., 116., 34., 7., t.tint);
            self.text("查看全部扩展", 3, 455., 356., 116., t.accent);
            self.button(RESET, "查看全部扩展", 455., 339., 116., 34.);
        }
        let status = state.plugin_status.borrow();
        let feedback = state.feedback.borrow();
        let hint = if let Some(message) = feedback.as_ref() {
            message.as_str()
        } else if state.elevated {
            "外部插件已停用，请在「常规」中以普通用户身份重启 ST"
        } else if dev && status.is_empty() {
            "本地 EXE 未签名，重新编译后下次运行即生效"
        } else if status.is_empty() {
            "刷新目录可检查更新，也可以导入已签名的 .stplugin 文件"
        } else {
            status.as_str()
        };
        self.text(
            hint,
            0,
            210.,
            573.,
            if pages > 1 { 414. } else { 605. },
            t.muted,
        );
        if pages > 1 {
            if page > 0 {
                self.link(PREVIOUS, "上一页", 630., 573., 62.)
            }
            self.text(
                &format!("{} / {}", page + 1, pages),
                4,
                694.,
                573.,
                58.,
                t.text,
            );
            if page + 1 < pages {
                self.link(NEXT, "下一页", 755., 573., 62.)
            }
        }
    }

    fn about(&mut self, state: &State) {
        let t = self.theme;
        self.card(84., 170.);
        self.text(crate::channel::PRODUCT, 2, 234., 117., 104., t.text);
        self.text(
            crate::channel::VERSION_LABEL,
            0,
            if crate::channel::STABLE { 277. } else { 334. },
            119.,
            320.,
            t.muted,
        );
        self.text(
            "Windows 桌面截图、标注与贴图工具",
            6,
            235.,
            150.,
            530.,
            t.text,
        );
        self.fill(GITHUB_X, GITHUB_Y, 40., 40., 10., t.hover);
        unsafe {
            self.brush.SetColor(&rgb(t.tone(0x1f2328, 0xf0f6fc)));
            self.target.FillGeometry(&self.github, &self.brush, None);
        }
        self.button(
            REPOSITORY,
            "在 GitHub 上查看 ST 源码",
            GITHUB_X,
            GITHUB_Y,
            40.,
            40.,
        );
        self.line(183.);

        if !crate::channel::STABLE {
            let note = if crate::channel::DEV {
                "开发版不检查正式版更新。请从源码重新构建。"
            } else {
                "测试版更新渠道尚未开放。请使用新的测试包更新。"
            };
            self.text(note, 0, 235., 218., 550., t.muted);
        } else {
            self.update_controls(state);
        }
        self.text("本地数据", 6, 209., 291., 400., t.muted);
        self.local_data();
    }

    fn update_controls(&mut self, state: &State) {
        let t = self.theme;
        let status = state.update.borrow();
        let checking = state.update_pending.borrow().is_some();
        let downloading = matches!(*status, updates::Status::Downloading(_));
        let action = if checking {
            None
        } else if status.can_install(state.elevated) {
            Some(if matches!(*status, updates::Status::Ready(_)) {
                "重启更新"
            } else {
                "立即更新"
            })
        } else {
            status.action().map(|a| a.0)
        };
        let (message, color) = if checking && !downloading {
            ("正在检查更新…".to_string(), t.muted)
        } else {
            let color = match &*status {
                updates::Status::Current => t.tone(0x168865, 0x64d8b9),
                updates::Status::Available { .. } => t.accent,
                updates::Status::Failed(_) => t.tone(0x995500, 0xf6c576),
                _ => t.muted,
            };
            let message = if state.elevated
                && matches!(
                    *status,
                    updates::Status::Available {
                        signed_size: Some(_),
                        ..
                    }
                ) {
                format!("{}，切回普通权限可自动更新", status.message())
            } else {
                status.message()
            };
            (message, color)
        };
        self.text(
            &message,
            0,
            235.,
            218.,
            if action.is_some() { 330. } else { 444. },
            color,
        );
        if checking {
            self.fill(688., 203., 105., 30., 7., t.hover);
            self.text(
                if downloading {
                    "下载中…"
                } else {
                    "检查中…"
                },
                4,
                688.,
                218.,
                105.,
                t.muted,
            );
        } else if let Some(label) = action {
            self.link(CHECK_APP, "重新检查", 582., 218., 96.);
            self.fill(688., 203., 105., 30., 7., PRIMARY);
            self.text(label, 4, 688., 218., 105., WHITE);
            self.button(DOWNLOAD_APP, label, 688., 203., 105., 30.);
        } else {
            self.link(
                CHECK_APP,
                if matches!(*status, updates::Status::Failed(_)) {
                    "重试"
                } else {
                    "检查更新"
                },
                688.,
                218.,
                105.,
            );
        }
    }

    fn local_data(&mut self) {
        let t = self.theme;
        self.card(316., 214.);
        for (i, (name, path)) in [
            ("配置文件", crate::settings::settings_path()),
            ("截图历史", crate::history::History::directory()),
            ("贴图备份", crate::pin::backup_dir()),
            ("剪贴板历史", crate::clipboard_history::History::directory()),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 345. + 52. * i as f32;
            if i != 0 {
                self.line(y - 26.);
            }
            self.text(name, 6, 232., y, 110., t.text);
            let path = path
                .as_ref()
                .map(|p| p.to_string_lossy())
                .unwrap_or_else(|_| "无法定位路径".into());
            self.text(&path, PATH_STYLE, 350., y, 446., t.muted);
        }
    }

    fn panel(&mut self, state: &State, rows: &[&Entry], empty: bool) {
        let t = self.theme;
        let page = state.page.get();
        let s = state.settings.borrow();
        unsafe {
            self.target.Clear(Some(&rgb(t.tone(0xf5f7fb, 0x191b20))));
        }
        self.fill(0., 0., 178., 600., 0., t.bg);
        self.fill(177., 0., 1., 600., 0., t.line);
        self.text("ST", 2, 78., 42., 86., t.text);
        if !crate::channel::STABLE {
            let (label, bg, ink) = if crate::channel::DEV {
                (
                    "DEV",
                    t.tone(0xefe7ff, 0x39295b),
                    t.tone(0x6827bb, 0xd8b8ff),
                )
            } else {
                (
                    "BETA",
                    t.tone(0xffebd5, 0x53331e),
                    t.tone(0xa73d00, 0xffc48c),
                )
            };
            self.fill(115., 32., 48., 20., 6., bg);
            self.text(label, 4, 115., 42., 48., ink);
        }
        self.text("截图工具", 0, 79., 66., 91., t.muted);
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
                self.fill(13., y - 21., 151., 42., 9., t.tint);
                self.fill(13., y - 10., 3., 20., 1.5, t.accent);
            }
            self.text(
                glyph,
                5,
                26.,
                y,
                28.,
                if selected { t.accent } else { t.muted },
            );
            self.text(
                name,
                if selected { 1 } else { 6 },
                64.,
                y,
                98.,
                if selected {
                    t.accent
                } else {
                    t.tone(0x38445b, 0xd2d8e6)
                },
            );
            self.button(NAV + i, name, 13., y - 21., 151., 42.);
        }
        self.fill(21., 513., 135., 1., 0., t.tone(0xeaeef5, 0x353943));
        self.text(nav[page as usize].1, 2, 208., 44., 280., t.text);
        if let Some(message) = state
            .feedback
            .borrow()
            .as_ref()
            .filter(|_| page != Page::Extensions && page != Page::About)
        {
            self.text(&format!("未保存 · {message}"), 0, 355., 44., 463., t.danger);
        } else if !matches!(page, Page::About | Page::Extensions) {
            self.text("\u{e73e}", 5, 704., 44., 24., t.tone(0x168865, 0x64d8b9));
            self.text("更改自动保存", 0, 734., 44., 89., t.muted);
        }
        match page {
            Page::General => self.general(&s, state),
            Page::Keys => self.keys(&s, state.recording.get()),
            Page::History => self.history(&s, state.usage.get()),
            Page::Extensions => self.extensions(state, rows, empty),
            Page::About => self.about(state),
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
            let brush = target.CreateSolidColorBrush(&rgb(0), None)?;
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
            let path_format = format(13., false, false, false)?;
            path_format.SetWordWrapping(DWRITE_WORD_WRAPPING_CHARACTER)?;
            let ellipsis = write.CreateEllipsisTrimmingSign(&path_format)?;
            path_format.SetTrimming(
                &DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: u32::from('\\'),
                    delimiterCount: 1,
                },
                &ellipsis,
            )?;
            let formats = [
                format(13., false, false, false)?,
                format(15., true, false, false)?,
                format(22., true, false, false)?,
                format(13., true, true, false)?,
                format(12., false, true, false)?,
                format(18., false, true, true)?,
                format(15., false, false, false)?,
                path_format,
            ];
            Ok(Self {
                theme: Theme::new(true),
                icon,
                github: github_mark(&factory)?,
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
            self.theme = state.theme.get();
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
