//! A stalled driver must not occupy the only F1 slot forever.
use super::*;
use crate::{CaptureScene, Pending};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{PostMessageW, SetTimer},
};

const TIMEOUT: Duration = Duration::from_secs(6);
static NEXT: AtomicUsize = AtomicUsize::new(1);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Permit;
impl Permit {
    fn acquire() -> io::Result<Self> {
        ACTIVE
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 2).then_some(n + 1)
            })
            .map(|_| Self)
            .map_err(|_| io::Error::other("前两次采集仍在等待系统返回，请稍后重试"))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Progress {
    id: usize,
    start: Instant,
    current: Mutex<(&'static str, Instant)>,
    expired: AtomicBool,
}
impl Progress {
    fn new() -> Self {
        let start = Instant::now();
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            start,
            current: Mutex::new(("启动采集", start)),
            expired: AtomicBool::new(false),
        }
    }
    fn enter(&self, name: &'static str) {
        let (last, then) =
            std::mem::replace(&mut *self.current.lock().unwrap(), (name, Instant::now()));
        if then.elapsed() >= Duration::from_millis(250) && !cfg!(test) {
            let id = self.id;
            let elapsed = then.elapsed().as_millis();
            let _ = crate::spawn_task(
                "st-capture-log",
                Box::new(move || crate::diagnostic(&format!("截图 #{id} {last} {elapsed} ms"))),
            );
        }
    }
    fn wait(&self, done: mpsc::Receiver<()>, limit: Duration) -> bool {
        if !matches!(
            done.recv_timeout(limit.saturating_sub(self.start.elapsed())),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return false;
        }
        self.expired.store(true, Ordering::Release);
        true
    }
}

thread_local! {
    static CURRENT: std::cell::RefCell<Option<Arc<Progress>>> = const {std::cell::RefCell::new(None)};
}
pub(crate) fn stage(name: &'static str) -> Result<()> {
    CURRENT.with_borrow(|slot| {
        if let Some(p) = slot {
            if p.expired.load(Ordering::Acquire) {
                return Err(Error::new(E_FAIL, "截图已超时"));
            }
            p.enter(name);
        }
        Ok(())
    })
}

pub struct Job {
    pub task: Pending<CaptureScene>,
    progress: Arc<Progress>,
    // Dropping the sender wakes the observer even on error or shutdown.
    _done: mpsc::Sender<()>,
}
impl Job {
    pub fn id(&self) -> usize {
        self.progress.id
    }
    pub fn expired(&self) -> bool {
        self.progress.expired.load(Ordering::Acquire)
    }
    pub fn start(
        hwnd: HWND,
        work: impl FnOnce() -> Result<CaptureScene> + Send + 'static,
    ) -> io::Result<Self> {
        let permit = Permit::acquire()?;
        let progress = Arc::new(Progress::new());
        let watcher = progress.clone();
        let host = hwnd.0 as usize;
        let (tx, rx) = mpsc::channel();
        crate::spawn_task(
            "st-capture-watch",
            Box::new(move || {
                if watcher.wait(rx, TIMEOUT) {
                    let (name, since) = *watcher.current.lock().unwrap();
                    let id = watcher.id;
                    unsafe {
                        let host = HWND(host as _);
                        if PostMessageW(
                            Some(host),
                            crate::WM_CAPTURE_TIMEOUT,
                            WPARAM(id),
                            LPARAM(0),
                        )
                        .is_err()
                        {
                            SetTimer(Some(host), crate::WM_CAPTURE_TIMEOUT as usize, 50, None);
                        }
                    }
                    crate::diagnostic(&format!(
                        "截图 #{id} 超时 {name} {} ms",
                        since.elapsed().as_millis()
                    ));
                }
            }),
        )?;
        let worker = progress.clone();
        let task = Pending::start(
            "desktop-capture",
            Some((hwnd, crate::WM_CAPTURE_READY, progress.id as isize)),
            Box::new(move || {
                let _permit = permit;
                CURRENT.set(Some(worker.clone()));
                let result = work();
                worker.enter("等待界面处理");
                CURRENT.take();
                result
            }),
        )?;
        Ok(Self {
            task,
            progress,
            _done: tx,
        })
    }
    pub fn into_watch(self) -> Watch {
        self.progress.enter("截图窗口创建");
        Watch(self.progress, self._done)
    }
}

pub struct Watch(Arc<Progress>, mpsc::Sender<()>);
impl Watch {
    pub fn painting(&self) {
        self.0.enter("首次绘制");
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.1.send(());
        self.0.enter("完成");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detached_worker_keeps_its_permit_but_cannot_publish_a_late_frame() -> Result<()> {
        let first = Permit::acquire()?;
        let (resume, wait) = mpsc::channel();
        let old = Pending::start(
            "test-detached",
            None,
            Box::new(move || {
                let _permit = first;
                wait.recv().unwrap();
                Ok(1)
            }),
        )?;
        let Pending { result, worker } = old;
        let old_slot = Arc::downgrade(&result);
        drop(result);
        let retry = Permit::acquire()?;
        assert!(Permit::acquire().is_err());
        let next = Pending::start("test-retry", None, Box::new(|| Ok(2)))?;
        resume.send(()).unwrap();
        worker.join().unwrap();
        assert!(old_slot.upgrade().is_none());
        assert_eq!(next.finish()?, 2);
        let _available = Permit::acquire()?;
        drop(retry);
        Ok(())
    }

    #[test]
    fn timeout_is_local_and_a_dropped_sender_cancels_observation() {
        let old = Progress::new();
        let current = Progress::new();
        let (tx, rx) = mpsc::channel();
        assert!(old.wait(rx, Duration::ZERO));
        assert_ne!(old.id, current.id);
        assert!(!current.expired.load(Ordering::Acquire));
        drop(tx);
        let (tx, rx) = mpsc::channel();
        drop(tx);
        assert!(!current.wait(rx, Duration::ZERO));
        CURRENT.set(Some(Arc::new(old)));
        assert!(stage("test").is_err());
        CURRENT.take();
    }
}
