# muse-proxy-launcher

让 Microsoft Store 版 **Muse**（`Facebook.Muse`，WinUI 3 + WebView2 + .NET，实测 6.15.0.0）
只走指定本地代理启动，默认 `http://127.0.0.1:7897`。

特点：

- 不改 Windows 系统代理（`ProxyEnable` 保持原样）
- 不需要管理员权限
- 不装 TUN/网卡、不做 DLL 注入/Hook、不常驻托盘或后台服务
- 启动器启动 Muse 后立即退出；仅额外起一个极小的"退出清理"看门进程（`--watch`），Muse 退出时自动撤销它写入的注册表策略值

## 用法

```powershell
muse-proxy-launcher.exe                 # 默认代理 http://127.0.0.1:7897
muse-proxy-launcher.exe --proxy http://127.0.0.1:7890
```

| 选项 | 说明 |
| --- | --- |
| `--proxy <url>` | 本地代理地址，默认 `http://127.0.0.1:7897`（也接受 `127.0.0.1:7897` 这种写法） |
| `--no-kill` | 已有 Muse 在运行时直接报错退出（默认：自动关闭旧实例后重启） |
| `--keep-policy` | 不启动退出清理，策略值保留在注册表（之后可用 `--clear-policy` 清除） |
| `--clear-policy` | 仅删除本启动器写入的 WebView2 策略值，不启动 Muse |
| `-h`, `--help` | 帮助 |

退出码：`0` 成功、`2` 参数/状态错误、`3` 代理连不上、`4` 找不到 Muse 包、`5` 写注册表失败、`6` 启动失败。

## 构建

```powershell
cargo build --release --offline
# 或
.\build.ps1          # 产物在 dist\muse-proxy-launcher.exe
```

纯 Rust + 标准库 + Win32 FFI（advapi32 / kernel32），**零第三方 crate**，单文件约 345 KB。
图标使用 Muse 安装包自带的 `Assets/muse.ico`（已复制到 `assets/muse.ico`，由 `build.rs` 调 MinGW `windres` 编译 `icon.rc` 嵌入 exe）。
