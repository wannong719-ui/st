# 从源码构建 ST

[返回首页](../README.md) · [使用指南](guide.md) · [扩展调试与发布](../plugin-kit/README.md)

## 构建开发版或测试版

在 Windows 上安装 [Rust](https://rustup.rs/) 的 MSVC 工具链，以及包含 C++ 桌面开发工具和 Windows SDK 的 Visual Studio Build Tools。在仓库根目录使用 PowerShell 7.2 或更高版本打包。

```powershell
.\build.ps1 dev
.\build.ps1 beta
```

## 运行渠道

| 渠道 | 启动文件 | 图标 | 截图 / 贴图 | 截图历史 | 剪贴板历史 | 数据文件夹 |
| --- | --- | --- | --- | --- | --- | --- |
| Dev 开发版 | `dist\dev\st-dev.exe` | 紫色 D | Ctrl+Shift+F1 / Ctrl+Shift+F3 | Ctrl+Shift+H | Shift+Alt+V | `ST-Dev` |
| Beta 测试版 | `dist\beta\st-beta.exe` | 橙色 B | Ctrl+F1 / Ctrl+F3 | Alt+Shift+H | Ctrl+Alt+V | `ST-Beta` |
| Stable 正式版 | GitHub Releases 中的 `ST-Setup.exe` 或 `st.exe` | 原图标 | F1 / F3 | Ctrl+Alt+H | Alt+V | `ST` |

三种渠道可以同时运行，每个渠道只保留一个实例。上表列出默认快捷键，已保存的自定义快捷键优先。剪贴板历史需手动开启。表中的数据文件夹名适用于 AppData，正式安装版使用安装目录下的 `Data`。Dev 不设置开机启动，Beta 和正式版有各自的 Windows 启动项。要在本次调试中停用全局快捷键，可运行 `.\dist\dev\st-dev.exe --no-hotkeys`。

直接执行 `cargo run` 或 `cargo build` 默认使用 Dev，`cargo build --release` 默认使用 Beta。Cargo 在 `target` 下保留包名 `st.exe`，打包脚本会按渠道命名。渠道在编译时确定，重命名不会切换配置或更新来源。

本地版本号包含 Git 提交短哈希，Beta 还会显示构建日期。`dirty` 表示构建时有未提交的更改。只有正式版检查主程序更新。

## 发布与测试

仓库所有者合并 PR 到 `main` 时，GitHub Actions 根据 **PR 标题**选择渠道。普通标题只构建 Beta，可在 [Windows release](https://github.com/wannong719-ui/st/actions/workflows/release.yml) 下载。标题以 `[v0.4.0]` 这样的三段式版本号开头时，工作流会为合并后的提交创建标签、校验签名和附件并公开发布。详见[主程序发布与补打说明](../plugin-kit/README.md#主程序发布)。

重新打包前，请从托盘退出要覆盖的同渠道程序。日常检查在主仓库根目录运行以下命令。

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

如需验证官方扩展，请将 `st` 和 [`st-plugins`](https://github.com/wannong719-ui/st-plugins) 放在同一父目录。先查看[主程序的 API v3 支持范围](../plugin-kit/README.md#api-v3)，再按[本地调试](../plugin-kit/README.md#本地调试)和[签名包联调](../plugin-kit/README.md#签名包联调)的说明分别测试。部分测试需要专用签名包、桌面会话或管理员权限，请按各项测试的说明单独运行。
