use super::*;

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
