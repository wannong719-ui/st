use crate::capture::Monitor;
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT},
        Graphics::{Dwm::*, Gdi::ClientToScreen},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::{BOOL, Interface, Result},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    Control,
    Client,
    Window,
    Screen,
    Desktop,
    Manual,
}

impl RegionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Control => "控件",
            Self::Client => "客户区",
            Self::Window => "窗口",
            Self::Screen => "屏幕",
            Self::Desktop => "虚拟桌面",
            Self::Manual => "手动选区",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub bounds: RECT,
    pub kind: RegionKind,
}

#[derive(Clone)]
struct WindowRegions {
    // A non-owning HWND value. The scanner rechecks its bounds before using its results.
    handle: usize,
    outer: Region,
    inner: Vec<Region>,
}

pub struct RegionSnapshot {
    screen: RECT,
    monitors: Vec<Monitor>,
    // EnumWindows returns the desktop windows in top-to-bottom stacking order.
    windows: RefCell<Vec<WindowRegions>>,
}

impl RegionSnapshot {
    pub fn bounds(&self) -> RECT {
        self.screen
    }

    pub fn empty(frame: RECT) -> Self {
        let screen = RECT {
            left: 0,
            top: 0,
            right: frame.right - frame.left,
            bottom: frame.bottom - frame.top,
        };
        Self {
            screen,
            monitors: vec![Monitor {
                bounds: screen,
                work: screen,
                dpi: 96,
            }],
            windows: RefCell::default(),
        }
    }

    pub fn fullscreen(&self) -> Region {
        Region {
            bounds: self.screen,
            kind: if self.monitors.len() > 1 {
                RegionKind::Desktop
            } else {
                RegionKind::Screen
            },
        }
    }

    pub fn monitor_for(&self, bounds: RECT) -> Monitor {
        let corner = POINT {
            x: bounds.right - 1,
            y: bounds.bottom - 1,
        };
        self.monitors
            .iter()
            .copied()
            .find(|monitor| contains_point(monitor.bounds, corner))
            .or_else(|| {
                self.monitors
                    .iter()
                    .copied()
                    .max_by_key(|monitor| intersect(monitor.bounds, bounds).map_or(0, area))
            })
            .unwrap_or(Monitor {
                bounds: self.screen,
                work: self.screen,
                dpi: 96,
            })
    }

    /// Read only geometry while the original desktop is still visible.
    pub fn collect(frame: RECT, monitors: &[Monitor]) -> Self {
        let mut snapshot = Self::for_monitors(frame, monitors);
        let mut handles = Vec::<HWND>::new();
        unsafe {
            let _ = EnumWindows(
                Some(collect_handle),
                LPARAM(&mut handles as *mut _ as isize),
            );
        }
        let windows = snapshot.windows.get_mut();
        for hwnd in handles {
            let Some(bounds) = visible_window_bounds(hwnd) else {
                continue;
            };
            let Some(outer) = to_local(bounds, frame) else {
                continue;
            };
            if windows
                .iter()
                .any(|window| encloses(window.outer.bounds, outer))
            {
                continue;
            }
            let mut window = WindowRegions {
                handle: hwnd.0 as usize,
                outer: Region {
                    bounds: outer,
                    kind: RegionKind::Window,
                },
                inner: Vec::new(),
            };
            if let Some(client) = client_bounds(hwnd).and_then(|rect| to_local(rect, frame)) {
                window.add(client, RegionKind::Client);
            }
            let mut children = Vec::<HWND>::new();
            unsafe {
                let _ = EnumChildWindows(
                    Some(hwnd),
                    Some(collect_handle),
                    LPARAM(&mut children as *mut _ as isize),
                );
            }
            for child in children {
                if let Some(bounds) =
                    visible_child_bounds(child, hwnd).and_then(|rect| to_local(rect, frame))
                {
                    window.add(bounds, RegionKind::Control);
                }
            }
            window.sort_regions();
            windows.push(window);
        }
        snapshot
    }

    /// Only the frozen window geometry goes to the worker, never desktop pixels.
    pub fn scan_controls(
        &self,
        frame: RECT,
        pointer: Option<POINT>,
        notify: impl Fn() + Send + 'static,
    ) -> Option<ControlScan> {
        let mut jobs: Vec<_> = self.windows.borrow().iter().cloned().enumerate().collect();
        if jobs.is_empty() {
            return None;
        }
        if let Some(point) = pointer
            && let Some(index) = jobs
                .iter()
                .position(|(_, w)| contains_point(w.outer.bounds, point))
        {
            jobs.swap(0, index);
        }
        let (tx, rx) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let cancel = stopped.clone();
        std::thread::Builder::new()
            .name("capture-controls".into())
            .spawn(move || {
                let Ok(_com) = ComApartment::enter() else {
                    return;
                };
                let Ok(automation) = Automation::new() else {
                    return;
                };
                for (index, mut window) in jobs {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let hwnd = HWND(window.handle as *mut _);
                    let current =
                        || visible_window_bounds(hwnd).and_then(|rect| to_local(rect, frame));
                    if current() != Some(window.outer.bounds) {
                        continue;
                    }
                    let original = window.inner.len();
                    automation.collect(hwnd, frame, &mut window, &cancel);
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if window.inner.len() == original || current() != Some(window.outer.bounds) {
                        continue;
                    }
                    window.sort_regions();
                    if window.inner.len() > original {
                        if tx.send((index, window)).is_err() {
                            break;
                        }
                        notify();
                    }
                }
            })
            .ok()?;
        Some(ControlScan { rx, stopped })
    }

    pub fn apply_controls(&self, scan: &ControlScan) -> bool {
        let mut changed = false;
        let mut windows = self.windows.borrow_mut();
        for (index, window) in scan.rx.try_iter() {
            if let Some(current) = windows.get_mut(index)
                && current.handle == window.handle
                && current.outer == window.outer
            {
                *current = window;
                changed = true;
            }
        }
        changed
    }

    pub fn for_monitors(frame: RECT, monitors: &[Monitor]) -> Self {
        let mut snapshot = Self::empty(frame);
        snapshot.monitors = monitors
            .iter()
            .filter_map(|monitor| {
                let bounds = to_local(monitor.bounds, frame)?;
                let work = to_local(monitor.work, frame).unwrap_or(bounds);
                Some(Monitor {
                    bounds,
                    work,
                    dpi: monitor.dpi,
                })
            })
            .collect();
        snapshot
    }

    pub fn layers_at(&self, point: POINT) -> Vec<Region> {
        let Some(monitor) = self
            .monitors
            .iter()
            .find(|monitor| contains_point(monitor.bounds, point))
        else {
            return Vec::new();
        };
        let mut layers: Vec<Region> = Vec::new();
        if let Some(window) = self
            .windows
            .borrow()
            .iter()
            .find(|window| contains_point(window.outer.bounds, point))
        {
            for &region in &window.inner {
                if contains_point(region.bounds, point)
                    && layers.last().is_none_or(|parent| {
                        parent.bounds != region.bounds && encloses(region.bounds, parent.bounds)
                    })
                {
                    layers.push(region);
                }
            }
            layers.push(window.outer);
        }
        if layers.last().is_none_or(|region| {
            region.bounds != monitor.bounds && encloses(monitor.bounds, region.bounds)
        }) {
            layers.push(Region {
                bounds: monitor.bounds,
                kind: RegionKind::Screen,
            });
        }
        if layers
            .last()
            .is_none_or(|region| region.bounds != self.screen)
        {
            layers.push(self.fullscreen());
        }
        layers
    }

    #[cfg(debug_assertions)]
    pub fn counts(&self) -> (usize, usize) {
        let windows = self.windows.borrow();
        (
            windows.len(),
            windows.iter().map(|window| window.inner.len()).sum(),
        )
    }

    #[cfg(test)]
    pub(crate) fn queued_control(&self, bounds: RECT) -> ControlScan {
        let (tx, rx) = mpsc::channel();
        let mut window = self.windows.borrow()[0].clone();
        window.add(bounds, RegionKind::Control);
        window.sort_regions();
        tx.send((0, window)).unwrap();
        ControlScan {
            rx,
            stopped: Arc::new(AtomicBool::new(false)),
        }
    }

    #[cfg(test)]
    pub(crate) fn test_window(screen: RECT, window: RECT, control: RECT) -> Self {
        Self {
            screen,
            monitors: vec![Monitor {
                bounds: screen,
                work: screen,
                dpi: 96,
            }],
            windows: RefCell::new(vec![WindowRegions {
                handle: 0,
                outer: Region {
                    bounds: window,
                    kind: RegionKind::Window,
                },
                inner: vec![Region {
                    bounds: control,
                    kind: RegionKind::Control,
                }],
            }]),
        }
    }
}

// Dropping the receiver discards queued results. Never join a slow UIA provider
// on the UI thread. In-flight COM calls may finish, but no new scan is started.
pub struct ControlScan {
    rx: Receiver<(usize, WindowRegions)>,
    stopped: Arc<AtomicBool>,
}

impl Drop for ControlScan {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
    }
}

impl WindowRegions {
    fn add(&mut self, bounds: RECT, kind: RegionKind) {
        if let Some(bounds) = intersect(bounds, self.outer.bounds)
            && bounds != self.outer.bounds
        {
            self.inner.push(Region { bounds, kind });
        }
    }

    fn sort_regions(&mut self) {
        self.inner.sort_by_key(|region| {
            let bounds = region.bounds;
            (
                area(bounds),
                bounds.left,
                bounds.top,
                bounds.right,
                bounds.bottom,
                region.kind != RegionKind::Client,
            )
        });
        self.inner.dedup_by_key(|region| region.bounds);
    }
}

fn area(rect: RECT) -> i64 {
    i64::from(rect.right - rect.left) * i64::from(rect.bottom - rect.top)
}

fn contains_point(rect: RECT, point: POINT) -> bool {
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

fn encloses(outer: RECT, inner: RECT) -> bool {
    outer.left <= inner.left
        && outer.top <= inner.top
        && outer.right >= inner.right
        && outer.bottom >= inner.bottom
}

fn intersect(a: RECT, b: RECT) -> Option<RECT> {
    let rect = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
}

fn to_local(bounds: RECT, frame: RECT) -> Option<RECT> {
    let bounds = intersect(bounds, frame)?;
    Some(RECT {
        left: bounds.left - frame.left,
        top: bounds.top - frame.top,
        right: bounds.right - frame.left,
        bottom: bounds.bottom - frame.top,
    })
}

unsafe extern "system" fn collect_handle(hwnd: HWND, param: LPARAM) -> BOOL {
    unsafe { (&mut *(param.0 as *mut Vec<HWND>)).push(hwnd) };
    BOOL(1)
}

fn visible_window_bounds(hwnd: HWND) -> Option<RECT> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || hwnd == GetShellWindow()
        {
            return None;
        }
        if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 {
            return None;
        }
        let mut class = [0u16; 64];
        let length = GetClassNameW(hwnd, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..length]);
        if matches!(class.as_str(), "Progman" | "WorkerW") {
            return None;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return None;
        }
        let mut rect = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
        .is_err()
        {
            GetWindowRect(hwnd, &mut rect).ok()?;
        }
        Some(rect)
    }
}

fn client_bounds(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let mut bounds = RECT::default();
        GetClientRect(hwnd, &mut bounds).ok()?;
        let mut top_left = POINT {
            x: bounds.left,
            y: bounds.top,
        };
        let mut bottom_right = POINT {
            x: bounds.right,
            y: bounds.bottom,
        };
        if !ClientToScreen(hwnd, &mut top_left).as_bool()
            || !ClientToScreen(hwnd, &mut bottom_right).as_bool()
        {
            return None;
        }
        Some(RECT {
            left: top_left.x.min(bottom_right.x),
            top: top_left.y.min(bottom_right.y),
            right: top_left.x.max(bottom_right.x),
            bottom: top_left.y.max(bottom_right.y),
        })
    }
}

fn visible_child_bounds(hwnd: HWND, root: HWND) -> Option<RECT> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0
        {
            return None;
        }
        let mut bounds = RECT::default();
        GetWindowRect(hwnd, &mut bounds).ok()?;
        let mut parent = GetParent(hwnd).ok()?;
        loop {
            bounds = intersect(bounds, client_bounds(parent)?)?;
            if parent == root {
                return Some(bounds);
            }
            parent = GetParent(parent).ok()?;
        }
    }
}

struct ComApartment;

impl ComApartment {
    fn enter() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Automation {
    api: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    controls: IUIAutomationCondition,
}

impl Automation {
    fn new() -> Result<Self> {
        unsafe {
            let api: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            let timeouts: IUIAutomation2 = api.cast()?;
            // Keep unavailable or slow providers from holding the capture open.
            timeouts.SetConnectionTimeout(150)?;
            timeouts.SetTransactionTimeout(250)?;
            let cache = api.CreateCacheRequest()?;
            cache.SetTreeScope(TreeScope_Element)?;
            cache.SetAutomationElementMode(AutomationElementMode_None)?;
            cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
            cache.AddProperty(UIA_IsOffscreenPropertyId)?;
            let controls = api.ControlViewCondition()?;
            Ok(Self {
                api,
                cache,
                controls,
            })
        }
    }

    fn collect(&self, hwnd: HWND, frame: RECT, window: &mut WindowRegions, cancel: &AtomicBool) {
        unsafe {
            let Ok(root) = self.api.ElementFromHandle(hwnd) else {
                return;
            };
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let Ok(elements) =
                root.FindAllBuildCache(TreeScope_Descendants, &self.controls, &self.cache)
            else {
                return;
            };
            for index in 0..elements.Length().unwrap_or(0) {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(element) = elements.GetElement(index) else {
                    continue;
                };
                if element
                    .CachedIsOffscreen()
                    .is_ok_and(|value| value.as_bool())
                {
                    continue;
                }
                if let Ok(bounds) = element.CachedBoundingRectangle()
                    && let Some(bounds) = to_local(bounds, frame)
                {
                    window.add(bounds, RegionKind::Control);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn layers_expand_by_containment_and_respect_topmost_window() {
        let mut front = WindowRegions {
            handle: 1,
            outer: Region {
                bounds: rect(10, 10, 80, 80),
                kind: RegionKind::Window,
            },
            inner: Vec::new(),
        };
        front.add(rect(12, 20, 79, 79), RegionKind::Client);
        front.add(rect(20, 30, 30, 40), RegionKind::Control);
        front.add(rect(15, 25, 50, 50), RegionKind::Control);
        front.add(rect(20, 30, 30, 40), RegionKind::Control);
        front.add(rect(24, 25, 60, 42), RegionKind::Control);
        front.sort_regions();
        let snapshot = RegionSnapshot {
            screen: rect(0, 0, 100, 100),
            monitors: vec![Monitor {
                bounds: rect(0, 0, 100, 100),
                work: rect(0, 0, 100, 100),
                dpi: 96,
            }],
            windows: RefCell::new(vec![
                front,
                WindowRegions {
                    handle: 2,
                    outer: Region {
                        bounds: rect(1, 1, 90, 90),
                        kind: RegionKind::Window,
                    },
                    inner: vec![Region {
                        bounds: rect(25, 33, 27, 35),
                        kind: RegionKind::Control,
                    }],
                },
            ]),
        };
        let bounds: Vec<_> = snapshot
            .layers_at(POINT { x: 26, y: 34 })
            .into_iter()
            .map(|region| region.bounds)
            .collect();
        assert_eq!(
            bounds,
            vec![
                rect(20, 30, 30, 40),
                rect(15, 25, 50, 50),
                rect(12, 20, 79, 79),
                rect(10, 10, 80, 80),
                rect(0, 0, 100, 100)
            ]
        );
        assert_eq!(
            snapshot.layers_at(POINT { x: 95, y: 95 })[0].kind,
            RegionKind::Screen
        );
    }

    #[test]
    fn dropping_scan_cancels_work_and_rejects_late_updates() {
        let (tx, rx) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let scan = ControlScan {
            rx,
            stopped: stopped.clone(),
        };
        drop(scan);
        assert!(stopped.load(Ordering::Relaxed));
        let window = WindowRegions {
            handle: 1,
            outer: Region {
                bounds: rect(0, 0, 100, 80),
                kind: RegionKind::Window,
            },
            inner: vec![],
        };
        assert!(tx.send((0, window)).is_err());
    }

    #[test]
    fn clips_to_frame_and_translates_negative_screen_coordinates() {
        assert_eq!(
            to_local(rect(-120, 10, 50, 95), rect(-100, 0, 0, 100)),
            Some(rect(0, 10, 100, 95))
        );
    }
}
