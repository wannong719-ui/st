//! One-shot installation of explicitly selected extensions. Never start the tray,
//! run downloaded code, or accept a URL or destination from the command line.
use super::*;
use std::time::Duration;
use windows::{
    Win32::{
        Foundation::E_ABORT,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        },
        UI::{
            Shell::{CLSID_ProgressDialog, IProgressDialog, PROGDLG_NOTIME},
            WindowsAndMessaging::{
                IDOK, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_OKCANCEL, MessageBoxW,
            },
        },
    },
    core::{HSTRING, w},
};

pub(crate) const FLAG: &str = "--setup-plugins";
const PICK: &str = "st.textpick";
const OPTIONS: &[&str] = &[
    PICK,
    PADDLE,
    PADDLE_TINY,
    PADDLE_MEDIUM,
    "st.scroll",
    "st.recording",
    "st.qrcode",
    "st.translate",
    WATERMARK,
];

// Keep textpick ahead of its engine even if arguments arrive out of order.
fn selection(args: &[String]) -> Result<Vec<&'static str>> {
    let ids: Vec<_> = OPTIONS
        .iter()
        .copied()
        .filter(|id| args.iter().any(|s| s == id))
        .collect();
    let engines = ids
        .iter()
        .filter(|&&id| matches!(id, PADDLE | PADDLE_TINY | PADDLE_MEDIUM))
        .count();
    if ids.len() != args.len() || engines != usize::from(ids.contains(&PICK)) {
        return Err(error("无效的安装选项"));
    }
    Ok(ids)
}

pub(crate) fn run() -> Result<()> {
    let args = std::env::args_os()
        .skip(2)
        .map(|s| s.into_string().map_err(|_| error("无效的安装选项")))
        .collect::<Result<Vec<_>>>()?;
    let ids = selection(&args)?;
    if ids.is_empty() {
        return Ok(());
    }
    if !crate::channel::STABLE || crate::admin::elevated() {
        return Err(error("请用普通用户权限运行安装版 ST"));
    }
    let root = crate::updates::install_dir()?.ok_or_else(|| error("未找到安装版 ST"))?;
    let _instance =
        crate::settings::SingleInstance::enter(false)?.ok_or_else(|| error("ST 正在运行"))?;
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let _apartment = crate::ComApartment;
    crate::data::initialize()?;
    let dir = Manager::directory()?;
    if dir != root.join("Data/plugins") {
        return Err(error("安装目录已改变"));
    }
    let result = install(&dir, &ids, distribution::refresh_in, confirm, fetch);
    let message = match result {
        Ok(failed) if failed.is_empty() => return Ok(()),
        Ok(failed) => format!("以下扩展未能安装\n{}", failed.join("\n")),
        Err(e) => e.message(),
    };
    let text = format!(
        "ST 主程序已安装。\n\n{message}\n\n稍后可在设置的「扩展管理」或「图文识别」中重试。"
    );
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("ST · 可选扩展"),
            MB_ICONWARNING | MB_OK,
        )
    };
    Ok(())
}

pub(super) fn install(
    dir: &Path,
    ids: &[&str],
    refresh: impl FnOnce(&Path) -> Result<Catalog>,
    approve: impl FnOnce(&[DownloadPrompt]) -> bool,
    mut download: impl FnMut(&Release) -> Result<Vec<u8>>,
) -> Result<Vec<String>> {
    let mut manager = Manager::at(dir)?;
    // Reinstall is additive. Do not update, re-enable or undo a rollback.
    if ids.iter().all(|id| manager.installed.contains_key(*id)) {
        return Ok(Vec::new());
    }
    let mut settings = Settings::load()?;
    manager.set_catalog(refresh(dir).map_err(|e| error(catalog_error(&e)))?);
    let mut failed = Vec::new();
    let mut prompts = Vec::new();
    for &id in ids {
        if manager.installed.contains_key(id) {
            continue;
        }
        if matches!(id, PADDLE | PADDLE_TINY | PADDLE_MEDIUM)
            && !manager.installed.contains_key(PICK)
            && !prompts.iter().any(|p: &DownloadPrompt| p.id == PICK)
        {
            continue;
        }
        if let Some(prompt) = manager.download_prompt(id) {
            prompts.push(prompt);
        } else {
            failed.push(format!("{id}（暂无兼容版本）"));
        }
    }
    if !prompts.is_empty() && !approve(&prompts) {
        return Ok(Vec::new());
    }
    for prompt in prompts {
        if prompt.profile.category == Category::Ocr && !manager.installed.contains_key(PICK) {
            continue;
        }
        let release = &manager.catalog[&prompt.id];
        let mut next = manager.clone();
        match download(release).and_then(|bytes| next.install(dir, bytes, Some(release), false)) {
            Ok(_) => {
                if let Some(updated) = next.install_settings(&manager, &settings) {
                    updated.write()?;
                    settings = updated;
                }
                manager = next;
            }
            Err(e) if e.code() == E_ABORT => break,
            Err(e) => failed.push(format!("{} · {}", prompt.name, e.message())),
        }
    }
    Ok(failed)
}

fn confirm(prompts: &[DownloadPrompt]) -> bool {
    let total = prompts.iter().map(|p| p.size).sum::<usize>() as f64 / 1048576.;
    let mut text = format!("从官方目录下载以下插件，共 {total:.2} MiB？\n");
    for p in prompts {
        let action = if p.activates_engine() {
            "，设为默认识别引擎"
        } else if p.current.is_some() {
            "，保留已有设置"
        } else if !p.profile.default_enabled {
            "，需手动启用"
        } else {
            "，自动启用"
        };
        text.push_str(&format!(
            "\n{} v{}  {:.2} MiB{action}",
            p.name,
            p.version,
            p.size as f64 / 1048576.
        ));
    }
    text.push_str("\n\n插件以普通用户权限运行，无沙箱，可访问文件和网络。");
    if prompts
        .iter()
        .any(|p| matches!(p.id.as_str(), "st.scroll" | "st.recording"))
    {
        text.push_str("\n长截图和录制可采集屏幕、显示窗口及保存文件。");
    }
    text.push_str("\n取消将跳过下载，ST 主程序仍可使用。");
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("ST · 确认下载"),
            MB_OKCANCEL | MB_ICONINFORMATION,
        ) == IDOK
    }
}

struct Progress(IProgressDialog);
impl Drop for Progress {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.StopProgressDialog();
        }
    }
}

fn fetch(release: &Release) -> Result<Vec<u8>> {
    let progress = unsafe {
        let dialog: IProgressDialog =
            CoCreateInstance(&CLSID_ProgressDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(w!("ST · 下载可选扩展"))?;
        dialog.StartProgressDialog(None, None, PROGDLG_NOTIME, None)?;
        Progress(dialog)
    };
    unsafe {
        progress
            .0
            .SetLine(1, &HSTRING::from(&release.manifest.name), false, None)?;
        progress.0.SetLine(
            2,
            w!("取消将跳过剩余下载，已安装的扩展会保留。"),
            false,
            None,
        )?;
    }
    let update = |n: usize| unsafe {
        if progress.0.HasUserCancelled().as_bool() {
            return Err(Error::from_hresult(E_ABORT));
        }
        progress.0.SetProgress64(n as u64, release.size as u64)
    };
    distribution::download_with(
        || {
            update(0)?;
            let response =
                network::get_cancellable("github.com", &release.path(), release.size, update)?;
            update(release.size)?;
            Ok(response)
        },
        Duration::from_millis(600),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_unique_options_and_one_engine_with_textpick() {
        let parse =
            |args: &[&str]| selection(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        for engine in [PADDLE, PADDLE_MEDIUM, PADDLE_TINY] {
            assert_eq!(
                parse(&[engine, "st.scroll", PICK]).unwrap(),
                [PICK, engine, "st.scroll"]
            );
            assert!(parse(&[engine]).is_err());
        }
        for invalid in [
            &[PICK][..],
            &[PICK, PADDLE, PADDLE_TINY],
            &["st.qrcode", "st.qrcode"],
            &["st.unknown"],
            &["../test"],
            &["https://example.org"],
        ] {
            assert!(parse(invalid).is_err());
        }
        assert_eq!(parse(&OPTIONS[4..]).unwrap(), &OPTIONS[4..]);
    }

    #[test]
    fn empty_selection_never_creates_storage_or_connects() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("plugins");
        assert!(
            install(
                &dir,
                &selection(&[])?,
                |_| panic!(),
                |_| panic!(),
                |_| panic!()
            )?
            .is_empty()
        );
        assert!(!dir.exists());
        Ok(())
    }

    #[test]
    #[ignore = "downloads signed textpick and the tiny OCR engine to an isolated store"]
    fn published_setup_download() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        crate::data::preview_install(tmp.path().to_path_buf());
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        let _apartment = crate::ComApartment;
        let dir = Manager::directory()?;
        let ids = [PICK, PADDLE_TINY];
        let failed = install(
            &dir,
            &ids,
            distribution::refresh_in,
            |prompts| {
                assert!(prompts.iter().map(|p| p.id.as_str()).eq(ids));
                for p in prompts {
                    println!("{} v{} {} bytes", p.id, p.version, p.size);
                }
                true
            },
            fetch,
        )?;
        assert!(failed.is_empty(), "{failed:?}");
        let mgr = Manager::at(&dir)?;
        let settings = Settings::load()?;
        assert_eq!(mgr.installed.len(), 2);
        assert!(ids.iter().all(|id| mgr.enabled(id, &settings)));
        assert_eq!(settings.ocr_engine.id(), Some(PADDLE_TINY));
        Ok(())
    }
}
