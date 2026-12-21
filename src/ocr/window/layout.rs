use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    #[default]
    Auto,
    Side,
    Stack,
    Text,
}

impl Mode {
    pub fn choose(self, hwnd: HWND, light: bool) -> Result<Option<Self>> {
        use popup::menu::{self, Item};
        let choices = [
            (Self::Auto, "自动布局"),
            (Self::Side, "左右排列"),
            (Self::Stack, "上下排列"),
            (Self::Text, "仅显示文字"),
        ];
        let items = choices
            .iter()
            .enumerate()
            .map(|(i, &(mode, name))| Item::new(i + 1, "", name).checked(mode == self))
            .collect();
        let button = unsafe { GetDlgItem(Some(hwnd), LAYOUT as i32)? };
        let choice = menu::below(hwnd, button, light, items)?;
        Ok(choice
            .checked_sub(1)
            .and_then(|i| choices.get(i))
            .map(|c| c.0))
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Layout {
    pub width: i32,
    pub height: i32,
    // Result origin and toolbar coordinates are in DIPs. Image operations use pixels.
    pub x: i32,
    pub y: i32,
    pub viewport: RECT,
}

impl Layout {
    pub fn new(
        width: i32,
        height: i32,
        dpi: f32,
        image: Option<&Frame>,
        mode: Mode,
        ratio: Option<f32>,
    ) -> Self {
        let mut result = Self {
            width,
            height,
            ..Default::default()
        };
        let px = |v: i32| (v as f32 * dpi).round() as i32;
        let Some(image) = image.filter(|_| mode != Mode::Text) else {
            return result;
        };
        let iw = image.width.max(1) as f32 / dpi;
        let ih = image.height.max(1) as f32 / dpi;
        // Give wide screenshots the whole row. Reserve space for both toolbars
        // and several lines of text even when the window is made very small.
        let stack = mode == Mode::Stack || (mode == Mode::Auto && iw >= 2.0 * ih);
        let split = |extent: i32, natural: i32, min: i32, max: i32| {
            let value = ratio.map_or(natural, |r| (r * extent as f32).round() as i32);
            value.clamp(min.min(max), max.max(0)).max(0)
        };
        if stack {
            let content = ih * (((width - 40).max(1) as f32 / iw).min(1.0));
            let natural = (HEADER + 40 + content.ceil() as i32).min(height * 55 / 100);
            result.y = split(height, natural, HEADER + 72, height - HEADER - FOOTER - 112);
        } else {
            let content = iw * (((height - HEADER - 40).max(1) as f32 / ih).min(1.0));
            let natural = (40 + content.ceil() as i32).min(width * 58 / 100);
            result.x = split(width, natural, 326, width - 362);
        }
        result.viewport = RECT {
            left: 0,
            top: px(HEADER),
            right: px(if stack { width } else { result.x }),
            bottom: px(if stack { result.y } else { height }),
        };
        result
    }

    pub fn toolbar_end(&self) -> i32 {
        if self.y > 0 { self.width - 138 } else { self.x }
    }

    pub fn divider(&self, p: POINT, margin: i32) -> bool {
        (self.y > 0 && (p.y - self.viewport.bottom).abs() <= margin)
            || (self.x > 0 && (p.x - self.viewport.right).abs() <= margin)
    }
}
