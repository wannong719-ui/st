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
use windows_numerics::Matrix3x2;

const WHITE: u32 = 0xffffff;
const PRIMARY: u32 = 0x4157e5;
pub(super) const FOCUS: u32 = 0x7489ee;
const PATH_STYLE: usize = 7;
const VERSION: usize = 8;
const DESCRIPTION: usize = 9;
const NAME: usize = 10;
const END_X: f32 = 776.;
const RIGHT_ACTION_X: f32 = 720.;
const ACTION_SPACING: f32 = 39.;

fn rgb(hex: u32) -> D2D1_COLOR_F {
    color((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

type Button = (usize, RECT, String);

const GITHUB_X: f32 = 753.;
const GITHUB_Y: f32 = 114.;

type Curve = [[f32; 2]; 4];

fn geometry(factory: &ID2D1Factory, figures: &[(bool, &[Curve])]) -> Result<ID2D1PathGeometry> {
    let point = |[x, y]: [f32; 2]| windows_numerics::Vector2 { X: x, Y: y };
    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        for &(closed, curves) in figures {
            sink.BeginFigure(point(curves[0][0]), D2D1_FIGURE_BEGIN_FILLED);
            for &[_, a, b, end] in curves {
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: point(a),
                    point2: point(b),
                    point3: point(end),
                });
            }
            sink.EndFigure(if closed {
                D2D1_FIGURE_END_CLOSED
            } else {
                D2D1_FIGURE_END_OPEN
            });
        }
        sink.Close()?;
        Ok(path)
    }
}

enum Action {
    Download,
    Settings,
    Pin(bool),
    More(bool),
}

struct ReleaseNotes {
    version: &'static str,
    top: f32,
    items: Vec<(IDWriteTextLayout, f32)>,
}

struct EngineRow {
    description: Option<IDWriteTextLayout>,
    height: f32,
}

pub(super) struct Canvas {
    theme: Theme,
    icon: HICON,
    github: ID2D1PathGeometry,
    gear: ID2D1PathGeometry,
    download: ID2D1PathGeometry,
    pin: ID2D1PathGeometry,
    textpick: ID2D1PathGeometry,
    write: IDWriteFactory,
    hovered: Option<usize>,
    pub(super) tips: Vec<Tip>,
    target: ID2D1DCRenderTarget,
    drag_list: Option<ID2D1BitmapBrush>,
    notes: Option<(Vec<ReleaseNotes>, f32)>,
    brush: ID2D1SolidColorBrush,
    formats: [IDWriteTextFormat; 12],
    scale: f32,
    controls: Vec<Button>,
}

impl Canvas {
    pub(super) fn focus_ring(&self, dc: HDC, r: RECT) {
        let px = |dip: f32| (dip * self.scale).round().max(1.) as i32;
        let inset = px(1.);
        let diameter = px(14.);
        if crate::popup::rounded::paint(dc, r, px(8.), FOCUS, px(2.)).is_ok() {
            return;
        }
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

    fn vector(
        &self,
        path: &ID2D1PathGeometry,
        x: f32,
        y: f32,
        color: u32,
        fill: bool,
        stroke: bool,
    ) {
        unsafe {
            self.target.SetTransform(&Matrix3x2::translation(x, y));
            self.brush.SetColor(&rgb(color));
            if fill {
                self.target.FillGeometry(path, &self.brush, None);
            }
            if stroke {
                self.target.DrawGeometry(path, &self.brush, 1.5, None);
            }
            self.target.SetTransform(&Matrix3x2::identity());
        }
    }

    fn action(&mut self, id: usize, name: &str, x: f32, y: f32, action: Action, enabled: bool) {
        let t = self.theme;
        let label = match action {
            Action::Download => "下载安装",
            Action::Settings => "设置",
            Action::Pin(false) => "固定到截图工具栏",
            Action::Pin(true) => "取消固定到截图工具栏",
            Action::More(false) => "更多操作",
            Action::More(true) => "更多操作，有可用更新",
        };
        let hover = enabled && self.hovered == Some(id);
        if hover {
            self.fill(x - 16., y - 16., 32., 32., 8., t.tint);
        }
        let color = if !enabled {
            t.tone(0xb3bfd2, 0x606d86)
        } else if hover || matches!(action, Action::Pin(true) | Action::Download) {
            t.accent
        } else {
            t.muted
        };
        match action {
            Action::Download => self.vector(&self.download, x - 10., y - 10., color, false, true),
            Action::Settings => self.vector(&self.gear, x - 10., y - 10., color, false, true),
            Action::Pin(pinned) => self.vector(&self.pin, x - 10., y - 10., color, pinned, true),
            Action::More(update) => {
                for dx in [-6., 0., 6.] {
                    self.fill(x + dx - 1.7, y - 1.7, 3.4, 3.4, 1.7, color);
                }
                if update {
                    self.fill(x + 6., y - 10., 6., 6., 3., t.accent);
                }
            }
        }
        if !enabled {
            return;
        }
        let label = format!("{name}，{label}");
        self.button(id, &label, x - 16., y - 16., 32., 32.);
        self.tips.push(Tip::button(id, &label));
    }

    fn width(&self, text: &str, style: usize) -> f32 {
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            let text: Vec<_> = text.encode_utf16().collect();
            if let Ok(layout) = self
                .write
                .CreateTextLayout(&text, &self.formats[style], 4096., 32.)
            {
                let _ = layout.GetMetrics(&mut metrics);
            }
        }
        metrics.width.ceil()
    }

    fn extension_icon(
        &self,
        plugin: Option<(&str, crate::plugins::Icon)>,
        builtin: usize,
        disabled: bool,
        x: f32,
        y: f32,
        size: f32,
    ) {
        let t = self.theme;
        // Native Segoe MDL2 Assets glyphs keep icon rendering independent of image decoders.
        use crate::plugins::Icon;
        if let Some((id @ ("st.recording" | "st.scroll"), _)) = plugin {
            self.fill(
                x,
                y - size / 2.,
                size,
                size,
                size * 0.23,
                if disabled { t.hover } else { 0x3048de },
            );
            unsafe {
                self.brush
                    .SetColor(&rgb(if disabled { t.muted } else { WHITE }));
            }
            let center = windows_numerics::Vector2 {
                X: x + size / 2.,
                Y: y,
            };
            let icon = crate::toolbar::Icon::new(&self.target, &self.brush, center, size / 21.);
            let accent = rgb(if disabled { t.muted } else { 0x68ffe0 });
            if id == "st.scroll" {
                icon.scroll(accent);
            } else {
                icon.recording(accent);
            }
            return;
        }
        let icon = match plugin.map(|(_, icon)| icon) {
            Some(Icon::Translate) => 3,
            Some(Icon::Textpick) => 8,
            Some(Icon::Ocr) => 0,
            Some(Icon::Extension) => 9,
            Some(Icon::Qrcode) => 7,
            None => builtin,
        };
        let (glyph, tint, fg) = match icon {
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
            9 => (
                "\u{e74c}",
                t.tone(0xe5f4ff, 0x1b3c55),
                t.tone(0x197cc4, 0x88ceff),
            ),
            8 => ("", t.tone(0xe0f7f3, 0x183f3c), t.tone(0x008678, 0x67ddca)),
            _ => (
                "\u{ed14}",
                t.tone(0xf1ecfc, 0x3c2d50),
                t.tone(0x7644b5, 0xc8a4ff),
            ),
        };

        let fg = if disabled { t.muted } else { fg };
        self.fill(
            x,
            y - size / 2.,
            size,
            size,
            10.,
            if disabled { t.hover } else { tint },
        );
        if icon == 8 {
            self.vector(
                &self.textpick,
                x + size / 2. - 10.,
                y - 10.,
                fg,
                true,
                false,
            );
        } else {
            self.text(glyph, 5, x, y, size, fg);
        }
    }

    fn name_with_meta(&self, name: &str, meta: &str, x: f32, y: f32, width: f32) {
        let meta_width = self.width(meta, VERSION).min(110.);
        let name_width = self.width(name, NAME).min(width - meta_width - 8.);
        self.text(name, NAME, x, y, name_width, self.theme.text);
        self.text(
            meta,
            VERSION,
            x + name_width + 8.,
            y + 1.,
            meta_width,
            self.theme.muted,
        );
    }

    fn description_tip(&mut self, index: usize, description: &str, area: [f32; 4]) {
        let px = |v: f32| (v * self.scale).round() as i32;
        let [left, top, right, bottom] = area.map(px);
        self.tips.push(Tip::description(
            index,
            RECT {
                left,
                top,
                right,
                bottom,
            },
            description,
        ));
    }

    fn package_action(&mut self, id: usize, p: &crate::plugins::Row, y: f32, enabled: bool) -> f32 {
        if !p.update {
            self.action(id, &p.name, END_X, y, Action::Download, enabled);
            return END_X - 16.;
        }
        let x = END_X - 40.;
        if enabled {
            self.fill(x, y - 15., 60., 30., 7., self.theme.tint);
            self.button(id, &format!("更新 {}", p.name), x, y - 15., 60., 30.);
        }
        self.text(
            "更新",
            4,
            x,
            y,
            60.,
            if enabled {
                self.theme.accent
            } else {
                self.theme.muted
            },
        );
        x
    }

    fn plugin_title(&mut self, p: &crate::plugins::Row, y: f32, index: usize, first_action: f32) {
        let width = first_action - 288. - 12.;
        let local = p.local.is_some() || crate::plugins::development();
        let meta = format!("v{}", p.version);
        let available = if local { width - 50. } else { width };
        self.name_with_meta(&p.name, &meta, 288., y - 10., available);
        if local {
            let end = (self.width(&p.name, NAME) + self.width(&meta, VERSION).min(110.) + 8.)
                .min(available);
            let x = 288. + end + 8.;
            self.fill(x, y - 20., 40., 20., 5., self.theme.tint);
            self.text("本地", 4, x, y - 10., 40., self.theme.accent);
        }
        self.text(
            &p.description,
            DESCRIPTION,
            288.,
            y + 11.,
            width,
            self.theme.muted,
        );
        if self.width(&p.description, DESCRIPTION) > width {
            self.description_tip(index, &p.description, [288., y, 288. + width, y + 24.]);
        }
    }

    fn row(&mut self, item: &Entry, y: f32, index: usize, activity: Option<&PluginActivity>) {
        let t = self.theme;
        if !item
            .plugin
            .as_ref()
            .and_then(|p| p.local.as_ref()?.icon.as_ref())
            .is_some_and(|icon| {
                crate::toolbar::custom_icon(
                    &self.target,
                    icon,
                    257.,
                    y,
                    32.,
                    if item.active { 1. } else { 0.62 },
                )
            })
        {
            self.extension_icon(
                item.plugin
                    .as_ref()
                    .map(|p| (p.id.as_str(), p.profile.icon)),
                item.id,
                item.installed && !item.active,
                239.,
                y,
                36.,
            );
        }
        if let Some(p) = &item.plugin {
            let base = PLUGIN + index * 3;
            let progress = activity.and_then(|task| task.label_for(&p.id));
            let first_action = if progress.is_some() {
                705.
            } else if !p.installed {
                self.package_action(base, p, y, activity.is_none())
            } else {
                // Pack visible actions from the switch leftwards. Use the same
                // positions for drawing, native hit targets and text clipping.
                let actions = [
                    (!crate::plugins::development() || p.tool.enabled).then_some((
                        base,
                        Action::More(p.update),
                        activity.is_none(),
                    )),
                    (p.tool.enabled && item.pinnable).then_some((
                        base + 1,
                        Action::Pin(p.tool.pinned),
                        true,
                    )),
                    p.configurable.then_some((
                        CONFIGURE + index,
                        Action::Settings,
                        activity.is_none(),
                    )),
                ];
                let mut left = 750.;
                for (slot, (id, action, enabled)) in actions.into_iter().flatten().enumerate() {
                    let x = RIGHT_ACTION_X - slot as f32 * ACTION_SPACING;
                    self.action(id, &p.name, x, y, action, enabled);
                    left = x - 16.;
                }
                left
            };
            self.plugin_title(p, y, index, first_action);
            if let Some(label) = progress {
                self.fill(705., y - 15., 93., 30., 7., t.tint);
                self.text(label, 3, 705., y, 93., t.accent);
                return;
            }
            if p.installed {
                self.switch(base + 2, &p.name, y, p.tool.enabled);
            }
            return;
        }
        self.text(item.label, 1, 288., y - 10., 140., t.text);
        if !item.shortcut.is_empty() {
            let x = if item.id == 4 { 376. } else { 366. };
            let width = if item.shortcut.len() > 6 { 92. } else { 52. };
            self.fill(x, y - 20., width, 20., 5., t.hover);
            self.text(item.shortcut, 4, x, y - 10., width, t.muted);
        }
        self.text(item.description, 0, 288., y + 11., 334., t.muted);
        if item.active && item.pinnable {
            self.action(
                PIN + item.id,
                item.label,
                RIGHT_ACTION_X,
                y,
                Action::Pin(item.pinned),
                true,
            );
        }
        if item.id == 0 {
            let x = if item.active {
                RIGHT_ACTION_X - ACTION_SPACING
            } else {
                RIGHT_ACTION_X
            };
            self.action(OCR_SETTINGS, item.label, x, y, Action::Settings, true);
        }
        self.switch(TOGGLE + item.id, item.label, y, item.active);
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
        self.switch_at(id, label, 756., y, on);
    }

    fn switch_at(&mut self, id: usize, label: &str, x: f32, y: f32, on: bool) {
        let t = self.theme;
        self.fill(
            x,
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
        self.fill(x + if on { 21. } else { 3. }, y - 8., 16., 16., 8., WHITE);
        self.button(
            id,
            &format!("{}{}", if on { "关闭" } else { "开启" }, label),
            x - 6.,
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
            if elevated && state.plugin_access_error.is_none() {
                "外部插件以普通权限运行，更新时会自动切回普通权限"
            } else if elevated {
                "外部插件已停用，请在扩展管理中查看原因"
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
        self.card(117., 240.);
        for y in [177., 237., 297.] {
            self.line(y);
        }
        for (i, (title, detail, value)) in [
            ("截图", "框选屏幕区域并标注", &s.capture_hotkey),
            ("贴图", "将剪贴板图片置顶显示", &s.pin_hotkey),
            ("截图历史", "查看和管理最近的截图", &s.history_hotkey),
            ("划词翻译", "设置默认翻译扩展后生效", &s.selection_hotkey),
        ]
        .iter()
        .enumerate()
        {
            let y = 147. + 60. * i as f32;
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
            377.,
            608.,
            t.muted,
        );
        self.text("扩展快捷键", 6, 209., 409., 300., t.muted);
        self.link(EXTENSION_KEYS, "管理扩展快捷键", 688., 403., 130.);
        self.card(423., 120.);
        self.line(483.);
        for (i, (title, detail, key, on)) in [
            (
                "文字识别",
                "在截图选区内识别文字",
                "F7",
                s.extensions.ocr.enabled,
            ),
            (
                "剪贴板历史",
                "打开本机剪贴板历史",
                crate::channel::ID.clipboard,
                s.clipboard_history,
            ),
        ]
        .iter()
        .enumerate()
        {
            let y = 453. + 60. * i as f32;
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
            "全局快捷键用于框选或处理选中文字，截图内快捷键只在截图时生效。",
            0,
            210.,
            565.,
            608.,
            t.muted,
        );
    }

    fn paragraph(&self, text: &str, width: f32, spacing: f32) -> Result<(IDWriteTextLayout, f32)> {
        let text: Vec<_> = text.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            let layout = self
                .write
                .CreateTextLayout(&text, &self.formats[0], width, 160.)?;
            layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            layout.SetLineSpacing(
                DWRITE_LINE_SPACING_METHOD_UNIFORM,
                spacing,
                spacing / 2. + 5.,
            )?;
            layout.GetMetrics(&mut metrics)?;
            Ok((layout, metrics.height.ceil()))
        }
    }

    fn engine_row(&self, description: &str) -> Result<EngineRow> {
        if description.trim().is_empty() {
            return Ok(EngineRow {
                description: None,
                height: 54.,
            });
        }
        // Keep text clear of the action buttons, even during a download.
        let (text, height) = self.paragraph(description, 460., 20.)?;
        Ok(EngineRow {
            description: Some(text),
            height: 44. + height,
        })
    }

    fn engine_title(
        &self,
        row: &EngineRow,
        name: &str,
        meta: &str,
        top: f32,
        icon: Option<&Vec<u8>>,
    ) {
        let y = if row.description.is_some() {
            top + 21.
        } else {
            top + row.height / 2.
        };
        let offset = if icon.is_some_and(|pixels| {
            crate::toolbar::custom_icon(&self.target, pixels, 241., y, 20., 1.)
        }) {
            28.
        } else {
            0.
        };
        self.name_with_meta(name, meta, 230. + offset, y, 460. - offset);
        if let Some(layout) = &row.description {
            self.draw_paragraph(layout, 230., top + 33., self.theme.muted);
        }
    }

    fn draw_paragraph(&self, layout: &IDWriteTextLayout, x: f32, y: f32, tone: u32) {
        unsafe {
            self.brush.SetColor(&rgb(tone));
            self.target.DrawTextLayout(
                windows_numerics::Vector2 { X: x, Y: y },
                layout,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    fn ocr(&mut self, s: &Settings, state: &State) -> Result<()> {
        let t = self.theme;
        self.text(
            "OCR 在本机离线运行，可提取截图和图片中的文字，不会上传图片。",
            0,
            209.,
            84.,
            608.,
            t.text,
        );
        self.text(
            "截图取词、文字识别（F7）和图片翻译共用所选引擎。",
            0,
            209.,
            107.,
            608.,
            t.muted,
        );
        self.text("默认识别引擎", 6, 209., 150., 320., t.muted);
        let engines = state.engines.borrow();
        const TOP: f32 = 172.;
        // Reserve the lower area for the retry switch, privacy note and pager.
        const LIST_BOTTOM: f32 = 450.;
        let windows = self.engine_row("支持的语言取决于已安装的 Windows 语言包")?;
        let layouts = engines
            .iter()
            .map(|p| self.engine_row(&p.description))
            .collect::<Result<Vec<_>>>()?;
        let mut starts = vec![0];
        let mut first = 0;
        let mut used = 0.;
        for (i, row) in layouts.iter().enumerate() {
            if used > 0.
                && (used + row.height > LIST_BOTTOM - TOP - windows.height
                    || i - first >= ENGINES_PER_PAGE)
            {
                first = i;
                starts.push(i);
                used = 0.;
            }
            used += row.height;
        }
        let pages = starts.len();
        if let Some(index) = state.focus_engine.take() {
            state
                .plugin_page
                .set(starts.partition_point(|&i| i <= index).saturating_sub(1));
        }
        let page = state.plugin_page.get().min(pages - 1);
        state.plugin_page.set(page);
        let range = starts[page]..starts.get(page + 1).copied().unwrap_or(engines.len());
        let rows = &engines[range.clone()];
        let layouts = &layouts[range];
        state
            .plugin_rows
            .replace(rows.iter().cloned().map(Some).collect());
        let active = state.active_engine(s);
        if active
            && pages > 1
            && let Some(p) = engines
                .iter()
                .find(|p| Some(p.id.as_str()) == s.ocr_engine.id())
        {
            self.text(
                &format!("当前使用 {}", p.name),
                DESCRIPTION,
                343.,
                150.,
                450.,
                t.muted,
            );
        }
        let bottom = TOP + windows.height + layouts.iter().map(|r| r.height).sum::<f32>();
        self.card(TOP, bottom - TOP);
        self.engine_title(&windows, "Windows OCR", "系统内置", TOP, None);
        self.ocr_radio(
            OCR_WINDOWS,
            "Windows OCR",
            TOP + windows.height / 2.,
            !active,
        );
        let mut top = TOP + windows.height;
        let activity = state.plugin_activity.borrow();
        for (i, (p, row)) in rows.iter().zip(layouts).enumerate() {
            self.line(top);
            self.engine_title(
                row,
                &p.name,
                &format!(
                    "v{}{}",
                    p.version,
                    if p.local.is_some() { " · 本地" } else { "" }
                ),
                top,
                p.local.as_ref().and_then(|i| i.icon.as_deref()),
            );
            let y = top + row.height / 2.;
            top += row.height;
            let more_x = END_X - ACTION_SPACING;
            let progress = activity.as_ref().and_then(|task| task.label_for(&p.id));
            let action = PLUGIN + 3 * i;
            if let Some(label) = progress {
                self.fill(705., y - 15., 93., 30., 7., t.tint);
                self.text(label, 3, 705., y, 93., t.accent);
            } else if p.installed {
                if !crate::plugins::development() {
                    self.action(
                        action,
                        &p.name,
                        more_x,
                        y,
                        Action::More(p.update),
                        activity.is_none(),
                    );
                }
                self.ocr_radio(
                    OCR_ENGINE + i,
                    &p.name,
                    y,
                    active && s.ocr_engine.id() == Some(&p.id),
                );
            } else {
                self.package_action(action, p, y, activity.is_none());
            }
        }
        let note_y = if active {
            self.card(bottom + 14., 67.);
            let y = bottom + 47.;
            let label = "使用 Windows OCR 重试";
            self.label(label, "识别出错或未找到文字时，自动用系统引擎重试", y);
            self.switch(OCR_FALLBACK, label, y, s.ocr_fallback);
            bottom + 101.
        } else {
            bottom + 26.
        };
        self.text(
            "识别引擎会收到截图。使用翻译时，翻译扩展会收到识别出的文字。",
            0,
            210.,
            note_y,
            608.,
            t.muted,
        );
        let status = state.plugin_status.borrow();
        self.plugin_footer(state.plugin_access_error.unwrap_or(&status), page, pages);
        Ok(())
    }

    fn ocr_radio(&mut self, id: usize, title: &str, y: f32, selected: bool) {
        let t = self.theme;
        self.fill(
            END_X - 10.,
            y - 10.,
            20.,
            20.,
            10.,
            if selected { t.accent } else { t.muted },
        );
        let r = if selected { 5. } else { 8.5 };
        self.fill(END_X - r, y - r, 2. * r, 2. * r, r, t.bg);
        self.button(
            id,
            &format!("{title}{}", if selected { "，已选中" } else { "" }),
            END_X - 22.,
            y - 22.,
            44.,
            44.,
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

    fn choice_buttons(&mut self, e: &Editor, index: usize, left: f32, y: f32, row: f32) {
        let t = self.theme;
        let field = &e.schema.fields[index];
        let selected = &e.values[&field.key];
        let dots = matches!(field.display, ChoiceDisplay::Dots(_));
        let width = 796. - left;
        let columns = field.choices.len().div_ceil(field.rows());
        let gap = if dots { 6. } else { 2. };
        let inset = if dots { 0. } else { 3. };
        let cell = (width - inset * 2. + gap) / columns as f32;
        let height = if dots { 34. } else { 28. };
        if !dots {
            self.fill(left, y - 17., width, 34., 8., t.tone(0xf0f3f9, 0x181b21));
        }
        for (j, label) in field.choices.iter().enumerate() {
            let id = choice_id(index, j);
            let active = label == selected;
            let hovered = self.hovered == Some(id);
            let tail = field.choices.len() - columns;
            let cell = if j >= columns && tail < columns {
                (width + gap) / tail as f32
            } else {
                cell
            };
            let w = cell - gap;
            let x = left + inset + (j % columns) as f32 * cell;
            let y = y + (j / columns) as f32 * row;
            let top = y - height / 2.;
            let ink = if active || hovered { t.accent } else { t.text };
            if dots {
                self.fill(
                    x,
                    top,
                    w,
                    height,
                    7.,
                    if active || hovered { t.accent } else { t.line },
                );
                self.fill(
                    x + 1.,
                    top + 1.,
                    w - 2.,
                    height - 2.,
                    6.,
                    if active {
                        t.tint
                    } else if hovered {
                        t.hover
                    } else {
                        t.bg
                    },
                );
            } else if active || hovered {
                self.fill(
                    x,
                    top,
                    w,
                    height,
                    6.,
                    if active { t.tone(WHITE, t.tint) } else { t.bg },
                );
            }
            match &field.display {
                ChoiceDisplay::Dots(icons) => {
                    let icon_x = x + (w - 28. - self.width(label, 4)) * 0.5;
                    let color = if active || hovered { t.accent } else { t.muted };
                    self.fill(
                        icon_x,
                        y - 8.,
                        21.,
                        16.,
                        3.,
                        if active {
                            t.accent
                        } else {
                            t.tone(0xc0c9db, 0x596477)
                        },
                    );
                    self.fill(
                        icon_x + 1.,
                        y - 7.,
                        19.,
                        14.,
                        2.,
                        if active { t.tint } else { t.bg },
                    );
                    for dot in &icons[j] {
                        self.fill(
                            icon_x + 2.5 + f32::from(dot % 5) * 3.4,
                            y - 5.25 + f32::from(dot / 5) * 4.,
                            2.5,
                            2.5,
                            1.25,
                            color,
                        );
                    }
                    self.text(label, 0, icon_x + 28., y, w - (icon_x - x) - 28., ink);
                }
                ChoiceDisplay::Colors(colors) => {
                    let center = x + (w - 20. - self.width(label, 4)) * 0.5 + 6.;
                    self.fill(
                        center - 7.,
                        y - 7.,
                        14.,
                        14.,
                        7.,
                        t.tone(0xc6cfdd, 0x697586),
                    );
                    self.fill(
                        center - 6.,
                        y - 6.,
                        12.,
                        12.,
                        6.,
                        u32::from_str_radix(&colors[j], 16).unwrap(),
                    );
                    self.text(label, 0, center + 13., y, w - (center - x) - 13., ink);
                }
                _ => self.text(label, if active { 3 } else { 4 }, x, y, w, ink),
            }
            let status = if active { "，已选中" } else { "" };
            self.button(
                id,
                &format!("{}，{label}{status}", field.label),
                x,
                top,
                w,
                height,
            );
        }
    }

    fn subpage_title(&mut self, title: &str, back: &str) {
        self.text("\u{e72b}", 5, 204., 44., 32., self.theme.accent);
        self.button(BACK, back, 201., 24., 40., 40.);
        self.text(title, 2, 249., 44., 400., self.theme.text);
    }

    fn plugin_editor(&mut self, state: &State, e: &Editor) {
        let t = self.theme;
        self.subpage_title(&format!("{}设置", e.name), "返回扩展管理");
        self.text("\u{e72e}", 5, 678., 44., 24., t.muted);
        self.text("本机加密保存", 0, 707., 44., 110., t.muted);
        self.standard_fields(state, e);
        self.editor_actions(state, e);
    }

    fn editor_input(&mut self, state: &State, e: &Editor, i: usize, x: f32, y: f32) {
        let f = &e.schema.fields[i];
        let t = self.theme;
        let w = if f.fetch || f.kind == Kind::Secret {
            689. - x
        } else {
            796. - x
        };
        let editable = !f.choices.is_empty();
        let text_width = w - if editable { 58. } else { 24. };
        self.fill(x, y - 17., w, 34., 7., t.line);
        self.fill(x + 1., y - 16., w - 2., 32., 6., t.bg);
        // The capture of the backing surface does not include native edits.
        let sample = if cfg!(test) && f.kind == Kind::Text {
            control_text(state.control(INPUT + i))
        } else {
            String::new()
        };
        if sample.is_empty() {
            self.text(&f.hint, 0, x + 12., y, text_width, t.muted);
        } else {
            self.text(&sample, 0, x + 12., y, text_width, t.text);
        }
        self.button(INPUT + i, &f.label, x + 12., y - 10., text_width, 21.);
        if editable {
            self.text("\u{e70d}", 5, 760., y, 28., t.muted);
            self.button(
                FIELD + i,
                &format!("选择{}", f.label),
                754.,
                y - 17.,
                42.,
                34.,
            );
        }
    }

    fn standard_fields(&mut self, state: &State, e: &Editor) {
        let t = self.theme;
        let fields: Vec<_> = e
            .schema
            .fields
            .iter()
            .enumerate()
            .filter(|(i, f)| {
                e.schema.visible(*i, &e.values)
                    && !(matches!(f.display, ChoiceDisplay::Inline)
                        && *i > 0
                        && matches!(e.schema.fields[*i - 1].display, ChoiceDisplay::Inline))
            })
            .collect();
        let all = &e.schema.fields;
        let headings = all.iter().filter(|f| !f.section.is_empty()).count();
        let split = all.iter().skip(1).any(|f| !f.section.is_empty());
        // Even the densest form needs at least 34 px per native edit.
        let (mut top, section, gap) = if e.schema.rows() == 10 && split {
            (64., 22., 6.)
        } else {
            (72., 26., 10.)
        };
        let overhead = headings as f32 * section + if split { 24. + gap } else { 12. };
        let row = ((492. - top - overhead) / e.schema.rows() as f32)
            .min(44.)
            .floor();
        let left = if all
            .iter()
            .any(|f| !matches!(f.display, ChoiceDisplay::Menu))
            && all
                .iter()
                .all(|f| matches!(f.display, ChoiceDisplay::Inline) || f.label.chars().count() <= 7)
        {
            326.
        } else {
            361.
        };
        for (pos, &(i, f)) in fields.iter().enumerate() {
            if pos == 0 || !f.section.is_empty() {
                if pos != 0 {
                    top += 6. + gap;
                }
                if !f.section.is_empty() {
                    self.text(&f.section, 1, 210., top + 10., 580., t.muted);
                    top += section;
                }
                let count = f.rows()
                    + fields[pos + 1..]
                        .iter()
                        .take_while(|(_, f)| f.section.is_empty())
                        .map(|(_, f)| f.rows())
                        .sum::<usize>();
                self.card(top, count as f32 * row + 12.);
                top += 6.;
            }
            let y = top + row / 2.;
            if matches!(f.display, ChoiceDisplay::Inline) {
                let group = all[i..]
                    .iter()
                    .take_while(|field| matches!(field.display, ChoiceDisplay::Inline))
                    .count();
                let width = 582. / group as f32;
                for (j, field) in all[i..i + group].iter().enumerate() {
                    let x = 230. + width * j as f32;
                    self.text(&field.label, 6, x, y, width - 55., t.text);
                    self.switch_at(
                        FIELD + i + j,
                        &field.label,
                        x + width - if j + 1 == group { 56. } else { 80. },
                        y,
                        e.values[&field.key] == "true",
                    );
                }
                top += row;
                continue;
            }
            self.text(&f.label, 6, 230., y, left - 232., t.text);
            if !matches!(f.display, ChoiceDisplay::Menu) {
                self.choice_buttons(e, i, left, y, row);
            } else if f.kind == Kind::Toggle {
                self.switch(FIELD + i, &f.label, y, e.values[&f.key] == "true");
            } else if f.kind == Kind::Choice {
                let width = 796. - left;
                self.fill(left, y - 17., width, 34., 7., t.line);
                self.fill(left + 1., y - 16., width - 2., 32., 6., t.bg);
                let value = &e.values[&f.key];
                self.text(value, 0, left + 13., y, width - 50., t.text);
                self.text("\u{e70d}", 5, 760., y, 28., t.muted);
                self.button(
                    FIELD + i,
                    &format!("{} {}", f.label, value),
                    left,
                    y - 17.,
                    width,
                    34.,
                );
            } else {
                self.editor_input(state, e, i, left, y);
                if f.kind == Kind::Secret {
                    self.link(
                        FIELD + i,
                        if e.revealed == Some(i) {
                            "隐藏"
                        } else {
                            "显示"
                        },
                        700.,
                        y,
                        96.,
                    );
                } else if f.fetch {
                    self.link(FIELD + i, &format!("获取{}", f.label), 700., y, 96.);
                }
            }
            top += row * f.rows() as f32;
        }
    }

    fn editor_actions(&mut self, state: &State, e: &Editor) {
        let t = self.theme;
        let busy = state.plugin_busy();
        let status = state.plugin_status.borrow();
        let (msg, color) = if busy {
            (status.as_str(), t.accent)
        } else if e.notice.is_empty() {
            (e.schema.note.as_str(), t.muted)
        } else {
            (
                e.notice.as_str(),
                if e.failed {
                    t.danger
                } else {
                    t.tone(0x168865, 0x64d8b9)
                },
            )
        };
        self.text(msg, 0, 210., 508., 608., color);
        if e.schema.test && !busy {
            self.link(TEST, "测试连接", 208., 555., 105.);
        }
        self.link(CANCEL, "取消", 614., 555., 90.);
        self.fill(
            718.,
            537.,
            100.,
            36.,
            8.,
            if busy { t.line } else { PRIMARY },
        );
        self.text(
            "保存",
            4,
            718.,
            555.,
            100.,
            if busy { t.muted } else { WHITE },
        );
        if !busy {
            self.button(SAVE, "保存插件设置", 718., 537., 100., 36.);
        }
    }

    fn update_actions(&mut self, state: &State) {
        if state.feedback.borrow().is_some() && state.page.get() == Page::Ocr {
            return;
        }
        let Some(category) = state.update_category() else {
            return;
        };
        let t = self.theme;
        let on = state.settings.borrow().plugin_updates.enabled(category);
        // Keep the switch stationary while the status changes length.
        let right = if category == Category::Extension {
            778.
        } else {
            818.
        };
        let switch_x = right - 194.;
        let caption = "自动更新";
        let width = self.width(caption, 0);
        self.text(caption, 0, switch_x - 10. - width, 44., width + 2., t.text);
        self.switch_at(AUTO_UPDATE, caption, switch_x, 44., on);
        self.tips.push(Tip::button(
            AUTO_UPDATE,
            if category == Category::Ocr {
                "每天自动更新已安装的识别引擎"
            } else {
                "每天自动更新已安装的官方扩展，包括已停用的扩展"
            },
        ));
        let count = state.update_count(category);
        let label = if let Some((kind, current, total)) = state.update_progress.get()
            && kind == category
        {
            format!("更新中 {current}/{total}")
        } else if state.catalog_checking.get() {
            "检查中…".into()
        } else if !state.catalog_fresh.get() {
            "检查失败".into()
        } else if count == 0 {
            "已是最新".into()
        } else {
            format!("全部更新 ({count})")
        };
        let left = switch_x + 40. + 16.;
        let width = right - 36. - left;
        let can_refresh = state.can_refresh_catalog();
        if can_refresh && !state.catalog_fresh.get() {
            self.link(REFRESH_CATALOG, "重新检查", left, 44., right - left);
            return;
        }
        if can_refresh {
            let hover = self.hovered == Some(REFRESH_CATALOG);
            let x = right - 30.;
            if hover {
                self.fill(x, 29., 30., 30., 7., t.tint);
            }
            self.text(
                "\u{e72c}",
                5,
                x,
                44.,
                30.,
                if hover { t.accent } else { t.muted },
            );
            self.button(REFRESH_CATALOG, "刷新插件目录", x, 29., 30., 30.);
            self.tips.push(Tip::button(REFRESH_CATALOG, "刷新插件目录"));
        }
        if count > 0 && state.catalog_fresh.get() && !state.plugin_busy() {
            self.link(
                UPDATE_ALL,
                &label,
                left,
                44.,
                (self.width(&label, 4) + 26.).min(width),
            );
        } else {
            self.text(&label, 3, left, 44., width, t.muted);
        }
    }

    fn grip(&mut self, item: &Entry, index: usize, y: f32, dragging: bool) {
        let id = GRIP + index;
        let t = self.theme;
        let hover = self.hovered == Some(id);
        if hover {
            self.fill(213., y - 15., 21., 30., 6., t.tint);
        }
        let tone = if dragging || hover {
            t.accent
        } else {
            t.tone(0x98a3b6, 0x8994a9)
        };
        for x in [220., 226.] {
            for dy in [-6., 0., 6.] {
                self.fill(x - 1., y + dy - 1., 3., 3., 1.5, tone);
            }
        }
        let name = item.plugin.as_ref().map_or(item.label, |p| p.name.as_str());
        self.button(
            id,
            &format!("{name}，调整截图工具栏顺序"),
            210.,
            y - 21.,
            27.,
            42.,
        );
        self.tips
            .push(Tip::button(id, "拖动调整截图工具栏顺序，单击可选择位置"));
    }

    fn extensions(&mut self, state: &State, rows: &[&Entry], empty: bool) {
        let t = self.theme;
        let items = state.items.borrow();
        let enabled = items.iter().filter(|e| e.active).count();
        let installed = items.iter().filter(|e| e.installed).count();
        if state.recording.get() != Some(HOTKEY_COUNT) {
            self.text(
                &format!("已启用 {enabled} / {installed} 项"),
                0,
                318.,
                45.,
                180.,
                t.muted,
            );
        }
        let dev = crate::plugins::development();
        let loading = state.editor_load.get();
        let activity = state.plugin_activity.borrow();
        let activity = activity.as_ref().filter(|_| loading == EditorLoad::Idle);
        if state.recording.get() != Some(HOTKEY_COUNT) {
            if !dev {
                self.action(
                    EXTENSIONS_MORE,
                    "扩展管理",
                    802.,
                    44.,
                    Action::More(false),
                    true,
                );
            } else {
                self.text("本地开发", 3, 605., 44., 99., t.accent);
                if state.plugin_access_error.is_none() && activity.is_none() {
                    self.link(RELOAD_LOCAL, "重载配置", 715., 44., 103.);
                } else {
                    self.text("重载配置", 4, 715., 44., 103., t.muted);
                }
            }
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
        let count = state.sortable_count(empty);
        let drag = state.drag.get().filter(|d| !d.released);
        for (i, item) in rows.iter().enumerate() {
            let y = reorder::TOP + reorder::ROW * (i as f32 + 0.5);
            if i > 0 {
                self.line(y - 29.);
            }
            let index = page * PER_PAGE + i;
            if count > 1 && index < count {
                let dragging = drag.is_some_and(|d| d.from == index);
                if dragging && drag.is_some_and(|d| d.offset.is_none()) {
                    self.fill(211., y - 27., 604., 54., 8., t.tint);
                }
                self.grip(item, i, y, dragging);
            }
            self.row(item, y, i, activity)
        }
        if rows.is_empty() {
            self.text("没有符合条件的扩展", 3, 208., 312., 610., t.muted);
            self.fill(455., 339., 116., 34., 7., t.tint);
            self.text("查看全部扩展", 3, 455., 356., 116., t.accent);
            self.button(RESET, "查看全部扩展", 455., 339., 116., 34.);
        }
        let status = state.plugin_status.borrow();
        let feedback = state.feedback.borrow();
        let hint = if drag.is_some() {
            "松开鼠标调整顺序，按 Esc 取消"
        } else if loading == EditorLoad::Slow {
            "正在读取插件设置…"
        } else if let Some(message) = feedback.as_ref() {
            message.as_str()
        } else if let Some(reason) = state.plugin_access_error {
            reason
        } else if dev && status.is_empty() {
            "本地 EXE 未签名，重新编译后下次运行即生效"
        } else if state.elevated && status.is_empty() {
            "ST 正以管理员身份运行，外部插件使用普通用户权限"
        } else {
            status.as_str()
        };
        self.plugin_footer(hint, page, pages);
    }

    fn plugin_footer(&mut self, hint: &str, page: usize, pages: usize) {
        let t = self.theme;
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

    fn prompt_frame(&mut self, title: &str, height: f32) -> f32 {
        let t = self.theme;
        let y = ((HEIGHT as f32 - height) / 2.).round();
        let bottom = y + height;
        let shade = |rect, radius, alpha| {
            round_fill(
                &self.target,
                &self.brush,
                rect,
                radius,
                D2D1_COLOR_F {
                    a: alpha,
                    ..rgb(t.tone(0x0e1935, 0x000000))
                },
            );
        };
        shade(
            D2D_RECT_F {
                left: 0.,
                top: 0.,
                right: WIDTH as f32,
                bottom: HEIGHT as f32,
            },
            0.,
            if t.light { 0.36 } else { 0.58 },
        );
        for i in 1..=12 {
            let d = i as f32;
            shade(
                D2D_RECT_F {
                    left: 190. - d,
                    top: y + 5. - d,
                    right: 658. + d,
                    bottom: bottom + 5. + d,
                },
                16. + d,
                (13. - d) * 0.0025,
            );
        }
        self.fill(190., y, 468., height, 16., t.line);
        self.fill(191., y + 1., 466., height - 2., 15., t.bg);
        self.text(title, 11, 214., y + 33., 300., t.text);
        if self.hovered == Some(PROMPT_CLOSE) {
            self.fill(609., y + 16., 32., 32., 8., t.hover);
        }
        self.text("\u{e711}", 5, 609., y + 32., 32., t.muted);
        self.button(PROMPT_CLOSE, "关闭", 609., y + 16., 32., 32.);
        y
    }

    fn prompt_buttons(&mut self, buttons: f32, action: &str, accessible: &str, destructive: bool) {
        let t = self.theme;
        self.fill(430., buttons - 18., 90., 36., 8., t.line);
        self.fill(
            431.,
            buttons - 17.,
            88.,
            34.,
            7.,
            if self.hovered == Some(PROMPT_CANCEL) {
                t.hover
            } else {
                t.bg
            },
        );
        self.text("取消", 3, 430., buttons, 90., t.text);
        self.button(PROMPT_CANCEL, "取消", 430., buttons - 18., 90., 36.);
        self.fill(
            530.,
            buttons - 18.,
            104.,
            36.,
            8.,
            match (destructive, self.hovered == Some(PROMPT_ACCEPT)) {
                (true, true) => 0xa5263a,
                (true, false) => 0xc03347,
                (false, true) => 0x3246c9,
                (false, false) => PRIMARY,
            },
        );
        self.text(action, 3, 530., buttons, 104., WHITE);
        self.button(PROMPT_ACCEPT, accessible, 530., buttons - 18., 104., 36.);
    }

    fn remove_prompt(&mut self, p: &crate::plugins::Row, settings: &Settings) -> Result<()> {
        let engine = p.profile.category == Category::Ocr;
        let title = if p.local.is_some() {
            "卸载本地扩展？"
        } else if engine {
            "卸载识别引擎？"
        } else {
            "卸载扩展？"
        };
        let mut detail = if p.rollback {
            "当前版本和备份版本都将从本机删除。"
        } else {
            "当前版本将从本机删除。"
        }
        .to_string();
        if engine && settings.ocr_engine.id() == Some(p.id.as_str()) {
            detail.push_str("\n默认识别引擎将切换为 Windows OCR。");
        }
        let (paragraph, text_height) = self.paragraph(&detail, 420., 22.)?;
        let height = 183. + text_height;
        let y = self.prompt_frame(title, height);
        self.name_with_meta(&p.name, &format!("v{}", p.version), 214., y + 78., 420.);
        self.draw_paragraph(&paragraph, 214., y + 98., self.theme.muted);
        self.prompt_buttons(
            y + height - 40.,
            "卸载",
            &format!("卸载 {} v{}", p.name, p.version),
            true,
        );
        Ok(())
    }

    fn updates_prompt(&mut self, list: &[DownloadPrompt], page: usize) {
        let t = self.theme;
        let pages = list.len().div_ceil(UPDATES_PER_PAGE);
        let height = 226. + list.len().min(UPDATES_PER_PAGE) as f32 * 35.;
        let y = self.prompt_frame(
            if list[0].profile.category == Category::Ocr {
                "更新识别引擎"
            } else {
                "更新扩展"
            },
            height,
        );
        let size = list.iter().map(|p| p.size as u64).sum::<u64>();
        let size = if size >= 1048576 {
            format!("{:.1} MiB", size as f64 / 1048576.)
        } else {
            format!("{:.1} KiB", size as f64 / 1024.)
        };
        self.text(
            &format!("共 {} 项，需下载 {size}", list.len()),
            0,
            214.,
            y + 70.,
            245.,
            t.muted,
        );
        if pages > 1 {
            if page > 0 {
                self.link(PREVIOUS, "上一页", 464., y + 70., 56.);
            }
            self.text(
                &format!("{}/{}", page + 1, pages),
                4,
                520.,
                y + 70.,
                58.,
                t.text,
            );
            if page + 1 < pages {
                self.link(NEXT, "下一页", 578., y + 70., 56.);
            }
        }
        for (i, p) in list
            .iter()
            .skip(page * UPDATES_PER_PAGE)
            .take(UPDATES_PER_PAGE)
            .enumerate()
        {
            let cy = y + 107. + i as f32 * 35.;
            self.text(&p.name, 1, 214., cy, 200., t.text);
            let versions = format!("v{}  →  v{}", p.current.as_ref().unwrap(), p.version);
            self.text(&versions, 0, 424., cy, 210., t.accent);
        }
        let bottom = y + height;
        self.text(
            "更新后保留启用状态和设置，失败的项目继续使用旧版。",
            0,
            214.,
            bottom - 104.,
            420.,
            t.muted,
        );
        self.text(
            "以普通用户权限运行，可访问文件和网络。",
            0,
            214.,
            bottom - 82.,
            420.,
            t.muted,
        );
        self.prompt_buttons(bottom - 40., "全部更新", "确认全部更新", false);
    }

    fn download_prompt(&mut self, prompt: &DownloadPrompt) -> Result<()> {
        let t = self.theme;
        let engine = prompt.profile.category == Category::Ocr;
        let (title, action, version) = match &prompt.current {
            Some(old) => (
                if engine {
                    "更新识别引擎"
                } else {
                    "更新扩展"
                },
                "更新",
                format!("v{old}  →  v{}", prompt.version),
            ),
            None => (
                if engine {
                    "安装识别引擎"
                } else {
                    "安装扩展"
                },
                "下载安装",
                format!("v{}", prompt.version),
            ),
        };
        let size = if prompt.size >= 1024 * 1024 {
            format!("{:.1} MiB", prompt.size as f64 / 1048576.)
        } else {
            format!("{:.1} KiB", prompt.size as f64 / 1024.)
        };
        let meta = format!("{version}   ·   {size}   ·   Windows x64");
        let (paragraph, text_height) = self.paragraph(&prompt.description, 420., 22.)?;
        let height = 306. + text_height;
        let y = self.prompt_frame(title, height);
        let bottom = y + height;
        self.extension_icon(
            Some((prompt.id.as_str(), prompt.profile.icon)),
            7,
            false,
            214.,
            y + 88.,
            46.,
        );
        self.text(&prompt.name, NAME, 274., y + 77., 360., t.text);
        self.text(&meta, VERSION, 274., y + 100., 360., t.muted);
        self.draw_paragraph(&paragraph, 214., y + 125., t.text);

        let info = bottom - 165.;
        self.fill(214., info, 420., 88., 10., t.tone(0xf4f6fb, 0x2d3039));
        self.text("\u{ea18}", 5, 226., info + 22., 22., t.accent);
        self.text("运行权限", 0, 255., info + 22., 350., t.text);
        self.text(
            if prompt.profile.capability == crate::plugins::Capability::Interactive {
                "可采集屏幕、显示窗口及保存文件。普通权限，无沙箱。"
            } else if engine {
                "引擎以普通用户权限运行，未使用沙箱，可访问文件和网络。"
            } else {
                "扩展以普通用户权限运行，未使用沙箱，可访问文件和网络。"
            },
            0,
            230.,
            info + 45.,
            388.,
            t.muted,
        );
        let usage = match prompt.profile.capability {
            crate::plugins::Capability::Translate => {
                "扩展会读取图片或选中文字，将文字发送给配置的翻译服务。"
            }
            crate::plugins::Capability::Textpick => "使用取词时，扩展会在本机处理截图。",
            crate::plugins::Capability::Interactive => {
                "框选后仅传递区域坐标和设置，插件自行离线采集。"
            }
            _ if engine => "识别时，引擎会收到截图选区或所选图片。",
            _ => "使用时，扩展会收到截图选区或所选图片。",
        };
        self.text(usage, 0, 230., info + 66., 388., t.muted);

        let buttons = bottom - 40.;
        let note = if prompt.activates_engine() {
            "自动启用并设为默认识别引擎"
        } else if prompt.current.is_some() {
            "更新后保留当前设置"
        } else if !prompt.profile.default_enabled {
            "安装后需手动启用"
        } else {
            "安装后自动启用"
        };
        self.text(note, 0, 214., buttons, 210., t.muted);
        self.prompt_buttons(
            buttons,
            action,
            &format!("{action} {} v{}", prompt.name, prompt.version),
            false,
        );
        Ok(())
    }

    // The release workflow prepends new versions to the same offline file.
    // Keep the measured layouts only while the subpage is open.
    fn layout_notes(&self) -> Result<(Vec<ReleaseNotes>, f32)> {
        let mut releases = Vec::new();
        let mut y = 24.;
        for line in include_str!("../../changelog.txt")
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if line.starts_with('v') {
                if !releases.is_empty() {
                    y += 44.;
                }
                releases.push(ReleaseNotes {
                    version: line,
                    top: y,
                    items: Vec::new(),
                });
                y += 22.;
            } else if let Some(release) = releases.last_mut() {
                let text = line.trim_start_matches('•').trim_start();
                let (layout, height) = self.paragraph(text, 512., 22.)?;
                if height > 160. {
                    unsafe {
                        layout.SetMaxHeight(height)?;
                    }
                }
                release.items.push((layout, y));
                y += height + 5.;
            }
        }
        Ok((releases, y + 10.))
    }

    fn changelog(&mut self, state: &State, mut scroll: changelog::Scroll) -> Result<()> {
        use changelog::{HEIGHT, TOP, TRACK};
        self.subpage_title("更新日志", "返回关于");
        self.card(84., 486.);
        if self.notes.is_none() {
            self.notes = Some(self.layout_notes()?);
        }
        let (releases, height) = self.notes.as_ref().unwrap();
        scroll.limit = (height - HEIGHT).max(0.);
        scroll.offset = scroll.offset.min(scroll.limit);
        state.changelog.set(Some(scroll));
        let t = self.theme;
        let base = TOP - scroll.offset.round();
        let clip = D2D_RECT_F {
            left: 220.,
            top: TOP,
            right: 799.,
            bottom: TOP + HEIGHT,
        };
        unsafe {
            self.target
                .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
        }
        if let (Some(first), Some(last)) = (releases.first(), releases.last()) {
            self.fill(237., base + first.top, 2., last.top - first.top, 1., t.line);
        }
        // The preceding release can still have wrapped lines in the viewport.
        let start = releases
            .partition_point(|r| base + r.top <= TOP)
            .saturating_sub(1);
        for (i, release) in releases.iter().enumerate().skip(start) {
            let y = base + release.top;
            if y > TOP + HEIGHT + 28. {
                break;
            }
            if i > 0 {
                self.fill(260., y - 28., 526., 1., 0., t.line);
            }
            let current = release.version == concat!("v", env!("CARGO_PKG_VERSION"));
            if current {
                self.fill(229., y - 9., 18., 18., 9., t.tint);
                self.fill(233., y - 5., 10., 10., 5., t.accent);
                let x = 272. + self.width(release.version, 11);
                self.fill(x, y - 11., 70., 22., 6., t.tint);
                self.text("当前版本", 4, x, y, 70., t.accent);
            } else {
                self.fill(233., y - 5., 10., 10., 5., t.tone(0xb2bdd1, 0x788397));
                self.fill(235., y - 3., 6., 6., 3., t.bg);
            }
            self.text(release.version, 11, 260., y, 400., t.text);
            for (item, position) in &release.items {
                let top = base + position;
                if top >= TOP + HEIGHT {
                    break;
                }
                self.fill(262., top + 9., 4., 4., 2., t.muted);
                self.draw_paragraph(item, 276., top, t.tone(0x38445b, 0xd2d8e6));
            }
        }
        unsafe {
            self.target.PopAxisAlignedClip();
        }
        if scroll.limit > 0. {
            let (top, height) = scroll.thumb();
            self.fill(TRACK - 2., top, 4., height, 2., t.tone(0xc0cadc, 0x616b7d));
        }
        Ok(())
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
        let x = GITHUB_X - 50.;
        let hover = self.hovered == Some(CHANGELOG);
        self.fill(
            x,
            GITHUB_Y,
            40.,
            40.,
            10.,
            if hover { t.tint } else { t.hover },
        );
        self.text(
            "\u{e81c}",
            5,
            x,
            GITHUB_Y + 20.,
            40.,
            if hover { t.accent } else { t.text },
        );
        self.button(CHANGELOG, "更新日志", x, GITHUB_Y, 40., 40.);
        self.tips.push(Tip::button(CHANGELOG, "更新日志"));
        self.fill(GITHUB_X, GITHUB_Y, 40., 40., 10., t.hover);
        self.vector(
            &self.github,
            GITHUB_X + 8.,
            GITHUB_Y + 8.,
            t.tone(0x1f2328, 0xf0f6fc),
            true,
            false,
        );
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
        let ready = matches!(*status, updates::Status::Ready(_));
        let action = if checking || ready {
            None
        } else if status.in_app_update() {
            Some("立即更新")
        } else {
            status.action().map(|a| a.0)
        };
        let (message, color) = if checking && !downloading {
            ("正在检查更新…".to_string(), t.muted)
        } else {
            let color = match &*status {
                updates::Status::Current => t.tone(0x168865, 0x64d8b9),
                updates::Status::Available { .. } => t.accent,
                updates::Status::Unavailable(_) | updates::Status::Failed(_) => {
                    t.tone(0x995500, 0xf6c576)
                }
                _ => t.muted,
            };
            let message = if status.in_app_update() {
                let hint = if state.elevated {
                    "切回普通权限更新并重启"
                } else {
                    "更新后自动重启"
                };
                format!("{}，{hint}", status.message())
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
        if checking || ready {
            self.fill(688., 203., 105., 30., 7., t.hover);
            self.text(
                if ready {
                    "等待重启"
                } else if matches!(*status, updates::Status::Downloading(100)) {
                    "校验中…"
                } else if downloading {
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
            self.link(
                CHECK_APP,
                if matches!(*status, updates::Status::Unavailable(_)) {
                    "重试"
                } else {
                    "重新检查"
                },
                582.,
                218.,
                96.,
            );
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
        self.card(316., 252.);
        for (i, (name, path)) in [
            ("配置文件", crate::settings::settings_path()),
            ("截图历史", crate::history::History::directory()),
            ("贴图备份", crate::pin::backup_dir()),
            ("剪贴板历史", crate::clipboard_history::History::directory()),
            ("插件目录", crate::plugins::Manager::directory()),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 342. + 50. * i as f32;
            if i != 0 {
                self.line(y - 25.);
            }
            self.text(name, 6, 232., y, 110., t.text);
            let path = path
                .as_ref()
                .map(|p| p.to_string_lossy())
                .unwrap_or_else(|_| "无法定位路径".into());
            self.text(&path, PATH_STYLE, 350., y, 446., t.muted);
        }
    }

    fn panel(&mut self, state: &State, rows: &[&Entry], empty: bool) -> Result<()> {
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
            ("\u{e8d2}", "图文识别"),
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
        if let Some(e) = state.editor.borrow().as_ref() {
            self.plugin_editor(state, e);
            return Ok(());
        }
        if let Some(scroll) = state.changelog.get() {
            return self.changelog(state, scroll);
        }
        self.notes = None;
        self.text(nav[page as usize].1, 2, 208., 44., 280., t.text);
        let recording_extension = state.recording.get() == Some(HOTKEY_COUNT);
        if !recording_extension {
            self.update_actions(state);
        }
        if recording_extension {
            let pending = state.binding.borrow();
            if let Some((id, global)) = pending.as_ref() {
                let name = state
                    .items
                    .borrow()
                    .iter()
                    .filter_map(|e| e.plugin.as_ref())
                    .find(|p| p.id == *id)
                    .map(|p| p.name.chars().take(8).collect::<String>())
                    .unwrap_or_default();
                let scope = if *global { "全局" } else { "截图内" };
                self.fill(336., 25., 482., 38., 8., t.tint);
                self.text(
                    &format!("{name} · {scope}　请按键　Delete 清除　Esc 取消"),
                    3,
                    338.,
                    44.,
                    478.,
                    t.accent,
                );
            }
        } else if let Some(message) = state
            .feedback
            .borrow()
            .as_ref()
            .filter(|_| page != Page::Extensions && page != Page::About)
        {
            self.text(&format!("未保存 · {message}"), 0, 355., 44., 463., t.danger);
        } else if !matches!(page, Page::About | Page::Extensions | Page::Ocr) {
            self.text("\u{e73e}", 5, 704., 44., 24., t.tone(0x168865, 0x64d8b9));
            self.text("更改自动保存", 0, 734., 44., 89., t.muted);
        }
        match page {
            Page::General => self.general(&s, state),
            Page::Keys => self.keys(&s, state.recording.get()),
            Page::History => self.history(&s, state.usage.get()),
            Page::Extensions => self.extensions(state, rows, empty),
            Page::Ocr => self.ocr(&s, state)?,
            Page::About => self.about(state),
        }
        Ok(())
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
            let single_line = |size, bold| -> Result<IDWriteTextFormat> {
                let font = format(size, bold, false, false)?;
                font.SetTrimming(
                    &DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        ..Default::default()
                    },
                    &write.CreateEllipsisTrimmingSign(&font)?,
                )?;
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
                path_format,
                single_line(12., false)?,
                single_line(13., false)?,
                single_line(15., true)?,
                format(18., true, false, false)?,
            ];
            Ok(Self {
                theme: Theme::new(true),
                icon,
                github: geometry(
                    &factory,
                    &include!(concat!(env!("OUT_DIR"), "/github_path.rs")),
                )?,
                gear: geometry(
                    &factory,
                    &include!(concat!(env!("OUT_DIR"), "/settings_path.rs")),
                )?,
                pin: geometry(
                    &factory,
                    &include!(concat!(env!("OUT_DIR"), "/pin_path.rs")),
                )?,
                download: geometry(
                    &factory,
                    &include!(concat!(env!("OUT_DIR"), "/download_path.rs")),
                )?,
                textpick: geometry(
                    &factory,
                    &include!(concat!(env!("OUT_DIR"), "/textpick_path.rs")),
                )?,
                write,
                hovered: None,
                drag_list: None,
                notes: None,
                tips: Vec::new(),
                target,
                brush,
                formats,
                scale,
                controls: Vec::new(),
            })
        }
    }

    fn drag_area(&self) -> RECT {
        let px = |v: f32| (v * self.scale).round() as i32;
        RECT {
            left: px(201.),
            top: px(128.),
            right: px(825.),
            bottom: px(557.),
        }
    }

    fn snapshot_list(&self) -> Result<ID2D1BitmapBrush> {
        let r = self.drag_area();
        let bounds = D2D_RECT_U {
            left: r.left as u32,
            top: r.top as u32,
            right: r.right as u32,
            bottom: r.bottom as u32,
        };
        let size = D2D_SIZE_U {
            width: bounds.right - bounds.left,
            height: bounds.bottom - bounds.top,
        };
        unsafe {
            let bitmap = self.target.CreateBitmap(
                size,
                None,
                0,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: self.target.GetPixelFormat(),
                    dpiX: 96. * self.scale,
                    dpiY: 96. * self.scale,
                },
            )?;
            bitmap.CopyFromRenderTarget(None, &self.target, Some(&bounds))?;
            self.target.CreateBitmapBrush(
                &bitmap,
                Some(&D2D1_BITMAP_BRUSH_PROPERTIES {
                    interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    ..Default::default()
                }),
                None,
            )
        }
    }

    pub(super) fn has_drag_list(&self) -> bool {
        self.drag_list.is_some()
    }

    pub(super) fn draw_drag(
        &self,
        dc: HDC,
        drag: Drag,
        now: std::time::Instant,
    ) -> Result<Option<RECT>> {
        let (Some(list), Some(_)) = (&self.drag_list, drag.offset) else {
            return Ok(None);
        };
        let r = self.drag_area();
        let t = self.theme;
        let (shifts, lift) = drag.frame(self.scale, now);
        let from = drag.from % PER_PAGE;
        let origin = reorder::TOP + reorder::ROW * from as f32 + 2.;
        let snap = |dip: f32| (dip * self.scale).round() / self.scale;
        let top = (origin + snap(shifts[from])).clamp(140., 491.);
        let card = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 211.,
                top,
                right: 815.,
                bottom: top + 54.,
            },
            radiusX: 8.,
            radiusY: 8.,
        };
        unsafe {
            self.target.BindDC(dc, &r)?;
            self.target.BeginDraw();
            list.SetOpacity(1.);
            list.SetTransform(&Matrix3x2::identity());
            self.target.FillRectangle(
                &D2D_RECT_F {
                    left: 0.,
                    top: 0.,
                    right: WIDTH as f32,
                    bottom: HEIGHT as f32,
                },
                list,
            );
            let x = r.left as f32 / self.scale;
            let y = r.top as f32 / self.scale;
            self.target.SetTransform(&Matrix3x2::translation(-x, -y));
            // Clear every moving row before compositing any of them so the
            // original labels never show through their neighbours.
            for (i, &shift) in shifts.iter().enumerate() {
                if i == from || shift != 0. {
                    let row = reorder::TOP + reorder::ROW * i as f32;
                    self.fill(216., row + 3., 594., reorder::ROW - 6., 0., t.bg);
                }
            }
            for (i, &shift) in shifts.iter().enumerate() {
                if i == from || shift == 0. {
                    continue;
                }
                let delta = snap(shift);
                let row = reorder::TOP + reorder::ROW * i as f32 + delta;
                list.SetTransform(&Matrix3x2::translation(x, y + delta));
                self.target.FillRectangle(
                    &D2D_RECT_F {
                        left: 216.,
                        top: row + 3.,
                        right: 810.,
                        bottom: row + reorder::ROW - 3.,
                    },
                    list,
                );
            }
            for step in 0..7 {
                let inset = step as f32;
                self.brush
                    .SetOpacity(lift * (7. - inset) * if t.light { 0.005 } else { 0.014 });
                self.fill(
                    211. - inset,
                    top + 2. - inset,
                    604. + inset * 2.,
                    54. + inset * 2.,
                    8. + inset,
                    0x000000,
                );
            }
            // Soften the text underneath the moving row to keep its label legible.
            self.brush.SetOpacity(0.64);
            self.fill(211., top, 604., 54., 8., t.bg);
            self.brush.SetOpacity(1.);
            list.SetOpacity(1. - 0.15 * lift);
            list.SetTransform(&Matrix3x2::translation(x, y + top - origin));
            self.target.FillRoundedRectangle(&card, list);
            self.target.SetTransform(&Matrix3x2::identity());
            self.target.EndDraw(None, None)?;
        }
        Ok(Some(r))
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
            self.hovered = state.hovered.get();
            self.tips.clear();
            self.target.BindDC(dc, &area)?;
            self.target.BeginDraw();
            let drawn = self.panel(state, rows, empty);
            self.target.EndDraw(None, None)?;
            drawn?;
            if let Some(drag) = state.drag.get().filter(|d| d.offset.is_some()) {
                // Saving may refresh the settings with the new order before
                // the drop animation finishes. Keep its original row indices.
                if !drag.released {
                    self.drag_list = Some(self.snapshot_list()?);
                }
                self.draw_drag(dc, drag, std::time::Instant::now())?;
            } else {
                self.drag_list = None;
            }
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
            if let Some(prompt) = state.prompt.borrow().as_ref() {
                self.controls.clear();
                self.tips.clear();
                self.target.BeginDraw();
                let drawn = match prompt {
                    PluginPrompt::Updates(list, page) => {
                        self.updates_prompt(list, *page);
                        Ok(())
                    }
                    PluginPrompt::Download(p) => self.download_prompt(p),
                    PluginPrompt::Remove(p) => self.remove_prompt(p, &state.settings.borrow()),
                };
                self.target.EndDraw(None, None)?;
                drawn?;
            }
            Ok(std::mem::take(&mut self.controls))
        }
    }
}
