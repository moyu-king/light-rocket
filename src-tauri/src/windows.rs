use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::ErrorKind,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::LocalFree, Networking::WinInet::InternetSetOptionW, Security::Cryptography::*,
    System::JobObjects::*,
};
use winreg::{enums::*, RegKey};

pub fn protect(data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_ptr() as *mut u8,
    };
    unsafe {
        let mut out = std::mem::zeroed::<CRYPT_INTEGER_BLOB>();
        let ok = if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error()).context("Windows 数据保护不可用");
        }
        let buf = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(buf)
    }
}

// The controller can echo requested settings before Windows brings up the device.
pub fn interface_up(alias: &str) -> bool {
    use windows_sys::Win32::NetworkManagement::{
        IpHelper::{ConvertInterfaceAliasToLuid, GetIfEntry2, MIB_IF_ROW2},
        Ndis::IfOperStatusUp,
    };
    let name: Vec<u16> = alias.encode_utf16().chain(Some(0)).collect();
    let mut row = MIB_IF_ROW2::default();
    unsafe {
        ConvertInterfaceAliasToLuid(name.as_ptr(), &mut row.InterfaceLuid) == 0
            && GetIfEntry2(&mut row) == 0
            && row.OperStatus == IfOperStatusUp
    }
}

pub fn contain(process: &std::process::Child) -> Result<OwnedHandle> {
    unsafe {
        let handle = CreateJobObjectW(null(), null());
        ensure!(!handle.is_null(), "无法创建进程管理对象");
        let owner = OwnedHandle::from_raw_handle(handle);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        ensure!(
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32
            ) != 0
                && AssignProcessToJobObject(handle, process.as_raw_handle()) != 0,
            "无法绑定核心进程"
        );
        Ok(owner)
    }
}
// Tests that stop the core must never restore a running client's proxy backup.
#[cfg(test)]
const NET: &str = r"Software\RillDesktopTests\Internet Settings";
#[cfg(test)]
const KEY: &str = r"Software\RillDesktopTests";
#[cfg(not(test))]
const NET: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
#[cfg(not(test))]
const KEY: &str = r"Software\RillDesktop";
const BACKUP: &str = "UserProxyBackup";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART: &str = "Rill Desktop";
#[derive(Serialize, Deserialize, PartialEq, Debug, Clone)]
struct Proxy {
    enabled: Option<u32>,
    server: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    pid: u32,
    before: Proxy,
    ours: Proxy,
}
fn optional<T>(v: std::io::Result<T>) -> Result<Option<T>> {
    match v {
        Ok(x) => Ok(Some(x)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn read(k: &RegKey) -> Result<Proxy> {
    Ok(Proxy {
        enabled: optional(k.get_value("ProxyEnable"))?,
        server: optional(k.get_value("ProxyServer"))?,
    })
}
fn erase(k: &RegKey, name: &str) -> Result<()> {
    optional(k.delete_value(name))?;
    Ok(())
}
fn notify() {
    unsafe {
        InternetSetOptionW(null_mut(), 39, null_mut(), 0);
        InternetSetOptionW(null_mut(), 37, null_mut(), 0);
    }
}
fn write(k: &RegKey, p: &Proxy) -> Result<()> {
    if let Some(x) = &p.server {
        k.set_value("ProxyServer", x)?
    } else {
        erase(k, "ProxyServer")?
    }
    if let Some(x) = p.enabled {
        k.set_value("ProxyEnable", &x)?
    } else {
        erase(k, "ProxyEnable")?
    }
    notify();
    Ok(())
}
fn load() -> Result<Option<(RegKey, Snapshot)>> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let Some(k) = optional(user.open_subkey_with_flags(KEY, KEY_READ | KEY_WRITE))? else {
        return Ok(None);
    };
    let Some(s) = optional(k.get_value::<String, _>(BACKUP))? else {
        return Ok(None);
    };
    Ok(Some((
        k,
        serde_json::from_str(&s).context("系统代理备份损坏")?,
    )))
}
pub fn owned() -> Result<bool> {
    let Some((_, s)) = load()? else {
        return Ok(false);
    };
    let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey(NET)?;
    Ok(read(&k)? == s.ours)
}
fn should_restore(current: &Proxy, s: &Snapshot) -> bool {
    current == &s.ours
}
pub fn restore() -> Result<()> {
    let Some((saved, s)) = load()? else {
        return Ok(());
    };
    let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(NET, KEY_READ | KEY_WRITE)?;
    if should_restore(&read(&k)?, &s) {
        write(&k, &s.before)?;
    }
    erase(&saved, BACKUP)
}
pub fn enable(port: u16) -> Result<()> {
    if owned()? {
        return Ok(());
    }
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let k = user.open_subkey_with_flags(NET, KEY_READ | KEY_WRITE)?;
    ensure!(
        optional(k.get_value::<String, _>("AutoConfigURL"))?
            .unwrap_or_default()
            .trim()
            .is_empty(),
        "当前启用了 PAC 自动配置，请先在 Windows 中确认代理策略"
    );
    let before = read(&k)?;
    let ours = Proxy {
        enabled: Some(1),
        server: Some(format!("127.0.0.1:{port}")),
    };
    ensure!(before != ours, "该端口已由系统代理使用，请先确认原设置");
    let snap = Snapshot {
        pid: std::process::id(),
        before,
        ours,
    };
    let (saved, _) = user.create_subkey(KEY)?;
    saved.set_value(BACKUP, &serde_json::to_string(&snap)?)?;
    if let Err(e) = write(&k, &snap.ours) {
        if write(&k, &snap.before).is_ok() {
            let _ = erase(&saved, BACKUP);
        }
        return Err(e);
    }
    Ok(())
}

fn startup_command(exe: &std::path::Path) -> Result<String> {
    let value = format!(
        "\"{}\" --startup",
        exe.to_str().context("程序路径无法写入启动项")?
    );
    ensure!(
        value.encode_utf16().count() <= 260,
        "路径太长，请将 light-rocket 移到更短的目录后重试"
    );
    Ok(value)
}
fn current_entry(run: &RegKey) -> Result<Option<String>> {
    optional(run.get_value::<String, _>(AUTOSTART))
}

pub fn autostart_enabled() -> Result<bool> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let Some(run) = optional(user.open_subkey_with_flags(RUN, KEY_QUERY_VALUE))? else {
        return Ok(false);
    };
    let Some(value) = current_entry(&run)? else {
        return Ok(false);
    };
    Ok(value.eq_ignore_ascii_case(&startup_command(&std::env::current_exe()?)?))
}

// Only migrate an older copy with the exact startup command structure.
// Turning a copy off must never remove a different copy's entry.
#[derive(Debug, PartialEq)]
enum StartupChange {
    Keep,
    Install,
    Remove,
}

fn startup_change(current: Option<&str>, target: &str, enabled: bool) -> Result<StartupChange> {
    if current.is_some_and(|old| old.eq_ignore_ascii_case(target)) {
        return Ok(if enabled {
            StartupChange::Keep
        } else {
            StartupChange::Remove
        });
    }
    if !enabled {
        return Ok(StartupChange::Keep);
    }
    if let Some(old) = current {
        let previous = old
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix("\" --startup"));
        ensure!(
            previous.is_some_and(|v| {
                let path = std::path::Path::new(v);
                !v.contains('"')
                    && path.is_absolute()
                    && path
                        .file_name()
                        .is_some_and(|s| {
                            s.eq_ignore_ascii_case("light-rocket.exe")
                                || s.eq_ignore_ascii_case("rill.exe")
                        })
            }),
            "同名启动项已被其他程序占用，未覆盖"
        );
    }
    Ok(StartupChange::Install)
}

pub fn set_autostart(enabled: bool) -> Result<()> {
    let value = startup_command(&std::env::current_exe()?)?;
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let (run, _) = user
        .create_subkey_with_flags(RUN, KEY_QUERY_VALUE | KEY_SET_VALUE)
        .context("无法修改当前账户的登录启动项，请检查 Windows 权限")?;
    match startup_change(current_entry(&run)?.as_deref(), &value, enabled)? {
        StartupChange::Install => run
            .set_value(AUTOSTART, &value)
            .context("写入登录启动项失败")?,
        StartupChange::Remove => erase(&run, AUTOSTART)?,
        StartupChange::Keep => {}
    }
    ensure!(
        autostart_enabled()? == enabled,
        "启动项写入后验证失败，请检查 Windows 权限"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn other_proxy_is_preserved() {
        let orig = Proxy {
            enabled: Some(0),
            server: None,
        };
        let ours = Proxy {
            enabled: Some(1),
            server: Some("127.0.0.1:7890".into()),
        };
        let s = Snapshot {
            pid: 1,
            before: orig,
            ours: ours.clone(),
        };
        assert!(should_restore(&ours, &s));
        assert!(!should_restore(
            &Proxy {
                enabled: Some(1),
                server: Some("host:8080".into())
            },
            &s
        ));
    }
    #[test]
    fn secrets_roundtrip() {
        let message = b"private profile";
        let sealed = protect(message, true).unwrap();
        assert_ne!(&sealed[..], message);
        assert_eq!(protect(&sealed, false).unwrap(), message);
    }

    #[test]
    fn missing_adapter_does_not_report_ready() {
        assert!(!interface_up(&format!(
            "light-rocket-missing-{}",
            uuid::Uuid::new_v4()
        )));
    }
    #[test]
    fn isolated_startup_changes_protect_foreign_entries() -> Result<()> {
        use StartupChange::*;
        let target = r#""C:\Program Files\light-rocket\light-rocket.exe" --startup"#;
        let older = r#""D:\测试\旧版\rill.exe" --startup"#;
        assert_eq!(startup_change(None, target, true)?, Install);
        assert_eq!(startup_change(Some(target), target, true)?, Keep);
        assert_eq!(startup_change(Some(target), target, false)?, Remove);
        assert_eq!(startup_change(None, target, false)?, Keep);
        assert_eq!(startup_change(Some(older), target, true)?, Install);
        assert_eq!(startup_change(Some(older), target, false)?, Keep);
        for other in [
            r#""C:\Other.exe" --startup"#,
            r#""C:\Other.exe" "D:\rill.exe" --startup"#,
            r#""rill.exe" --startup"#,
            r#""C:\Rill\rill.exe" --service"#,
        ] {
            assert!(startup_change(Some(other), target, true).is_err());
            assert_eq!(startup_change(Some(other), target, false)?, Keep);
        }
        Ok(())
    }
    #[test]
    fn autostart_value_uses_quoted_executable_and_startup_flag() {
        let path = std::path::Path::new(r"C:\Program Files\light-rocket\light-rocket.exe");
        assert_eq!(
            startup_command(path).unwrap(),
            "\"C:\\Program Files\\light-rocket\\light-rocket.exe\" --startup"
        );
        assert!(startup_command(std::path::Path::new(&"a".repeat(270))).is_err());
    }
}

pub fn guard(pid: u32) -> Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, WaitForSingleObject, INFINITE},
    };
    unsafe {
        let handle = OpenProcess(0x00100000, 0, pid);
        ensure!(!handle.is_null(), "进程已退出");
        let status = WaitForSingleObject(handle, INFINITE);
        CloseHandle(handle);
        ensure!(status == WAIT_OBJECT_0, "等待进程失败");
    }
    if let Some((_, backup)) = load()? {
        if backup.pid == pid {
            restore()?;
        }
    }
    Ok(())
}
