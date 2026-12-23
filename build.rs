use std::{env, fs::File, io, path::PathBuf, process::Command};
use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn revision() -> String {
    for name in ["HEAD", "index"] {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(head) = git(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git(&["rev-parse", "--git-path", &head])
    {
        println!("cargo:rerun-if-changed={path}");
    }
    let mut id = git(&["rev-parse", "--short=7", "HEAD"]).unwrap_or_else(|| "unknown".into());
    if git(&["status", "--porcelain"]).is_some_and(|s| !s.is_empty()) {
        id.push_str(".dirty");
    }
    id
}

// Draw directly at every native ICO size, including the 16px taskbar variants.
fn badge(image: &mut ico::IconImage, dev: bool) {
    let width = image.width() as usize;
    let side = (width * 7 / 16).max(9);
    let color = if dev { [124, 58, 237] } else { [211, 85, 4] };
    for (i, px) in image
        .rgba_data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let (x, y) = (i % width + side, i / width + side);
        if x < width || y < width {
            continue;
        }
        let mut covered = 0;
        let mut white = 0;
        for n in 0..16 {
            let pos = |p: usize, step: usize| {
                ((p - width) as f32 + (step as f32 + 0.5) / 4.) / side as f32
            };
            let (u, v) = (pos(x, n % 4), pos(y, n / 4));
            let dx = ((u - 0.5).abs() - 0.27).max(0.);
            let dy = ((v - 0.5).abs() - 0.27).max(0.);
            if dx * dx + dy * dy > 0.23 * 0.23 {
                continue;
            }
            covered += 1;
            // D has one rounded bowl, B has two.
            let bowl = |cy: f32, r: f32| {
                let x = (u - 0.49).max(0.) / 0.295;
                let y = (v - cy).abs() / r;
                u >= 0.24
                    && x * x + y * y <= 1.
                    && (u < 0.39 || (x * 1.98).powi(2) + ((v - cy) / (r - 0.115)).powi(2) >= 1.)
            };
            let letter = if dev {
                bowl(0.5, 0.32)
            } else {
                bowl(0.37, 0.19) || bowl(0.63, 0.19)
            };
            if letter {
                white += 1;
            }
        }
        let base = i32::from(px[3]) * (16 - covered);
        let alpha = base + 255 * covered;
        if alpha > 0 {
            for k in 0..3 {
                px[k] = ((i32::from(px[k]) * base
                    + 255 * (color[k] * (covered - white) + 255 * white))
                    / alpha) as u8;
            }
            px[3] = (alpha / 16) as u8;
        }
    }
}

fn icon(name: &str, channel: &str) -> io::Result<String> {
    let source = format!("assets/{name}.ico");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(format!("{name}.ico"));
    let mut icons = ico::IconDir::new(ico::ResourceType::Icon);
    for entry in ico::IconDir::read(File::open(source)?)?.entries() {
        let mut image = entry.decode()?;
        if channel != "stable" {
            badge(&mut image, channel == "dev");
        } else if entry.is_png() {
            icons.add_entry(entry.clone());
            continue;
        }
        // Windows loads PNG entries at every DPI. Retain each hand-tuned size.
        let packed = ico::IconDirEntry::encode_as_png(&image)?;
        assert_eq!(packed.decode()?.rgba_data(), image.rgba_data());
        icons.add_entry(packed);
    }
    icons.write(File::create(&out)?)?;
    Ok(out.to_string_lossy().replace('\\', "/"))
}

// One figure per <path>. Keep SVG parsing out of st.exe and let
// Direct2D rasterize the geometry at the window DPI.
fn svg_icon(name: &str) -> io::Result<()> {
    let svg = std::fs::read_to_string(format!("assets/{name}.svg"))?;
    let mut figures = Vec::new();
    for path in svg.split(" d=\"").skip(1) {
        let data = path.split_once('"').unwrap().0;
        let path = kurbo::BezPath::from_svg(data).expect("invalid SVG path");
        let curves: Vec<_> = path
            .segments()
            .map(|segment| {
                let c = segment.to_cubic();
                [c.p0, c.p1, c.p2, c.p3].map(|p| [p.x as f32, p.y as f32])
            })
            .collect();
        assert!(!curves.is_empty());
        figures.push(format!("({}, &{curves:?})", data.ends_with(['Z', 'z'])));
    }
    assert!(!figures.is_empty());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(format!("{name}_path.rs"));
    std::fs::write(out, format!("[{}]", figures.join(",")))
}

fn main() -> io::Result<()> {
    for name in ["github", "settings", "pin", "textpick", "download"] {
        svg_icon(name)?;
    }
    for path in [
        "src",
        "assets",
        "build.rs",
        "Cargo.toml",
        "Cargo.lock",
        "README.md",
        "plugin-kit/publisher.blob",
        "plugin-kit/release.blob",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    println!("cargo:rerun-if-env-changed=ST_RELEASE_TAG");
    println!("cargo:rerun-if-env-changed=ST_BUILD_DATE");
    println!("cargo:rustc-check-cfg=cfg(st_channel, values(\"dev\", \"beta\", \"stable\"))");
    let base = env::var("CARGO_PKG_VERSION").unwrap();
    let tag = env::var("ST_RELEASE_TAG").unwrap_or_default();
    let (channel, product, filename, version) = if env::var("PROFILE").unwrap() == "debug" {
        (
            "dev",
            "ST Dev",
            "st-dev.exe",
            format!("{base}-dev+{}", revision()),
        )
    } else if tag.is_empty() {
        let mut now = SYSTEMTIME::default();
        unsafe { GetLocalTime(&mut now) };
        let date = format!("{:04}{:02}{:02}", now.wYear, now.wMonth, now.wDay);
        (
            "beta",
            "ST Beta",
            "st-beta.exe",
            format!("{base}-beta+{date}.{}", revision()),
        )
    } else {
        assert_eq!(
            tag,
            format!("v{base}"),
            "ST_RELEASE_TAG must match the package version"
        );
        ("stable", "ST", "st.exe", base)
    };
    println!("cargo:rustc-cfg=st_channel=\"{channel}\"");
    println!("cargo:rustc-env=ST_PRODUCT={product}");
    println!("cargo:rustc-env=ST_VERSION={version}");
    winresource::WindowsResource::new()
        .set("ProductName", product)
        .set("FileDescription", product)
        .set("ProductVersion", &version)
        .set("FileVersion", &version)
        .set("OriginalFilename", filename)
        .set_icon(&icon("st", channel)?)
        .set_icon_with_id(&icon("tray-black", channel)?, "2")
        .set_icon_with_id(&icon("tray-white", channel)?, "3")
        .append_rc_content(r#"4 CURSOR "assets/eyedropper.cur""#)
        .compile()
}
