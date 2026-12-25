# ST · Windows 截图工具

**截图后，像在网页上一样选中文字。**

装好「截图取词」扩展，按 `F1` 框选，再按 `F6` 识别。想复制海报上的地址，直接在原图上拖选那一行，按 `Ctrl+C` 即可。

[**下载安装版**](https://github.com/wannong719-ui/st/releases/latest/download/ST-Setup.exe)　·　[下载便携版](https://github.com/wannong719-ui/st/releases/latest/download/st.exe)　·　[更新说明](https://github.com/wannong719-ui/st/releases/latest)　·　[使用指南](docs/guide.md)

![在读书会海报上拖选“云杉书店二楼靠窗阅读区”，复制后仍可继续选词](preview/textpick.gif)

*演示使用「截图取词」和 PaddleOCR 标准版，已开启「多次选词」。*

## 与 Snipaste 的性能对比

| 测试项目 | ST 0.8.0 | Snipaste 2.10.6 |
| --- | ---: | ---: |
| 程序文件占用 | **3.91 MiB** | 46.23 MiB |
| 启动后空闲内存 | **12.34 MiB** | 54.73 MiB |
| 重复启动至托盘响应 | **59 ms** | 747 ms |
| 开始截图至选区边框可见 | 125 ms | **115 ms** |
| 复制截图至剪贴板 | **5.2 ms** | 12.6 ms |
| 贴图出现且截图界面关闭 | **34 ms** | 142 ms |

两款正式版在同一台 Windows 11 电脑上测试（1080p、60 Hz），ST 未加载扩展。内存为进程工作集，内存和耗时均取中位数。

[完整报告与 OCR 实测](performance/2026-12-25/README.md) · [取词优化复测](performance/2026-12-25/textpick-validation.md) · [性能测试报告目录](performance/README.md)

## 下载安装

ST 使用 Rust 和 Windows 原生 API 开发，支持 Windows x64。安装包约 **1.5 MiB**，OCR 模型按需下载。

| 你想做什么 | 安装方式 |
| --- | --- |
| 直接在截图上选词 | 运行 `ST-Setup.exe`，在「选择扩展功能（可选）」勾选「截图取词」。首次安装默认搭配 PaddleOCR 标准版，额外下载约 32 MiB |
| 只需截图、标注、贴图和取色 | 保持扩展全部未勾选，直接安装 |
| 使用便携版 | 直接运行 `st.exe`。在「设置 → 扩展管理」安装截图取词，在「设置 → 图文识别」选择或下载引擎 |

首次安装的默认目录为 `%LOCALAPPDATA%\Programs\ST`。运行后可在系统托盘找到 ST。[安装、卸载与文件校验](docs/guide.md#安装与卸载)

> **升级到 v1.0.0**　从 v0.8.0 升级可继续使用现有扩展和设置。从 v0.7.x 或更早版本升级，请先[更新旧版扩展](docs/guide.md#升级到-st-100)。

## 截图取词

1. 按 `F1` 框选文字，再按 `F6`。如果想识别鼠标所在的整个屏幕，按 `F1` 后直接按 `F6`。
2. 绿色下划线表示可以选择的文字。单击选词，双击选行，拖动可跨行选择。
3. 按 `Ctrl+C` 复制。默认复制后退出截图，按 `Esc` 可返回原截图。

识别中按 `Esc` 可以取消并重新框选。识别完成后按 `Esc` 返回，再按 `F6` 打开同一选区，可以直接选词。

需要分别复制姓名、地址和电话时，在「扩展管理 → 截图取词 → 设置」开启**多次选词**。识别一次即可反复选择。按住 `Ctrl` 可选中不连续的几段文字，`Ctrl+Shift+C` 可追加复制。

### 选词还是提取全文？

- **`F6` 截图取词**　留在原图上，挑出要复制的词句。
- **`F7` 文字识别**　打开识别结果窗口，对照原图校对、编辑、翻译或保存全文。

### 选择 OCR 引擎

Windows OCR 和官方 PaddleOCR 都在本机识别。三档 PaddleOCR 可独立安装，在「设置 → 图文识别」切换。

| 引擎 | 额外下载量 | 适合的场景 |
| --- | ---: | --- |
| Windows OCR | 随系统提供 | 偶尔识别，需安装对应语言包 |
| PaddleOCR 极速版 | 约 12 MiB | 快速取词、短句 |
| **PaddleOCR 标准版** | **约 32 MiB** | 日常截图，兼顾速度与准确率 |
| PaddleOCR 高精度版 | 约 107 MiB | 密集文字和复杂图片，识别耗时较长 |

[查看引擎设置](preview/ocr-engines.png) · [识别失败时如何回退](docs/guide.md#文字识别与引擎选择)

## 截图与贴图

按 `F1` 自动选中窗口或控件，也可以拖动框选。用箭头、画笔、文字和马赛克标注后，按 `Enter` 复制、`Ctrl+S` 保存，或按 `F3` 贴在桌面上对照查看。

![ST 截图工具栏与可以拖动的文字标注](preview/annotation-edit.png)

## 扩展

在「设置 → 扩展管理」安装[官方扩展](https://github.com/wannong719-ui/st-plugins)。长截图、屏幕录制、二维码识别、AI 翻译和水印均可单独安装。

**也可以使用第三方扩展替代官方扩展。** 以普通用户身份运行 ST，打开「扩展管理 → 右上角 ⋯ → 导入本地扩展…」，选择 `.stplugin` 文件。确认导入后，带「本地」标签的扩展默认停用。

- 在「设置 → 快捷键 → 管理扩展快捷键」中编辑或移交按键，例如把 `F6` 交给新的取词扩展。
- 在「图文识别」选择默认引擎，在翻译扩展的「⋯」菜单选择「设为默认翻译」。
- 可为可信的图片扩展开启自动处理，调整复制、保存或贴图前的处理顺序。

> 只导入可信来源的扩展。第三方扩展以普通用户权限运行，没有系统沙箱，可能访问文件、剪贴板和网络。官方 AI 翻译会将待翻译的文字发送到你配置的服务。

[查看扩展管理界面](preview/plugins.png) · [导入与更新本地扩展](docs/guide.md#导入本地扩展) · [开发自己的扩展](https://github.com/wannong719-ui/st-plugins/tree/main/docs/v3)

## 常用快捷键

| 默认快捷键 | 使用场景 | 功能 |
| --- | --- | --- |
| `F1` | 全局 | 开始截图 |
| `F3` | 全局 / 截图中 | 贴出剪贴板图片 / 贴出当前选区 |
| `F6` | 截图中 | 截图取词 |
| `F7` | 截图中 | 识别文字并打开结果窗口 |
| `F8` | 框选后 | 长截图，支持向上和向下滚动拼接 |
| `F9` | 框选后 | 录制 GIF 或 MP4 |
| `C` | 截图中 | 屏幕取色 |
| `Ctrl+Alt+H` | 全局 | 打开截图历史 |
| `Ctrl+Alt+T` | 全局 | 翻译选中的文字 |

扩展快捷键需先安装并启用对应功能。[更多快捷键与自定义设置](docs/guide.md#常用快捷键)

## 文档与开发

- [使用指南](docs/guide.md) · [设置和本地数据](docs/guide.md#本地数据) · [检查更新](docs/guide.md#关于与检查更新)
- [从源码构建 ST](docs/build.md) · [调试与发布](plugin-kit/README.md)
- [扩展开发指南](https://github.com/wannong719-ui/st-plugins/tree/main/docs/v3) · [API v3 能力表](https://github.com/wannong719-ui/st-plugins/blob/main/docs/v3/manifest.md#输入与入口) · [八个示例](https://github.com/wannong719-ui/st-plugins/tree/main/examples)

<details>
<summary>手动编辑 settings.toml 的 Windows 路径示例</summary>

请先退出 ST。以下示例将保存目录设为 `D:\图片\截图`，并将已安装的二维码扩展放入「更多扩展」。在设置窗口中直接输入路径即可，TOML 双引号内的反斜杠需要写成两个。

```toml
save_directory = "D:\\图片\\截图"

[plugins."st.qrcode"]
enabled = true
pinned = false
```

[如何找到和修改设置文件](docs/guide.md#设置如何保存)

</details>

## 🙏 致谢

感谢微信团队。在微信里，可以像选取网页文字一样，直接在图片上选中文字并复制。这一体验启发了 ST 的「截图取词」功能。ST 的长截图操作、截图工具栏布局和标注交互也参考了微信的设计。

感谢 [LINUX DO](https://linux.do/) 社区的支持。

## Star 历史

[![ST 的 GitHub Star 数量随时间的变化](https://api.star-history.com/svg?repos=wannong719-ui/st&type=date&legend=top-left)](https://www.star-history.com/?repos=wannong719-ui%2Fst&type=date&legend=top-left)

## 许可证

本项目采用 [Apache License 2.0](LICENSE)。
