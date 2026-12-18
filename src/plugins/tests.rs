use super::*;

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
    let reply = runtime::installed(&path, &manifest, None, png)?;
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
        let status = manager.set_catalog(fetch_catalog(tmp.path(), download)?);
        println!("{status}");
        assert!(!manager.catalog.is_empty());
        let cached = Manager::at(tmp.path())?;
        assert!(cached.catalog.keys().eq(manager.catalog.keys()));
        Ok(())
    })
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
fn refresh_uses_catalog_branch_and_preserves_cache_on_invalid_signature() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let cache = tmp.path().join("catalog.dat");
    fs::write(&cache, b"previous")?;
    let requests = std::cell::RefCell::new(Vec::new());
    let result = fetch_catalog(tmp.path(), |host, path, limit| {
        assert_eq!(host, "raw.githubusercontent.com");
        requests.borrow_mut().push((path.to_owned(), limit));
        Ok(vec![0; package::SIGNATURE_BYTES])
    });
    assert!(result.is_err());
    assert_eq!(
        requests.into_inner(),
        [
            (
                "/wannong719-ui/st-plugins/refs/heads/catalog/index.sig".to_owned(),
                package::SIGNATURE_BYTES,
            ),
            (
                "/wannong719-ui/st-plugins/refs/heads/catalog/index.json".to_owned(),
                package::MAX_INDEX,
            ),
        ]
    );
    assert_eq!(fs::read(cache)?, b"previous");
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
    assert!(crate::active_keys(&s, &next)?[2].is_none());
    fs::write(
        &config,
        entry
            .replace("st.test", "st.translate")
            .replace("name =", "configurable = true\nname ="),
    )?;
    let translation = Manager::local(&config)?;
    assert!(crate::active_keys(&s, &translation)?[2].is_some());
    s.plugins.entry("st.translate".into()).or_default().enabled = false;
    assert!(crate::active_keys(&s, &translation)?[2].is_none());
    Ok(())
}

#[cfg(st_channel = "dev")]
#[test]
#[ignore = "run st-plugins/Dev.ps1 -Test in a dedicated process"]
fn local_picked_translation() -> Result<()> {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        time::Duration,
    };
    let Ok(path) = std::env::var("ST_DEV_TEST_CONFIG") else {
        return Ok(());
    };
    configure(&["st".into(), "--dev-plugins".into(), path])?;
    let manager = Manager::load()?;
    assert!(manager.translate_picked("test").is_err());
    let mock_translation = |expected: String, status: &'static str| -> Result<_> {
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
            loop {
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
                            .contains("简体中文")
                    );
                    break;
                }
            }
            let body = r#"{"choices":[{"message":{"content":"你好，世界"}}]}"#;
            write!(
                conn,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        Ok(mock)
    };
    let mock = mock_translation("Hello\r\nworld".into(), "200 OK")?;
    let Outcome::Text(_, text) = manager.translate_picked("Hello\r\nworld")? else {
        panic!()
    };
    assert_eq!(text, "你好，世界");
    mock.join().unwrap();
    if let Some(path) = std::env::var_os("ST_IMAGE_TRANSLATION_FIXTURE") {
        let frame = output::decode_image(&fs::read(path)?, image::ImageFormat::Png)?;
        let mut settings = Settings::default();
        let engine = manager.recognition(&settings);
        assert_eq!(engine, Recognition::Paddle { fallback: true });
        assert!(manager.shortcuts(&settings).iter().all(|p| p.id != PADDLE));
        let original = crate::ocr::recognize_content(&frame, |f| engine.text(&manager, f))?;
        assert!(original.contains("Hello world"), "{original}");
        let Outcome::Text(_, text) = manager.run("st.textpick", &frame, engine)? else {
            panic!()
        };
        assert_eq!(text.replace("\r\n", "\n"), original.replace("\r\n", "\n"));
        let original = text;
        let mock = mock_translation(original.clone(), "200 OK")?;
        let Outcome::Text(_, text) = manager.run("st.translate", &frame, engine)? else {
            panic!()
        };
        mock.join().unwrap();
        assert_eq!(
            text,
            format!(
                "译文\r\n你好，世界\r\n\r\n原文\r\n{}",
                original.replace('\n', "\r\n")
            )
        );
        let mock = mock_translation(original, "429 Too Many Requests")?;
        let Err(err) = manager.run("st.translate", &frame, engine) else {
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
            Recognition::Paddle { fallback: false }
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
        assert!(matches!(host, "github.com" | "raw.githubusercontent.com"));
        if path.ends_with(".stplugin") {
            assert_eq!(
                path,
                "/wannong719-ui/st-plugins/releases/download/qrcode-v1.0.0/qrcode-1.0.0.stplugin"
            )
        }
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
    let current = apply(cached, Command::Download(id.clone()))?;
    let path = dir.join("st.qrcode.stplugin");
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
        runtime::text(&runtime::installed(
            &path,
            &current.installed[&id],
            None,
            output::png_bytes(&frame)?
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
