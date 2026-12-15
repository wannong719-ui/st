use crate::annotation::MOSAIC_SIZES;
use std::cell::OnceCell;
use windows::{
    Win32::{
        Foundation::HINSTANCE,
        Graphics::Gdi::{CreateBitmap, DeleteObject, HGDIOBJ},
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, Result, w},
};

// Numeric icon group IDs from build.rs. Windows owns the shared handles.
pub fn application(instance: HINSTANCE) -> Result<HICON> {
    unsafe { LoadIconW(Some(instance), PCWSTR(1_usize as _)) }
}

pub fn eyedropper(instance: HINSTANCE) -> Result<HCURSOR> {
    unsafe { LoadCursorW(Some(instance), PCWSTR(4_usize as _)) }
}

#[derive(Default)]
pub struct MosaicCursors {
    rings: [OnceCell<Option<Ring>>; MOSAIC_SIZES.len()],
}

impl MosaicCursors {
    pub fn get(&self, diameter: u8) -> Option<HCURSOR> {
        let index = MOSAIC_SIZES.iter().position(|&size| size == diameter)?;
        self.rings[index]
            .get_or_init(|| Ring::new(diameter))
            .as_ref()
            .map(|ring| ring.0)
    }
}

struct Ring(HCURSOR);

impl Ring {
    fn new(diameter: u8) -> Option<Self> {
        // Mosaic tiles are measured in captured pixels, independent of UI scaling.
        // A white inner stroke and dark outer stroke keep the centre transparent.
        const SIDE: i32 = 32;
        const HOT: i32 = SIDE / 2;
        let mut pixels = [[0u8; 4]; (SIDE * SIDE) as usize];
        let mut mask = [0xffu8; (SIDE * SIDE / 8) as usize];
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let x = i as i32 % SIDE - HOT;
            let y = i as i32 / SIDE - HOT;
            let d = ((x * x + y * y) as f32).sqrt() - f32::from(diameter) / 2.;
            let coverage = (1.85 - d.abs()).clamp(0., 1.);
            if coverage > 0. {
                // CreateIconIndirect expects straight alpha for the color bitmap.
                let gray = (255. * (0.5 - d).clamp(0., 1.)) as u8;
                *pixel = [gray, gray, gray, (coverage * 255.) as u8];
                mask[i / 8] &= !(0x80 >> (i % 8));
            }
        }
        unsafe {
            let color = CreateBitmap(SIDE, SIDE, 1, 32, Some(pixels.as_ptr().cast()));
            if color.is_invalid() {
                return None;
            }
            let mono = CreateBitmap(SIDE, SIDE, 1, 1, Some(mask.as_ptr().cast()));
            let cursor = if mono.is_invalid() {
                None
            } else {
                let result = CreateIconIndirect(&ICONINFO {
                    fIcon: false.into(),
                    xHotspot: HOT as u32,
                    yHotspot: HOT as u32,
                    hbmMask: mono,
                    hbmColor: color,
                });
                let _ = DeleteObject(HGDIOBJ(mono.0));
                result.ok().map(|icon| Self(HCURSOR(icon.0)))
            };
            let _ = DeleteObject(HGDIOBJ(color.0));
            cursor
        }
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        unsafe {
            if GetCursor() == self.0 {
                let _ = SetCursor(LoadCursorW(None, IDC_ARROW).ok());
            }
            let _ = DestroyCursor(self.0);
        }
    }
}

// Windows allows the taskbar and application colors to differ.
fn light_taskbar() -> bool {
    light_theme(w!("SystemUsesLightTheme")).unwrap_or(false)
}

pub(crate) fn light_apps() -> bool {
    light_theme(w!("AppsUseLightTheme")).unwrap_or(true)
}

fn light_theme(name: PCWSTR) -> Option<bool> {
    let mut light = 0u32;
    let mut size = size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut size),
        )
        .is_ok()
        .then_some(light != 0)
    }
}

pub fn tray(instance: HINSTANCE) -> Result<HICON> {
    tray_for_theme(instance, light_taskbar())
}

fn tray_for_theme(instance: HINSTANCE, light: bool) -> Result<HICON> {
    let id = if light { 2_usize } else { 3_usize };
    unsafe {
        let handle = LoadImageW(
            Some(instance),
            PCWSTR(id as _),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        )?;
        Ok(HICON(handle.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;

    #[test]
    fn mosaic_rings_are_centered_transparent_and_cached() -> Result<()> {
        use windows::Win32::{
            Foundation::SIZE,
            Graphics::Gdi::{BLACKNESS, GetPixel, PatBlt, WHITENESS},
        };
        let cursors = MosaicCursors::default();
        let surface = crate::pin::Surface::new(SIZE { cx: 32, cy: 32 })?;
        let dc = surface.dc;
        for size in MOSAIC_SIZES {
            let cursor = cursors.get(size).unwrap();
            assert_eq!(Some(cursor), cursors.get(size));
            let mut info = ICONINFO::default();
            unsafe {
                GetIconInfo(HICON(cursor.0), &mut info)?;
                let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
                let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
                assert!(!info.fIcon.as_bool());
                assert_eq!((info.xHotspot, info.yHotspot), (16, 16));
                PatBlt(dc, 0, 0, 16, 32, BLACKNESS).ok()?;
                PatBlt(dc, 16, 0, 16, 32, WHITENESS).ok()?;
                DrawIconEx(dc, 0, 0, HICON(cursor.0), 32, 32, 0, None, DI_NORMAL)?;
                let radius = i32::from(size) / 2;
                assert_eq!(GetPixel(dc, 15, 16).0, 0);
                assert_eq!(GetPixel(dc, 16, 16).0, 0xffffff);
                assert!(GetPixel(dc, 16 - radius + 1, 16).0 > 0x808080);
                assert!(GetPixel(dc, 16 + radius + 1, 16).0 < 0x808080);
                assert_eq!(GetPixel(dc, 31, 31).0, 0xffffff);
            }
        }
        Ok(())
    }

    #[test]
    fn loads_distinct_application_and_tray_icons() -> Result<()> {
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        let app = application(instance)?;
        let cursor = eyedropper(instance)?;
        assert_ne!(cursor, unsafe { LoadCursorW(None, IDC_CROSS)? });
        let dark = tray_for_theme(instance, false)?;
        let light = tray_for_theme(instance, true)?;
        assert_ne!(app, dark);
        assert_ne!(app, light);
        assert_ne!(light, dark);
        assert_eq!(tray(instance)?, if light_taskbar() { light } else { dark });
        Ok(())
    }
}
