//! Build identity is embedded in the executable. Renaming a file never changes its channel.
use windows::{
    Win32::UI::Input::KeyboardAndMouse::*,
    core::{PCWSTR, w},
};

pub const DEV: bool = cfg!(st_channel = "dev");
pub const STABLE: bool = cfg!(st_channel = "stable");
pub const PRODUCT: &str = env!("ST_PRODUCT");
pub const VERSION_LABEL: &str = concat!("版本  ", env!("ST_VERSION"));

pub struct Identity {
    pub folder: &'static str,
    pub mutex: PCWSTR,
    pub host: PCWSTR,
    pub settings: PCWSTR,
    pub startup: PCWSTR,
    pub tooltip: &'static str,
    pub capture: &'static str,
    pub pin: &'static str,
    pub history: &'static str,
    pub clipboard: &'static str,
    pub translation: &'static str,
}

pub const ID: Identity = if DEV {
    Identity {
        folder: "ST-Dev",
        mutex: w!("Local\\ST.Desktop.Dev"),
        host: w!("StTrayHost.Dev"),
        settings: w!("ST Dev 设置"),
        startup: w!("ST Dev 截图工具"),
        tooltip: "ST Dev · 开发版",
        capture: "Ctrl+Shift+F1",
        pin: "Ctrl+Shift+F3",
        history: "Ctrl+Shift+H",
        clipboard: "Shift+Alt+V",
        translation: "Shift+Alt+C",
    }
} else if STABLE {
    Identity {
        folder: "ST",
        mutex: w!("Local\\ST.Desktop.703eac2d-4fb0-4274-bd50-023f37f4b100"),
        host: w!("StTrayHost"),
        settings: w!("ST 设置"),
        startup: w!("ST 截图工具"),
        tooltip: "ST 截图工具",
        capture: "F1",
        pin: "F3",
        history: "Ctrl+Alt+H",
        clipboard: "Alt+V",
        translation: "Alt+C",
    }
} else {
    Identity {
        folder: "ST-Beta",
        mutex: w!("Local\\ST.Desktop.Beta"),
        host: w!("StTrayHost.Beta"),
        settings: w!("ST Beta 设置"),
        startup: w!("ST Beta 截图工具"),
        tooltip: "ST Beta · 测试版",
        capture: "Ctrl+F1",
        pin: "Ctrl+F3",
        history: "Alt+Shift+H",
        clipboard: "Ctrl+Alt+V",
        translation: "Ctrl+Alt+C",
    }
};

pub fn extension_modifiers() -> HOT_KEY_MODIFIERS {
    let base = MOD_ALT | MOD_NOREPEAT;
    if DEV {
        base | MOD_SHIFT
    } else if STABLE {
        base
    } else {
        base | MOD_CONTROL
    }
}

pub fn hotkeys_enabled() -> bool {
    static ENABLED: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| !DEV || !std::env::args_os().any(|arg| arg == "--no-hotkeys"));
    *ENABLED
}
