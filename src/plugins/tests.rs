use super::*;

// API requests include ?ref=catalog. Local fixtures mirror only the URL path.
fn fixture_path(path: &str) -> &str {
    path.split_once('?').map_or(path, |(path, _)| path)
}

#[test]
#[ignore = "run the test binary as administrator in the signed QR fixture directory"]
fn elevated_signed_qrcode() -> Result<()> {
    assert!(crate::admin::elevated());
    assert!(!can_replace_in(std::process::id()));
    let user = User::current()?;
    assert!(user.token().is_some());
    let (path, manifest, png) = user.files(|| {
        assert!(!crate::admin::elevated());
        let dir = std::env::current_dir()?;
        let store = tempfile::tempdir()?;
        let path = dir.join("qrcode-1.0.0.stplugin");
        let fixture = |_: &str, path: &str, limit| {
            let path = fixture_path(path);
            package::read(&dir.join(path.rsplit('/').next().unwrap()), limit)
        };
        let mut manager = Manager::at(store.path())?;
        manager.set_catalog(fetch_catalog(store.path(), fixture)?);
        manager.apply(store.path(), Command::Download("st.qrcode".into()), fixture)?;
        let cached = Manager::at(store.path())?;
        assert!(cached.catalog.contains_key("st.qrcode"));
        assert!(
            cached
                .rows(&Settings::default())
                .iter()
                .any(|row| row.id == "st.qrcode" && row.installed)
        );
        Ok((
            path,
            cached.installed["st.qrcode"].clone(),
            fs::read(dir.join("qr.png"))?,
        ))
    })?;
    assert!(crate::admin::elevated());
    let reply = programs::Cache::default().signed(
        &path,
        &manifest,
        Request::Image(png).encode(&Default::default())?,
        None,
    )?;
    assert_eq!(runtime::text(&reply)?, "ST local plugin test");
    assert!(crate::admin::elevated());
    Ok(())
}

#[test]
#[ignore = "requires access to the published plugin catalog on GitHub"]
fn published_catalog_refresh() -> Result<()> {
    User::current()?.files(|| {
        let tmp = tempfile::tempdir()?;
        fs::create_dir_all(tmp.path())?;
        let mut manager = Manager::default();
        let status = manager.set_catalog(distribution::refresh_in(tmp.path())?);
        println!("{status}");
        assert!(!manager.catalog.is_empty());
        let cached = Manager::at(tmp.path())?;
        assert!(cached.catalog.keys().eq(manager.catalog.keys()));
        Ok(())
    })
}

pub(super) fn paddle_manifest() -> Manifest {
    Manifest {
        capability: Capability::Ocr,
        category: Some(Category::Ocr),
        icon: Some(Icon::Ocr),
        default_enabled: None,
        id: PADDLE.into(),
        name: "PaddleOCR".into(),
        description: "离线识别横排中文和英文，无需安装系统语言包".into(),
        version: Version::new(0, 1, 0),
        min_st_version: Version::new(0, 3, 0),
        api_version: 3,
        platform: "windows-x86_64".into(),
        author: "ST".into(),
        mode: "once".into(),
        input: "image".into(),
        output: "text".into(),
        entrypoints: vec!["screenshot".into()],
        network: false,
        permissions: vec![],
        settings: None,
        executable_sha256: "0".repeat(64),
    }
}

#[test]
fn installing_paddle_enables_it_and_selects_it_only_on_install() {
    use crate::settings::OcrEngine;
    let mut before = Manager::default();
    let manifest = paddle_manifest();
    before.catalog.insert(
        PADDLE.into(),
        Release {
            manifest: manifest.clone(),
            sha256: "0".repeat(64),
            size: 1024,
        },
    );
    let prompt = before.download_prompt(PADDLE).unwrap();
    assert!(prompt.activates_engine());
    let mut old_install = before.clone();
    old_install.incompatible.insert(
        PADDLE.into(),
        package::Legacy {
            id: PADDLE.into(),
            name: "PaddleOCR".into(),
            api_version: 1,
            category: Some(Category::Ocr),
            version: Version::new(0, 0, 1),
            default_enabled: Some(true),
        },
    );
    let migration = old_install.download_prompt(PADDLE).unwrap();
    assert!(!migration.activates_engine());
    assert_eq!(migration.current, Some(Version::new(0, 0, 1)));
    assert_eq!(old_install.updates(Category::Ocr, true), [migration]);
    assert!(old_install.updates(Category::Extension, false).is_empty());
    assert!(old_install.migration_notice(Category::Extension).is_none());
    let mut mismatch = old_install.clone();
    mismatch.catalog.get_mut(PADDLE).unwrap().manifest.category = Some(Category::Extension);
    assert!(mismatch.download_prompt(PADDLE).is_none());
    assert!(mismatch.rows(&Settings::default()).is_empty());
    let mut replacement = before.clone();
    replacement
        .installed
        .insert(PADDLE.into(), manifest.clone());
    let mut prefs = Settings {
        ocr_engine: OcrEngine::Windows,
        ..Default::default()
    };
    prefs.plugins.entry(PADDLE.into()).or_default().enabled = false;
    assert!(replacement.install_settings(&old_install, &prefs).is_none());
    assert_eq!(replacement.recognition(&prefs), Recognition::Windows);
    assert_eq!(
        prompt.description,
        "离线识别横排中文和英文，无需安装系统语言包"
    );
    assert_eq!(prompt.description, manifest.description);
    let mut after = before.clone();
    after.installed.insert(PADDLE.into(), manifest);
    assert!(after.download_prompt(PADDLE).is_none());
    assert_eq!(
        after.rows(&Settings::default())[0].description,
        prompt.description
    );
    let release = after.catalog.get_mut(PADDLE).unwrap();
    release.manifest.version = Version::new(0, 2, 0);
    release.manifest.description = "新版引擎简介".into();
    let update = after.download_prompt(PADDLE).unwrap();
    assert!(!update.activates_engine());
    assert_eq!(update.description, "新版引擎简介");
    assert_eq!(update.current, Some(prompt.version));
    assert_eq!(update.version, Version::new(0, 2, 0));
    after.catalog.get_mut(PADDLE).unwrap().sha256 = "1".repeat(64);
    assert_ne!(after.download_prompt(PADDLE).unwrap(), update);

    let mut old = Settings {
        ocr_engine: OcrEngine::Windows,
        ocr_fallback: false,
        ..Settings::default()
    };
    old.plugins.insert(
        PADDLE.into(),
        Tool {
            enabled: false,
            pinned: false,
        },
    );
    let new = after.install_settings(&before, &old).unwrap();
    assert_eq!(
        after.recognition(&new),
        Recognition::Plugin {
            id: PADDLE.into(),
            fallback: false
        }
    );
    assert!(after.rows(&new)[0].tool.enabled);
    assert!(!new.plugins[PADDLE].pinned);
    assert!(before.install_settings(&after, &old).is_none());
    assert!(before.install_settings(&before, &old).is_none());
    let mut updated = after.clone();
    updated.installed.get_mut(PADDLE).unwrap().version = Version::new(0, 2, 0);
    assert!(updated.install_settings(&after, &old).is_none());
    assert!(after.install_settings(&updated, &old).is_none());

    let mut qr = after.installed[PADDLE].clone();
    qr.id = "st.qrcode".into();
    qr.capability = Capability::Image;
    qr.category = Some(Category::Extension);
    old.toolbar_order = vec!["st.translate".into(), "ocr".into()];
    old.plugins.insert(
        qr.id.clone(),
        Tool {
            enabled: false,
            pinned: false,
        },
    );
    updated.installed.insert(qr.id.clone(), qr);
    let enabled = updated.install_settings(&after, &old).unwrap();
    assert_eq!(enabled.toolbar_order, ["st.translate", "ocr", "st.qrcode"]);
    assert!(updated.install_settings(&updated, &enabled).is_none());
    assert!(enabled.plugins["st.qrcode"].enabled);
    assert!(!enabled.plugins["st.qrcode"].pinned);
    assert!(!enabled.plugins[PADDLE].enabled);
    assert_eq!(enabled.ocr_engine, OcrEngine::Windows);
}

#[test]
fn inaccessible_store_is_not_an_empty_installation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("plugins");
    assert!(Manager::at(&path)?.installed.is_empty());
    fs::write(&path, b"not a directory")?;
    assert!(Manager::at(&path).is_err());
    Ok(())
}

#[test]
fn invalid_catalog_never_replaces_cache_or_downgrades() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let cache = tmp.path().join("catalog-v3.dat");
    fs::write(&cache, b"previous")?;
    let requests = std::cell::RefCell::new(Vec::new());
    let result = fetch_catalog(tmp.path(), |host, path, limit| {
        requests
            .borrow_mut()
            .push((host.to_owned(), path.to_owned()));
        if host == "raw.githubusercontent.com" && path.ends_with("index.json") {
            return Err(Error::from(
                windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult(),
            ));
        }
        if path.contains("index.sig") {
            assert_eq!(limit, package::SIGNATURE_BYTES);
            Ok(vec![0; limit])
        } else {
            assert_eq!(limit, package::MAX_INDEX);
            Ok(b"{}".to_vec())
        }
    });
    assert!(catalog_error(&result.err().unwrap()).contains("校验失败"));
    let calls = requests.into_inner();
    assert_eq!(calls.len(), 6);
    for (pair, (host, prefix, suffix)) in calls.as_chunks::<2>().0.iter().zip([
        ("wannong719-ui.github.io", "/st-plugins/v3.4/", ""),
        (
            "raw.githubusercontent.com",
            "/wannong719-ui/st-plugins/refs/heads/catalog/v3.4/",
            "",
        ),
        (
            "api.github.com",
            "/repos/wannong719-ui/st-plugins/contents/v3.4/",
            "?ref=catalog",
        ),
    ]) {
        for ((actual_host, path), name) in pair.iter().zip(["index.sig", "index.json"]) {
            assert_eq!(actual_host, host);
            assert_eq!(*path, format!("{prefix}{name}{suffix}"));
        }
    }
    assert_eq!(fs::read(cache)?, b"previous");
    Ok(())
}

#[test]
fn missing_signatures_never_load_pre_080_catalogs() {
    let tmp = tempfile::tempdir().unwrap();
    let calls = std::cell::Cell::new(0);
    let result = fetch_catalog(tmp.path(), |_, path, _| {
        assert!(path.contains("/v3.4/index.sig"));
        calls.set(calls.get() + 1);
        Err(Error::from_hresult(
            windows::Win32::Foundation::HTTP_E_STATUS_NOT_FOUND,
        ))
    });
    assert!(result.is_err());
    assert_eq!(calls.get(), 3);
}

#[test]
fn retired_imports_are_ignored_even_with_a_saved_approval() -> Result<()> {
    let store = tempfile::tempdir()?;
    let dir = store.path().join("imported");
    fs::create_dir(&dir)?;
    let digest = "a".repeat(64);
    let manifest = serde_json::json!({
        "api_version":3,"capability":"image","id":"demo.test","name":"Demo","description":"Old import",
        "version":"1.0.0","author":"Demo","min_st_version":"0.6.0",
        "platform":"windows-x86_64","mode":"once","input":"image","output":"text",
        "entrypoints":["screenshot"],"network":false,"executable_sha256":"0".repeat(64)
    });
    let receipt = serde_json::json!({
        "icon":null,"channel":crate::settings::data_folder(),
        "digest":digest,"manifest":manifest.to_string()
    });
    let sealed = crate::protection::protect(receipt.to_string().as_bytes(), true)?;
    let approval = dir.join("pkg-demo.test.approval");
    let archive = dir.join(format!("{digest}.stplugin"));
    fs::write(&approval, &sealed)?;
    fs::write(&archive, b"old package")?;
    fs::write(store.path().join("st.demo.stplugin"), b"unsigned")?;
    let manager = Manager::at(store.path())?;
    assert!(manager.installed.is_empty());
    assert!(manager.rows(&Settings::default()).is_empty());
    assert!(configuration::load(&format!("demo.test@{digest}")).is_err());
    assert_eq!(fs::read(approval)?, sealed);
    assert_eq!(fs::read(archive)?, b"old package");
    Ok(())
}

#[test]
fn development_is_opt_in() {
    assert!(configure(&["st".into()]).is_ok());
    assert!(!development());
    assert!(
        Manager::directory()
            .unwrap()
            .ends_with(Path::new(crate::channel::ID.folder).join("plugins"))
    );
    assert!(configure(&["st".into(), "--dev-plugins".into()]).is_err());
    assert!(configure(&["st".into(), "--dev-plugins".into(), "--extensions".into()]).is_err());
    #[cfg(not(st_channel = "dev"))]
    assert!(configure(&["st".into(), "--dev-plugins".into(), "dev.toml".into()]).is_err());
    assert!(!development());
}

#[cfg(st_channel = "dev")]
#[test]
fn local_catalog_is_isolated_and_refreshable() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let config = tmp.path().join("dev.toml");
    let entry = r#"
        [[plugins]]
        api_version = 3
        capability = "image"
        id = "st.test"
        name = "示例"
        description = "本地测试"
        version = "1.0.0"
        executable = "demo.exe"
    "#;
    fs::write(&config, entry)?;
    assert!(Manager::local(&config).is_err());
    fs::write(tmp.path().join("demo.exe"), [])?;
    if crate::admin::elevated() {
        assert!(Manager::local(&config).is_err());
        return Ok(());
    }
    let manager = Manager::local(&config)?;
    let mut s = Settings::default();
    assert_eq!(manager.shortcuts(&s)[0].id, "st.test");
    s.plugins.entry("st.test".into()).or_default().enabled = false;
    assert!(manager.shortcuts(&s).is_empty());
    assert!(!manager.rows(&s)[0].tool.enabled);
    for cmd in [
        Command::Download("st.test".into()),
        Command::Remove("st.test".into()),
        Command::Rollback("st.test".into()),
    ] {
        assert!(manager.clone().execute(cmd).is_err());
    }
    for bad in [
        entry.repeat(2),
        entry.replace("api_version = 3", ""),
        entry.replace("api_version = 3", "api_version = 2"),
        entry.replace("st.test", "st.abc/def"),
        entry.replace("demo.exe", "../demo.exe"),
        entry.replace("demo.exe", "demo.cmd"),
        entry.replace("demo.exe", "C:/Windows/System32/cmd.exe"),
    ] {
        fs::write(&config, bad)?;
        assert!(manager.clone().execute(Command::ReloadLocal).is_err());
        assert_eq!(manager.rows(&s)[0].name, "示例");
    }
    fs::write(&config, entry.replace("示例", "新名称"))?;
    let Outcome::Updated(next, _) = manager.execute(Command::ReloadLocal)? else {
        panic!()
    };
    assert_eq!(next.rows(&s)[0].name, "新名称");
    assert!(!next.rows(&s)[0].tool.enabled);
    assert!(next.installed.is_empty() && next.catalog.is_empty());
    let keys = crate::active_keys(&s, &next)?;
    assert!(keys[crate::SELECTION_INDEX].is_none());
    assert!(keys[crate::HISTORY_INDEX].is_some());
    fs::write(
        tmp.path().join("settings.json"),
        r#"{"fields":[{"key":"source","kind":"choice","choices":["中","英"],"default":"中","label":"源"},{"key":"target","kind":"choice","choices":["中","英"],"default":"英","label":"目标"}]}"#,
    )?;
    fs::write(
        &config,
        entry
            .replace("st.test", "st.translate")
            .replace("image", "translate")
            .replace("name =", "settings = \"settings.json\"\nname ="),
    )?;
    let translation = Manager::local(&config)?;
    assert!(crate::active_keys(&s, &translation)?[crate::SELECTION_INDEX].is_some());
    s.plugins.entry("st.translate".into()).or_default().enabled = false;
    let disabled = crate::active_keys(&s, &translation)?;
    assert!(disabled[crate::SELECTION_INDEX].is_none());
    assert_eq!(disabled[crate::HISTORY_INDEX], keys[crate::HISTORY_INDEX]);
    Ok(())
}

#[cfg(st_channel = "dev")]
#[test]
#[ignore = "run st-plugins/Dev.ps1 -Test in a dedicated process"]
fn local_picked_translation() -> Result<()> {
    let Ok(path) = std::env::var("ST_DEV_TEST_CONFIG") else {
        return Ok(());
    };
    configure(&["st".into(), "--dev-plugins".into(), path])?;
    check_translation(
        Manager::load()?,
        std::env::var_os("ST_IMAGE_TRANSLATION_FIXTURE"),
    )
}

#[cfg(st_channel = "dev")]
#[test]
#[ignore = "run alone with ST_TEST_SIGNED_TRANSLATE pointing to the signed translation package"]
fn signed_ocr_translation() -> Result<()> {
    let root = tempfile::tempdir()?;
    crate::data::preview_install(root.path().to_path_buf());
    let dir = Manager::directory()?;
    fs::create_dir_all(&dir)?;
    fs::copy(
        std::env::var_os("ST_TEST_SIGNED_TRANSLATE").unwrap(),
        dir.join("st.translate.stplugin"),
    )?;
    check_translation(Manager::load()?, None)
}

#[cfg(st_channel = "dev")]
fn check_translation(manager: Manager, fixture: Option<std::ffi::OsString>) -> Result<()> {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        time::Duration,
    };
    assert!(
        manager
            .translate_ocr("st.translate", "test", "自动检测".into(), "简体中文".into())
            .is_err()
    );
    let frame = Frame {
        width: 2,
        height: 2,
        pixels: vec![255; 16],
        bounds: Default::default(),
    };
    // No OCR or remote request should run before setup. The bogus engine
    // makes any accidental OCR attempt fail the test.
    let capture = || {
        manager.run(
            "st.translate",
            &frame,
            Recognition::Plugin {
                id: "missing-engine".into(),
                fallback: false,
            },
        )
    };
    assert!(matches!(capture()?, Outcome::TranslationSetup));
    assert!(configuration::load("st.translate")?.is_none());
    for (key, value) in [("base_url", "http://127.0.0.1/v1"), ("model", "test")] {
        configuration::save(
            "st.translate",
            configuration::Values::from([(key.into(), value.into())]),
        )?;
        assert!(matches!(capture()?, Outcome::TranslationSetup));
    }
    let mock_translation =
        |expected: String, status: &'static str, languages: &'static str| -> Result<_> {
            let server = TcpListener::bind("127.0.0.1:0")?;
            configuration::save(
                "st.translate",
                configuration::Values::from([
                    (
                        "base_url".into(),
                        format!("http://{}/v1", server.local_addr()?),
                    ),
                    ("model".into(), "test".into()),
                    ("api_key".into(), String::new()),
                    ("target".into(), "简体中文".into()),
                    ("input_target".into(), "英语".into()),
                    ("show_original".into(), "true".into()),
                ]),
            )?;
            let mock = std::thread::spawn(move || {
                let (mut conn, _) = server.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut data = vec![];
                let mut chunk = [0; 4096];
                let detect = loop {
                    let n = conn.read(&mut chunk).unwrap();
                    assert_ne!(n, 0);
                    data.extend_from_slice(&chunk[..n]);
                    if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n")
                        && let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&data[i + 4..])
                    {
                        assert_eq!(msg["messages"][1]["content"], expected);
                        assert!(
                            msg["messages"][0]["content"]
                                .as_str()
                                .unwrap()
                                .contains(languages)
                        );
                        break msg["messages"][0]["content"]
                            .as_str()
                            .unwrap()
                            .contains("ST_SOURCE=");
                    }
                };
                let body = if detect {
                    r#"{"choices":[{"message":{"content":"ST_SOURCE=en\n你好，世界"}}]}"#
                } else {
                    r#"{"choices":[{"message":{"content":"你好，世界"}}]}"#
                };
                write!(
                    conn,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            Ok(mock)
        };
    // Fetch is explicit. It must use the current form values without persisting them.
    let models = TcpListener::bind("127.0.0.1:0")?;
    let Outcome::Editor(mut editor) = manager.open_editor("st.translate")? else {
        panic!()
    };
    let saved = configuration::load("st.translate")?;
    editor.values.insert(
        "base_url".into(),
        format!("http://{}/v1", models.local_addr()?),
    );
    editor.values.insert("model".into(), String::new());
    let mock = std::thread::spawn(move || {
        let (mut conn, _) = models.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 1024];
        while !request.windows(4).any(|s| s == b"\r\n\r\n") {
            let n = conn.read(&mut chunk).unwrap();
            assert_ne!(n, 0);
            request.extend_from_slice(&chunk[..n]);
            assert!(request.len() <= 16384);
        }
        assert!(request.starts_with(b"GET /v1/models "));
        let body = r#"{"data":[{"id":"test-model"}]}"#;
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });
    let fetch = configuration::Action::Fetch(2);
    let Outcome::Checked(_, names) =
        manager.check_settings("st.translate", fetch, editor.values, Some("model".into()))?
    else {
        panic!()
    };
    mock.join().unwrap();
    assert_eq!(names, ["test-model"]);
    assert_eq!(configuration::load("st.translate")?, saved);
    let mock = mock_translation("Hello".into(), "200 OK", "简体中文")?;
    let Outcome::Editor(editor) = manager.open_editor("st.translate")? else {
        panic!()
    };
    assert!(!editor.values.contains_key("show_original"));
    assert!(matches!(
        manager.check_settings(
            "st.translate",
            configuration::Action::Test,
            editor.values,
            None
        )?,
        Outcome::Checked(configuration::Action::Test, _)
    ));
    mock.join().unwrap();
    let mock = mock_translation(
        "Hello\r\nworld".into(),
        "200 OK",
        "automatically detected language",
    )?;
    let Outcome::Translation {
        text,
        detected_source,
    } = manager.translate_ocr(
        "st.translate",
        "Hello\r\nworld",
        "自动检测".into(),
        "简体中文".into(),
    )?
    else {
        panic!()
    };
    assert_eq!(text, "你好，世界");
    assert_eq!(detected_source.as_deref(), Some("英语"));
    mock.join().unwrap();
    let mock = mock_translation("输入翻译".into(), "200 OK", "英语")?;
    let saved = configuration::load("st.translate")?.unwrap();
    assert_eq!(
        manager
            .translate_text(
                "st.translate",
                &saved,
                "输入翻译",
                protocol::Translation::Input
            )?
            .text,
        "你好，世界"
    );
    mock.join().unwrap();
    let mock = mock_translation("校对后的文字".into(), "200 OK", "from 简体中文 into 日语")?;
    let before = configuration::load("st.translate")?.unwrap();
    let Outcome::Editor(editor) = manager.open_editor("st.translate")? else {
        panic!()
    };
    assert_eq!(editor.values["source"], "自动检测");
    assert_eq!(editor.values["target"], "简体中文");
    let Outcome::Translation {
        text: translated,
        detected_source,
    } = manager.translate_ocr(
        "st.translate",
        "校对后的文字",
        "简体中文".into(),
        "日语".into(),
    )?
    else {
        panic!()
    };
    mock.join().unwrap();
    assert_eq!(translated, "你好，世界");
    assert_eq!(detected_source, None);
    assert_eq!(configuration::load("st.translate")?.unwrap(), before);
    let mock = mock_translation(
        "Hello world".into(),
        "200 OK",
        "automatically detected language",
    )?;
    let before = configuration::load("st.translate")?.unwrap();
    let Outcome::Translation {
        text,
        detected_source,
    } = manager.translate_ocr(
        "st.translate",
        "Hello world",
        "自动检测".into(),
        "简体中文".into(),
    )?
    else {
        panic!()
    };
    mock.join().unwrap();
    assert_eq!(text, "你好，世界");
    assert_eq!(detected_source.as_deref(), Some("英语"));
    assert_eq!(configuration::load("st.translate")?.unwrap(), before);
    if let Some(path) = fixture {
        let frame = output::decode_image(&fs::read(path)?, image::ImageFormat::Png)?;
        let mut settings = Settings::default();
        // Disabling the F7 action must leave the engine available to both plugins.
        let initial = manager.recognition(&settings);
        settings.extensions.ocr.enabled = false;
        let engine = manager.recognition(&settings);
        assert_eq!(engine, initial);
        assert_eq!(
            engine,
            Recognition::Plugin {
                id: PADDLE.into(),
                fallback: true
            }
        );
        assert!(manager.shortcuts(&settings).iter().all(|p| p.id != PADDLE));
        for mode in [engine.clone(), Recognition::Windows] {
            let frame = output::decode_image(&output::png_bytes(&frame)?, image::ImageFormat::Png)?;
            let layout = manager.text_layout("st.textpick", frame, mode)?;
            // Windows may recognize the two lowercase Ls as uppercase Is.
            let words: Vec<_> = layout.lines.iter().flatten().collect();
            assert!(words.len() >= 2 && words[0].0 < words[1].0);
            assert!(
                words
                    .iter()
                    .any(|word| word.5.to_lowercase().contains("world"))
            );
        }
        let original = crate::ocr::recognize_content(&frame, |f| engine.text(&manager, f))?;
        assert!(original.contains("Hello world"), "{original}");
        let Outcome::Text(_, text) = manager.run("st.textpick", &frame, engine.clone())? else {
            panic!()
        };
        assert_eq!(text.replace("\r\n", "\n"), original.replace("\r\n", "\n"));
        let Outcome::Text(_, source) = manager.run("st.translate", &frame, engine.clone())? else {
            panic!()
        };
        assert_eq!(source, text);
        let mock = mock_translation(source.clone(), "200 OK", "简体中文")?;
        let Outcome::Translation {
            text,
            detected_source,
        } = manager.translate_ocr(
            "st.translate",
            &source,
            "自动检测".into(),
            "简体中文".into(),
        )?
        else {
            panic!()
        };
        mock.join().unwrap();
        assert_eq!(text, "你好，世界");
        assert_eq!(detected_source.as_deref(), Some("英语"));
        let mock = mock_translation(source.clone(), "429 Too Many Requests", "简体中文")?;
        let Err(err) = manager.translate_ocr(
            "st.translate",
            &source,
            "自动检测".into(),
            "简体中文".into(),
        ) else {
            panic!()
        };
        mock.join().unwrap();
        assert!(err.message().contains("额度"));
        settings.plugins.entry(PADDLE.into()).or_default().enabled = false;
        assert_eq!(manager.recognition(&settings), Recognition::Windows);
        let mut missing = manager.clone();
        missing.local.as_mut().unwrap().plugins.remove(PADDLE);
        assert_eq!(
            missing.recognition(&Settings::default()),
            Recognition::Windows
        );
        assert_eq!(engine.text(&missing, &frame)?, None);
        assert!(
            Recognition::Plugin {
                id: PADDLE.into(),
                fallback: false
            }
            .text(&missing, &frame)
            .is_err()
        );
    }
    Ok(())
}

#[cfg(st_channel = "dev")]
#[test]
#[ignore = "run st-plugins/Dev.ps1 -Test in a dedicated process"]
fn local_qrcode() -> Result<()> {
    let Ok(config) = std::env::var("ST_DEV_TEST_CONFIG") else {
        eprintln!("Run st-plugins/Dev.ps1 -Test to test the local QR plugin.");
        return Ok(());
    };
    configure(&["st".into(), "--dev-plugins".into(), config])?;
    assert_eq!(crate::settings::data_folder(), "ST-Dev");
    let manager = Manager::load()?;
    let png = fs::read(std::env::var_os("ST_QR_FIXTURE").unwrap())?;
    let run = |manager: &Manager| -> Result<String> {
        let frame = output::decode_image(&png, image::ImageFormat::Png)?;
        let Outcome::Text(_, text) = manager.run("st.qrcode", &frame, Recognition::Windows)? else {
            panic!()
        };
        Ok(text)
    };
    assert_eq!(run(&manager)?, "ST local plugin test");

    // Simulate a rebuild without touching the developer's actual binary.
    let local = manager.local.as_ref().unwrap();
    let source = local.plugins["st.qrcode"].program(local.file.parent().unwrap())?;
    let temp = tempfile::tempdir()?;
    let exe = temp.path().join("plugin.exe");
    let config = temp.path().join("dev.toml");
    fs::write(
        &config,
        r#"
        [[plugins]]
        api_version = 3
        capability = "image"
        id = "st.qrcode"
        name = "二维码"
        description = ""
        version = "1.0.0"
        executable = "plugin.exe"
    "#,
    )?;
    fs::copy(&source, &exe)?;
    let test = Manager::local(&config)?;
    assert_eq!(run(&test)?, "ST local plugin test");
    fs::remove_file(&exe)?;
    assert!(run(&test).is_err());
    fs::copy(source, exe)?;
    assert_eq!(run(&test)?, "ST local plugin test");
    Ok(())
}

#[test]
fn rejects_unknown_signatures_and_unsafe_names() {
    for name in [
        "st.",
        "st../bad",
        "st.bad/../x",
        "st.bad\\x",
        "ST.bad",
        "st.bad:stream",
        "st.旧",
    ] {
        assert!(!valid_id(name))
    }
    assert!(valid_id("st.a-1"));
    assert!(package::verify(b"{}", &[0; 384]).is_err());
    assert!(catalog(&[0; 386]).is_err());
    assert!(package::inspect(b"not a zip", None).is_err());
    assert_eq!(
        package::digest(b"abc").unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
#[ignore = "requires local signed plugin kit and QR fixture"]
fn signed_plugin_lifecycle() -> Result<()> {
    let Some(root) = std::env::var_os("ST_PLUGIN_TEST_DIR") else {
        eprintln!("Run plugin-kit/Test-Plugins.ps1 to test signed packages.");
        return Ok(());
    };
    let root = PathBuf::from(root);
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let fixture = |host: &str, path: &str, limit: usize| {
        assert!(matches!(host, "github.com" | "wannong719-ui.github.io"));
        let path = fixture_path(path);
        if path.ends_with(".stplugin") {
            assert_eq!(
                path,
                "/wannong719-ui/st-plugins/releases/download/qrcode-v1.0.0/qrcode-1.0.0.stplugin"
            )
        }
        let root = if path.ends_with(".stplugin") {
            root.clone()
        } else {
            root.join("v3.4")
        };
        package::read(&root.join(path.rsplit('/').next().unwrap()), limit)
    };
    let apply = |manager: Manager, cmd| {
        let Outcome::Updated(next, _) = manager.apply(dir, cmd, fixture)? else {
            panic!()
        };
        Ok::<_, Error>(next)
    };
    let id = "st.qrcode".to_owned();
    let mut synced = Manager::default();
    synced.set_catalog(fetch_catalog(dir, fixture)?);
    assert!(synced.catalog.contains_key(&id));
    let cached = Manager::at(dir)?;
    assert!(cached.catalog.contains_key(&id));
    let mut recovered = Manager {
        access_error: Some("desktop unavailable"),
        ..Manager::default()
    };
    recovered.update_installed(cached.clone());
    assert!(recovered.access_error().is_none());
    assert!(recovered.catalog.contains_key(&id));
    let path = dir.join("st.qrcode.stplugin");
    fs::copy(root.join("old.stplugin"), &path)?;
    let before = Manager::at(dir)?;
    assert!(before.installed.is_empty());
    assert!(
        before
            .migration_notice(Category::Extension)
            .unwrap()
            .contains("更新")
    );
    assert!(
        !before
            .rows(&Settings::default())
            .iter()
            .find(|r| r.id == id)
            .unwrap()
            .installed
    );
    let current = apply(before.clone(), Command::Download(id.clone()))?;
    let preserved = current
        .install_settings(&before, &Settings::default())
        .unwrap();
    assert!(!current.enabled(&id, &preserved));
    assert!(!dir.join("st.qrcode.backup").exists());
    assert!(current.incompatible.is_empty());
    let invalid = |_: &str, _: &str, _: usize| Ok(vec![0u8; 384]);
    assert!(fetch_catalog(dir, invalid).is_err());
    assert!(Manager::at(dir)?.catalog.contains_key(&id));
    assert!(
        current
            .clone()
            .apply(dir, Command::Download(id.clone()), invalid)
            .is_err()
    );
    assert!(apply(current.clone(), Command::Download(id.clone())).is_err());
    let png = fs::read(std::env::var_os("ST_QR_FIXTURE").unwrap())?;
    let frame = output::decode_image(&png, image::ImageFormat::Png)?;
    assert_eq!(
        runtime::text(&current.programs.signed(
            &path,
            &current.installed[&id],
            Request::Image(output::png_bytes(&frame)?).encode(&Default::default())?,
            None
        )?)?,
        "ST local plugin test"
    );
    let active = fs::read(&path)?;
    let mut broken = active.clone();
    broken[100] ^= 1;
    assert!(package::inspect(&broken, None).is_err());
    assert!(
        current
            .clone()
            .apply(dir, Command::Download(id.clone()), |_, _, _| Ok(
                broken.clone()
            ))
            .is_err()
    );
    assert_eq!(fs::read(&path)?, active);
    let next = fs::read(root.join("qrcode-1.1.0.stplugin"))?;
    let release = Release {
        manifest: package::inspect(&next, None)?.0,
        sha256: package::digest(&next)?,
        size: next.len(),
    };
    let mut current = current;
    current.set_catalog(Catalog(BTreeMap::from([(id.clone(), release)])));
    let Outcome::Updated(updated, _) =
        current
            .clone()
            .apply(dir, Command::Download(id.clone()), |_, path, _| {
                assert!(path.ends_with("/qrcode-v1.1.0/qrcode-1.1.0.stplugin"));
                Ok(next.clone())
            })?
    else {
        panic!()
    };
    // A catalog refresh that finishes during the download must survive its completion.
    current.set_catalog(Catalog(BTreeMap::new()));
    current.update_installed(updated);
    assert!(current.catalog.is_empty());
    assert_eq!(current.installed[&id].version.to_string(), "1.1.0");
    let rolled = apply(Manager::at(dir)?, Command::Rollback(id.clone()))?;
    assert_eq!(rolled.installed[&id].version.to_string(), "1.0.0");
    let empty = apply(rolled, Command::Remove(id))?;
    assert!(empty.installed.is_empty() && !path.exists() && !dir.join("st.qrcode.backup").exists());
    Ok(())
}

#[test]
fn signed_index_formats_and_local_preferences_are_independent() -> Result<()> {
    use crate::settings::OcrEngine;
    use serde_json::json;
    let mut modern = json!({"manifest":{"id":"st.example", "name":"Example", "description":"test",
        "version":"1.0.0", "min_st_version":"0.3.0", "api_version":3,"capability":"ocr", "platform":"windows-x86_64",
        "author":"ST","mode":"once","input":"image","output":"text","entrypoints":["screenshot"],"network":false, "executable_sha256":"0".repeat(64)},
        "size":100, "sha256":"1".repeat(64)});
    modern["manifest"]["version"] = json!("2.0.0");
    modern["manifest"]["category"] = json!("ocr");
    modern["manifest"]["builtin_icon"] = json!("ocr");
    modern["manifest"]["default_enabled"] = json!(false);
    let data = |modern| serde_json::to_vec(&json!({"schema_version":3,"plugins":modern})).unwrap();
    let mut mgr = Manager::default();
    let catalog = parse_index(&data(vec![modern.clone()]))?;
    assert_eq!(catalog.len(), 1);
    let m = catalog["st.example"].manifest.clone();
    assert_eq!(m.version.major, 2);
    assert!(parse_index(&data(vec![modern.clone(), modern.clone()])).is_err());
    let mut future = modern.clone();
    future["manifest"]["min_st_version"] = json!("99.0.0");
    assert!(parse_index(&data(vec![future.clone()]))?.is_empty());
    assert!(parse_index(&data(vec![future, modern.clone()])).is_err());
    let mut large = modern.clone();
    large["size"] = json!(package::MAX_PACKAGE + 1);
    assert!(parse_index(&data(vec![large.clone()])).is_err());
    large["manifest"]["id"] = json!(PADDLE_MEDIUM);
    assert!(parse_index(&data(vec![large.clone()])).is_ok());
    large["size"] = json!(package::limit(PADDLE_MEDIUM) + 1);
    assert!(parse_index(&data(vec![large])).is_err());
    assert!(runtime::timeout(PADDLE_MEDIUM) > runtime::TIMEOUT);
    assert_eq!(runtime::timeout(PADDLE), runtime::TIMEOUT);
    for api in [json!(1), json!(2), json!("3"), json!(null)] {
        let mut bad = modern.clone();
        bad["manifest"]["api_version"] = api;
        assert!(parse_index(&data(vec![bad])).is_err());
    }
    for invalid in [
        json!({"schema_version":1,"plugins":[]}),
        json!({"schema_version":3,"plugins":[],"plugins_v2":[]}),
    ] {
        assert!(parse_index(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }
    modern["manifest"]["category"] = json!("future");
    assert!(parse_index(&data(vec![modern])).is_err());
    let initial = Settings::default();
    mgr.installed.insert(m.id.clone(), m.clone());
    let mut previous = mgr.clone();
    previous.installed.get_mut(&m.id).unwrap().default_enabled = None;
    let upgraded = mgr.install_settings(&previous, &initial).unwrap();
    assert!(mgr.enabled(&m.id, &upgraded));
    let mut settings = mgr.install_settings(&Manager::default(), &initial).unwrap();
    assert!(!mgr.enabled(&m.id, &settings));
    assert_eq!(mgr.recognition(&settings), Recognition::Windows);
    settings.ocr_engine = OcrEngine::plugin(&m.id);
    settings.plugins.get_mut(&m.id).unwrap().enabled = true;
    let restored: Settings = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
    assert_eq!(
        mgr.recognition(&restored),
        Recognition::Plugin {
            id: m.id.clone(),
            fallback: true
        }
    );
    assert!(mgr.shortcuts(&restored).is_empty());
    let removed = Manager::default()
        .install_settings(&mgr, &restored)
        .unwrap();
    assert_eq!(removed.ocr_engine, OcrEngine::Windows);
    let mut extension = m;
    extension.category = Some(Category::Extension);
    mgr.installed.insert(extension.id.clone(), extension);
    assert_eq!(mgr.recognition(&restored), Recognition::Windows);
    assert!(mgr.shortcuts(&initial).is_empty());
    assert_eq!(mgr.shortcuts(&restored).len(), 1);
    Ok(())
}

#[test]
#[ignore = "run plugin-kit/Test-Plugins.ps1 with an isolated test key"]
fn signed_setup_options() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("ST_PLUGIN_TEST_DIR").unwrap());
    let temp = tempfile::tempdir()?;
    crate::data::preview_install(temp.path().to_owned());
    let dir = Manager::directory()?;
    let settings = temp.path().join("Data/settings.toml");
    let refresh = |_: &Path| {
        fs::create_dir_all(&dir)?;
        Ok(Catalog(catalog(&fs::read(root.join("catalog-v3.dat"))?)?))
    };
    let get = |r: &Release| {
        let path = r.path();
        package::read(&root.join(path.rsplit('/').next().unwrap()), r.size)
    };
    let ids = ["st.textpick", PADDLE, "st.qrcode"];
    let offline = |_: &Path| Err(error("offline"));
    assert!(setup::install(&dir, &ids, offline, |_| panic!(), |_| panic!()).is_err());
    assert!(!dir.exists());
    setup::install(
        &dir,
        &ids,
        refresh,
        |p| {
            assert_eq!(p.len(), 3);
            assert!(p[1].activates_engine());
            assert_eq!(
                p[1].size,
                fs::metadata(root.join("paddleocr-1.0.0.stplugin"))
                    .unwrap()
                    .len() as usize
            );
            false
        },
        |_| panic!(),
    )?;
    assert!(!settings.exists());
    assert!(Manager::at(&dir)?.installed.is_empty());

    // Corrupt textpick must not trigger an orphaned model download or block QR.
    let failed = setup::install(
        &dir,
        &ids,
        refresh,
        |_| true,
        |r| {
            assert_ne!(r.manifest.id, PADDLE);
            let mut bytes = get(r)?;
            if r.manifest.id == "st.textpick" {
                bytes[0] ^= 1;
            }
            Ok(bytes)
        },
    )?;
    assert_eq!(failed.len(), 1);
    assert_eq!(Manager::at(&dir)?.installed.len(), 1);
    assert!(dir.join("st.qrcode.stplugin").exists());
    let mut saved = Settings::load()?;
    saved.plugins.get_mut("st.qrcode").unwrap().enabled = false;
    saved.write()?;
    setup::install(
        &dir,
        &ids,
        refresh,
        |_| true,
        |r| {
            if r.manifest.id == PADDLE {
                return Err(Error::from_hresult(windows::Win32::Foundation::E_ABORT));
            }
            get(r)
        },
    )?;
    assert_eq!(Manager::at(&dir)?.installed.len(), 2);
    assert!(!dir.join("st.paddleocr.stplugin").exists());
    let failed = setup::install(
        &dir,
        &ids,
        refresh,
        |p| {
            assert_eq!(p.len(), 1);
            assert_eq!(p[0].id, PADDLE);
            true
        },
        get,
    )?;
    assert!(failed.is_empty());
    let after = Settings::load()?;
    assert_eq!(after.ocr_engine.id(), Some(PADDLE));
    assert!(!after.plugins["st.qrcode"].enabled);
    assert_eq!(Manager::at(&dir)?.installed.len(), 3);
    let before = fs::read(&settings)?;
    setup::install(&dir, &ids, |_| panic!(), |_| panic!(), |_| panic!())?;
    assert_eq!(fs::read(&settings)?, before);
    Ok(())
}

#[test]
#[ignore = "run plugin-kit/Test-Plugins.ps1 with an isolated test key"]
fn signed_ocr_tiers() -> Result<()> {
    let fixture = PathBuf::from(std::env::var_os("ST_PLUGIN_TEST_DIR").unwrap());
    let temp = tempfile::tempdir()?;
    crate::data::preview_install(temp.path().to_path_buf());
    let dir = Manager::directory()?;
    fs::create_dir_all(&dir)?;
    let get = |_: &str, path: &str, limit: usize| {
        let path = fixture_path(path);
        let root = if path.ends_with(".stplugin") {
            fixture.clone()
        } else {
            assert!(path.contains("/v3.4/"));
            fixture.join("ocr-fixture")
        };
        package::read(&root.join(path.rsplit('/').next().unwrap()), limit)
    };
    fetch_catalog(&dir, get)?;
    let mut settings = Settings {
        ocr_fallback: false,
        ..Default::default()
    };
    let png = fs::read(fixture.join("worker-ocr.png"))?;
    let frame = || output::decode_image(&png, image::ImageFormat::Png);
    for id in [PADDLE_TINY, PADDLE, PADDLE_MEDIUM] {
        let before = Manager::at(&dir)?;
        let release = &before.catalog[id];
        assert_eq!(release.size > package::MAX_PACKAGE, id == PADDLE_MEDIUM);
        let Outcome::Updated(after, _) =
            before
                .clone()
                .apply(&dir, Command::Download(id.into()), get)?
        else {
            panic!()
        };
        settings = after.install_settings(&before, &settings).unwrap();
        assert_eq!(settings.ocr_engine.id(), Some(id));
        let reloaded = Manager::at(&dir)?;
        let engine = reloaded.recognition(&settings);
        let text = engine.text(&reloaded, &frame()?)?.unwrap();
        assert!(text.to_lowercase().contains("hello"), "{id}: {text}");
        let layout = reloaded.text_layout("st.textpick", frame()?, engine)?;
        assert!(
            layout
                .lines
                .iter()
                .flatten()
                .any(|word| word.5.to_lowercase().contains("world")),
            "{id}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "run alone with ST_OFFLINE_FIXTURE containing signed packages and test images"]
fn offline_installed_plugins() -> Result<()> {
    let fixture = PathBuf::from(std::env::var_os("ST_OFFLINE_FIXTURE").unwrap());
    let temp = tempfile::tempdir()?;
    crate::data::preview_install(temp.path().to_path_buf());
    let dir = Manager::directory()?;
    fs::create_dir_all(&dir)?;
    let cache = dir.join("catalog-v3.dat");
    fs::copy(fixture.join("catalog-v3.dat"), &cache)?;
    let cached = Manager::load()?;
    assert_eq!(cached.catalog.len(), 4);
    for (id, release) in &cached.catalog {
        let bytes = fs::read(fixture.join("plugins").join(format!("{id}.stplugin")))?;
        package::inspect(&bytes, Some(release))?;
        fs::write(dir.join(format!("{id}.stplugin")), bytes)?;
    }
    assert!(fetch_catalog(&dir, |_, _, _| Err(error("offline"))).is_err());
    let mut loaded = Manager::load()?;
    assert_eq!(loaded.catalog.len(), 4);
    assert!(
        loaded
            .clone()
            .apply(&dir, Command::Download("st.qrcode".into()), |_, _, _| Err(
                error("offline")
            ))
            .is_err()
    );
    loaded.set_catalog(Catalog(BTreeMap::new()));
    assert_eq!(loaded.rows(&Settings::default()).len(), 4);
    let Outcome::Editor(mut editor) = loaded.open_editor("st.textpick")? else {
        panic!()
    };
    editor.values.insert("multi_pick".into(), "true".into());
    configuration::save("st.textpick", editor.values)?;
    let settings = Settings::default();
    let image =
        |file| output::decode_image(&fs::read(fixture.join(file))?, image::ImageFormat::Png);
    for corrupt in [false, true] {
        if corrupt {
            fs::write(&cache, b"corrupt")?;
        } else {
            fs::remove_file(&cache)?;
        }
        let manager = Manager::load()?;
        assert!(manager.catalog.is_empty());
        assert_eq!(manager.rows(&settings).len(), 4);
        assert_eq!(manager.shortcuts(&settings).len(), 3);
        for id in ["st.textpick", "st.translate"] {
            let Outcome::Editor(editor) = manager.open_editor(id)? else {
                panic!()
            };
            if id == "st.textpick" {
                assert_eq!(editor.values["multi_pick"], "true");
            }
        }
        let engine = manager.recognition(&settings);
        let text = engine.text(&manager, &image("worker-ocr.png")?)?.unwrap();
        assert!(text.to_lowercase().contains("hello"));
        let Outcome::Text(_, qr) = manager.run("st.qrcode", &image("qr.png")?, engine)? else {
            panic!()
        };
        assert_eq!(qr, "ST local plugin test");
        println!("corrupt={corrupt}: four installed, settings, OCR and QR passed");
    }
    Ok(())
}

#[test]
#[ignore = "run alone with two signed ST_TEST_QR_OLD and ST_TEST_QR_NEW packages"]
fn signed_batch_upgrade_and_rollback_offline() -> Result<()> {
    let root = tempfile::tempdir()?;
    crate::data::preview_install(root.path().to_path_buf());
    let dir = Manager::directory()?;
    fs::create_dir_all(&dir)?;
    let path = dir.join("st.qrcode.stplugin");
    let read = |name| fs::read(std::env::var_os(name).unwrap());
    let old = read("ST_TEST_QR_OLD")?;
    let new = read("ST_TEST_QR_NEW")?;
    let original = package::inspect(&old, None)?.0;
    let release = Release {
        manifest: package::inspect(&new, None)?.0,
        sha256: package::digest(&new)?,
        size: new.len(),
    };
    assert_eq!(original.id, "st.qrcode");
    assert!(original.version < release.manifest.version);
    fs::write(&path, &old)?;
    let load = || -> Result<Manager> {
        let mut manager = Manager::at(&dir)?;
        manager.catalog.insert(original.id.clone(), release.clone());
        Ok(manager)
    };
    let manager = load()?;
    let settings = Settings {
        toolbar_order: vec!["st.qrcode".into(), "ocr".into(), "st.textpick".into()],
        ..Default::default()
    };
    settings.write()?;
    let check_order = |previous: &Manager, current: &Manager| -> Result<()> {
        let saved = Settings::load()?;
        if let Some(next) = current.install_settings(previous, &saved) {
            next.write()?;
        }
        let saved = Settings::load()?;
        assert_eq!(saved.toolbar_order, settings.toolbar_order);
        let mut items = crate::extensions::entries(saved.extensions, saved.clipboard_history);
        crate::extensions::add_plugins(&mut items, current.rows(&saved));
        crate::extensions::sort_entries(&mut items, &saved.toolbar_order);
        assert_eq!(items[0].toolbar_id(), Some("st.qrcode"));
        Ok(())
    };
    let plan = manager.updates(Category::Extension, true);
    assert_eq!(plan.len(), 1);
    assert!(manager.updates(Category::Ocr, true).is_empty());
    let mut corrupt = new.clone();
    corrupt[0] ^= 1;
    assert!(manager.clone().apply_update(&plan[0], corrupt).is_err());
    assert_eq!(fs::read(&path)?, old);
    let Outcome::Updated(updated, _) = manager.clone().apply_update(&plan[0], new.clone())? else {
        panic!()
    };
    check_order(&manager, &updated)?;
    assert_eq!(fs::read(&path)?, new);
    assert_eq!(fs::read(path.with_extension("backup"))?, old);
    assert!(updated.updates(Category::Extension, false).is_empty());
    updated
        .clone()
        .execute(Command::Rollback(original.id.clone()))?;
    assert_eq!(fs::read(&path)?, old);
    let mut restored = load()?;
    check_order(&updated, &restored)?;
    assert!(restored.updates(Category::Extension, true).is_empty());
    assert_eq!(restored.updates(Category::Extension, false), plan);
    restored
        .catalog
        .get_mut(&original.id)
        .unwrap()
        .manifest
        .version
        .patch += 1;
    assert_eq!(restored.updates(Category::Extension, true).len(), 1);
    assert!(restored.apply_update(&plan[0], new).is_err());
    assert_eq!(fs::read(path)?, old);
    Ok(())
}

#[test]
#[ignore = "run alone with ST_TEST_QR_OLD and network access to the signed catalog"]
fn signed_batch_download_from_catalog() -> Result<()> {
    let root = tempfile::tempdir()?;
    crate::data::preview_install(root.path().to_path_buf());
    let dir = Manager::directory()?;
    fs::create_dir_all(&dir)?;
    let id = "st.qrcode";
    let path = dir.join(format!("{id}.stplugin"));
    let old = fs::read(std::env::var_os("ST_TEST_QR_OLD").unwrap())?;
    fs::write(&path, &old)?;
    let mut manager = Manager::at(&dir)?;
    manager.set_catalog(refresh_catalog()?);
    let list = manager.updates(Category::Extension, true);
    assert_eq!(list.len(), 1);
    let prompt = &list[0];
    assert_eq!(prompt.id, id);
    let legacy = package::legacy(&path, id).is_some();
    let bytes = manager.fetch_update(prompt)?;
    manager.apply_update(prompt, bytes)?;
    assert_eq!(package::digest(&fs::read(&path)?)?, prompt.sha256);
    let backup = path.with_extension("backup");
    // Only compatible v3 packages can be used as rollback targets.
    if legacy {
        assert!(!backup.exists());
    } else {
        assert_eq!(fs::read(backup)?, old);
    }
    let upgraded = Manager::at(&dir)?;
    assert_eq!(upgraded.installed[id].version, prompt.version);
    assert!(upgraded.updates(Category::Extension, true).is_empty());
    println!(
        "{} {} -> {}",
        id,
        prompt.current.as_ref().unwrap(),
        prompt.version
    );
    Ok(())
}

#[test]
#[ignore = "requires a directory with old signed official packages, no execution"]
fn old_signed_packages_need_replacement() -> Result<()> {
    let dir = PathBuf::from(std::env::var_os("ST_OLD_PLUGIN_STORE").unwrap());
    let mgr = Manager::at(&dir)?;
    assert!(mgr.installed.is_empty() && mgr.backups.is_empty());
    let count = fs::read_dir(&dir)?
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e == "stplugin"))
        .count();
    assert!(count > 0);
    assert_eq!(mgr.incompatible.len(), count);
    println!("verified {count} signed legacy packages are inactive");
    assert!(
        mgr.migration_notice(Category::Extension)
            .unwrap()
            .contains("版本过旧")
    );
    let settings = Settings::default();
    assert!(mgr.shortcuts(&settings).is_empty());
    assert_eq!(mgr.recognition(&settings), Recognition::Windows);
    for id in mgr.incompatible.keys() {
        let path = dir.join(format!("{id}.stplugin"));
        assert!(package::inspect(&fs::read(path)?, None).is_err());
        assert!(!mgr.configurable(id));
    }
    Ok(())
}

#[test]
#[ignore = "run alone with ST_OLD_PLUGIN_STORE and ST_OFFLINE_FIXTURE, no plugin execution"]
fn migrate_signed_packages_offline() -> Result<()> {
    let old = PathBuf::from(std::env::var_os("ST_OLD_PLUGIN_STORE").unwrap());
    let fixture = PathBuf::from(std::env::var_os("ST_OFFLINE_FIXTURE").unwrap());
    let temp = tempfile::tempdir()?;
    crate::data::preview_install(temp.path().to_path_buf());
    let dir = Manager::directory()?;
    fs::create_dir_all(&dir)?;
    for id in Manager::at(&old)?.incompatible.keys() {
        let file = format!("{id}.stplugin");
        fs::copy(old.join(&file), dir.join(file))?;
    }
    let mut manager = Manager::at(&dir)?;
    assert!(manager.updates(Category::Extension, true).is_empty());
    fs::copy(fixture.join("catalog-v3.dat"), dir.join("catalog-v3.dat"))?;
    manager = Manager::at(&dir)?;
    let mut prefs = Settings {
        toolbar_order: vec!["st.qrcode".into(), "ocr".into(), "st.textpick".into()],
        ocr_engine: crate::settings::OcrEngine::plugin(PADDLE),
        ..Default::default()
    };
    prefs.plugins.insert(
        "st.translate".into(),
        Tool {
            enabled: false,
            pinned: false,
        },
    );
    assert!(manager.shortcuts(&prefs).is_empty());
    assert_eq!(
        manager
            .rows(&prefs)
            .iter()
            .filter(|r| r.update && !r.installed)
            .count(),
        4
    );
    for (category, count) in [(Category::Extension, 3), (Category::Ocr, 1)] {
        let plan = manager.updates(category, true);
        assert_eq!(plan.len(), count);
        assert_eq!(plan, manager.updates(category, false));
        for prompt in plan {
            let file = format!("{}.stplugin", prompt.id);
            let path = dir.join(&file);
            let bytes = fs::read(fixture.join("plugins").join(&file))?;
            assert_eq!(
                prompt.current.as_ref(),
                Some(&manager.incompatible[&prompt.id].version)
            );
            assert_eq!(manager.download_prompt(&prompt.id).as_ref(), Some(&prompt));
            assert!(manager.clone().apply_update(&prompt, vec![0]).is_err());
            assert_eq!(fs::read(&path)?, fs::read(old.join(&file))?);
            let outcome = if prompt.id == "st.qrcode" {
                manager
                    .clone()
                    .apply(&dir, Command::Download(prompt.id.clone()), |_, _, _| {
                        Ok(bytes.clone())
                    })?
            } else {
                manager.clone().apply_update(&prompt, bytes)?
            };
            let Outcome::Updated(updated, _) = outcome else {
                panic!()
            };
            assert!(updated.install_settings(&manager, &prefs).is_none());
            assert!(!path.with_extension("backup").exists());
            manager = Manager::at(&dir)?;
            assert_eq!(manager.installed[&prompt.id].version, prompt.version);
            assert!(manager.download_prompt(&prompt.id).is_none());
        }
        assert!(manager.migration_notice(category).is_none());
        assert!(manager.updates(category, true).is_empty());
    }
    assert!(!manager.enabled("st.translate", &prefs));
    assert!(manager.is_engine(prefs.ocr_engine.id().unwrap()));
    let mut entries = crate::extensions::entries(prefs.extensions, prefs.clipboard_history);
    crate::extensions::add_plugins(
        &mut entries,
        manager
            .rows(&prefs)
            .into_iter()
            .filter(|p| p.profile.category == Category::Extension)
            .collect(),
    );
    crate::extensions::sort_entries(&mut entries, &prefs.toolbar_order);
    assert_eq!(entries[0].toolbar_id(), Some("st.qrcode"));
    Ok(())
}

#[test]
fn image_output_only_for_image_extensions() {
    let valid = |cap: Capability, cat, output| cap.valid(cat, "once", "image", output, &[]);
    assert!(valid(Capability::Image, Category::Extension, "image"));
    assert!(!valid(Capability::Ocr, Category::Ocr, "image"));
    assert!(!valid(Capability::Translate, Category::Extension, "image"));
    assert!(!valid(Capability::Image, Category::Extension, "file"));
    assert!(!valid(Capability::Textpick, Category::Extension, "image"));
}

#[cfg(st_channel = "dev")]
#[test]
#[ignore = "run st-plugins/Dev.ps1 -Test with local plugins"]
fn local_watermark() -> Result<()> {
    let config = std::env::var("ST_DEV_TEST_CONFIG").unwrap();
    configure(&["st".into(), "--dev-plugins".into(), config])?;
    check_watermark(Manager::load()?)
}

#[test]
#[ignore = "run plugin-kit/Test-Plugins.ps1 with an isolated test key"]
fn signed_watermark_offline() -> Result<()> {
    let fixture = PathBuf::from(std::env::var_os("ST_OFFLINE_FIXTURE").unwrap());
    let temp = tempfile::tempdir()?;
    crate::data::preview_install(temp.path().to_path_buf());
    let dir = Manager::directory()?;
    fs::create_dir_all(&dir)?;
    let name = "st.watermark.stplugin";
    fs::copy(fixture.join("plugins").join(name), dir.join(name))?;
    let manager = Manager::load()?;
    assert!(manager.catalog.is_empty());
    check_watermark(manager)
}

fn check_watermark(manager: Manager) -> Result<()> {
    let id = "st.watermark";
    assert!(manager.outputs_image(id));
    assert!(!manager.outputs_image("st.qrcode"));
    assert!(manager.enabled(id, &Settings::default()));
    let original = output::from_image(image::DynamicImage::new_rgba8(640, 400))?;
    let run = || -> Result<Frame> {
        let Outcome::Image(name, frame, None) = manager.run(id, &original, Recognition::Windows)?
        else {
            panic!()
        };
        assert_eq!(name, "水印");
        assert_eq!((frame.width, frame.height), (640, 400));
        Ok(frame)
    };
    let five = run()?;
    assert!(five.pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
    assert!(five.pixels.as_chunks::<4>().0.iter().all(|p| p[3] <= 102));
    let Outcome::Editor(mut editor) = manager.open_editor(id)? else {
        panic!()
    };
    for (key, value) in [
        ("text", "ST 预览"),
        ("position", "右下角"),
        ("color", "红色"),
        ("angle", "水平"),
    ] {
        editor.values.insert(key.into(), value.into());
    }
    configuration::save(id, editor.values)?;
    let corner = run()?;
    assert!(corner.pixels[..320 * 640 * 4].iter().all(|v| *v == 0));
    assert!(
        corner
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] > 60 && p[2] > p[0])
    );
    let options = Settings::default();
    assert!(manager.automatic_actions(&options)?.is_empty());
    let mut values = configuration::load(id)?.unwrap();
    let src = output::from_image(image::DynamicImage::ImageRgba8(
        image::RgbaImage::from_pixel(640, 400, image::Rgba([255; 4])),
    ))?;
    assert!(manager.extract_watermark(WATERMARK, &src).is_err());
    values.insert("hidden".into(), "true".into());
    values.insert("auto".into(), "true".into());
    for hidden in ["false", "true"] {
        values.insert("hidden".into(), hidden.into());
        // Simulate upgrading a saved dual-switch draft.
        let mut legacy = values.clone();
        legacy.insert("visible".into(), "true".into());
        configuration::save(id, legacy)?;
        let effect = manager
            .automatic_actions(&Settings::load()?)?
            .pop()
            .unwrap();
        assert_eq!(effect.id, id);
        assert!(std::sync::Arc::ptr_eq(
            &manager
                .automatic_actions(&Settings::load()?)?
                .pop()
                .unwrap()
                .values,
            &effect.values
        ));
        let params = effect.values.as_ref();
        assert!(!params.contains_key("visible"));
        let output = manager.render_image(&effect.id, &src, params)?;
        assert!(src.pixels.iter().all(|b| *b == 255));
        let extracted = manager.extract_watermark(WATERMARK, &output);
        if hidden == "true" {
            let Outcome::Image(_, mask, None) = extracted? else {
                panic!()
            };
            let preview = manager.preview_layer(id, &src, params.clone())?;
            assert_eq!((preview.width, preview.height), (src.width, src.height));
            assert!(preview.pixels.iter().any(|&v| v < 245));
            assert!(!configuration::load(id)?.unwrap().contains_key("st_action"));
            assert!(
                manager
                    .preview_layer("st.flip", &src, params.clone())
                    .is_err()
            );
            assert!(output.pixels.iter().all(|&v| v >= 252));
            assert_eq!((mask.width, mask.height), (640, 400));
            assert!(mask.pixels[..320 * 640 * 4].iter().all(|&v| v == 255));
            assert!(mask.pixels.as_chunks::<4>().0.contains(&[0, 0, 0, 255]));
        } else {
            assert!(manager.preview_layer(id, &src, params.clone()).is_err());
            assert!(extracted.is_err());
            assert!(output.pixels.as_chunks::<4>().0.iter().any(|p| p[2] > p[0]));
        }
    }
    values.insert("auto".into(), "false".into());
    configuration::save(id, values)?;
    assert!(manager.automatic_actions(&options)?.is_empty());
    assert!(original.pixels.iter().all(|v| *v == 0));
    Ok(())
}

#[cfg(st_channel = "dev")]
#[test]
#[ignore = "builds and measures the sibling st-plugins watermark project"]
fn watermark_timing() -> Result<()> {
    use std::time::Instant;
    require_normal_user()?;
    let project = Path::new("../st-plugins/plugins/watermark");
    // Cargo can redirect the output via config or CARGO_TARGET_DIR. Only use
    // the executable reported by this successful build, never a guessed path.
    let build = std::process::Command::new(env!("CARGO"))
        .current_dir(project)
        .args([
            "build",
            "--release",
            "--locked",
            "--bin",
            "st-watermark",
            "--message-format=json-render-diagnostics",
        ])
        .stderr(std::process::Stdio::inherit())
        .output()?;
    assert!(build.status.success(), "水印插件构建失败，已停止基准测试");
    let exe = build
        .stdout
        .split(|&b| b == b'\n')
        .find_map(|line| {
            let event: serde_json::Value = serde_json::from_slice(line).ok()?;
            if event["reason"] == "compiler-artifact" && event["target"]["name"] == "st-watermark" {
                event["executable"].as_str().map(PathBuf::from)
            } else {
                None
            }
        })
        .expect("Cargo 未报告水印插件路径");
    let tmp = tempfile::tempdir()?;
    let binary = tmp.path().join("st-watermark.exe");
    fs::copy(&exe, &binary)?;
    fs::copy(
        project.join("settings.json"),
        tmp.path().join("settings.json"),
    )?;
    let manifest: toml::Table =
        toml::from_str(&fs::read_to_string(project.join("Cargo.toml"))?).map_err(error)?;
    let version = manifest["package"]["version"].as_str().unwrap();
    eprintln!(
        "水印 v{version} {} SHA-256 {}",
        exe.display(),
        package::digest(&fs::read(binary)?)?
    );
    let config = tmp.path().join("dev.toml");
    fs::write(
        &config,
        format!(
            r#"[[plugins]]
id = "st.watermark"
capability = "watermark"
api_version = 3
name = "水印"
description = "水印性能测试"
version = "{version}"
output = "image"
executable = "st-watermark.exe"
settings = "settings.json"
"#
        ),
    )?;
    let manager = Manager::local(&config)?;
    let mut values = manager.schema(WATERMARK)?.prepare(&Default::default())?;
    for (w, h) in [(800, 600), (1920, 1080), (3840, 2160)] {
        let rgb = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([x as u8, (x + y) as u8, y as u8, 255])
        });
        let frame = output::from_image(image::DynamicImage::ImageRgba8(rgb))?;
        for hidden in ["false", "true"] {
            values.insert("hidden".into(), hidden.into());
            let mut times = vec![];
            for _ in 0..6 {
                let before = Instant::now();
                let result = manager.apply_watermark(WATERMARK, &frame, &values)?;
                times.push(before.elapsed().as_secs_f64() * 1000.);
                std::hint::black_box(result);
            }
            let cold = times.remove(0);
            times.sort_by(f64::total_cmp);
            eprintln!(
                "TIMING {w}x{h} hidden={hidden} first={cold:.2}ms median={:.2}ms",
                times[2]
            );
        }
        let before = Instant::now();
        let bytes = Request::Image(output::png_bytes(&frame)?).encode(&values)?;
        let data = manager.invoke(WATERMARK, bytes)?;
        let protocol::Reply::Image(bytes, fmt) = protocol::parse(&data)? else {
            panic!()
        };
        std::hint::black_box(output::decode_image(bytes, fmt)?);
        eprintln!(
            "TIMING {w}x{h} hidden via PNG {:.2}ms",
            before.elapsed().as_secs_f64() * 1000.
        );
    }
    Ok(())
}

#[test]
fn interactive_scope_is_explicit_and_offline() {
    let valid = serde_json::json!({
        "api_version":3,"capability":"interactive","id":"st.recording","category":"extension","name":"录屏","description":"离线录制",
        "version":"0.1.0","min_st_version":"0.7.0","author":"ST","platform":"windows-x86_64",
        "mode":"interactive","input":"region","output":"file","entrypoints":["screenshot"],
        "network":false,"permissions":["screen_capture","own_window","save_file"],"executable_sha256":"0".repeat(64)
    });
    let check = |data| package::validate_manifest(&serde_json::from_value(data).unwrap());
    check(valid.clone()).unwrap();
    for (key, value) in [
        ("capability", serde_json::json!("image")),
        ("category", serde_json::json!("ocr")),
        ("network", serde_json::json!(true)),
        ("entrypoints", serde_json::json!(["history"])),
        ("min_st_version", serde_json::json!("0.6.5")),
        ("input", serde_json::json!("image")),
        ("output", serde_json::json!("text")),
        ("mode", serde_json::json!("once")),
        (
            "permissions",
            serde_json::json!(["screen_capture", "own_window"]),
        ),
        (
            "permissions",
            serde_json::json!(["screen_capture", "own_window", "save_file", "network"]),
        ),
    ] {
        let mut bad = valid.clone();
        bad[key] = value;
        assert!(check(bad).is_err(), "{key}");
    }
}

#[test]
#[ignore = "run plugin-kit/Test-Plugins.ps1 with an isolated test key"]
fn signed_interactive() -> Result<()> {
    let fixture = PathBuf::from(std::env::var_os("ST_PLUGIN_TEST_DIR").unwrap());
    let temp = tempfile::tempdir()?;
    crate::data::preview_install(temp.path().to_path_buf());
    let dir = Manager::directory()?;
    fs::create_dir_all(&dir)?;
    let get = |_: &str, path: &str, limit: usize| {
        let path = fixture_path(path);
        let root = if path.ends_with(".stplugin") {
            fixture.clone()
        } else {
            assert!(path.contains("/v3.4/"));
            fixture.join("v3.4")
        };
        package::read(&root.join(path.rsplit('/').next().unwrap()), limit)
    };
    fetch_catalog(&dir, get)?;
    let id = "st.recording";
    Manager::at(&dir)?.apply(&dir, Command::Download(id.into()), get)?;
    let manager = Manager::at(&dir)?;
    assert!(manager.invoke(id, vec![]).is_err());
    let bounds = windows::Win32::Foundation::RECT {
        left: -800,
        top: -50,
        right: 0,
        bottom: 400,
    };
    for cancel in [false, true] {
        let control = interactive::Control::default();
        let signal = control.clone();
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if cancel {
                signal.cancel()
            } else {
                signal.stop()
            }
        });
        let now = std::time::Instant::now();
        manager.interact(id, bounds, control.clone(), true)?;
        trigger.join().unwrap();
        assert_eq!(control.stopped(), !cancel);
        assert!(now.elapsed().as_secs() < 12);
    }
    Ok(())
}
