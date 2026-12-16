use std::{env, io, path::PathBuf};

// Primer Octicons mark-github-24, a single closed SVG path. Keep the SVG
// parser out of st.exe and let Direct2D rasterize the curves at the window DPI.
fn github_mark() -> io::Result<()> {
    let data = include_str!("assets/github.svg")
        .split_once(" d=\"")
        .and_then(|(_, tail)| tail.split_once('"'))
        .expect("missing GitHub SVG path")
        .0;
    let path = kurbo::BezPath::from_svg(data).expect("invalid GitHub SVG path");
    let curves: Vec<_> = path
        .segments()
        .map(|segment| {
            let c = segment.to_cubic();
            [c.p0, c.p1, c.p2, c.p3].map(|p| [p.x as f32, p.y as f32])
        })
        .collect();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("github_path.rs");
    std::fs::write(out, format!("{curves:?}"))
}

fn main() -> io::Result<()> {
    github_mark()?;
    println!("cargo:rerun-if-changed=assets/st.ico");
    println!("cargo:rerun-if-changed=assets/tray-black.ico");
    println!("cargo:rerun-if-changed=assets/tray-white.ico");
    println!("cargo:rerun-if-changed=assets/eyedropper.cur");
    winresource::WindowsResource::new()
        .set_icon("assets/st.ico")
        .set_icon_with_id("assets/tray-black.ico", "2")
        .set_icon_with_id("assets/tray-white.ico", "3")
        .append_rc_content(r#"4 CURSOR "assets/eyedropper.cur""#)
        .compile()
}
