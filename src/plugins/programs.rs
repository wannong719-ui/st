//! Only idle executables are reused. A checkout owns its private directory until
//! the one-shot child exits, including when F6 and F7 overlap.
use super::runtime::Check;
use super::{Capability, Manager, Manifest, User, error, imports, package, runtime, worker};
use std::{
    fs::{self, File},
    io::{Cursor, Read},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::Mutex,
};
use windows::{
    Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    },
    core::Result,
};

#[derive(Default)]
pub(super) struct Cache {
    ocr: Mutex<Slot>,
    other: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    generation: u64,
    idle: Option<Program>,
}

struct Program {
    digest: String,
    // No write/delete sharing on the EXE. Pin its parent against rename too.
    // Handles must close before TempDir's destructor removes the directory.
    _exe: File,
    _parent: File,
    dir: tempfile::TempDir,
}

impl Program {
    fn prepare(digest: String, exe: &[u8]) -> Result<Self> {
        let dir = runtime::write_program(exe)?;
        let parent = File::options()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(dir.path())?;
        let path = dir.path().join("plugin.exe");
        let mut file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&path)?;
        for handle in [&parent, &file] {
            if handle.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                return Err(error("插件临时文件路径无效"));
            }
        }
        // Compare with the verified bytes through the locked handle, without
        // allocating another model-sized buffer or reopening the path.
        let mut buffer = [0; 32 * 1024];
        if file.metadata()?.len() != exe.len() as u64 {
            return Err(error("插件临时程序校验失败"));
        }
        for chunk in exe.chunks(buffer.len()) {
            let part = &mut buffer[..chunk.len()];
            file.read_exact(part)?;
            if part != chunk {
                return Err(error("插件临时程序校验失败"));
            }
        }
        Ok(Self {
            digest,
            _exe: file,
            _parent: parent,
            dir,
        })
    }

    fn clean(&self) -> bool {
        // Never pass DLLs, settings or other files left by a previous job to another.
        fs::read_dir(self.dir.path()).is_ok_and(|mut files| {
            matches!(files.next(), Some(Ok(f)) if f.file_name() == "plugin.exe")
                && files.next().is_none()
        })
    }
}

// This is only the in-process cache key, never a publisher or import digest.
// Compare every byte range in order. The signed manifest and executable still
// use their original whole-file verification on first load and on cache misses.
fn archive_key(bytes: &[u8]) -> Result<String> {
    if bytes.len() < 8 * 1024 * 1024 {
        return package::digest(bytes);
    }
    let lanes = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    if lanes == 1 {
        return package::digest(bytes);
    }
    std::thread::scope(|scope| {
        let mut chunks = bytes.chunks(bytes.len().div_ceil(lanes));
        let first = chunks.next().unwrap();
        let jobs: Vec<_> = chunks
            .map(|chunk| {
                let task =
                    std::thread::Builder::new().spawn_scoped(scope, move || package::digest(chunk));
                (chunk, task)
            })
            .collect();
        let mut key = package::digest(first)?;
        for (chunk, task) in jobs {
            let part = match task {
                Ok(job) => job.join().map_err(|_| error("插件包校验失败"))??,
                Err(_) => package::digest(chunk)?,
            };
            key.push_str(&part);
        }
        Ok(key)
    })
}

impl Cache {
    pub(super) fn clear(&self) {
        for slot in [&self.ocr, &self.other] {
            let (_, idle) = slot.lock().unwrap().take();
            drop(idle);
        }
    }

    pub(super) fn invoke(
        &self,
        expected: &Manifest,
        data: Vec<u8>,
        check: Check,
    ) -> Result<Vec<u8>> {
        if let Some((_, digest)) = imports::key(&expected.id) {
            let mut job = self.checkout(expected);
            // The local archive digest and DPAPI receipt are checked on every call.
            let bytes = imports::snapshot(expected)?;
            job.prepare(digest.into(), || {
                runtime::check(check)?;
                imports::executable(&bytes, expected)
            })?;
            drop(bytes);
            return job.run(data, check);
        }
        let path = Manager::directory()?.join(format!("{}.stplugin", expected.id));
        self.signed(&path, expected, data, check)
    }

    pub(super) fn signed(
        &self,
        path: &Path,
        expected: &Manifest,
        data: Vec<u8>,
        check: Check,
    ) -> Result<Vec<u8>> {
        let mut job = self.checkout(expected);
        let user = User::current()?;
        let bytes = user.files(|| package::read(path, package::limit(&expected.id)))?;
        if job.program.is_none() {
            runtime::check(check)?;
        }
        if let Some(token) = user.token() {
            return worker::request(&user, token, expected, bytes, data, None, check);
        }
        // Recheck the signature and bind the entire archive, including the
        // compressed EXE, to the exact snapshot inspected on the first call.
        {
            let mut input = Cursor::new(bytes.as_slice());
            let (manifest, mut zip) = package::signed_archive(&mut input)?;
            if manifest != *expected {
                return Err(error("插件已变更，请重新打开 ST"));
            }
            if job.program.is_none() && expected.capability == Capability::Ocr {
                // The first OCR load already has to inflate and verify a large
                // model. Hash the same immutable archive in parallel with it.
                let (digest, exe) = std::thread::scope(|scope| -> Result<_> {
                    let hash =
                        std::thread::Builder::new().spawn_scoped(scope, || archive_key(&bytes));
                    let exe = package::executable(&mut zip, expected)?;
                    let digest = match hash {
                        Ok(task) => task.join().map_err(|_| error("插件包校验失败"))??,
                        Err(_) => archive_key(&bytes)?,
                    };
                    Ok((digest, exe))
                })?;
                runtime::check(check)?;
                job.program = Some(Program::prepare(digest, &exe)?);
            } else {
                let key = archive_key(&bytes)?;
                job.prepare(key, || {
                    runtime::check(check)?;
                    package::executable(&mut zip, expected)
                })?;
            }
        }
        drop(bytes);
        job.run(data, check)
    }

    fn checkout<'a>(&'a self, expected: &'a Manifest) -> Job<'a> {
        let slot = if expected.capability == Capability::Ocr {
            &self.ocr
        } else {
            &self.other
        };
        let (generation, program) = slot.lock().unwrap().take();
        Job {
            slot,
            generation,
            expected,
            program,
        }
    }
}

impl Slot {
    fn take(&mut self) -> (u64, Option<Program>) {
        self.generation = self.generation.wrapping_add(1);
        (self.generation, self.idle.take())
    }
}

struct Job<'a> {
    slot: &'a Mutex<Slot>,
    generation: u64,
    expected: &'a Manifest,
    program: Option<Program>,
}

impl Job<'_> {
    fn prepare(&mut self, digest: String, extract: impl FnOnce() -> Result<Vec<u8>>) -> Result<()> {
        if self
            .program
            .as_ref()
            .is_none_or(|p| p.digest != digest || !p.clean())
        {
            self.program = None;
            self.program = Some(Program::prepare(digest, &extract()?)?);
        }
        Ok(())
    }

    fn run(self, data: Vec<u8>, check: Check) -> Result<Vec<u8>> {
        let program = self.program.as_ref().unwrap();
        let result = runtime::invoke(
            &self.expected.id,
            runtime::command(program.dir.path()),
            data,
            self.expected.output == "image",
            self.expected.capability,
            check,
        );
        // A cancelled process has already been reaped. Keep only its clean,
        // locked executable, so an immediate retry need not unpack it again.
        if result.is_ok() || runtime::check(check).is_err() {
            self.recycle();
        }
        result
    }

    fn recycle(self) {
        if let Some(program) = self.program.filter(Program::clean) {
            let mut slot = self.slot.lock().unwrap();
            // An update, engine switch or newer request can retire a busy job.
            if slot.generation == self.generation {
                slot.idle = Some(program);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{PADDLE, tests::paddle_manifest};

    #[test]
    fn snapshot_key_covers_every_partition_and_tail() -> Result<()> {
        let mut bytes = vec![1; 8 * 1024 * 1024 + 3];
        let key = archive_key(&bytes)?;
        assert_eq!(key, archive_key(&bytes)?);
        for n in [
            0,
            bytes.len() / 4,
            bytes.len() / 2,
            bytes.len() * 3 / 4,
            bytes.len() - 1,
        ] {
            bytes[n] ^= 1;
            assert_ne!(key, archive_key(&bytes)?);
            bytes[n] ^= 1;
        }
        Ok(())
    }

    // These tests exercise file lifetime without launching an executable.
    #[test]
    fn reuse_locks_the_file_and_rejects_changed_contents() -> Result<()> {
        let cache = Cache::default();
        let m = paddle_manifest();
        let mut job = cache.checkout(&m);
        job.prepare("first".into(), || Ok(vec![1; 65000]))?;
        let path = job.program.as_ref().unwrap().dir.path().to_owned();
        job.recycle();
        assert!(fs::write(path.join("plugin.exe"), b"changed").is_err());
        assert!(fs::remove_file(path.join("plugin.exe")).is_err());
        assert!(fs::rename(&path, path.with_extension("moved")).is_err());
        let mut job = cache.checkout(&m);
        job.prepare("first".into(), || panic!("cache miss"))?;
        job.recycle();
        fs::write(path.join("extra.txt"), b"left by child")?;
        let mut job = cache.checkout(&m);
        job.prepare("first".into(), || Ok(vec![1; 65000]))?;
        assert!(!path.exists());
        let second = job.program.as_ref().unwrap().dir.path().to_owned();
        job.recycle();
        let mut job = cache.checkout(&m);
        job.prepare("changed".into(), || Ok(vec![2]))?;
        assert!(!second.exists());
        let third = job.program.as_ref().unwrap().dir.path().to_owned();
        job.recycle();
        drop(cache);
        assert!(!third.exists());
        Ok(())
    }

    #[test]
    fn concurrent_jobs_cannot_repopulate_retired_slots() -> Result<()> {
        let mut manager = Manager::default();
        let m = paddle_manifest();
        manager.installed.insert(m.id.clone(), m.clone());
        let mut other = m.clone();
        other.capability = Capability::Image;
        let checkout = |manifest| -> Result<_> {
            let mut job = manager.programs.checkout(manifest);
            job.prepare("test".into(), || Ok(vec![1]))?;
            Ok(job)
        };
        let first = checkout(&m)?;
        let second = checkout(&m)?;
        let path = first.program.as_ref().unwrap().dir.path().to_owned();
        second.recycle();
        first.recycle();
        assert!(!path.exists());
        checkout(&other)?.recycle();
        let mut current = manager.programs.checkout(&m);
        current.prepare("test".into(), || panic!("unrelated job evicted OCR"))?;
        let settings = crate::settings::Settings::default();
        let mut disabled = settings.clone();
        disabled.plugins.entry(PADDLE.into()).or_default().enabled = false;
        manager.invalidate_programs(&settings, &disabled);
        current.recycle();
        assert!(manager.programs.checkout(&m).program.is_none());
        checkout(&m)?.recycle();
        let mut windows = settings.clone();
        windows.ocr_engine = crate::settings::OcrEngine::Windows;
        manager.invalidate_programs(&settings, &windows);
        assert!(manager.programs.checkout(&m).program.is_none());
        checkout(&m)?.recycle();
        let previous = manager.clone();
        manager.update_installed(Manager::default());
        assert!(previous.programs.checkout(&m).program.is_none());
        Ok(())
    }

    #[test]
    #[ignore = "run alone with ST_CACHE_PACKAGE pointing to a signed PaddleOCR package"]
    fn signed_ocr_cache() -> Result<()> {
        use crate::plugins::{LayoutReply, protocol};
        use std::time::Instant;
        assert!(!crate::admin::elevated());
        let source = std::env::var_os("ST_CACHE_PACKAGE").unwrap();
        let original = fs::read(source)?;
        let (m, _) = package::inspect(&original, None)?;
        assert_eq!(m.capability, Capability::Ocr);
        let temp = tempfile::tempdir()?;
        crate::data::preview_install(temp.path().to_owned());
        let dir = Manager::directory()?;
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.stplugin", m.id));
        fs::write(&path, &original)?;
        let manager = Manager::at(&dir)?;
        let cache = &manager.programs;
        let cached_path = || {
            cache
                .ocr
                .lock()
                .unwrap()
                .idle
                .as_ref()
                .map(|p| p.dir.path().to_owned())
        };
        let png = fs::read("performance/2026-12-25/source.png")?;
        let frame = crate::output::decode_image(&png, image::ImageFormat::Png)?;
        let mut baseline = None;
        for i in 0..=6 {
            for j in 0..3 {
                let mode = ["original", "miss", "hit"][(i + j) % 3];
                if mode == "miss" {
                    cache.clear();
                }
                let before = cached_path();
                let start = Instant::now();
                let data = protocol::Request::Layout(crate::output::png_bytes(&frame)?)
                    .encode(&Default::default())?;
                let reply = if mode == "original" {
                    let user = User::current()?;
                    let bytes = user.files(|| package::read(&path, package::limit(&m.id)))?;
                    runtime::run_signed(bytes, &m, data, None)?
                } else {
                    manager.clone().invoke(&m.id, data)?
                };
                let protocol::Reply::Layout(payload) = protocol::parse(&reply)? else {
                    panic!("expected layout")
                };
                let layout = LayoutReply::parse(payload, frame.width as i32, frame.height as i32)?;
                let ms = start.elapsed().as_secs_f64() * 1000.;
                assert!(!layout.lines.is_empty());
                assert_eq!(
                    baseline.get_or_insert_with(|| layout.lines.clone()),
                    &layout.lines
                );
                if mode == "hit" {
                    assert!(before.is_some() && before == cached_path());
                }
                println!("cache,{i},{mode},{ms:.2}");
            }
        }
        // Alter just the payload, leaving the signed manifest and version intact.
        let mut broken = original.clone();
        let offset = {
            let mut input = Cursor::new(original.as_slice());
            let mut zip = package::archive(&mut input).unwrap();
            zip.by_name("plugin.exe").unwrap().data_start() as usize
        };
        broken[offset + 10] ^= 1;
        let old = cached_path().unwrap();
        let image = protocol::Request::Image(png).encode(&Default::default())?;
        fs::write(&path, broken)?;
        assert!(manager.invoke(&m.id, image.clone()).is_err());
        assert!(!old.exists() && cached_path().is_none());
        fs::write(&path, original)?;
        assert!(!runtime::text(&manager.invoke(&m.id, image.clone())?)?.is_empty());
        let old = cached_path().unwrap();
        fs::remove_file(&path)?;
        assert!(manager.invoke(&m.id, image).is_err());
        assert!(!old.exists());
        Ok(())
    }
}
