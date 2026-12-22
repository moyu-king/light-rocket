//! One elevated Mihomo instance per confirmed session. No service or persistent firewall exceptions.
use crate::{
    core::{Core, WorkerInfo},
    profile,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        GetLastError, ERROR_CANCELLED, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    },
    System::{Pipes::*, Threading::*},
    UI::{Shell::*, WindowsAndMessaging::SW_HIDE},
};
const MAX_FRAME: usize = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Request {
    config: Value,
    port: u16,
    mode: String,
}

fn write_frame(dst: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= MAX_FRAME, "TUN 启动信息过大");
    dst.write_all(&(bytes.len() as u32).to_be_bytes())?;
    dst.write_all(&bytes)?;
    Ok(())
}
fn read_frame<T: serde::de::DeserializeOwned>(src: &mut impl Read) -> Result<T> {
    let mut size = [0; 4];
    src.read_exact(&mut size)?;
    let n = u32::from_be_bytes(size) as usize;
    ensure!((1..=MAX_FRAME).contains(&n), "TUN 启动信息长度无效");
    let mut bytes = vec![0; n];
    src.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
fn pipe_name(id: &str) -> Result<String> {
    ensure!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "本机通道标识无效"
    );
    Ok(format!(r"\\.\pipe\RillTun-{id}"))
}
fn server(id: &str) -> Result<File> {
    let name = wide(OsStr::new(&pipe_name(id)?));
    unsafe {
        let h = CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            65536,
            0,
            null(),
        );
        ensure!(h != INVALID_HANDLE_VALUE, "无法创建 TUN 本机通道");
        Ok(File::from_raw_handle(h))
    }
}
fn connected(channel: &File, expected: u32) -> Result<bool> {
    unsafe {
        let h = channel.as_raw_handle();
        // In PIPE_NOWAIT mode only ERROR_PIPE_CONNECTED confirms a client.
        if ConnectNamedPipe(h, null_mut()) != 0 || GetLastError() != ERROR_PIPE_CONNECTED {
            return Ok(false);
        }
        let mut pid = 0;
        ensure!(
            GetNamedPipeClientProcessId(h, &mut pid) != 0 && pid == expected && pid != 0,
            "无法验证 TUN 辅助进程"
        );
        ensure!(
            SetNamedPipeHandleState(h, &PIPE_WAIT, null(), null()) != 0,
            "无法初始化 TUN 通道"
        );
        Ok(true)
    }
}
fn client(id: &str) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(pipe_name(id)?)?;
    // Verify the server image with Windows, never accept paths or commands from the caller.
    unsafe {
        let mut pid = 0;
        ensure!(
            GetNamedPipeServerProcessId(f.as_raw_handle(), &mut pid) != 0,
            "无法验证主进程"
        );
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        ensure!(!h.is_null(), "无法访问主进程");
        let _owner = OwnedHandle::from_raw_handle(h);
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        ensure!(
            QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len) != 0,
            "无法读取主进程路径"
        );
        let image = PathBuf::from(OsString::from_wide(&path[..len as usize]));
        ensure!(
            image.canonicalize()? == std::env::current_exe()?.canonicalize()?,
            "主进程不匹配"
        );
    }
    Ok(f)
}
fn pending(channel: &File) -> Result<u32> {
    let mut n = 0;
    unsafe {
        ensure!(
            PeekNamedPipe(
                channel.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut n,
                null_mut()
            ) != 0,
            "TUN 控制通道已关闭"
        );
    }
    Ok(n)
}
fn wait_for_frame(channel: &File, seconds: u64) -> Result<()> {
    let start = Instant::now();
    while pending(channel)? < 4 {
        ensure!(
            start.elapsed() < Duration::from_secs(seconds),
            "等待 TUN 响应超时"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}

pub struct Worker {
    process: OwnedHandle,
    channel: Option<File>,
}
impl Worker {
    pub fn authorize() -> Result<Self> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let channel = server(&id)?;
        let app = std::env::current_exe()?;
        let file = wide(app.as_os_str());
        let dir = wide(app.parent().context("缺少程序目录")?.as_os_str());
        let params = wide(OsStr::new(&format!("--tun-worker {id}")));
        let verb = wide(OsStr::new("runas"));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: verb.as_ptr(),
            lpFile: file.as_ptr(),
            lpParameters: params.as_ptr(),
            lpDirectory: dir.as_ptr(),
            nShow: SW_HIDE,
            ..Default::default()
        };
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_CANCELLED {
                bail!("已取消 Windows 管理员授权，当前核心继续运行")
            }
            bail!("无法启动 TUN 辅助进程（Windows 错误 {code}）")
        }
        ensure!(!info.hProcess.is_null(), "Windows 未返回辅助进程句柄");
        let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
        let pid = unsafe { GetProcessId(info.hProcess) };
        let start = Instant::now();
        while !connected(&channel, pid)? {
            ensure!(
                start.elapsed() < Duration::from_secs(15)
                    && unsafe { WaitForSingleObject(info.hProcess, 0) } == WAIT_TIMEOUT,
                "TUN 辅助进程未连接，当前核心继续运行"
            );
            std::thread::sleep(Duration::from_millis(40));
        }
        let mut worker = Self {
            process,
            channel: Some(channel),
        };
        let link = worker.channel.as_mut().unwrap();
        wait_for_frame(link, 20)?;
        let ready: bool = read_frame(link)?;
        ensure!(ready, "内置核心校验失败，请重新解压完整程序包");
        Ok(worker)
    }
    pub fn start(&mut self, config: &Value, port: u16, mode: &str) -> Result<WorkerInfo> {
        let f = self.channel.as_mut().context("TUN 辅助进程已退出")?;
        write_frame(
            f,
            &Request {
                config: config.clone(),
                port,
                mode: mode.into(),
            },
        )?;
        wait_for_frame(f, 50)?;
        let reply: std::result::Result<WorkerInfo, String> = read_frame(f)?;
        let info = reply.map_err(anyhow::Error::msg)?;
        ensure!(info.port == port, "TUN 核心端口不匹配");
        Ok(info)
    }
    pub fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        // Closing the sole pipe also signals shutdown if the UI process crashes.
        drop(self.channel.take());
        unsafe {
            WaitForSingleObject(self.process.as_raw_handle(), 8000);
        }
    }
}

// Keep a non-write, non-delete sharing handle open from validation through process creation.
fn pin(exe: &Path) -> Result<File> {
    let mut f = OpenOptions::new().read(true).share_mode(1).open(exe)?;
    let mut hash = Sha256::new();
    std::io::copy(&mut f, &mut hash)?;
    let lock: Value = serde_json::from_str(include_str!("../../core.lock.json"))?;
    ensure!(
        format!("{:x}", hash.finalize()) == lock["exe_sha256"],
        "Mihomo 校验失败"
    );
    Ok(f)
}
fn start_worker_core(exe: &Path, request: Request) -> Result<Core> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("无法定位应用数据")?)
        .join("dev.lightrocket.desktop")
        .join("tun-runtime");
    ensure!(dir.is_absolute(), "应用数据目录无效");
    fs::create_dir_all(&dir)?;
    let config = profile::normalize(&serde_json::to_string(&request.config)?)?;
    Core::start_with_tun(exe, &dir, &config, request.port, &request.mode)
}
pub fn run_worker(args: &[String]) -> Result<()> {
    ensure!(args.len() == 3, "TUN 辅助进程参数无效");
    let mut link = client(&args[2])?;
    let exe = std::env::current_exe()?
        .parent()
        .context("缺少安装目录")?
        .join("resources/mihomo.exe");
    let pinned = pin(&exe);
    write_frame(&mut link, &pinned.is_ok())?;
    let _pin = pinned?;
    wait_for_frame(&link, 20)?;
    let req = read_frame(&mut link)?;
    let mut core = match start_worker_core(&exe, req) {
        Ok(c) => c,
        Err(e) => {
            write_frame(
                &mut link,
                &std::result::Result::<WorkerInfo, _>::Err(e.to_string()),
            )?;
            return Err(e);
        }
    };
    write_frame(
        &mut link,
        &std::result::Result::<_, String>::Ok(core.worker_info()),
    )?;
    while core.alive() && matches!(pending(&link), Ok(0)) {
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_invalid_worker_inputs() {
        assert!(pipe_name("../helper").is_err());
        assert!(pipe_name(&"x".repeat(32)).is_err());
        assert!(run_worker(&[
            "rill".into(),
            "--tun-worker".into(),
            "x".into(),
            "path".into()
        ])
        .is_err());
        for size in [0u32, MAX_FRAME as u32 + 1] {
            assert!(read_frame::<Request>(&mut size.to_be_bytes().as_slice()).is_err());
        }
    }
    #[test]
    fn pipe_round_trip_and_parent_disconnect() -> Result<()> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let mut ui = server(&id)?;
        assert!(!connected(&ui, std::process::id())?);
        let mut worker = client(&id)?;
        assert!(connected(&ui, std::process::id())?);
        write_frame(
            &mut ui,
            &Request {
                config: serde_json::json!({"rules":["MATCH,DIRECT"]}),
                port: 17890,
                mode: "rule".into(),
            },
        )?;
        wait_for_frame(&worker, 1)?;
        let req: Request = read_frame(&mut worker)?;
        assert_eq!(req.port, 17890);
        write_frame(&mut worker, &true)?;
        assert!(read_frame::<bool>(&mut ui)?);
        drop(ui);
        assert!(pending(&worker).is_err());
        Ok(())
    }
    #[test]
    #[ignore = "requires bundled core, verifies bytes only"]
    fn pinned_core() -> Result<()> {
        pin(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/mihomo.exe"))?;
        assert!(pin(Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("Cargo.toml")
            .as_path())
        .is_err());
        Ok(())
    }
}
