# ST 插件与发布

ST 主程序和图片插件各自发布。主程序仓库维护插件接口、签名打包脚本和集成测试。[st-plugins](https://github.com/wannong719-ui/st-plugins) 保存插件源码、开发配置和签名目录，Releases 存放安装包。开发二维码插件和运行下面的脚本时，请将两个仓库放在同一父目录。单独构建 ST 无需克隆插件仓库。

## 本地调试

使用普通用户权限和 PowerShell 7.2 或更新版本。从 `st` 根目录执行以下命令。若 ST Dev 已运行，请先从托盘退出开发版。Beta 和正式版可继续运行。

```powershell
..\st-plugins\Dev.ps1
```

脚本编译二维码插件并启动 `dist\dev\st-dev.exe`。打开的「扩展管理」页面会显示「本地开发」。点击「选图运行」或按 Ctrl+Shift+F1 截图后点击二维码图标。需要让出全局快捷键时，启动脚本可加 `-NoHotkeys`。修改插件源码后，在另一个终端运行 `..\st-plugins\Dev.ps1 -BuildOnly`，再次调用即可。只有修改了 `dev.toml` 才需要点「重载配置」。执行 `..\st-plugins\Dev.ps1 -Test` 可用生成的二维码验证整个调用流程，已有 ST 实例也能测试。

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
3. 将同一批输出的 `.gitattributes`、`index.json`、`index.sig` 一起放到该仓库的 `main` 根目录并提交。不要让编辑器改写 JSON 的编码、空白或换行。签名针对原始字节。
4. 在 ST 中打开「扩展管理 → 刷新目录 → 下载安装」。如果目录和签名在 GitHub 上的缓存尚未同时更新，稍后重试。签名验证失败时保留原缓存。

插件包地址由签名目录中的 ID 和版本推导。例如 `st.qrcode` 的版本 `1.0.0` 对应 `https://github.com/wannong719-ui/st-plugins/releases/download/qrcode-v1.0.0/qrcode-1.0.0.stplugin`。先发布附件，再更新目录。每个版本使用独立标签，避免覆盖已发布文件。

## 发布新版本或其他图片插件

保留 `plugin-kit/out` 中的目录和签名。如果换了工作目录，先从分发仓库复制当前的 `index.json` 和 `index.sig`。打包脚本会验证旧目录并保留其他插件。每次发布都应使用递增的三段版本号。

```powershell
./plugin-kit/Build-Plugin.ps1 -Version 1.0.1
./plugin-kit/Build-Plugin.ps1 -Id st.example -Name '图片分析' -Description '分析所选图片并返回文字' -Version 1.0.0 -Executable ./path/to/example.exe
```

只签署经过审核的程序。测试脚本使用 `target/plugin-tests` 下的临时目录，模拟目录下载、校验失败、更新、回退、卸载，并实际启动二维码插件。测试包仅供本地验证，不应发布。

## 本地文件和设置

ST 将安装包、上一个版本和目录缓存放在 `%LOCALAPPDATA%\ST\plugins` 下。以二维码插件为例，三个文件分别是 `st.qrcode.stplugin`、`st.qrcode.backup` 和 `catalog.dat`。首次安装时没有备份，成功刷新目录后才会生成缓存。

启用和固定偏好保存在 `%APPDATA%\ST\settings.toml` 的 `[plugins."st.qrcode"]` 表中。手动编辑时请参考[设置保存与路径转义示例](../README.md#设置如何保存)。修改偏好不会安装插件。

## 信任和密钥

- 主程序编译时嵌入 `plugin-kit/publisher.blob`，格式为 Windows CNG RSA 公钥。公钥可提交。私钥默认位于 `%LOCALAPPDATA%\ST-Publisher\plugin-rsa.dpapi`，仅当前 Windows 用户可通过 DPAPI 解密。不要提交、发布或传到 GitHub Actions。
- **发布前请安排可恢复的离线密钥备份。** 单独复制 DPAPI 文件到另一台电脑通常无法解密。丢失密钥后需要发布内嵌新公钥的 ST，重新签署目录与插件。普通构建与安装无需私钥。
- 独立发行方需要在自己的副本中另存原公钥后移开它，确认目标私钥文件不存在，再运行 `./plugin-kit/Build-Plugin.ps1 -InitializeKey` 创建新密钥并重建 ST。初始化命令不会覆盖任何已有密钥。独立发行还应修改分发仓库地址。
- 常规模式仅支持官方签名的本机程序。插件以普通用户身份独立运行，拥有该用户的系统访问权限。签名证明来源和完整性，无法限制文件访问和联网。ST 提权时不加载外部插件。

## 接口 v1

- 仅支持 Windows x64、自包含的单 EXE。插件 ID 形如 `st.qrcode`，后缀为 1 至 32 个小写字母、数字或连字符，首字符必须为字母。
- `.stplugin` 是 ZIP 文件。根目录包含 `manifest.json`、`signature.sig` 和 `plugin.exe`。描述文件记录 ID、名称、描述、版本、最低主程序版本、平台、协议、动作和 EXE 的 SHA-256。描述文件与目录均使用 RSA-3072、PKCS#1 v1.5 和 SHA-256，签名保存为原始字节。目录还记录包大小与整包 SHA-256。
- 包和 EXE 各自上限 64 MiB，清单上限 8 KiB，目录上限 256 KiB。签名校验通过，且版本、平台兼容时才允许安装。更新保留一份已验证的旧包。卸载会移除已安装包和备份，保留用户的启停和固定偏好。
- 每次调用已安装的 `image-to-text` 插件都会验证 EXE，启动一个独立进程，向标准输入写入一张 PNG 后关闭管道。插件仅向标准输出写入 UTF-8 JSON，例如 `{"text":"识别结果"}`，再以退出码 0 结束。空文本表示无结果。标准输出上限 64 KiB，执行超时 20 秒。插件不会在 ST 启动时执行。
- 图片插件不处理录屏、长截图或常驻快捷键。这些功能需要独立的会话协议。

## 主程序发布

[Windows release](../.github/workflows/release.yml) 根据标签确定正式版本。推送 `v主版本.次版本.修订号` 格式的标签时，工作流从标签去掉前缀 `v`，仅在构建环境中更新主程序的 `Cargo.toml` 和 `Cargo.lock`。例如 `v0.1.1` 对应客户端版本 `0.1.1`。仓库文件和二维码插件版本保持原样。

| 构建方式 | 使用的源码和版本 | 构建结果 |
| --- | --- | --- |
| 推送新的版本标签 | 该标签的源码与版本号 | 上传构建产物并创建 Release 草稿 |
| 在 `main` 手动运行，留空 `release_tag` | `main` 的源码和 `Cargo.toml` 版本 | 上传 `st-beta.exe` 和对应校验和，不创建草稿 |
| 在 `main` 手动运行，填写已有标签 | 该标签的源码与版本号，使用 `main` 上的工作流 | 上传构建产物并为该标签创建 Release 草稿 |

工作流把已校验的标签传给 `ST_RELEASE_TAG`。只有 Release 构建且标签与包版本完全匹配时才生成正式版，标签不匹配会终止构建。Dev 和 Beta 均不接收主程序正式版更新。手动刷新已签名插件目录保持可用，本地插件调试模式仅重载本地配置。

### 补打之前失败的标签

1. 确认新版工作流已经推送到 `main`，目标标签已存在，且 GitHub 上没有这个标签对应的草稿或正式版本。
2. 打开 [Actions → Windows release](https://github.com/wannong719-ui/st/actions/workflows/release.yml)，点击 **Run workflow**，分支选择 `main`。
3. 在 `release_tag` 中输入完整标签（例如 `v0.1.1`），点击 **Run workflow**。原失败记录的 **Re-run jobs** 会继续使用旧工作流。
4. 构建完成后，检查草稿的标签、`st.exe` 和 `SHA256SUMS.txt`。按下方步骤签名后再发布。

### 为正式版启用客户端自动更新

从可信的 Actions 构建产物中解压 `st.exe` 和 `SHA256SUMS.txt` 到同一目录，核对提交和 Release 草稿后，使用持有发布密钥的 Windows 账户在仓库根目录执行。例如，以下命令为 `v0.1.1` 生成签名。

```powershell
./plugin-kit/Sign-Release.ps1 -Tag v0.1.1 -Directory .\dist\v0.1.1
```

脚本检查产品版本、SHA-256 和 `publisher.blob`，使用本机受 DPAPI 保护的发布密钥生成 `st.exe.sig`。将这个文件添加到同一草稿，确认三个附件来自同一构建后发布。请勿上传私钥。补打同一标签后需重新签名。

客户端验证 RSA-3072 PKCS#1 v1.5 及 SHA-256 签名。签名内容为 UTF-8 字节 `ST Windows x64\n{tag}\n{sha256}  st.exe\n`，每个 `\n` 表示一个 LF，哈希为小写十六进制。此签名供 ST 校验更新使用，与 Windows Authenticode 独立。没有签名的 Release 仍支持手动下载。
