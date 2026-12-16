use super::*;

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
        Command::Import(config.clone()),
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
        assert!(manager.clone().execute(Command::Refresh).is_err());
        assert_eq!(manager.rows(&s)[0].name, "示例");
    }
    fs::write(&config, entry.replace("示例", "新名称"))?;
    let Outcome::Updated(next, _) = manager.execute(Command::Refresh)? else {
        panic!()
    };
    assert_eq!(next.rows(&s)[0].name, "新名称");
    assert!(!next.rows(&s)[0].tool.enabled);
    assert!(next.installed.is_empty() && next.catalog.is_empty());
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
        let Outcome::Text(_, text) = manager.run("st.qrcode", frame)? else {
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
    let synced = apply(Manager::default(), Command::Refresh)?;
    assert!(synced.catalog.contains_key(&id));
    let cached = Manager::at(dir);
    assert!(cached.catalog.contains_key(&id));
    let current = apply(cached, Command::Download(id.clone()))?;
    let path = dir.join("st.qrcode.stplugin");
    let invalid = |_: &str, _: &str, _: usize| Ok(vec![0u8; 384]);
    assert!(
        current
            .clone()
            .apply(dir, Command::Refresh, invalid)
            .is_err()
    );
    assert!(Manager::at(dir).catalog.contains_key(&id));
    assert!(
        current
            .clone()
            .apply(dir, Command::Download(id.clone()), invalid)
            .is_err()
    );
    assert!(apply(current.clone(), Command::Import(path.clone())).is_err());
    let png = fs::read(std::env::var_os("ST_QR_FIXTURE").unwrap())?;
    let frame = output::decode_image(&png, image::ImageFormat::Png)?;
    assert_eq!(
        runtime::run(&path, &current.installed[&id], frame)?,
        "ST local plugin test"
    );
    let active = fs::read(&path)?;
    let mut broken = active.clone();
    broken[100] ^= 1;
    assert!(package::inspect(&broken, None).is_err());
    fs::write(dir.join("bad"), &broken)?;
    assert!(apply(current.clone(), Command::Import(dir.join("bad"))).is_err());
    assert_eq!(fs::read(&path)?, active);
    let imported = apply(current, Command::Import(root.join("qrcode-1.1.0.stplugin")))?;
    assert_eq!(imported.installed[&id].version.to_string(), "1.1.0");
    let rolled = apply(Manager::at(dir), Command::Rollback(id.clone()))?;
    assert_eq!(rolled.installed[&id].version.to_string(), "1.0.0");
    let empty = apply(rolled, Command::Remove(id))?;
    assert!(empty.installed.is_empty() && !path.exists() && !dir.join("st.qrcode.backup").exists());
    Ok(())
}
