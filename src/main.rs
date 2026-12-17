#![allow(non_snake_case, non_camel_case_types)]
//! muse-proxy-launcher
//!
//! Launches the Microsoft Store (MSIX) "Facebook.Muse" (Meta Muse, WinUI 3 +
//! WebView2 + .NET) app through a local proxy (default http://127.0.0.1:7897)
//! without changing the Windows system proxy.
//!
//! How Muse traffic is routed (verified against Muse 6.15.0 / WebView2 131):
//!
//!  * Native .NET HTTP (HttpClient.DefaultProxy): Muse does not strip
//!    HTTP_PROXY / HTTPS_PROXY, and .NET honours those environment variables on
//!    Windows when set. The launcher sets them in the child environment.
//!  * WebView2: Muse's Program.GuardWebView() strips WEBVIEW2_* environment
//!    variables at startup (and refuses to run with browser switches), so the
//!    env-var trick cannot work. The WebView2 Loader does, however, honour the
//!    per-application registry policy
//!      HKCU\Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments
//!      value name = "Facebook.Muse_<publisherid>!App"
//!    and that policy is not stripped by Muse. The launcher writes it before
//!    starting Muse and (by default) a tiny watcher process removes it again
//!    once the app exits.
//!
//! No admin rights, no system proxy change, no TUN driver, no code injection.

use std::ffi::OsStr;
use std::io::Write;
use std::mem::size_of;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::Duration;

type HANDLE = *mut core::ffi::c_void;
type HKEY = isize;
type BOOL = i32;

const HKEY_CURRENT_USER: HKEY = (0x8000_0001u32 as i32) as isize;

const ERROR_SUCCESS: i32 = 0;

const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const KEY_READ: u32 = 0x20019;
const KEY_READ_WRITE: u32 = 0x20007;

const REG_SZ: u32 = 1;

const POLICY_KEY: &str = r"Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments";
const PACKAGES_KEY: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";
const MUSE_PACKAGE_PREFIX: &str = "Facebook.Muse_";
const MUSE_EXE: &str = "Muse.Root.exe";

const TH32CS_SNAPPROCESS: u32 = 0x00000002;
const PROCESS_TERMINATE: u32 = 0x0001;
const SYNCHRONIZE: u32 = 0x00100000;
const INFINITE: u32 = 0xFFFF_FFFF;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const DEFAULT_PROXY: &str = "http://127.0.0.1:7897";

// Kept short on purpose: the WebView2 Loader ignores an AdditionalBrowserArguments
// policy value once the whole argument string grows past roughly 260 characters
// (measured: 266 chars with the full 172.16-172.31 list was silently dropped,
// 135 chars works). Loopback is listed explicitly because "<-loopback>" turns
// off Chromium's implicit loopback bypass.
const BYPASS_LIST: &[&str] = &[
    "<-loopback>",
    "localhost",
    "127.0.0.1",
    "::1",
    "10.*",
    "172.16.*",
    "192.168.*",
];

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        hkey: HKEY,
        lpsubkey: *const u16,
        uloptions: u32,
        samdesired: u32,
        phkresult: *mut HKEY,
    ) -> i32;
    fn RegCreateKeyExW(
        hkey: HKEY,
        lpsubkey: *const u16,
        reserved: u32,
        lpclass: *const u16,
        dwoptions: u32,
        samdesired: u32,
        lpsecurityattributes: *const core::ffi::c_void,
        phkresult: *mut HKEY,
        lpdwdisposition: *mut u32,
    ) -> i32;
    fn RegQueryValueExW(
        hkey: HKEY,
        lpvaluename: *const u16,
        lpreserved: *mut u32,
        lptype: *mut u32,
        lpdata: *mut u8,
        lpcbdata: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        hkey: HKEY,
        lpvaluename: *const u16,
        reserved: u32,
        dwtype: u32,
        lpdata: *const u8,
        cbdata: u32,
    ) -> i32;
    fn RegDeleteValueW(hkey: HKEY, lpvaluename: *const u16) -> i32;
    fn RegCloseKey(hkey: HKEY) -> i32;
    fn RegEnumKeyExW(
        hkey: HKEY,
        dwindex: u32,
        lpname: *mut u16,
        lpcname: *mut u32,
        lpreserved: *mut u32,
        lpclass: *mut u16,
        lpcchclass: *mut u32,
        lpftlastwritetime: *mut u8,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dwflags: u32, th32processid: u32) -> HANDLE;
    fn Process32FirstW(hsnapshot: HANDLE, lppe: *mut PROCESSENTRY32W) -> BOOL;
    fn Process32NextW(hsnapshot: HANDLE, lppe: *mut PROCESSENTRY32W) -> BOOL;
    fn OpenProcess(dwdesiredaccess: u32, binherithandle: BOOL, dwprocessid: u32) -> HANDLE;
    fn TerminateProcess(hprocess: HANDLE, uexitcode: u32) -> BOOL;
    fn WaitForSingleObject(hhandle: HANDLE, dwmilliseconds: u32) -> u32;
    fn CloseHandle(hobject: HANDLE) -> BOOL;
    fn CreateProcessW(
        lpapplicationname: *const u16,
        lpcommandline: *mut u16,
        lpprocessattributes: *const core::ffi::c_void,
        lpthreadattributes: *const core::ffi::c_void,
        binherithandles: BOOL,
        dwcreationflags: u32,
        lpenvironment: *const core::ffi::c_void,
        lpcurrentdirectory: *const u16,
        lpstartupinfo: *mut STARTUPINFOW,
        lpprocessinformation: *mut PROCESS_INFORMATION,
    ) -> BOOL;
}

#[repr(C)]
struct PROCESSENTRY32W {
    dwSize: u32,
    cntUsage: u32,
    th32ProcessID: u32,
    th32DefaultHeapID: usize,
    th32ModuleID: u32,
    cntThreads: u32,
    th32ParentProcessID: u32,
    pcPriClassBase: i32,
    dwFlags: u32,
    szExeFile: [u16; 260],
}

#[repr(C)]
struct STARTUPINFOW {
    cb: u32,
    lpReserved: *mut u16,
    lpDesktop: *mut u16,
    lpTitle: *mut u16,
    dwX: u32,
    dwY: u32,
    dwXSize: u32,
    dwYSize: u32,
    dwXCountChars: u32,
    dwYCountChars: u32,
    dwFillAttribute: u32,
    dwFlags: u32,
    wShowWindow: u16,
    cbReserved2: u16,
    lpReserved2: *mut u8,
    hStdInput: HANDLE,
    hStdOutput: HANDLE,
    hStdError: HANDLE,
}

#[repr(C)]
struct PROCESS_INFORMATION {
    hProcess: HANDLE,
    hThread: HANDLE,
    dwProcessId: u32,
    dwThreadId: u32,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_buf_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

unsafe fn reg_open(hkey: HKEY, subkey: &str, sam: u32) -> Option<HKEY> {
    let w = wide(subkey);
    let mut h: HKEY = 0;
    if RegOpenKeyExW(hkey, w.as_ptr(), 0, sam, &mut h) == ERROR_SUCCESS && h != 0 {
        Some(h)
    } else {
        None
    }
}

unsafe fn reg_create(hkey: HKEY, subkey: &str, sam: u32) -> Option<HKEY> {
    let w = wide(subkey);
    let mut h: HKEY = 0;
    let mut disp: u32 = 0;
    let rc = RegCreateKeyExW(
        hkey,
        w.as_ptr(),
        0,
        null(),
        0,
        sam,
        null(),
        &mut h,
        &mut disp,
    );
    if rc == ERROR_SUCCESS {
        Some(h)
    } else {
        None
    }
}

unsafe fn reg_get_string(hkey: HKEY, value_name: &str) -> Option<String> {
    let wname = wide(value_name);
    let mut size: u32 = 0;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        null_mut(),
        null_mut(),
        null_mut(),
        &mut size,
    );
    if rc != ERROR_SUCCESS || size == 0 {
        return None;
    }
    let chars = (size as usize + 1) / 2 + 1;
    let mut buf: Vec<u16> = vec![0; chars];
    let mut cb = (buf.len() * 2) as u32;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        null_mut(),
        null_mut(),
        buf.as_mut_ptr() as *mut u8,
        &mut cb,
    );
    if rc != ERROR_SUCCESS {
        return None;
    }
    let n = ((cb as usize) / 2).min(buf.len());
    let mut end = n;
    while end > 0 && buf[end - 1] == 0 {
        end -= 1;
    }
    Some(String::from_utf16_lossy(&buf[..end]))
}

unsafe fn reg_set_string(hkey: HKEY, value_name: &str, data: &str) -> bool {
    let wname = wide(value_name);
    let wdata = wide(data);
    RegSetValueExW(
        hkey,
        wname.as_ptr(),
        0,
        REG_SZ,
        wdata.as_ptr() as *const u8,
        (wdata.len() * 2) as u32,
    ) == ERROR_SUCCESS
}

unsafe fn reg_delete_value(hkey: HKEY, value_name: &str) -> bool {
    let wname = wide(value_name);
    RegDeleteValueW(hkey, wname.as_ptr()) == ERROR_SUCCESS
}

fn policy_key_get(aumid: &str) -> Option<String> {
    unsafe {
        let h = reg_open(HKEY_CURRENT_USER, POLICY_KEY, KEY_READ)?;
        let v = reg_get_string(h, aumid);
        RegCloseKey(h);
        v
    }
}

fn policy_key_set(aumid: &str, data: &str) -> Result<(), String> {
    unsafe {
        let h = reg_create(HKEY_CURRENT_USER, POLICY_KEY, KEY_READ_WRITE)
            .ok_or_else(|| "无法创建 HKCU WebView2 AdditionalBrowserArguments 策略键".to_string())?;
        let ok = reg_set_string(h, aumid, data);
        RegCloseKey(h);
        if ok {
            Ok(())
        } else {
            Err("写入 WebView2 AdditionalBrowserArguments 策略值失败".to_string())
        }
    }
}

fn policy_key_delete(aumid: &str) -> Result<(), String> {
    unsafe {
        let h = match reg_open(HKEY_CURRENT_USER, POLICY_KEY, KEY_SET_VALUE | KEY_QUERY_VALUE) {
            Some(h) => h,
            None => return Ok(()),
        };
        let ok = reg_delete_value(h, aumid);
        RegCloseKey(h);
        if ok {
            Ok(())
        } else {
            Err("删除 WebView2 AdditionalBrowserArguments 策略值失败".to_string())
        }
    }
}

/// Returns (package root, AUMID). The AUMID is `<FamilyName>!App` and is used
/// as the WebView2 per-application policy value name.
fn find_muse_package() -> Option<(PathBuf, String)> {
    unsafe {
        let hk = reg_open(HKEY_CURRENT_USER, PACKAGES_KEY, KEY_READ)?;
        let mut best: Option<((u64, u64, u64, u64), PathBuf, String)> = None;
        let mut idx: u32 = 0;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let rc = RegEnumKeyExW(
                hk,
                idx,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if rc != ERROR_SUCCESS {
                break;
            }
            idx += 1;
            let full_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            if !full_name.starts_with(MUSE_PACKAGE_PREFIX) {
                continue;
            }
            let sub = match reg_open(hk, &full_name, KEY_READ) {
                Some(s) => s,
                None => continue,
            };
            let folder = reg_get_string(sub, "PackageRootFolder");
            RegCloseKey(sub);
            let folder = match folder {
                Some(f) => PathBuf::from(f),
                None => continue,
            };
            if !folder.join(MUSE_EXE).is_file() {
                continue;
            }
            let parts: Vec<&str> = full_name.split('_').collect();
            if parts.len() < 5 {
                continue;
            }
            let family = format!("{}_{}", parts[0], parts[parts.len() - 1]);
            let aumid = format!("{}!App", family);
            let ver = parse_version(parts[1]);
            if best.as_ref().map_or(true, |b| ver > b.0) {
                best = Some((ver, folder, aumid));
            }
        }
        RegCloseKey(hk);
        best.map(|(_, p, a)| (p, a))
    }
}

fn parse_version(s: &str) -> (u64, u64, u64, u64) {
    let mut out = [0u64; 4];
    for (i, part) in s.split('.').take(4).enumerate() {
        out[i] = part.parse::<u64>().unwrap_or(0);
    }
    (out[0], out[1], out[2], out[3])
}

fn list_muse_pids() -> Vec<u32> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == (-1isize as HANDLE) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let name = wide_buf_to_string(&pe.szExeFile).to_ascii_lowercase();
                if name.starts_with("muse.") && name.ends_with(".exe") {
                    out.push(pe.th32ProcessID);
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        out
    }
}

fn kill_muse() -> usize {
    let mut killed = 0usize;
    for pid in list_muse_pids() {
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                if TerminateProcess(h, 1) != 0 {
                    killed += 1;
                }
                CloseHandle(h);
            }
        }
    }
    // Wait until the processes are gone (up to ~2s).
    let mut waited = 0u64;
    while waited < 2000 && !list_muse_pids().is_empty() {
        std::thread::sleep(Duration::from_millis(50));
        waited += 50;
    }
    killed
}

fn normalize_proxy(input: &str) -> String {
    let t = input.trim().trim_end_matches('/');
    if t.contains("://") {
        t.to_string()
    } else {
        format!("http://{}", t)
    }
}

fn proxy_host_port(proxy: &str) -> Option<(String, u16)> {
    let s = proxy.trim();
    let rest = if let Some(i) = s.find("://") {
        &s[i + 3..]
    } else {
        s
    };
    let authority = rest.split('/').next()?;
    let authority = match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    };
    let (host, port) = authority.rsplit_once(':')?;
    Some((host.trim_matches(|c| c == '[' || c == ']').to_string(), port.parse::<u16>().ok()?))
}

fn probe_proxy(proxy: &str) -> Result<(), String> {
    let (host, port) = proxy_host_port(proxy)
        .ok_or_else(|| format!("无法解析代理地址: {}", proxy))?;
    let addrs: Vec<SocketAddr> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("无法解析代理地址 {}:{}: {}", host, port, e))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("无法解析代理地址 {}:{}", host, port));
    }
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(800)).is_ok() {
            return Ok(());
        }
    }
    Err(format!(
        "无法连接本地代理 {}（请先启动代理软件，或确认端口）",
        proxy
    ))
}

fn build_webview_args(proxy: &str) -> String {
    format!(
        "--proxy-server=\"{}\" --proxy-bypass-list=\"{}\" --disable-quic",
        proxy,
        BYPASS_LIST.join(";")
    )
}

struct Child {
    pid: u32,
    process: HANDLE,
}

fn spawn_process(
    exe: &Path,
    args: &str,
    cwd: Option<&Path>,
    hidden: bool,
) -> Result<Child, String> {
    let exe_w = wide_os(exe.as_os_str());
    let mut cmdline: Vec<u16> = format!("\"{}\" {}", exe.display(), args)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let cwd_w = cwd.map(|p| wide_os(p.as_os_str()));
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let flags = if hidden { CREATE_NO_WINDOW } else { 0 };
        let ok = CreateProcessW(
            exe_w.as_ptr(),
            cmdline.as_mut_ptr(),
            null(),
            null(),
            0,
            flags,
            null(),
            cwd_w.as_ref().map_or(null(), |v| v.as_ptr()),
            &mut si,
            &mut pi,
        );
        if ok == 0 {
            return Err(format!(
                "CreateProcessW 失败: {}",
                std::io::Error::last_os_error()
            ));
        }
        CloseHandle(pi.hThread);
        Ok(Child {
            pid: pi.dwProcessId,
            process: pi.hProcess,
        })
    }
}

fn state_dir() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA") {
        Some(v) => PathBuf::from(v).join("MuseProxyLauncher"),
        None => std::env::temp_dir().join("MuseProxyLauncher"),
    }
}

fn write_state_file(path: &Path, had_prev: bool, prev: &str, ours: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut f = std::fs::File::create(path)?;
    writeln!(f, "{}", if had_prev { "1" } else { "0" })?;
    writeln!(f, "{}", prev.replace('\n', " "))?;
    writeln!(f, "{}", ours.replace('\n', " "))?;
    Ok(())
}

fn read_state_file(path: &Path) -> Option<(bool, String, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let had = lines.next()? == "1";
    let prev = lines.next()?.to_string();
    let ours = lines.next()?.to_string();
    Some((had, prev, ours))
}

/// Watcher mode: wait for the Muse process to exit, then undo the policy value
/// that the launcher wrote (restore a pre-existing value, or delete ours).
fn run_watcher(pid: u32, aumid: &str, state_path: &str) -> i32 {
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, INFINITE);
            CloseHandle(h);
        }
    }
    // Give WebView2 children a moment to wind down.
    std::thread::sleep(Duration::from_millis(300));
    if let Some((had_prev, prev, ours)) = read_state_file(Path::new(state_path)) {
        let current = policy_key_get(aumid);
        if current.as_deref() == Some(ours.as_str()) {
            if had_prev {
                let _ = policy_key_set(aumid, &prev);
            } else {
                let _ = policy_key_delete(aumid);
            }
        }
        let _ = std::fs::remove_file(state_path);
    }
    0
}

fn print_help() {
    println!(
        "muse-proxy-launcher - 让 Microsoft Store 版 Muse (Facebook.Muse) 走指定本地代理启动\n\
         \n\
         用法:\n\
         \x20 muse-proxy-launcher.exe [选项]\n\
         \n\
         选项:\n\
         \x20 --proxy <url>     本地代理地址，默认 {}\n\
         \x20 --no-kill         已有 Muse 在运行时直接报错退出（默认自动关闭后重新启动）\n\
         \x20 --keep-policy     不启动退出清理：WebView2 的代理策略值保留在注册表里\n\
         \x20 --clear-policy    仅清除本启动器写入的 WebView2 策略值（不启动 Muse）\n\
         \x20 -h, --help        显示帮助\n",
        DEFAULT_PROXY
    );
}

#[derive(Default)]
struct Options {
    proxy: Option<String>,
    no_kill: bool,
    keep_policy: bool,
    clear_policy: bool,
    help: bool,
}

fn parse_args(argv: &[String]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--proxy" => {
                i += 1;
                if i >= argv.len() {
                    return Err("--proxy 需要一个参数".to_string());
                }
                o.proxy = Some(argv[i].clone());
            }
            "--no-kill" => o.no_kill = true,
            "--keep-policy" => o.keep_policy = true,
            "--clear-policy" => o.clear_policy = true,
            "-h" | "--help" => o.help = true,
            other => return Err(format!("未知参数: {}", other)),
        }
        i += 1;
    }
    Ok(o)
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();

    // Internal watcher mode: --watch <pid> <aumid> <state_file>
    if argv.first().map(|s| s == "--watch").unwrap_or(false) {
        let pid = argv.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let aumid = argv.get(2).cloned().unwrap_or_default();
        let state = argv.get(3).cloned().unwrap_or_default();
        if pid == 0 || aumid.is_empty() || state.is_empty() {
            std::process::exit(2);
        }
        std::process::exit(run_watcher(pid, &aumid, &state));
    }

    let opts = match parse_args(&argv) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("参数错误: {}", e);
            std::process::exit(2);
        }
    };
    if opts.help {
        print_help();
        return;
    }

    let (pkg_root, aumid) = match find_muse_package() {
        Some(v) => v,
        None => {
            eprintln!("未找到已安装的 Facebook.Muse 应用包（Microsoft Store 版 Muse）");
            std::process::exit(4);
        }
    };
    let muse_exe = pkg_root.join(MUSE_EXE);

    if opts.clear_policy {
        match policy_key_delete(&aumid) {
            Ok(()) => {
                println!("已清除 WebView2 代理策略值: {}", aumid);
                return;
            }
            Err(e) => {
                eprintln!("{}", e);
                std::process::exit(5);
            }
        }
    }

    let proxy = normalize_proxy(opts.proxy.as_deref().unwrap_or(DEFAULT_PROXY));
    if let Err(e) = probe_proxy(&proxy) {
        eprintln!("{}", e);
        std::process::exit(3);
    }

    // Close an existing Muse instance: WebView2 reads its browser arguments
    // only when first created, and Muse is single-instance anyway.
    if !list_muse_pids().is_empty() {
        if opts.no_kill {
            eprintln!("Muse 正在运行。请先退出 Muse，或去掉 --no-kill 让启动器自动重启它。");
            std::process::exit(2);
        }
        let killed = kill_muse();
        println!("已关闭正在运行的 Muse 进程 ({} 个)，等待其退出...", killed);
        // Let a previous watcher (if any) finish restoring the policy value.
        std::thread::sleep(Duration::from_millis(400));
    }

    let wv_args = build_webview_args(&proxy);

    // 1. WebView2 per-app policy (HKCU, AUMID value name).
    let prev_policy = policy_key_get(&aumid);
    if let Err(e) = policy_key_set(&aumid, &wv_args) {
        eprintln!("{}", e);
        std::process::exit(5);
    }

    // 2. Native .NET HTTP: environment variables read by HttpClient.DefaultProxy.
    std::env::set_var("HTTP_PROXY", &proxy);
    std::env::set_var("HTTPS_PROXY", &proxy);
    std::env::set_var("NO_PROXY", "localhost,127.0.0.1,::1");
    std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");

    // 3. Start Muse.Root.exe directly (it keeps its package identity).
    let child = match spawn_process(&muse_exe, "", Some(&pkg_root), false) {
        Ok(c) => c,
        Err(e) => {
            // Roll back the policy value.
            match &prev_policy {
                Some(p) => {
                    let _ = policy_key_set(&aumid, p);
                }
                None => {
                    let _ = policy_key_delete(&aumid);
                }
            }
            eprintln!("启动 Muse 失败: {}", e);
            std::process::exit(6);
        }
    };

    println!("Muse 已启动 (PID {})", child.pid);
    println!("  可执行文件: {}", muse_exe.display());
    println!("  代理: {} (HTTP_PROXY/HTTPS_PROXY + WebView2 策略)", proxy);
    println!("  WebView2 策略值名: {}", aumid);

    // 4. Watcher: restore/remove the policy value when Muse exits.
    if opts.keep_policy {
        println!("  --keep-policy: 策略值将保留在注册表中 (--clear-policy 可清除)");
    } else {
        let state_path = state_dir().join(format!("watch-{}.state", child.pid));
        let had_prev = prev_policy.is_some();
        let prev_str = prev_policy.unwrap_or_default();
        if let Err(e) = write_state_file(&state_path, had_prev, &prev_str, &wv_args) {
            eprintln!("警告: 无法写入状态文件 {}: {}", state_path.display(), e);
        } else {
            match std::env::current_exe() {
                Ok(self_exe) => {
                    let watch_args = format!(
                        "--watch {} \"{}\" \"{}\"",
                        child.pid,
                        aumid,
                        state_path.display()
                    );
                    match spawn_process(&self_exe, &watch_args, None, true) {
                        Ok(_) => {} // watcher process keeps running in the background
                        Err(e) => eprintln!("警告: 无法启动清理进程，策略值将保留: {}", e),
                    }
                }
                Err(e) => eprintln!("警告: 无法获取自身路径: {}", e),
            }
        }
    }

    unsafe {
        CloseHandle(child.process);
    }
}
