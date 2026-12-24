#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod core;
mod geo;
mod latency;
mod profile;
mod service;
mod store;
mod tun;
mod updates;
mod windows;
use crate::{
    core::Core,
    store::{SessionState, Store},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    fs,
    os::windows::process::CommandExt,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager,
};

struct Engine {
    db: Store,
    last_session: SessionState,
    core: Option<Core>,
    exe: PathBuf,
    dir: PathBuf,
    logs: VecDeque<Value>,
    guard: Option<std::process::Child>,
    fail: u8,
    exit_on_close: Arc<AtomicBool>,
}
type Shared = Arc<Mutex<Engine>>;

fn tray_icon() -> tauri::image::Image<'static> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};

    // Use the system's small icon size so the shell can display native pixels.
    match unsafe { GetSystemMetrics(SM_CXSMICON) } {
        1..=16 => tauri::include_image!("icons/16x16.png"),
        17..=20 => tauri::include_image!("icons/20x20.png"),
        21..=24 => tauri::include_image!("icons/24x24.png"),
        25..=28 => tauri::include_image!("icons/28x28.png"),
        29..=32 | 0 => tauri::include_image!("icons/32x32.png"),
        33..=40 => tauri::include_image!("icons/40x40.png"),
        41..=48 => tauri::include_image!("icons/48x48.png"),
        _ => tauri::include_image!("icons/64x64.png"),
    }
}

fn tray_dispatch(app: &tauri::AppHandle, op: &str, args: Value) {
    let Some(shared) = app.try_state::<Shared>() else {
        return;
    };
    if let Ok(mut engine) = shared.lock() {
        if let Err(error) = engine.action(op, args) {
            engine.note(&format!("托盘操作失败：{error}"));
        }
    };
}

fn tray_toggle_system(app: &tauri::AppHandle) {
    let enabled = windows::owned().unwrap_or(false);
    tray_dispatch(app, "system", json!({"on": !enabled}));
}

fn resume_session(
    previous: SessionState,
    mut action: impl FnMut(&'static str, Value) -> Result<Value>,
) -> Result<()> {
    if previous == SessionState::Stopped {
        return Ok(());
    }
    // Keep the ordinary core available while Windows requests TUN authorization.
    action("start", json!({})).context("恢复会话时启动核心失败")?;
    match previous {
        SessionState::Tun => {
            action("tun", json!({"on": true})).context("恢复会话时开启 TUN 失败")?;
        }
        SessionState::SystemProxy => {
            action("system", json!({"on": true}))
                .context("核心已启动，但恢复会话时开启系统代理失败")?;
        }
        SessionState::Core | SessionState::Stopped => {}
    }
    Ok(())
}

impl Engine {
    fn note(&mut self, msg: &str) {
        if self.logs.len() >= 200 {
            self.logs.pop_back();
        }
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.logs.push_front(json!({"time":time,"message":msg}));
    }
    fn new(app: &tauri::App) -> Result<Self> {
        let base = app.path().app_local_data_dir()?;
        let dir = base.join("runtime");
        fs::create_dir_all(&dir)?;
        for f in fs::read_dir(&dir)?.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name.starts_with("session-") && name.ends_with(".yaml") && name.len() == 49 {
                let _ = fs::remove_file(f.path());
            }
        }
        let mut exe = app
            .path()
            .resource_dir()?
            .join("resources")
            .join("mihomo.exe");
        if !exe.is_file() && cfg!(debug_assertions) {
            exe = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/mihomo.exe");
        }
        let db = Store::open(&base.join("rill.db"))?;
        let mut e = Self {
            exit_on_close: Arc::new(AtomicBool::new(db.close_action()? == "exit")),
            last_session: db.last_session()?,
            db,
            core: None,
            exe,
            dir,
            logs: VecDeque::new(),
            guard: None,
            fail: 0,
        };
        if windows::restore().is_err() {
            e.note("上次系统代理设置恢复失败，请检查 Windows 网络设置");
        }
        if e.db.temporary() {
            e.note("Windows 数据保护不可用，已启动临时会话");
        }
        e.note("客户端已就绪");
        Ok(e)
    }
    fn begin_session(&mut self, resume: bool) {
        if self.core.is_some() {
            return;
        }
        if !resume {
            self.remember_session(false);
            return;
        }
        let previous = self.last_session;
        if let Err(error) = resume_session(previous, |op, args| self.action(op, args)) {
            self.note(&format!("{error:#}"));
            self.remember_session(false);
        }
    }
    fn session_state(&self, system_proxy: bool) -> SessionState {
        match &self.core {
            None => SessionState::Stopped,
            Some(core) if core.tun => SessionState::Tun,
            Some(_) if system_proxy => SessionState::SystemProxy,
            Some(_) => SessionState::Core,
        }
    }
    fn remember_session(&mut self, system_proxy: bool) {
        let state = self.session_state(system_proxy);
        if self.last_session != state {
            if self.db.set_last_session(state).is_ok() {
                self.last_session = state;
            } else {
                self.note("无法保存运行状态，下次登录时可能无法正确恢复");
            }
        }
    }
    fn running(&self) -> Result<&Core> {
        self.core.as_ref().context("请先启动核心")
    }
    fn stopped(&self) -> Result<()> {
        ensure!(self.core.is_none(), "请先停止核心再更改使用中的配置");
        Ok(())
    }
    fn launch_core(&self, worker: Option<tun::Worker>) -> Result<(Core, bool)> {
        let (port, mode, active) = self.db.settings()?;
        let config = self.db.config(active)?;
        let core = if let Some(worker) = worker {
            Core::start_elevated(worker, &config, port, &mode)?
        } else {
            Core::start(&self.exe, &self.dir, &config, port, &mode)?
        };
        let mut missing = false;
        for (group, node) in self.db.choices(active)? {
            if core.select(&group, &node).is_err() {
                missing = true;
            }
        }
        Ok((core, missing))
    }
    fn set_tun(&mut self, enabled: bool) -> Result<()> {
        let was_tun = self.running()?.tun;
        if was_tun == enabled {
            return Ok(());
        }
        ensure!(
            !enabled || !windows::owned()?,
            "请先关闭 Windows 系统代理，再启用 TUN"
        );
        // Ask for consent and verify the helper before releasing the listening port.
        let worker = if enabled {
            Some(tun::Worker::authorize()?)
        } else {
            None
        };
        drop(self.core.take());
        self.fail = 0;
        match self.launch_core(worker) {
            Ok((core, missing)) => {
                self.core = Some(core);
                if missing {
                    self.note("部分历史节点不可用，已使用核心默认值");
                }
                self.note(if enabled {
                    "TUN 已开启，虚拟网卡已就绪"
                } else {
                    "TUN 已关闭，代理核心继续运行"
                });
                Ok(())
            }
            Err(error) if enabled => match self.launch_core(None) {
                Ok((core, _)) => {
                    self.core = Some(core);
                    self.note("TUN 启动失败，已切回普通核心");
                    bail!("{error}。已恢复普通核心")
                }
                Err(_) => {
                    self.note("TUN 启动失败，普通核心也未能重新启动");
                    bail!("{error}。普通核心未能重新启动，请检查端口及配置")
                }
            },
            // Never request elevation again when the user wants to turn TUN off.
            Err(error) => {
                self.note("已停止 TUN，普通核心未能重新启动");
                bail!("TUN 已停止。普通核心启动失败，{error}")
            }
        }
    }
    // Exit cleanup must preserve the state from before the client shut down.
    fn shutdown(&mut self) -> Result<()> {
        let restore = windows::restore().context("无法恢复系统代理，已保留备份");
        self.stop_core();
        restore
    }
    fn stop_core(&mut self) {
        if self.core.take().is_some() {
            self.note("核心已停止");
        }
        self.fail = 0;
    }
    fn health(&mut self) {
        if self.core.as_mut().is_some_and(|c| !c.alive()) {
            self.core.take();
            self.remember_session(false);
            self.note("代理核心意外退出，已尝试恢复系统代理和网络状态");
            if windows::restore().is_err() {
                self.note("系统代理恢复失败，请检查 Windows 设置");
            }
        }
        if let Some(c) = &self.core {
            let tun = c.tun;
            let mut system =
                !tun && windows::owned().unwrap_or(self.last_session == SessionState::SystemProxy);
            if tun || system {
                if !c.ready()
                    || if tun {
                        !c.tun_ready()
                    } else {
                        c.get("version").is_err()
                    }
                {
                    self.fail += 1;
                } else {
                    self.fail = 0;
                }
                if self.fail >= 3 {
                    if tun {
                        drop(self.core.take());
                        self.note("连续三次无法确认 TUN 状态，已停止核心");
                    } else if windows::restore().is_ok() {
                        system = false;
                        self.note("核心连续三次无响应，已恢复系统代理");
                    }
                    self.fail = 0;
                }
            }
            // A different app or Windows settings can also turn our proxy off.
            self.remember_session(system);
        }
    }
    fn action(&mut self, op: &str, a: Value) -> Result<Value> {
        let (port, mode, active) = self.db.settings()?;
        let id = a["id"].as_i64().unwrap_or(-1);
        let text = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        match op {
            "state" => {
                let c = self.core.as_ref();
                let sample = c.map(|x| x.metrics(a["details"] == true)).transpose();
                let unreachable = sample.is_err();
                let metrics = sample.unwrap_or_default();
                return Ok(
                    json!({"port":port,"mode":mode,"active":active,"profiles":self.db.list()?,
                    "temporary":self.db.temporary(),"unreachable":unreachable,"hasCore":self.exe.is_file(),"running":c.is_some(),"version":c.map(|x|&x.version),
                    "session":c.map(|x|&x.session),"uptime":c.map_or(0,|x|x.since.elapsed().as_secs()),"metrics":metrics,
                    "nodeDns":c.is_some_and(|x|x.node_dns),"unifiedDelay":c.is_some_and(|x|x.unified_delay),
                    "concurrent":c.is_some_and(|x|x.concurrent),"tun":c.is_some_and(|x|x.tun),
                    "system":windows::owned()?,"autostart":windows::autostart_enabled().ok(),
                    "appVersion":env!("CARGO_PKG_VERSION"),"closeAction":self.db.close_action()?,"logs":self.logs}),
                );
            }
            "groups" => return Ok(json!(self.running()?.groups()?)),
            "rules" => return Ok(self.db.config(active)?["rules"].clone()),
            "export" => {
                let id = a["id"].as_i64().context("缺少配置编号")?;
                let config = self.db.config(id)?;
                return Ok(Value::String(
                    serde_yaml_ng::to_string(&config).context("配置导出失败")?,
                ));
            }
            "duplicate" => {
                let source = a["id"].as_i64().context("缺少配置编号")?;
                let name = text("name");
                let config = self.db.config(source)?;
                let url = self.db.address(source).ok();
                self.db.add(&name, &config, url.as_deref())?;
                self.note("配置已复制");
            }
            "close-all" => {
                self.running()?.close_all_connections()?;
                self.note("已关闭全部活动连接");
            }
            "start" => {
                self.stopped()?;
                let (core, missing) = self.launch_core(None)?;
                self.core = Some(core);
                self.remember_session(false);
                if missing {
                    self.note("部分历史节点不可用，已使用核心默认值");
                }
                self.note("Mihomo 已启动，仅监听本机");
            }
            "stop" => {
                let result = self.shutdown();
                self.remember_session(false);
                result?;
            }
            "tun" => {
                let enabled = a["on"].as_bool().context("缺少 TUN 开关状态")?;
                let result = self.set_tun(enabled);
                // Record the actual outcome, including cancellation and fallback to a local core.
                self.remember_session(self.last_session == SessionState::SystemProxy);
                result?;
            }
            "system" => {
                let on = a["on"].as_bool().context("缺少开关状态")?;
                if on {
                    let c = self.running()?;
                    ensure!(!c.tun, "启用 TUN 时无需开启 Windows 系统代理");
                    ensure!(c.ready() && c.get("version").is_ok(), "核心尚未就绪");
                    if self
                        .guard
                        .as_mut()
                        .is_none_or(|p| !matches!(p.try_wait(), Ok(None)))
                    {
                        self.guard = Some(
                            std::process::Command::new(std::env::current_exe()?)
                                .arg("--guard")
                                .arg(std::process::id().to_string())
                                .creation_flags(0x08000000)
                                .spawn()?,
                        );
                        std::thread::sleep(Duration::from_millis(75));
                        ensure!(
                            self.guard.as_mut().unwrap().try_wait()?.is_none(),
                            "守护进程未启动"
                        );
                    }
                    windows::enable(port)?;
                    self.note("已开启 Windows 系统代理");
                } else {
                    windows::restore()?;
                    self.note("已解除 light-rocket 的系统代理设置");
                }
                self.remember_session(on);
            }
            "mode" => {
                let m = text("mode");
                ensure!(
                    matches!(m.as_str(), "rule" | "global" | "direct"),
                    "未知代理模式"
                );
                if let Some(c) = &self.core {
                    c.mode(&m)?;
                }
                if let Err(e) = self.db.0.execute("UPDATE settings SET mode=?1", [&m]) {
                    if let Some(c) = &self.core {
                        let _ = c.mode(&mode);
                    }
                    return Err(e.into());
                }
                self.note("转发模式已切换");
            }
            "port" => {
                self.stopped()?;
                let p = a["port"].as_u64().context("请输入整数端口")?;
                ensure!((1024..=65535).contains(&p), "端口范围为 1024–65535");
                self.db.0.execute("UPDATE settings SET port=?1", [p])?;
                self.note("本地端口已保存");
            }
            "autostart" => {
                let enabled = a["on"].as_bool().context("缺少自启开关状态")?;
                windows::set_autostart(enabled)?;
                self.note(if enabled {
                    "已开启 Windows 登录自启"
                } else {
                    "已关闭 Windows 登录自启"
                });
            }
            "close-action" => {
                let action = text("action");
                self.db.set_close_action(&action)?;
                self.exit_on_close
                    .store(action == "exit", Ordering::Release);
                self.note(if action == "tray" {
                    "关闭按钮将隐藏窗口并保留托盘运行"
                } else {
                    "关闭按钮将停止代理并退出 light-rocket"
                });
            }
            "select" => {
                let (g, n) = (text("group"), text("node"));
                self.running()?.select(&g, &n)?;
                self.db.choose(active, &g, &n)?;
                self.note("节点选择已保存");
            }
            "add" | "refresh" => {
                let refresh = op == "refresh";
                if refresh && id == active {
                    self.stopped()?;
                }
                let url = text("url");
                let conf = a.get("validated").context("配置未完成校验")?;
                if refresh {
                    self.db.update(id, conf)?;
                } else {
                    self.db.add(
                        &text("name"),
                        conf,
                        (!url.is_empty()).then_some(url.as_str()),
                    )?;
                }
                self.note(if refresh {
                    "订阅更新成功"
                } else {
                    "配置校验通过，已保存"
                });
            }
            "activate" => {
                self.stopped()?;
                let v = self.db.config(id)?;
                core::validate(&self.exe, &self.dir, &v, port)?;
                self.db.0.execute("UPDATE settings SET active=?1", [id])?;
                self.note("已切换当前配置");
            }
            "delete" => {
                ensure!(id > 1 && id != active, "无法移除当前配置或内置配置");
                self.db
                    .0
                    .execute("DELETE FROM profiles WHERE id=?1", [id])?;
                self.note("配置已删除");
            }
            "clear" => self.logs.clear(),
            _ => bail!("未知操作"),
        }
        Ok(Value::Null)
    }
}

#[tauri::command]
async fn dispatch(
    state: tauri::State<'_, Shared>,
    op: String,
    args: Value,
) -> Result<Value, String> {
    let shared = state.inner().clone();
    let _slot = if op == "delay" {
        Some(
            latency::LIMIT
                .acquire()
                .await
                .map_err(|_| "测速已停止".to_string())?,
        )
    } else {
        None
    };
    tokio::task::spawn_blocking(move || perform(&shared, &op, args, profile::download))
        .await
        .map_err(|_| "任务中断".to_string())?
}

fn perform(
    shared: &Shared,
    op: &str,
    args: Value,
    download: impl FnOnce(&str) -> Result<String>,
) -> Result<Value, String> {
    let lock = || {
        shared
            .lock()
            .map_err(|_| "客户端状态异常，请重启".to_string())
    };
    if op == "delay" {
        // Keep health checks, stop, and statistics responsive during slow probes.
        let req = lock()?
            .running()
            .and_then(|c| c.delay_request(&args))
            .map_err(|e| e.to_string())?;
        let result = latency::measure(req).map_err(|e| e.to_string())?;
        if !lock()?
            .core
            .as_ref()
            .is_some_and(|c| args["session"] == c.session)
        {
            return Err("核心已切换，旧的测速结果已丢弃".into());
        }
        return Ok(result);
    }
    if op == "edit" {
        let id = args["id"].as_i64().unwrap_or(-1);
        let name = args["name"].as_str().unwrap_or("").trim();
        let url = args["url"].as_str().unwrap_or("").trim();
        if url.is_empty() {
            let mut e = lock()?;
            e.db.rename(id, name).map_err(|x| x.to_string())?;
            e.note("已修改配置名称");
            return Ok(Value::Null);
        }
        let check = |e: &Engine| -> Result<()> {
            e.db.check_edit(id, name, true)?;
            if id == e.db.settings()?.2 {
                e.stopped()?;
            }
            Ok(())
        };
        let (exe, dir, port) = {
            let e = lock()?;
            check(&e).map_err(|x| x.to_string())?;
            (
                e.exe.clone(),
                e.dir.clone(),
                e.db.settings().map_err(|x| x.to_string())?.0,
            )
        };
        let conf = download(url)
            .and_then(|raw| profile::normalize(&raw))
            .map_err(|x| x.to_string())?;
        core::validate(&exe, &dir, &conf, port).map_err(|x| x.to_string())?;
        let mut e = lock()?;
        check(&e).map_err(|x| x.to_string())?;
        e.db.replace_subscription(id, name, url, &conf)
            .map_err(|x| x.to_string())?;
        e.note("已校验并更新订阅地址");
        return Ok(Value::Null);
    }
    let input = if matches!(op, "add" | "refresh") {
        // Never hold the engine lock during an HTTPS request or core validation.
        let id = args["id"].as_i64().unwrap_or(-1);
        let (url, exe, dir, port) = {
            let e = lock()?;
            let (port, _, active) = e.db.settings().map_err(|x| x.to_string())?;
            let url = if op == "refresh" {
                if id == active {
                    e.stopped().map_err(|x| x.to_string())?;
                }
                e.db.address(id).map_err(|x| x.to_string())?
            } else {
                args["url"].as_str().unwrap_or("").trim().to_owned()
            };
            (url, e.exe.clone(), e.dir.clone(), port)
        };
        let raw = if url.is_empty() {
            args["yaml"].as_str().unwrap_or("").to_owned()
        } else {
            download(&url).map_err(|x| x.to_string())?
        };
        let conf = profile::normalize(&raw).map_err(|x| x.to_string())?;
        core::validate(&exe, &dir, &conf, port).map_err(|x| x.to_string())?;
        json!({"name":args["name"],"id":id,"url":url,"validated":conf})
    } else {
        args
    };
    let mut engine = lock()?;
    engine.action(op, input).map_err(|e| format!("{e}"))
}

#[cfg(test)]
mod import_tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn login_only_resumes_enabled_features_in_order() -> Result<()> {
        for (previous, expected) in [
            (SessionState::Stopped, vec![]),
            (SessionState::Core, vec![("start", json!({}))]),
            (
                SessionState::SystemProxy,
                vec![("start", json!({})), ("system", json!({"on": true}))],
            ),
            (
                SessionState::Tun,
                vec![("start", json!({})), ("tun", json!({"on": true}))],
            ),
        ] {
            let mut actions = Vec::new();
            resume_session(previous, |op, args| {
                actions.push((op, args));
                Ok(Value::Null)
            })?;
            assert_eq!(actions, expected);
        }
        Ok(())
    }

    #[test]
    fn login_stops_at_the_first_failed_operation() {
        for (previous, failed, message) in [
            (SessionState::SystemProxy, "start", "启动核心失败"),
            (SessionState::Tun, "start", "启动核心失败"),
            (SessionState::SystemProxy, "system", "开启系统代理失败"),
            (SessionState::Tun, "tun", "开启 TUN 失败"),
        ] {
            let mut actions = Vec::new();
            let error = resume_session(previous, |op, _| {
                actions.push(op);
                ensure!(op != failed, "模拟失败");
                Ok(Value::Null)
            })
            .unwrap_err();
            let expected = if failed == "start" {
                vec!["start"]
            } else {
                vec!["start", failed]
            };
            assert_eq!(actions, expected);
            assert!(error.to_string().contains(message));
        }
    }

    pub(super) struct TestDirectory(pub(super) PathBuf);
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            if self.0.parent() == Some(std::env::temp_dir().as_path())
                && self
                    .0
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("rill-import-")
            {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }

    pub(super) fn test_engine(dir: PathBuf, port: u16) -> Result<Engine> {
        let db = Store::open(std::path::Path::new(":memory:"))?;
        db.0.execute("UPDATE settings SET port=?1", [port])?;
        Ok(Engine {
            exit_on_close: Arc::new(AtomicBool::new(false)),
            last_session: db.last_session()?,
            db,
            core: None,
            exe: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/mihomo.exe"),
            dir,
            logs: VecDeque::new(),
            guard: None,
            fail: 0,
        })
    }

    #[test]
    fn manual_launch_stays_idle_and_busy_port_leaves_proxy_alone() -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let mut e = test_engine(PathBuf::new(), listener.local_addr()?.port())?;
        for login in [false, true] {
            e.last_session = SessionState::SystemProxy;
            e.db.set_last_session(e.last_session)?;
            e.begin_session(login);
            assert!(e.core.is_none() && e.guard.is_none());
            assert_eq!(e.db.last_session()?, SessionState::Stopped);
            assert_eq!(
                e.logs
                    .iter()
                    .any(|l| l["message"].as_str().unwrap().contains("端口已被占用")),
                login
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires bundled Mihomo, uses loopback only"]
    fn canceled_tun_login_keeps_the_local_core_without_enabling_system_proxy() -> Result<()> {
        let scratch = TestDirectory(
            std::env::temp_dir().join(format!("rill-import-{}", uuid::Uuid::new_v4())),
        );
        fs::create_dir(&scratch.0)?;
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let mut e = test_engine(scratch.0.clone(), port)?;
        e.db.set_last_session(SessionState::Tun)?;
        e.last_session = e.db.last_session()?;
        let error = resume_session(e.last_session, |op, args| match op {
            "start" => e.action(op, args),
            "tun" => {
                assert!(e.running()?.ready());
                bail!("已取消 Windows 管理员授权")
            }
            _ => panic!("unexpected login action: {op}"),
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("已取消 Windows 管理员授权"));
        assert!(e.running()?.ready() && !e.running()?.tun);
        assert!(e.guard.is_none());
        assert_eq!(e.db.last_session()?, SessionState::Core);
        Ok(())
    }

    #[test]
    #[ignore = "requires bundled Mihomo, uses loopback only"]
    fn login_resumes_core_after_exit_but_not_after_stop() -> Result<()> {
        let scratch = TestDirectory(
            std::env::temp_dir().join(format!("rill-import-{}", uuid::Uuid::new_v4())),
        );
        fs::create_dir(&scratch.0)?;
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let mut e = test_engine(scratch.0.clone(), port)?;
        e.action("mode", json!({"mode":"global"}))?;
        e.action("start", json!({}))?;
        e.shutdown()?;
        assert_eq!(e.db.last_session()?, SessionState::Core);
        e.begin_session(true);
        let core = e.running()?;
        assert!(core.ready() && !core.tun);
        assert_eq!(core.port, port);
        assert_eq!(core.get("configs")?["mode"], "global");
        assert!(e.guard.is_none());
        // Simulate losing proxy ownership without changing Windows network settings.
        e.remember_session(true);
        assert_eq!(e.db.last_session()?, SessionState::SystemProxy);
        e.health();
        assert_eq!(e.db.last_session()?, SessionState::Core);
        e.action("stop", json!({}))?;
        assert_eq!(e.db.last_session()?, SessionState::Stopped);
        e.begin_session(true);
        assert!(e.core.is_none());
        Ok(())
    }

    #[test]
    #[ignore = "requires bundled Mihomo and geographic databases"]
    fn subscription_import_refresh_and_start() -> Result<()> {
        let scratch = TestDirectory(
            std::env::temp_dir().join(format!("rill-import-{}", uuid::Uuid::new_v4())),
        );
        fs::create_dir(&scratch.0)?;
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let shared = Arc::new(Mutex::new(test_engine(scratch.0.clone(), port)?));
        {
            let mut e = shared.lock().unwrap();
            assert!(e.action("tun", json!({"on":true})).is_err());
            assert!(e.action("autostart", json!({})).is_err());
            for action in ["exit", "tray"] {
                e.action("close-action", json!({"action":action}))?;
                assert_eq!(e.exit_on_close.load(Ordering::Acquire), action == "exit");
                assert_eq!(e.action("state", json!({}))?["closeAction"], action);
            }
        }
        let example = include_str!("../../examples/geo.yaml");
        let url = "https://example.invalid/subscribe?token=mock-private";
        perform(
            &shared,
            "add",
            json!({"name":"test","url":url}),
            |address| {
                assert_eq!(address, url);
                assert!(shared.try_lock().is_ok());
                Ok(example.to_owned())
            },
        )
        .map_err(anyhow::Error::msg)?;
        let initial = profile::normalize(example)?;
        {
            let e = shared.lock().unwrap();
            assert_eq!(e.db.settings()?.2, 1);
            assert_eq!(e.db.config(2)?, initial);
            assert_eq!(e.db.address(2)?, url);
            assert!(!serde_json::to_string(&e.db.list()?)?.contains("mock-private"));
            assert!(e.core.is_none());
        }
        let err = perform(&shared, "refresh", json!({"id":2}), |_| {
            Ok("rules: ['MATCH,mock-private']".into())
        })
        .unwrap_err();
        assert!(
            err.contains("第 1") && !err.contains("mock-private"),
            "{err}"
        );
        assert_eq!(shared.lock().unwrap().db.config(2)?, initial);
        let edit =
            json!({"id":2,"name":"新订阅","url":"https://example.invalid/replaced?token=private"});
        assert!(perform(&shared, "edit", edit.clone(), |_| Ok(
            "rules: ['MATCH,missing']".into()
        ))
        .is_err());
        {
            let e = shared.lock().unwrap();
            assert_eq!(e.db.address(2)?, url);
            assert_eq!(e.db.list()?[0]["name"], "test");
            assert_eq!(e.db.config(2)?, initial);
        }
        perform(&shared, "edit", edit.clone(), |address| {
            assert!(shared.try_lock().is_ok());
            assert_eq!(address, edit["url"].as_str().unwrap());
            Ok("rules: ['MATCH,DIRECT']".into())
        })
        .map_err(anyhow::Error::msg)?;
        {
            let e = shared.lock().unwrap();
            assert_eq!(e.db.list()?[0]["name"], "新订阅");
            assert_eq!(e.db.address(2)?, edit["url"].as_str().unwrap());
            assert_eq!(e.db.config(2)?["rules"][0], "MATCH,DIRECT");
        }
        perform(&shared, "refresh", json!({"id":2}), |_| {
            Ok(format!("dns:\n  enable: true\n  proxy-server-nameserver: ['https://1.1.1.1:8443/dns-query/test?tag=mock-private']\ntcp-concurrent: true\nunified-delay: true\n{}", example.replace("LAN", "PRIVATE")))
        })
        .map_err(anyhow::Error::msg)?;
        let mut e = shared.lock().unwrap();
        assert_eq!(
            e.db.config(2)?["rules"][1],
            "GEOIP,PRIVATE,DIRECT,no-resolve"
        );
        e.action("activate", json!({"id":2}))?;
        assert_eq!(e.db.settings()?.2, 2);
        e.action("start", json!({}))?;
        drop(e);
        perform(
            &shared,
            "edit",
            json!({"id":2,"name":"运行中改名"}),
            |_| panic!("rename must not download"),
        )
        .map_err(anyhow::Error::msg)?;
        assert!(perform(&shared, "edit", edit, |_| panic!(
            "active replacement must not download"
        ))
        .is_err());
        let mut e = shared.lock().unwrap();
        let state = e.action("state", json!({}))?;
        assert_eq!(state["profiles"][0]["name"], "运行中改名");
        assert!(!state.to_string().contains("token=private"));
        assert_eq!(state["nodeDns"], true);
        assert_eq!(state["concurrent"], true);
        assert_eq!(state["unifiedDelay"], true);
        assert!(!state.to_string().contains("mock-private"));
        let core = e.running()?;
        assert!(core.ready());
        let config = core.get("configs")?;
        assert_eq!(config["unified-delay"], true);
        assert_eq!(config["tcp-concurrent"], true);
        let rules = core.get("rules")?;
        let list = rules["rules"].as_array().context("core rules")?;
        assert_eq!(list.len(), 6);
        assert_eq!(list[0]["type"], "RuleSet");
        assert_eq!(list[2]["type"], "GeoIP");
        assert_eq!(list[3]["type"], "GeoSite");
        assert!(core.groups()?.iter().any(|g| g["name"] == "本机策略"));
        assert!(e.guard.is_none());
        drop(e.core.take());
        assert!(fs::read_dir(&scratch.0)?
            .flatten()
            .all(|f| !f.file_name().to_string_lossy().starts_with("session-")));
        Ok(())
    }
}

fn show(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        if w.show().is_ok() {
            let _ = w.unminimize();
            let _ = w.set_focus();
            let _ = w.emit("rill-visibility", true);
        }
    }
}
fn main() {
    let argv: Vec<_> = std::env::args().collect();
    if argv.get(1).is_some_and(|v| v == "--service") {
        if service::start().is_err() {
            std::process::exit(1)
        }
        return;
    }
    if argv.get(1).is_some_and(|v| v == "--guard") {
        if let Some(pid) = argv.get(2).and_then(|v| v.parse().ok()) {
            let _ = windows::guard(pid);
        }
        return;
    }
    if argv.get(1).is_some_and(|v| v == "--tun-worker") {
        if tun::run_worker(&argv).is_err() {
            std::process::exit(1);
        }
        return;
    }
    let login = argv.get(1).is_some_and(|v| v == "--startup");
    let mut context = tauri::generate_context!();
    // The first frame of the generated ICO is only 16 px.
    context.set_default_window_icon(Some(tauri::include_image!("icons/64x64.png")));
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.get(1).is_none_or(|a| a != "--startup") {
                show(app)
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::Pending::default())
        .setup(move |app| {
            let engine = Engine::new(app)?;
            let updated = engine
                .db
                .take_update(&app.package_info().version.to_string())?;
            app.manage(engine.exit_on_close.clone());
            let shared = Arc::new(Mutex::new(engine));
            app.manage(shared.clone());
            let weak = Arc::downgrade(&shared);
            std::thread::spawn(move || {
                if let Ok(mut e) = shared.lock() {
                    e.begin_session(login || updated);
                }
                drop(shared);
                loop {
                    std::thread::sleep(Duration::from_secs(3));
                    let Some(engine) = weak.upgrade() else { break };
                    if let Ok(mut e) = engine.try_lock() {
                        e.health();
                    };
                }
            });
            let open = MenuItem::with_id(app, "open", "打开 Light Rocket", true, None::<&str>)?;
            let rule = MenuItem::with_id(app, "mode-rule", "规则模式", true, None::<&str>)?;
            let global = MenuItem::with_id(app, "mode-global", "全局模式", true, None::<&str>)?;
            let direct = MenuItem::with_id(app, "mode-direct", "直连模式", true, None::<&str>)?;
            let system =
                MenuItem::with_id(app, "toggle-system", "切换系统代理", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "停止核心并退出", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &rule, &global, &direct, &system, &quit])?;
            TrayIconBuilder::new()
                .tooltip("Light Rocket")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .icon(tray_icon())
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show(app),
                    "mode-rule" => tray_dispatch(app, "mode", json!({"mode":"rule"})),
                    "mode-global" => tray_dispatch(app, "mode", json!({"mode":"global"})),
                    "mode-direct" => tray_dispatch(app, "mode", json!({"mode":"direct"})),
                    "toggle-system" => tray_toggle_system(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if matches!(
                        event,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                    ) {
                        show(tray.app_handle())
                    }
                })
                .build(app)?;
            if !login || updated {
                show(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                // A slow core startup or UAC prompt must never block a tray close on the UI thread.
                if window
                    .app_handle()
                    .state::<Arc<AtomicBool>>()
                    .load(Ordering::Acquire)
                {
                    window.app_handle().exit(0);
                } else if window.hide().is_ok() {
                    let _ = window.emit("rill-visibility", false);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            dispatch,
            updates::check_update,
            updates::install_update
        ])
        .build(context)
        .expect("无法初始化 light-rocket");
    app.run(|app, event| {
        if let tauri::RunEvent::Exit = event {
            if let Ok(mut e) = app.state::<Shared>().lock() {
                let _ = e.shutdown();
            };
        }
    });
}
