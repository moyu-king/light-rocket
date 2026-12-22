//! Optional standalone SCM mode. Paths are fixed relative to the administrator-installed binary.
//! This process never modifies any interactive user's system proxy or reads desktop profiles.
use crate::{core::Core, profile};
use anyhow::{ensure, Context, Result};
use std::{ffi::OsString, fs, sync::mpsc, time::Duration};
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult as Control, ServiceStatusHandle},
    service_dispatcher,
};

const NAME: &str = "RillCore";
define_windows_service!(ffi_main, service_main);
pub fn start() -> Result<()> {
    service_dispatcher::start(NAME, ffi_main)?;
    Ok(())
}
fn send(h: &ServiceStatusHandle, state: ServiceState, code: u32) -> Result<()> {
    let pending = matches!(
        state,
        ServiceState::StartPending | ServiceState::StopPending
    );
    let controls = if matches!(state, ServiceState::Running) {
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
    } else {
        ServiceControlAccept::empty()
    };
    h.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: controls,
        exit_code: ServiceExitCode::Win32(code),
        checkpoint: u32::from(pending),
        wait_hint: Duration::from_secs(if pending { 25 } else { 0 }),
        process_id: None,
    })?;
    Ok(())
}
fn service_main(_: Vec<OsString>) {
    let (tx, rx) = mpsc::channel();
    let Ok(handler) = service_control_handler::register(NAME, move |event| match event {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = tx.send(());
            Control::NoError
        }
        ServiceControl::Interrogate => Control::NoError,
        _ => Control::NotImplemented,
    }) else {
        return;
    };
    let result = run(&handler, rx);
    let _ = send(
        &handler,
        ServiceState::Stopped,
        if result.is_ok() { 0 } else { 1066 },
    );
}
fn run(handler: &ServiceStatusHandle, rx: mpsc::Receiver<()>) -> Result<()> {
    send(handler, ServiceState::StartPending, 0)?;
    let path = std::env::current_exe()?;
    let dir = path.parent().context("缺少服务目录")?;
    let conf = dir.join("service.yaml");
    ensure!(fs::metadata(&conf)?.len() <= 4 * 1024 * 1024, "配置过大");
    let data = profile::normalize(&fs::read_to_string(conf)?)?;
    let exe = dir.join("resources/mihomo.exe");
    let tmp = dir.join("runtime");
    ensure!(tmp.is_dir(), "缺少服务运行目录");
    let mut core = Core::start(&exe, &tmp, &data, 17890, "rule")?;
    send(handler, ServiceState::Running, 0)?;
    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Err(mpsc::RecvTimeoutError::Timeout) => ensure!(core.alive(), "核心已停止"),
            _ => break,
        }
    }
    send(handler, ServiceState::StopPending, 0)?;
    drop(core);
    Ok(())
}
