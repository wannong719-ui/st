# ST 插件与发布

ST 主程序和官方插件独立发布。ST 1.0.0 沿用 0.8.0 的 **API v3**，要求清单明确声明 `capability`。主程序版本、插件版本和 `api_version` 分别管理，不能只改版本号来迁移旧插件。

单独构建 ST 只需要本仓库。联调插件时，请把 `st` 与 [st-plugins](https://github.com/wannong719-ui/st-plugins) 的 v3 源码放在同一父目录。本文命令均从 `st` 根目录执行。

## 本地调试

使用普通用户权限打开 PowerShell 7.4 或更新版本。先退出同渠道的 ST Dev，已安装的正式版可以继续运行。首次编译 PaddleOCR 需要联网下载 PP-OCRv6 三档模型和 ONNX Runtime。

```powershell
..\st-plugins\Dev.ps1
```

脚本编译七个本地插件和 `dist\dev\st-dev.exe`，启动后可在「扩展管理」看到「本地开发」。按 `Ctrl+Shift+F1` 截图，或从「⋯ → 从图片运行…」选择本地图片。OCR 引擎在「图文识别」管理。

| 目的 | 命令或操作 |
| --- | --- |
| 避免与其他渠道的快捷键冲突 | `..\st-plugins\Dev.ps1 -NoHotkeys` |
| 修改插件代码后重新编译 | `..\st-plugins\Dev.ps1 -BuildOnly`，下次调用使用新 EXE |
| 修改 `dev.toml` 或 `settings.json` | 在「扩展管理」点击「重载配置」。重载失败时保留上次成功的配置 |
| 已编译插件，手动启动主程序 | `cargo run --locked -- --dev-plugins ..\st-plugins\dev.toml` |
| 验证本地调用和设置界面 | `..\st-plugins\Dev.ps1 -Test`，使用生成的测试图和本地模拟翻译服务 |

只有 Debug 构建接受 `--dev-plugins`。开发模式按 `dev.toml` 加载本地 EXE，不读取官方目录、已安装包或备份。每项必须声明整数 `api_version = 3`，`executable` 及可选的 `settings` 路径都相对于配置文件，目标须位于该目录内。配置示例见同级仓库的 `dev.toml`。只加载信任的程序，开发模式会以当前用户权限运行它们。

**直接双击 `st-dev.exe` 不会加载本地插件。** 要使用刚编译的插件，请通过上面的脚本或带配置参数的命令启动。开发版的设置和本地数据使用 `ST-Dev` 目录，本地调试和签名安装的插件配置分开保存。

## 水印性能测试

在主仓库根目录以普通用户权限运行以下命令。测试会先用同级仓库的锁定依赖构建 Release 水印插件，将 Cargo 返回的 EXE 和当前 `settings.json` 复制到独立临时目录。构建失败会停止测试。无需设置 `ST_DEV_TEST_CONFIG`。

```powershell
cargo test --locked -- --ignored --exact plugins::tests::watermark_timing --nocapture
```

日志记录插件版本、源文件路径、EXE 的 SHA-256，以及三种分辨率下的首次耗时和后续五次耗时中位数。PNG 路径各测一次。宿主使用 Debug 构建，比较时请保持宿主配置一致。

## 签名包联调

```powershell
.\plugin-kit\Test-Plugins.ps1
```

脚本在 `target\plugin-tests` 下编译隔离的测试宿主，用临时密钥签署六个文本输出插件、对应的测试目录和一份独立水印测试包。私钥只存在于测试进程中。测试不会读取正式发布私钥、修改已安装的 ST 或发布附件。

| 测试 | 验证范围 |
| --- | --- |
| `signed_watermark_offline` | 无目录时验证水印包签名、默认五点分布、保存设置、四角署名、自动添加开关、单开关模式迁移、临时预览与隐藏图案提取 |
| `signed_plugin_lifecycle` | 二维码插件下载安装、执行、拒绝篡改、升级、回退和卸载 |
| `signed_ocr_tiers` | 从本地签名目录逐一安装三个 OCR 包，检查默认引擎、离线全文和取词坐标 |
| `offline_installed_plugins` | 无网络、缓存丢失或损坏时加载四个本地包，读取配置并运行 OCR 和二维码识别 |
| `signed_ocr_translation` | 翻译设置、手动获取模型、测试连接、输入翻译和语种回传，使用本地模拟服务 |

以上测试使用普通用户权限。管理员工作进程以及真实线上目录需要另行验证。核对旧包时，可将 `ST_OLD_PLUGIN_STORE` 指向仅含旧版官方签名包副本（至少一个普通扩展）的测试目录，文件按 `st.<名称>.stplugin` 命名，再执行下面的只读检查。测试不会启动旧程序。

```powershell
cargo test --locked -- --ignored --exact plugins::tests::old_signed_packages_need_replacement
```

## API v3

ST 支持官方签名插件和用户手动确认的本地扩展。开发版另支持显式指定调试清单。三种方式都使用 `plugin.exe --st-v3`，由静态清单确定调用方式。

### 本地扩展

请从 [API v3 开发指南](https://github.com/wannong719-ui/st-plugins/tree/main/docs/v3) 选择示例，按[清单规范](https://github.com/wannong719-ui/st-plugins/blob/main/docs/v3/manifest.md)和[消息协议](https://github.com/wannong719-ui/st-plugins/blob/main/docs/v3/protocol.md)开发。使用插件仓库中的 `examples/New-LocalPlugin.ps1` 打包，无需官方密钥。本地包要求普通权限、Windows x64 单 EXE，整包和程序各不超过 256 MiB。可选 `icon.png`。导入及升级时确认来源和风险，默认停用。程序可访问文件和网络，没有系统沙箱。第三方自行分发更新，保留 `st.*`、签名和官方目录给官方包。

`capability` 选择功能。`image` 用于图片处理，`text` 用于处理选中文字，`ocr` 提供识别引擎，`textpick` 提供取词，`translate` 提供翻译，`watermark` 支持图层和提取，`interactive` 用于长截图和录屏。输入、输出和入口由[共享校验逻辑](../src/plugins/capability.rs)约束。启用、默认翻译、默认 OCR、快捷键和自动处理顺序由 ST 管理。

在同级目录放置两个仓库后，可从 ST 根目录运行以下命令。只使用可信源码。

```powershell
./plugin-kit/Test-LocalExtensions.ps1
./plugin-kit/Test-OpenExtensions.ps1
./plugin-kit/Build-ExtensionKit.ps1
```

第一项验证三个基本示例、旧包处理、升级和卸载。第二项用五个独立 ID 测试识别、取词、翻译、交互和水印。识别和翻译使用固定回复，交互示例不采集屏幕。第三项生成包含文档、示例源码和本地打包工具的开发包。

### 屏幕选区会话

`mode = "interactive"` 适用于声明此能力的官方和本地扩展。对应插件启用后，用户可在截图选区中点击工具栏、更多菜单或使用快捷键。ST 关闭截图层后发送物理像素坐标和插件设置，插件负责用户确认、采集提示、控制栏、编码、预览和保存。托盘可停止或取消。宿主不传帧，不接收文件路径。

同一时间只允许一个插件采集屏幕。收到有效的 `stopped` 后即可截图或启动下一次采集，已有预览可独立保存或丢弃。插件应在发送 `stopped` 前释放采集设备，为每次录制使用独立的临时文件，并解除预览窗口的防截屏和置顶。所有会话退出后才允许自动重启。

会话保持双向管道，启动限时 10 秒，收到 ready 后允许持续运行，每 15 秒内至少收到一次状态或心跳。详见[交互协议与无采集示例](https://github.com/wannong719-ui/st-plugins/blob/main/docs/v3/interactive.md)和[会话管理实现](../src/plugins/interactive.rs)。ST Dev 的默认插件清单已包含屏幕录制和长截图。用户主动按 F8 或点击长截图即确认采集，进入标注时结束采集。

### 单次请求

`mode = "once"` 单次限时 20 秒，本地 OCR 引擎和官方高精度 OCR 为 60 秒。没有无参探测、旧参数重试或旧消息解析。

| 插件 ID | 请求类型 | 主程序接收的结果 |
| --- | --- | --- |
| `st.watermark`（ST v0.6.1 起） | `image` | 支持明水印或隐藏水印、自动输出、手动编辑和从原图提取黑白图案 |
| `st.qrcode` | `image` | 二维码文字，未识别到时为空 |
| `st.textpick` | `image`、`layout` | 全文或原图坐标下的词框 |
| `st.paddleocr-tiny`、`st.paddleocr`、`st.paddleocr-medium` | `image`、`layout` | 本地 OCR 全文或词框，供 F7、取词或截图翻译使用 |
| `st.translate` | `text`、`input`、`detect` | 普通译文、输入框译文或带可选 `detected_source` 的译文 |
| `st.translate` 设置页 | `test`、`options` | 连接成功返回 `none`，请求 `field: model` 时返回模型列表 |

ST 将 4 字节小端无符号头长度、UTF-8 JSON 头和 `bytes` 指定的正文写入标准输入，随后关闭写端。插件可先写入进度消息，最后写入一条结果并退出。标准输出只允许写协议消息，诊断信息写入标准错误并避开密钥和原文。主程序拒绝截断、重复终态、尾随数据及不符合当前请求的结果。

- 消息头上限为 64 KiB，其中 `settings` 对象最多 32 KiB。图片输入使用 PNG 正文，最多 64 MiB。`layout` 响应的 JSON 正文最多 2 MiB。
- 调试图片处理扩展时，在 `dev.toml` 声明 `output = "image"`，省略时默认为 `text`。支持 PNG 和 JPEG 结果，正文最多 64 MiB，按宿主图片解码限制校验。带设置的扩展可在预览中修改设置并用原图重新生成。可选的 `settings.variation` 指定支持「换一组」的选项，匹配时临时传入 `st_variation` 组号。ST v0.6.0 会拒绝包含图片结果的目录，因此图片插件要求 ST v0.6.1 或以上版本。
- 图片预览复用同一套编辑器，草稿和导出结果分开保存。水印的排版、临时显示样式和隐藏图案提取由插件负责，主程序只向已授权的水印插件开放自动处理和图层操作。开启自动处理须经用户确认。详见 [v3 图片请求](https://github.com/wannong719-ui/st-plugins/blob/main/docs/v3/protocol.md)。
- 所有扩展共用同一套设置表单。按顺序在 `settings.json` 声明字段，ST 自动处理分组、开关并排、菜单、色块、点位网格和条件显示。`max_length`、`integer_range` 和 `require_one` 分别限制文本长度、整数范围和一组开关中至少开启一项。参考 `st-plugins/docs/v3/manifest.md` 和 `st-plugins/plugins/watermark/settings.json`，使用现有控件无需为插件编写新的设置窗口。
- 本地图片处理插件可以给 `text`、`toggle`、`choice` 字段声明 `"preview":true`，让用户在同一个图片窗口临时调整参数。预览重复使用原图，只有点击「设为默认」才保存当前可见的预览字段。未声明的扩展沿用原有流程。见 `st-plugins/examples/image-to-image/manifest.json`。
- `settings.json` 是插件构建时的静态声明。签名打包时写入 `manifest.json` 的 `settings` 字段。打开设置页无需启动插件。只有用户主动测试连接、获取模型或执行功能时才调用相应程序。
- 截图翻译先在本机完成 OCR，只把文字和翻译插件自身的配置交给选定的翻译扩展。用户选择的引擎不可用时使用 Windows OCR。识别失败回退由「图文识别」中的选项控制，翻译请求失败不会触发第二次翻译。

主程序的实现见[消息编解码](../src/plugins/protocol.rs)、[包校验](../src/plugins/package.rs)、[进程调用](../src/plugins/runtime.rs)和[普通权限工作进程](../src/plugins/worker.rs)。完整协议和示例在同级仓库的 `docs/v3/` 和 `examples/`。

## 本地文件和设置

正式安装版使用安装目录下的 `Data\plugins`，便携版使用 `%LOCALAPPDATA%\ST\plugins`。以二维码插件为例，以下路径均相对于插件目录。

| 路径 | 用途 |
| --- | --- |
| `st.qrcode.stplugin` | 当前签名包。ST 启动时读取本地签名清单，运行前再次验证程序摘要 |
| `st.qrcode.backup` | 通过验证的备份。首次安装时没有备份，旧协议包不能用于回退 |
| `catalog-v3.dat` | 所有官方插件共用的签名目录缓存，刷新失败时保留上次有效内容 |
| `settings\<来源>\<插件 ID>.dpapi` | Windows DPAPI 加密配置，按账户、渠道、来源和 ID 隔离。调试和官方包分别使用 `local` 和 `installed` |
| `imported\` | 手动导入的扩展包和由当前 Windows 账户保护的授权记录。单独复制扩展包不会自动授权 |
| `settings\imported\` | 本地扩展配置绑定插件 ID 和整包摘要，升级后需重新配置 |

启用、固定和排序偏好保存在 [settings.toml](../docs/guide.md#设置如何保存)。插件设置只传递当前清单声明并通过校验的字段。卸载会移除安装包和备份，保留插件设置。

### 升级与离线加载

- 普通权限下的单次调用按 OCR 和其他能力分别复用最近一个已验证的临时 EXE。每次启动扩展都重新读取包快照。官方包复核清单签名，较大的包可按顺序比对覆盖全部字节的分段 SHA-256 摘要，最多并行计算 4 段。此优化仅用于进程内判断能否复用 EXE，发布包、清单和程序的校验规则不变。本地包仍比对整包摘要和用户授权。
- 缓存文件与已校验的程序逐字节核对后保持只读锁。扩展不能依赖上一次调用的工作目录或进程，目录出现额外文件时将放弃复用。交互会话、开发模式和提权代理不使用该文件缓存。
- 截图取词的 `layout` 请求可在用户返回时提前终止，扩展应允许进程在输出前退出。在同一截图内重新打开相同选区，宿主可以直接显示上次成功的文字与坐标，省去一次请求。开发模式下仍逐次请求，方便调试。扩展无需修改协议。
- 在主仓库根目录将 `ST_CACHE_PACKAGE` 指向已签名的 PaddleOCR 包，运行 `cargo test --release --locked --bin st -- --ignored --exact plugins::programs::tests::signed_ocr_cache --nocapture`。测试使用 `performance/2026-12-25/source.png` 对比原流程、首次加载和重复调用，并验证修改或删除原包后缓存无法继续运行。
- 进入「扩展管理」或「图文识别」时，ST 从 `st-plugins` 的 `catalog` 分支读取 `v3.4/index.json` 和 `v3.4/index.sig`。只切换镜像，不回退旧目录。每次只使用同一目录的一对文件。高精度 OCR 的签名包和 EXE 上限为 192 MiB，其余官方插件仍为 64 MiB。目录只接受 `schema_version: 3` 和一个 `plugins` 数组。混入其他协议、重复 ID 或签名无效时拒绝本次刷新。
- 宿主只读取旧签名包的清单，不运行旧代码。同 ID、同类别且版本更高的兼容包可通过单项更新、全部更新或已开启的自动更新安装。保留原有排序、开关和引擎选择。
- 仓库不可用、插件下架或缓存损坏时，ST 仍从本地签名包加载兼容插件。AI 翻译仍需连接用户配置的服务。

### 首次发布 0.8.0

以下为 0.8.0 的迁移步骤，九个官方包已发布到 [v3.4 签名目录](https://github.com/wannong719-ui/st-plugins/tree/catalog/v3.4)。日常发布只需更新发生变化的扩展。

1. 在 `st-plugins` 中为九个官方包分配新版本，将 `release/plugins.json` 的 `min_st_version` 设置为 `0.8.0`。保留已有正式版标签、附件和旧目录。
2. 运行上述联调和插件仓库的 `release/Test-Release.ps1`，核对签名目录、清单、包摘要和兼容版本。发布流程见 [st-plugins 维护说明](https://github.com/wannong719-ui/st-plugins#维护与发布)。
3. 在发布主程序前，用匹配版本的宿主验证九个包均可下载、安装和运行。分别检查普通与管理员模式、旧包替换、离线重启及 v3 包之间的回退。

## 信任和密钥

- 主程序编译时嵌入 `plugin-kit/publisher.blob`，格式为 Windows CNG RSA 公钥。公钥可提交。私钥默认位于 `%LOCALAPPDATA%\ST-Publisher\plugin-rsa.dpapi`，仅当前 Windows 用户可通过 DPAPI 解密。不要提交、发布或传到 GitHub Actions。
- **发布前请安排可恢复的离线密钥备份。** 单独复制 DPAPI 文件到另一台电脑通常无法解密。丢失密钥后需要发布内嵌新公钥的 ST，重新签署目录与插件。普通构建与安装无需私钥。
- 独立发行方需要在自己的副本中另存原公钥后移开它，确认目标私钥文件不存在，再运行 `./plugin-kit/Build-Plugin.ps1 -InitializeKey` 创建新密钥并重建 ST。初始化命令不会覆盖任何已有密钥。独立发行还应修改分发仓库地址。
- 官方下载必须验签。第三方本地包单独校验，无法借用官方 ID、授权或设置。插件以普通用户身份独立运行，拥有该用户的系统访问权限。签名和文件摘要无法限制文件访问和联网。
- ST 提权时以 UAC 配对的普通用户令牌核对桌面登录身份，使用普通权限读写插件目录。每次调用插件时，由 Windows 桌面启动一个普通权限的 ST 工作进程。主程序核对它的程序路径、登录标识、会话及权限后，才通过一次性本机管道传入插件包和任务数据。工作进程验证签名、清单和程序哈希，调用插件后退出。截图和配置不会写入命令行。无法确认普通用户身份时停止调用。未签名的本地开发模式仍要求 ST 以普通权限启动。

## 主程序发布

[Windows release](../.github/workflows/release.yml) 监听 `main` 的推送。工作流用本次推送的提交哈希查询已合并的 PR，核对仓库、目标分支、合并提交和合并人后，按 **PR 标题**选择渠道。如需正式发布，请在合并前编辑 PR 标题，核对版本号与代码。只改合并提交的消息不会改变渠道。检测到带版本号的标题在合并同一秒或之后被编辑时，工作流会停止发布。

| 构建方式 | 使用的源码和版本 | 构建结果 |
| --- | --- | --- |
| 合并 `[v0.4.0] 改进截图` | 合并到 `main` 的提交，版本 `0.4.0` | 构建、签名、创建 `v0.4.0`、校验附件并公开发布 |
| 合并 `改进截图` | 合并到 `main` 的提交，使用 `Cargo.toml` 版本 | 上传 Beta，不建标签或 Release |
| 手动选择分支，留空 `release_tag` | 所选分支和 `Cargo.toml` 版本 | 上传 Beta |
| 在 `main` 手动运行，填写已有标签 | 该标签的源码与版本号，使用 `main` 上的工作流 | 自动生成带签名的 Release 草稿，手动确认发布 |

工作流把已校验的标签传给 `ST_RELEASE_TAG`。只有 Release 构建且标签与包版本完全匹配时才生成正式版，标签不匹配会终止构建。Dev 和 Beta 均不接收主程序正式版更新。进入「扩展管理」或「图文识别」时会自动刷新签名插件目录，本地插件调试模式只读取本地配置。

### 发布新版本

[Windows checks](../.github/workflows/checks.yml) 在开发分支推送和面向 `main` 的 PR 上运行格式检查、Clippy 和测试。编辑 PR 标题时会重新检查版本。查看 `version` 任务摘要可确认预期渠道。单独推送标签和关闭未合并的 PR 不触发打包。

直接推送到 `main` 时，如果三次查询都找不到对应的合并记录，流程会在 `plan` 步骤跳过打包。若刚合并的 PR 因 GitHub 索引延迟被跳过，确认关联记录后可重跑该次工作流。匹配到多个 PR、合并人不是仓库所有者或查询出错时，工作流不会发布。

正式版前缀必须是 `[v主版本.次版本.修订号]`，数字不能有多余的前导零。版本须高于已有正式版，标签不能已存在。形如 `[v0.4]` 或 `[v0.4.0-rc1]` 的错误前缀会使检查失败。工作流只在构建环境更新 `Cargo.toml` 和 `Cargo.lock`。不需要手动推送标签。若启用标签保护，需允许发布任务创建新标签。

Beta 的 `st-beta.exe` 和 `SHA256SUMS.txt` 在对应工作流运行页的 **Artifacts → st-windows-x64** 中下载。Beta 不使用正式签名密钥。

工作流分别执行构建、签名、发布和更新清单部署。只有签名步骤读取 Actions Secret `ST_RELEASE_SIGNING_KEY`，只有发布任务拥有仓库写入权限。签名通过后，发布任务再次检查版本并在本次合并的提交上创建标签。工作流先创建草稿，上传 `ST-Setup.exe`、`ST-Setup.exe.sha256`、`st.exe`、`SHA256SUMS.txt`、`st.exe.sig` 和 `latest.json`，回读附件并比对哈希后再发布。手动补打沿用原有附件集合，不更新 Pages。补打尚无安装脚本的旧标签时只生成原来的三个附件。不会覆盖已有 Release 或草稿。创建标签前失败可重跑原任务。创建标签后失败请先检查草稿，若仅有标签可按下节补打。

自动发布正式版时，`New-UpdateManifest.ps1` 用公钥核对发布签名、标签和程序摘要，生成 `latest.json`。清单中的签名复用 `st.exe.sig`，覆盖版本标签、文件名和 SHA-256。文件大小只用于限定下载与显示进度，说明和链接仅供参考。客户端固定从官方 Releases 地址下载，再验证文件长度和摘要。

仓库 Pages 使用 GitHub Actions 作为发布源，`github-pages` 环境只允许 `main` 部署。正式版公开后，`pages` 任务核对最新标签与清单哈希，只发布 [latest.json](https://wannong719-ui.github.io/st/latest.json)。若部署失败，请确认对应版本仍是最新正式版，再单独重跑失败的部署任务，避免重复创建版本。GitHub Pages 可能短时缓存上一版清单。

安装包使用固定版本的 NSIS，构建脚本在解压编译器前验证其 SHA-256。已有正式版程序时，在仓库根目录运行 `./installer/Build-Setup.ps1 -Executable ./dist/package/st.exe -OutputDirectory ./dist/package`。运行 `./installer/Test-Setup.ps1 -Executable ./dist/package/st.exe` 可用独立的安装目录、注册表项、快捷方式和互斥量测试安装与卸载。安装包校验值单独发布，原有的 `SHA256SUMS.txt` 保持单行，以兼容旧客户端的验签逻辑。

第一次换用独立的主程序公钥时，使用旧公钥或尚不支持自动更新的客户端需要从 [Releases](https://github.com/wannong719-ui/st/releases) 手动下载一次新版。后续正式版可在「关于」页内更新。

### 补打之前失败的标签

1. 确认目标标签已存在，指向 `main` 历史中的提交，且 GitHub 上没有这个标签对应的草稿或正式版本。补打由仓库所有者发起。
2. 打开 [Actions → Windows release](https://github.com/wannong719-ui/st/actions/workflows/release.yml)，点击 **Run workflow**，分支选择 `main`。
3. 在 `release_tag` 中输入完整标签（例如 `v0.1.1`），点击 **Run workflow**。原失败记录的 **Re-run jobs** 会继续使用旧工作流。
4. 构建完成后，核对草稿中的版本和三个附件，再点击 **Publish release**。补打使用原标签的客户端代码，不能为旧客户端补上新的验签逻辑。

### 发布密钥与本地验证

主程序使用 `plugin-kit/release.blob`，插件继续使用 `plugin-kit/publisher.blob`。两个文件都只含公钥。主程序私钥的本机副本由 Windows DPAPI 保护，位于 `%LOCALAPPDATA%\ST-Publisher\release-rsa.dpapi`。请保留原 Windows 账户和密钥，切勿将私钥写入 Git、日志或发布附件。

仓库已配置 `ST_RELEASE_SIGNING_KEY` 时无需重复初始化。只有在 Secret 缺失时，才用原 Windows 账户在 PowerShell 7.2 或更新版本登录 GitHub CLI，运行 `./plugin-kit/Initialize-ReleaseKey.ps1 -Upload`。脚本检查本机密钥与仓库公钥是否匹配，使用 GitHub CLI 加密上传，拒绝覆盖已有 Secret。新仓库在公钥和本机密钥均不存在时会创建一对新密钥。切换公钥会影响旧客户端的验签，请提前安排迁移。

如需离线检查，可用原 Windows 账户在仓库根目录运行以下命令。目录中应包含可信构建的 `st.exe` 和 `SHA256SUMS.txt`。

```powershell
./plugin-kit/Sign-Release.ps1 -Tag v0.1.1 -Directory .\dist\v0.1.1
```

脚本检查产品版本、SHA-256 和 `release.blob`，在指定目录生成 `st.exe.sig`。Actions 会自动执行同一套检查。

客户端验证 RSA-3072 PKCS#1 v1.5 及 SHA-256 签名。签名内容为 UTF-8 字节 `ST Windows x64\n{tag}\n{sha256}  st.exe\n`，每个 `\n` 表示一个 LF，哈希为小写十六进制。此签名供 ST 校验更新使用，与 Windows Authenticode 独立。没有签名的 Release 仅提供「查看版本」。
