//! A bounded cache of a single transparent stamp and its placement list.
//! Explicit automatic actions run in user order, with original history retained.
use super::{
    Manager, Request, Settings,
    configuration::{self, Values},
    error, output, protocol,
    protocol::Reply,
};
use crate::capture::Frame;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use windows::core::Result;

pub(crate) const WATERMARK: &str = "st.watermark";
// Optional actions on the original image. An ordinary image plugin only
// gets the standard editor. Watermark providers also expose preview and extraction.
pub(crate) struct ImageTools {
    pub extract: &'static str,
    pub progress: &'static str,
    pub menu: &'static str,
    pub reveal: &'static str,
    pub hint: &'static str,
    pub preview_hint: &'static str,
    switch: &'static str,
}

pub(crate) fn image_tools(cap: super::Capability) -> Option<&'static ImageTools> {
    (cap == super::Capability::Watermark).then_some(&ImageTools {
        extract: "提取原图水印",
        menu: "提取隐藏水印…",
        progress: "正在提取隐藏水印…",
        reveal: "显示水印",
        hint: "已嵌入隐藏水印，建议保存为 PNG",
        preview_hint: "仅预览排版，导出时水印不可见",
        switch: "hidden",
    })
}

impl ImageTools {
    pub fn can_reveal(&self, values: &Values) -> bool {
        values.get(self.switch).is_some_and(|v| v == "true")
    }
}

// Old Dev builds used named sizes and a discontinued layout. Missing keys
// are filled from the plugin defaults when preparing the settings.
pub(super) fn migrate_defaults(values: &mut Values) {
    // The remaining hidden switch also covers the former dual mode.
    values.remove("visible");
    if values.get("position").is_some_and(|s| s == "自然散布") {
        values.remove("position");
    }
    if values
        .get("size")
        .is_some_and(|s| matches!(s.as_str(), "小" | "中" | "大"))
    {
        values.remove("size");
    }
}

static REVISION: AtomicU64 = AtomicU64::new(1);
pub(super) fn invalidate() {
    REVISION.fetch_add(1, Ordering::Release);
}

// Automatic access is granted here, never by a plugin's settings schema.
pub(crate) struct AutomaticImage {
    pub id: String,
    pub activity: &'static str,
    pub values: Arc<Values>,
}

#[derive(Default)]
pub(super) struct Cache {
    automatic: Mutex<(u64, Option<Arc<Values>>)>,
    last: Mutex<Option<Arc<Layer>>>,
    pub(super) session: super::reusable::Session,
}

struct Layer {
    owner: String,
    size: (u32, u32),
    settings: Values,
    stamp: Frame,
    positions: Vec<(usize, usize)>,
}

impl Layer {
    fn parse(data: &[u8], size: (u32, u32), settings: &Values) -> Result<Self> {
        let bad = || error("插件返回的图层无效");
        let (count, data) = data.split_at_checked(4).ok_or_else(bad)?;
        let n = u32::from_le_bytes(count.try_into().unwrap()) as usize;
        if !(1..=1_000_000).contains(&n) {
            return Err(bad());
        }
        let (coords, png) = data.split_at_checked(8 * n).ok_or_else(bad)?;
        let stamp = output::decode_image(png, image::ImageFormat::Png)?;
        let (w, h) = size;
        if u64::from(stamp.width) * u64::from(stamp.height) * n as u64 > u64::from(w) * u64::from(h)
        {
            return Err(bad());
        }
        let mut positions = Vec::with_capacity(n);
        for pair in coords.as_chunks::<8>().0 {
            let x = u32::from_le_bytes(pair[..4].try_into().unwrap());
            let y = u32::from_le_bytes(pair[4..].try_into().unwrap());
            if stamp.width > w || stamp.height > h || x > w - stamp.width || y > h - stamp.height {
                return Err(bad());
            }
            positions.push((x as usize, y as usize));
        }
        Ok(Self {
            owner: String::new(),
            size,
            settings: settings.clone(),
            stamp,
            positions,
        })
    }
    fn draw(&self, target: &mut Frame) {
        let stride = target.width as usize * 4;
        let width = self.stamp.width as usize * 4;
        for &(x, y) in &self.positions {
            for (j, row) in self.stamp.pixels.chunks_exact(width).enumerate() {
                let start = (y + j) * stride + x * 4;
                for (src, dst) in row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(target.pixels[start..start + width].as_chunks_mut::<4>().0)
                {
                    if src[3] == 0 {
                        continue;
                    }
                    let a = u32::from(src[3]) * 255;
                    let b = u32::from(dst[3]) * u32::from(255 - src[3]);
                    let total = a + b;
                    for k in 0..3 {
                        dst[k] = ((u32::from(src[k]) * a + u32::from(dst[k]) * b + total / 2)
                            / total) as u8;
                    }
                    dst[3] = ((total + 127) / 255) as u8;
                }
            }
        }
    }
}

fn image_reply(raw: &[u8]) -> Result<Reply<'_>> {
    match protocol::parse(raw)? {
        Reply::Failure(message) => Err(error(message)),
        reply => Ok(reply),
    }
}

impl Manager {
    pub(crate) fn automatic_actions(&self, options: &Settings) -> Result<Vec<AutomaticImage>> {
        let mut list = Vec::new();
        for id in &options.automatic {
            if !self.enabled(id, options) {
                continue;
            }
            if !self.outputs_image(id) || list.iter().any(|a: &AutomaticImage| a.id == *id) {
                return Err(error("自动处理列表已变化，请检查扩展设置"));
            }
            if id == WATERMARK && self.configurable(id) {
                list.push(self.automatic_watermark()?);
                continue;
            }
            let values = if self.configurable(id) {
                self.schema(id)?
                    .prepare(&configuration::load(id)?.unwrap_or_default())?
            } else {
                Values::new()
            };
            list.push(AutomaticImage {
                id: id.clone(),
                activity: "正在自动处理截图…",
                values: Arc::new(values),
            });
        }
        Ok(list)
    }

    pub(crate) fn apply_actions(
        &self,
        actions: &[AutomaticImage],
        source: &Frame,
    ) -> Result<Frame> {
        let mut result = None;
        for action in actions {
            result = Some(self.render_image(
                &action.id,
                result.as_ref().unwrap_or(source),
                &action.values,
            )?);
        }
        result.ok_or_else(|| error("没有可用的自动处理扩展"))
    }

    fn automatic_watermark(&self) -> Result<AutomaticImage> {
        let revision = REVISION.load(Ordering::Acquire);
        let mut cache = self.layers.automatic.lock().unwrap();
        if cache.0 != revision || cache.1.is_none() {
            let saved = configuration::load(WATERMARK)?.unwrap_or_default();
            *cache = (
                revision,
                Some(Arc::new(self.schema(WATERMARK)?.prepare(&saved)?)),
            );
        }
        Ok(AutomaticImage {
            id: WATERMARK.into(),
            activity: "正在添加水印…",
            values: cache.1.clone().unwrap(),
        })
    }

    fn pixel_request(&self, id: &str, frame: &Frame, values: &Values) -> Result<Vec<u8>> {
        let req = if frame.pixels.len() <= 64 * 1024 * 1024 {
            Request::Bgra(frame)
        } else {
            Request::Image(output::png_bytes(frame)?)
        };
        self.watermark_request(id, req.encode(values)?)
    }

    pub(crate) fn extract_watermark(&self, id: &str, frame: &Frame) -> Result<super::Outcome> {
        if !self.is(id, super::Capability::Watermark) {
            return Err(error("水印插件不可用"));
        }
        let raw = self.pixel_request(
            id,
            frame,
            &Values::from([("st_action".into(), "extract".into())]),
        )?;
        match image_reply(&raw)? {
            Reply::Image(bytes, image::ImageFormat::Png) => Ok(super::Outcome::Image(
                "提取的隐藏水印".into(),
                output::decode_image(bytes, image::ImageFormat::Png)?,
                None,
            )),
            Reply::Text(reply) => Ok(super::Outcome::Text("旧版隐藏水印".into(), reply.text)),
            _ => Err(error("未收到有效的隐藏水印图案")),
        }
    }

    pub(crate) fn apply_watermark(
        &self,
        id: &str,
        frame: &Frame,
        values: &Values,
    ) -> Result<Frame> {
        let size = (frame.width, frame.height);
        if values.get("hidden").is_some_and(|v| v == "true") {
            let mut raw = self.pixel_request(id, frame, values)?;
            match image_reply(&raw)? {
                Reply::Bgra(bytes) if bytes.len() == frame.pixels.len() => {
                    let off = raw.len() - bytes.len();
                    raw.copy_within(off.., 0);
                    raw.truncate(frame.pixels.len());
                    return Ok(Frame {
                        bounds: frame.bounds,
                        width: size.0,
                        height: size.1,
                        pixels: raw,
                    });
                }
                Reply::Image(bytes, fmt) if frame.pixels.len() > 64 * 1024 * 1024 => {
                    let mut img = output::decode_image(bytes, fmt)?;
                    if (img.width, img.height) != size {
                        return Err(error("水印图片尺寸不匹配"));
                    }
                    img.bounds = frame.bounds;
                    return Ok(img);
                }
                _ => return Err(error("插件未返回有效的水印图片")),
            }
        }
        self.draw_layer(id, frame, values)
    }

    // A temporary layer has no access to the source pixels. It is never
    // used as the export result, or written back to the saved settings.
    pub(crate) fn preview_layer(
        &self,
        id: &str,
        frame: &Frame,
        mut values: Values,
    ) -> Result<Frame> {
        if !self.is(id, super::Capability::Watermark)
            || !image_tools(super::Capability::Watermark)
                .unwrap()
                .can_reveal(&values)
        {
            return Err(error("插件不支持图层预览"));
        }
        values.insert("st_action".into(), "preview".into());
        self.draw_layer(id, frame, &values)
    }

    fn draw_layer(&self, id: &str, frame: &Frame, values: &Values) -> Result<Frame> {
        let size = (frame.width, frame.height);
        let cached = self.layers.last.lock().unwrap().clone();
        let layer = if let Some(prev) = cached
            .filter(|l| id == WATERMARK && l.owner == id && l.size == size && l.settings == *values)
        {
            prev
        } else {
            let req = Request::Layer(size.0, size.1).encode(values)?;
            let raw = self.watermark_request(id, req)?;
            let Reply::Layer(data) = image_reply(&raw)? else {
                return Err(error("插件未返回图层"));
            };
            let mut layer = Layer::parse(data, size, values)?;
            layer.owner = id.into();
            let new = Arc::new(layer);
            if id == WATERMARK
                && new.stamp.pixels.len() + new.positions.len() * 16 <= 4 * 1024 * 1024
            {
                self.layers.last.lock().unwrap().replace(new.clone());
            }
            new
        };
        let mut result = frame.clone();
        layer.draw(&mut result);
        Ok(result)
    }
}
