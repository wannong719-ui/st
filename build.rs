fn main() -> std::io::Result<()> {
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
