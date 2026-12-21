# ST 插件与发布

ST 主程序和图片插件各自发布。主程序仓库维护插件接口、签名打包脚本和集成测试。[st-plugins](https://github.com/wannong719-ui/st-plugins) 保存插件源码、开发配置和签名目录，Releases 存放安装包。开发插件和运行下面的脚本时，请将两个仓库放在同一父目录。单独构建 ST 无需克隆插件仓库。

## 本地调试

使用普通用户权限和 PowerShell 7.2 或更新版本。从 `st` 根目录执行以下命令。若 ST Dev 已运行，请先从托盘退出开发版。Beta 和正式版可继续运行。

```powershell
..\st-plugins\Dev.ps1
```

脚本编译二维码、截图取词、PaddleOCR 和 AI 翻译插件并启动 `dist\dev\st-dev.exe`。打开的「扩展管理」页面会显示「本地开发」。选择「⋯ → 从图片运行…」或按 Ctrl+Shift+F1 截图后点击对应的插件图标。在截图中按 F6 使用截图取词，默认 Ctrl+C 复制后退出。首次编译 PaddleOCR 插件需要联网获取 PP-OCRv5 Mobile 模型和 ONNX Runtime，运行时可离线识别。在截图取词设置中开启「多次选词」后，可按住 Ctrl 多选，Ctrl+C 复制后继续取词，Ctrl+Shift+C 追加，Enter 复制并退出。AI 翻译需要先[配置 OpenAI 兼容服务](https://github.com/wannong719-ui/st-plugins#ai-翻译)，仅发送本机 OCR 识别或主动选中的文字。在输入框中选中文字后按 Ctrl+Alt+T 可翻译并替换选区。需要让出全局快捷键时，启动脚本可加 `-NoHotkeys`。修改插件源码后，在另一个终端运行 `..\st-plugins\Dev.ps1 -BuildOnly`，再次调用即可。只有修改了 `dev.toml` 才需要点「重载配置」。执行 `..\st-plugins\Dev.ps1 -Test` 可运行翻译接口模拟测试并用生成的二维码验证插件调用流程，已有 ST 实例也能测试。

需要手动启动或接入 IDE 时，在插件编译完成后运行以下命令。

```powershell
cargo run --locked -- --dev-plugins ..\st-plugins\dev.toml
```

只有 Debug 版显式指定配置时才会直接启动未签名的 EXE。只使用可信的配置和程序，插件拥有当前用户的权限。配置里的相对路径必须指向配置文件所在目录或其子目录内的 EXE。每次调用会启动新进程，工作目录为 EXE 所在目录，标准错误输出保留到终端。标准输出仅可写协议 JSON。超时仍为 20 秒，长时间断点调试可直接运行插件单元测试。

开发模式不读取已安装插件、备份或在线目录。设置存放在 `%APPDATA%\ST-Dev`，历史和贴图备份存放在 `%LOCALAPPDATA%\ST-Dev`。退出后正常启动 ST 即可回到原配置。Release 版拒绝开发参数。

## 首次发布二维码插件

1. 在 Windows x64 上使用 PowerShell 7.2 或更新版本，以持有签名密钥的普通用户运行以下命令。首次发布已经打包时，直接使用同一批次的输出文件。

   ```powershell
   ./plugin-kit/Test-Plugins.ps1
   ./plugin-kit/Build-Plugin.ps1
   ```

2. 在 `wannong719-ui/st-plugins` 的 `main` 分支创建一个初始提交。创建 Release，标签用 `qrcode-v1.0.0`，上传 `plugin-kit/out/qrcode-1.0.0.stplugin` 原文件后发布。
3. 将同一批输出的 `.gitattributes`、`index.json`、`index.sig` 一起放到该仓库的 `catalog` 分支根目录并提交。不要让编辑器改写 JSON 的编码、空白或换行。签名针对原始字节。
4. 在 ST 中打开「扩展管理」，等待目录自动更新后点击「下载安装」。如果目录和签名在 GitHub 上的缓存尚未同时更新，稍后重新进入页面即可重试。签名验证失败时保留原缓存。

插件包地址由签名目录中的 ID 和版本推导。例如 `st.qrcode` 的版本 `1.0.0` 对应 `https://github.com/wannong719-ui/st-plugins/releases/download/qrcode-v1.0.0/qrcode-1.0.0.stplugin`。先发布附件，再更新目录。每个版本使用独立标签，避免覆盖已发布文件。

## 发布新版本或其他图片插件

常规发布请使用 [st-plugins 的发布流程](https://github.com/wannong719-ui/st-plugins#维护与发布)。在该仓库的 `release/plugins.json` 声明 `category`、`icon` 和 `default_enabled`，新包进入签名目录的 `plugins_v2`。下方脚本用于兼容旧格式，生成的包进入 `plugins`。

保留 `plugin-kit/out` 中的目录和签名。如果换了工作目录，先从分发仓库复制当前的 `index.json` 和 `index.sig`。打包脚本会验证旧目录并保留其他插件。每次发布都应使用递增的三段版本号。

```powershell
./plugin-kit/Build-Plugin.ps1 -Version 1.0.1
./plugin-kit/Build-Plugin.ps1 -Id st.example -Name '图片分析' -Description '分析所选图片并返回文字' -Version 1.0.0 -Executable ./path/to/example.exe
```

只签署经过审核的程序。测试脚本使用 `target/plugin-tests` 下的临时目录，模拟目录下载、校验失败、更新、回退、卸载，并实际启动二维码插件。测试包仅供本地验证，不应发布。

## 本地文件和设置

正式安装版的插件目录位于安装目录下的 `Data\plugins`，便携版位于 `%LOCALAPPDATA%\ST\plugins`。以二维码插件为例，三个文件分别是 `st.qrcode.stplugin`、`st.qrcode.backup` 和 `catalog.dat`。首次安装时没有备份，成功刷新目录后才会生成缓存。

启用和固定偏好保存在[本地数据](../README.md#本地数据)中 `settings.toml` 的 `[plugins."st.qrcode"]` 表内。手动编辑时请参考[设置保存与路径转义示例](../README.md#设置如何保存)。修改偏好不会安装插件。

## 信任和密钥

- 主程序编译时嵌入 `plugin-kit/publisher.blob`，格式为 Windows CNG RSA 公钥。公钥可提交。私钥默认位于 `%LOCALAPPDATA%\ST-Publisher\plugin-rsa.dpapi`，仅当前 Windows 用户可通过 DPAPI 解密。不要提交、发布或传到 GitHub Actions。
- **发布前请安排可恢复的离线密钥备份。** 单独复制 DPAPI 文件到另一台电脑通常无法解密。丢失密钥后需要发布内嵌新公钥的 ST，重新签署目录与插件。普通构建与安装无需私钥。
- 独立发行方需要在自己的副本中另存原公钥后移开它，确认目标私钥文件不存在，再运行 `./plugin-kit/Build-Plugin.ps1 -InitializeKey` 创建新密钥并重建 ST。初始化命令不会覆盖任何已有密钥。独立发行还应修改分发仓库地址。
- 常规模式仅支持官方签名的本机程序。插件以普通用户身份独立运行，拥有该用户的系统访问权限。签名证明来源和完整性，无法限制文件访问和联网。
- ST 提权时以 UAC 配对的普通用户令牌核对桌面登录身份，使用普通权限读写插件目录。每次调用插件时，由 Windows 桌面启动一个普通权限的 ST 工作进程。主程序核对它的程序路径、登录标识、会话及权限后，才通过一次性本机管道传入插件包和任务数据。工作进程验证签名、清单和程序哈希，调用插件后退出。截图和配置不会写入命令行。无法确认普通用户身份时停止调用。未签名的本地开发模式仍要求 ST 以普通权限启动。

## 接口 v1

- 仅支持 Windows x64、自包含的单 EXE。插件 ID 形如 `st.qrcode`，后缀为 1 至 32 个小写字母、数字或连字符，首字符必须为字母。
- `.stplugin` 是 ZIP 文件。根目录包含 `manifest.json`、`signature.sig` 和 `plugin.exe`。描述文件记录 ID、名称、描述、版本、最低主程序版本、平台、协议、动作和 EXE 的 SHA-256。新版签名包还包含分类、图标和首次安装启用偏好，已安装包可在没有目录缓存时独立加载。描述文件与目录均使用 RSA-3072、PKCS#1 v1.5 和 SHA-256，签名保存为原始字节。目录还记录包大小与整包 SHA-256。
- 包和 EXE 各自上限 64 MiB，清单上限 8 KiB，目录上限 256 KiB。签名校验通过，且版本、平台兼容时才允许安装。更新保留一份已验证的旧包。卸载会移除已安装包和备份，保留用户的启停和固定偏好。
- 每次调用已安装的 `image-to-text` 插件都会验证 EXE，启动一个独立进程，向标准输入写入一张 PNG 后关闭管道。插件仅向标准输出写入 UTF-8 JSON，例如 `{"text":"识别结果"}`，再以退出码 0 结束。空文本表示无结果。标准输出上限 64 KiB，执行超时 20 秒。插件不会在 ST 启动时执行。
- 图片插件不处理录屏、长截图或常驻快捷键。这些功能需要独立的会话协议。

## 可配置插件接口 v2

在开发配置中增加 `configurable = true`，打包时加 `-Configurable`。ST 验证已安装插件后，通过 `--st-schema` 获取声明、绘制设置页。测试连接和获取选项使用当前输入，不自动保存。运行时通过标准输入传入配置和图片。详见[协议和字段说明](https://github.com/wannong719-ui/st-plugins#可配置插件接口-v2)。

配置由 Windows DPAPI 保护，按用户、渠道、来源和插件 ID 分开保存。路径为插件目录下的 `settings\<来源>\<插件 ID>.dpapi`。来源为本地调试的 `local` 或安装的 `installed`。卸载时保留配置，如需清除可手动删除对应文件。插件运行时可以读取自己的配置，请仅使用可信插件。

## 主程序发布

[Windows release](../.github/workflows/release.yml) 监听 `main` 的推送。工作流用本次推送的提交哈希查询已合并的 PR，核对仓库、目标分支、合并提交和合并人后，按 **PR 标题**选择渠道。如需正式发布，请在合并前编辑 PR 标题，核对版本号与代码。只改合并提交的消息不会改变渠道。检测到带版本号的标题在合并同一秒或之后被编辑时，工作流会停止发布。

| 构建方式 | 使用的源码和版本 | 构建结果 |
| --- | --- | --- |
| 合并 `[v0.4.0] 改进截图` | 合并到 `main` 的提交，版本 `0.4.0` | 构建、签名、创建 `v0.4.0`、校验附件并公开发布 |
| 合并 `改进截图` | 合并到 `main` 的提交，使用 `Cargo.toml` 版本 | 上传 Beta，不建标签或 Release |
| 手动选择分支，留空 `release_tag` | 所选分支和 `Cargo.toml` 版本 | 上传 Beta |
| 在 `main` 手动运行，填写已有标签 | 该标签的源码与版本号，使用 `main` 上的工作流 | 自动生成带签名的 Release 草稿，手动确认发布 |

工作流把已校验的标签传给 `ST_RELEASE_TAG`。只有 Release 构建且标签与包版本完全匹配时才生成正式版，标签不匹配会终止构建。Dev 和 Beta 均不接收主程序正式版更新。进入「扩展管理」时会自动刷新签名插件目录，本地插件调试模式只读取本地配置。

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

## 离线识别引擎

ST 通过 `st.paddleocr` 调用独立的 PaddleOCR 插件。它使用现有 `image-to-text` 协议（API 1），不固定到截图工具栏。扩展管理中的设置按钮打开 ST 的「图文识别」页。引擎只接收 PNG，不接收翻译接口配置、密钥或其他插件的设置。

- 无参数时，标准输出为 `{"text":"Hello"}`，最多 64 KiB。用于 F7、从图片运行和图片翻译。ST 通过 `--st-text` 把识别出的文字送入 AI 翻译插件，保留截图的原文显示偏好。
- `--st-layout` 返回原图坐标，供 F6 选词。PaddleOCR 和截图取词的 Windows OCR 路径均支持此接口，返回不超过 2 MiB 的 UTF-8 JSON，例如 `{"lines":[[[10,20,80,42,false,"Hello"]]]}`。词条依次包含左、上、右、下边界（右下不含）、前置空格标志和文字。

PaddleOCR 未安装或已停用时，调用方沿用各自的 Windows OCR 路径。失败回退只作用于识别阶段，翻译请求失败不会触发第二次翻译。截图取词、翻译和 PaddleOCR 可分别安装。
