# ST · Windows 截图工具

ST 是用 Rust 和 Windows 原生 API 开发的截图工具。按 **F1** 截图，在选区内直接标注、取色或识别文字。按 **F3** 可将剪贴板中的图片置顶，方便对照查看。

![ST 截图工具栏与可拖动的标注控制点](preview/annotation-edit.png)

## 快速开始

运行 `st.exe` 后，ST 会驻留在系统托盘。程序图标和光标已嵌入可执行文件，单独复制 `st.exe` 即可运行。

1. 按 `F1` 或单击托盘图标。移动鼠标可自动识别窗口和控件，也可以直接拖动框选。
2. 从工具栏选择矩形、椭圆、箭头、画笔、[马赛克](preview/mosaic.png)或[文字](preview/text-input.png)。再次点击当前工具即可退出绘制。拖动已有标注可调整位置，双击文字可重新编辑。
3. 按 `Enter` 复制截图，或按 `Ctrl+S` 保存为 PNG 或 JPEG。编辑文字时，第一次按 `Enter` 会先确认文字。

在托盘菜单中打开[设置](preview/settings.png)，可以更改快捷键、默认保存目录和图片格式，管理历史记录和扩展。

## 屏幕取色

按 `F1` 后按 `C`，移动吸管让网格中心对准目标像素。单按 `Shift` 可在 HEX、RGB、RGBA 和 HSL 之间切换。左键复制色值并退出，右键或 `Esc` 取消。

![屏幕取色时的像素网格、色块和色值](preview/eyedropper-cursor.png)

## 常用快捷键

| 场景 | 快捷键 | 操作 |
| --- | --- | --- |
| 全局 | `F1` / `F3` | 开始截图 / 从剪贴板贴图 |
| 自动选区 | `Tab` / `Shift+Tab` | 切换选区层级 |
| 调整选区 | 方向键 / `Shift` + 方向键 | 逐像素移动 / 调整大小 |
| 普通截图 | `M` / `H` | 开关放大镜 / 切换色值格式 |
| 标注 | `Ctrl+Z` / `Ctrl+Y` | 撤销 / 重做 |
| 选中标注 | `Delete` | 删除标注 |
| 截图 | `F7` | 使用 Windows OCR 识别选区文字，需启用系统 OCR |
| 截图 | `Ctrl+C` / `Ctrl+S` | 复制 / 保存 |
| 剪贴板历史 | `Alt+V` | 启用该功能后打开搜索窗口 |

## 本地数据

截图历史和贴图恢复默认开启，剪贴板历史默认关闭。设置保存在 `%APPDATA%\ST\settings.toml`，截图历史、贴图备份和剪贴板记录位于 `%LOCALAPPDATA%\ST`。使用共享电脑时，可在设置中关闭不需要的历史记录功能。

## 从源码构建

在 Windows 上安装 [Rust](https://rustup.rs/) 的 MSVC 工具链，以及包含 C++ 桌面开发工具和 Windows SDK 的 Visual Studio Build Tools。在仓库根目录运行以下命令。

```powershell
cargo build --release --locked
.\target\release\st.exe
```

运行测试需要 Windows 环境。包含桌面交互的测试可在已登录的桌面会话中运行。

```powershell
cargo test --release --locked -- --include-ignored
```

## 许可证

本项目采用 [Apache License 2.0](LICENSE)。
