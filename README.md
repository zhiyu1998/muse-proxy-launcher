# muse-proxy-launcher

让 Microsoft Store 版 **Muse**（`Facebook.Muse`，WinUI 3 + WebView2 + .NET，实测 6.15.0.0）
只走指定本地代理启动，默认 `http://127.0.0.1:7897`。

特点（对标 [codex-app-proxy](https://github.com/leisair/codex-app-proxy)）：

- 不改 Windows 系统代理（`ProxyEnable` 保持原样）
- 不需要管理员权限
- 不装 TUN/网卡、不做 DLL 注入/Hook、不常驻托盘或后台服务
- 启动器启动 Muse 后立即退出；仅额外起一个极小的"退出清理"看门进程（`--watch`），Muse 退出时自动撤销它写入的注册表策略值

## 用法

```powershell
dist\muse-proxy-launcher.exe                 # 默认代理 http://127.0.0.1:7897
dist\muse-proxy-launcher.exe --proxy http://127.0.0.1:7890
```

| 选项 | 说明 |
| --- | --- |
| `--proxy <url>` | 本地代理地址，默认 `http://127.0.0.1:7897`（也接受 `127.0.0.1:7897` 这种写法） |
| `--no-kill` | 已有 Muse 在运行时直接报错退出（默认：自动关闭旧实例后重启） |
| `--keep-policy` | 不启动退出清理，策略值保留在注册表（之后可用 `--clear-policy` 清除） |
| `--clear-policy` | 仅删除本启动器写入的 WebView2 策略值，不启动 Muse |
| `-h`, `--help` | 帮助 |

退出码：`0` 成功、`2` 参数/状态错误、`3` 代理连不上、`4` 找不到 Muse 包、`5` 写注册表失败、`6` 启动失败。

## 为什么不能直接用 `--proxy-server` 或 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`

反编译 Muse 6.15.0 的 `Muse.Root.dll` 后确认（`Muse.Program.GuardWebView` / `Muse.Core.Web.WebViewOverrides`）：

- Muse 启动时会把所有 `WEBVIEW2_*`（含 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`）和 `SSLKEYLOGFILE` 从自己进程里删掉；
  删不掉就拒绝启动 WebView；
- 命令行里出现 `edge-webview-switches` 也会直接拒绝启动；
- `Muse.Root.runtimeconfig.json` 里还写了 `System.StartupHookProvider.IsSupported: false`，`DOTNET_STARTUP_HOOKS` 也不生效。

所以不用环境变量注入 WebView2，改为用 **WebView2 Loader 官方支持的按应用策略**（Muse 自己只记录一条日志，不阻止）：

```
HKCU\Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments
  值名: Facebook.Muse_8xx8rvfyw5nnt!App      ← 根据已安装包自动算出（AUMID）
  数据: --proxy-server="http://127.0.0.1:7897" --proxy-bypass-list="<-loopback>;localhost;127.0.0.1;::1;10.*;172.16.*;192.168.*" --disable-quic
```

Muse 原生 .NET 网络（`HttpClient.DefaultProxy`）不走 WebView2，但 .NET 在 Windows 上会读
`HTTP_PROXY` / `HTTPS_PROXY` 环境变量，所以启动器同时给子进程设置：

```
HTTP_PROXY  = http://127.0.0.1:7897
HTTPS_PROXY = http://127.0.0.1:7897
NO_PROXY    = localhost,127.0.0.1,::1
```

Muse 不会清理这几个变量。

## 启动流程

1. 从 `HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages`
   枚举 `Facebook.Muse_*`，读 `PackageRootFolder`，得到 `Muse.Root.exe`；AUMID = 包族名 + `!App`。
2. TCP 探测代理端口（800 ms 超时），连不上直接退出 `3`。
3. 若已有 `Muse.*.exe` 在运行：先终止（`--no-kill` 时改为报错退出），等旧实例退出并让旧看门进程把策略恢复完。
4. 写 HKCU 策略值（记录旧值以便恢复）。
5. 设置 `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`，用 `CreateProcessW` 直接启动 `Muse.Root.exe`。
   - 实测以这种方式启动仍是**打包身份**（`packaged=True`，数据照旧在 `%LOCALAPPDATA%\Packages\Facebook.Muse_8xx8rvfyw5nnt`）。
6. 启动隐藏的看门进程：`muse-proxy-launcher.exe --watch <Muse PID> <AUMID> <state 文件>`，
   等 Muse 进程退出后：若注册表里还是我们写的值 → 有旧值则恢复，没有则删除。

## 实测验证（2026-12-16，Muse 6.15.0.0 / WebView2 Runtime 131.0.2903.112）

- 启动后 `msedgewebview2.exe` 主进程命令行出现：
  `--disable-quic --proxy-bypass-list=<-loopback>;localhost;127.0.0.1;::1;10.*;172.16.*;192.168.* --proxy-server=http://127.0.0.1:7897`
- `Get-NetTCPConnection -RemotePort 7897`：`Muse.Root` 与 `msedgewebview2` 均有 `Established`
- Muse 日志（`LocalState\logs\debug.jsonl`）记录 `[Instance] ... packaged=True`、`[WebView] A WebView2 policy sets AdditionalBrowserArguments for Muse`
- 关闭 Muse 进程后：策略值被看门进程删除、看门进程退出、状态文件删除
- `--no-kill`、`--keep-policy`、`--clear-policy`、代理不可达（exit 3）、重复双击启动器（自动关闭旧实例重启）均已验证

## 已知限制

- **策略值长度限制**：WebView2 Loader 会静默忽略过长的 `AdditionalBrowserArguments` 策略值（实测 266 字符的完整 `172.16-172.31` 列表不生效，135 字符生效）。因此 bypass 列表精简为 `<-loopback>;localhost;127.0.0.1;::1;10.*;172.16.*;192.168.*`；如需再加条目，保持整串在 200 字符内。
- **关闭窗口 ≠ 退出**：Muse 点关闭按钮可能驻留后台（实测窗口关闭后 `Muse.Root.exe` 仍在）；此时看门进程还不会清理。从托盘真正退出（或结束进程）后才会清理。
- **不要混用入口**：如果先用开始菜单直接开了 Muse（无代理），再用启动器会先关掉它再重启（默认行为）；反之启动器启动后单实例会把新激活重定向到已有实例，所以想换代理/取消代理时重新跑一次启动器即可。
- 看门进程意外被杀（如任务管理器）时策略值会留在注册表（只会影响 Muse；`--clear-policy` 可清除）。
- 只针对 `Facebook.Muse` 这个包；WebView2 策略按 AUMID 设置，不影响本机其他 WebView2 应用。
- Muse 升级换 AUMID/版本时无需改配置：每次启动都从注册表重新发现。

## 构建

```powershell
cargo build --release --offline
# 或
.\build.ps1          # 产物在 dist\muse-proxy-launcher.exe
```

纯 Rust + 标准库 + Win32 FFI（advapi32 / kernel32），**零第三方 crate**，单文件约 345 KB。
图标使用 Muse 安装包自带的 `Assets/muse.ico`（已复制到 `assets/muse.ico`，由 `build.rs` 调 MinGW `windres` 编译 `icon.rc` 嵌入 exe）。
