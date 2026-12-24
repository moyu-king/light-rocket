use crate::{windows, Engine, Shared};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tauri::{ipc::Channel, AppHandle, State};
use tauri_plugin_updater::{Error, Update, UpdaterExt};
use tokio::sync::Mutex;

// Only a release fetched by the backend can be installed. No URLs or keys from the webview.
#[derive(Default)]
pub struct Pending(Mutex<Option<Update>>);

const BUSY: &str = "正在检查或安装更新，请稍候";

fn valid_asset(version: &str, url: &str) -> bool {
    url == format!(
        "https://github.com/moyu-king/light-rocket/releases/download/v{version}/light-rocket_{version}_x64-setup.exe"
    )
}

#[tauri::command]
pub async fn check_update(app: AppHandle, pending: State<'_, Pending>) -> Result<Value, String> {
    let mut slot = pending.0.try_lock().map_err(|_| BUSY)?;
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(10))
        .version_comparator(|current, release| {
            release.version.pre.is_empty() && release.version > current
        })
        // The default hook removes the tray and hides the UI even if ShellExecute fails.
        // Keep both usable until the installer has actually launched.
        .on_before_exit(|| {})
        .build()
        .map_err(|_| "无法初始化软件更新")?;
    let release = updater.check().await.map_err(|e| match e {
        Error::ReleaseNotFound => "无法获取更新清单，请确认 GitHub 发布页可用后重试",
        Error::Reqwest(_) => "检查失败，请检查网络或代理后重试",
        _ => "更新清单无效或不支持 Windows x64",
    })?;
    let Some(mut update) = release else {
        *slot = None;
        return Ok(Value::Null);
    };
    if !valid_asset(&update.version, update.download_url.as_str())
        || update.signature.trim().is_empty()
    {
        return Err("更新包地址或签名无效，已取消更新".into());
    }
    update.timeout = Some(Duration::from_secs(600));
    let info = json!({"version": update.version, "notes": update.body});
    *slot = Some(update);
    Ok(info)
}

#[tauri::command]
pub async fn install_update(
    state: State<'_, Shared>,
    pending: State<'_, Pending>,
    version: String,
    progress: Channel<Value>,
) -> Result<(), String> {
    let slot = pending.0.try_lock().map_err(|_| BUSY)?;
    let update = slot
        .as_ref()
        .filter(|u| u.version == version)
        .ok_or("版本信息已变化，请重新检查更新")?
        .clone();
    let mut received = 0_u64;
    let mut last = Instant::now();
    // The finish callback precedes signature verification. Only a successful return is trusted.
    let bytes = update
        .download(
            |len, total| {
                received += len as u64;
                if last.elapsed() >= Duration::from_millis(150) || total == Some(received) {
                    let _ = progress
                        .send(json!({"stage":"download", "received":received, "total":total}));
                    last = Instant::now();
                }
            },
            || {
                let _ = progress.send(json!({"stage":"verify"}));
            },
        )
        .await
        .map_err(|e| match e {
            Error::Reqwest(_) | Error::Network(_) => "下载失败，请检查网络或代理后重试",
            _ => "安装包签名或版本校验失败，已停止更新",
        })?;
    let _ = progress.send(json!({"stage":"install"}));
    let shared = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let mut engine = shared.lock().map_err(|_| "客户端状态异常，请重启")?;
        install_verified(
            &mut engine,
            &version,
            windows::owned,
            windows::restore,
            || update.install(bytes).map_err(Into::into),
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "更新任务中断")?
}

fn install_verified(
    engine: &mut Engine,
    version: &str,
    owned: impl FnOnce() -> Result<bool>,
    restore: impl FnOnce() -> Result<()>,
    install: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let previous = engine.session_state(owned().context("无法读取系统代理状态")?);
    engine
        .db
        .set_last_session(previous)
        .context("无法保存运行状态，已取消更新")?;
    engine.last_session = previous;
    engine
        .db
        .mark_update(version)
        .context("无法保存更新状态，已取消更新")?;
    // Unlike a normal exit, a failed restore must leave the local listener running.
    if restore().is_err() {
        let _ = engine.db.take_update(version);
        anyhow::bail!("无法恢复系统代理，已取消更新，请检查 Windows 网络设置");
    }
    engine.stop_core();
    // The guard also runs from the installed exe. It is no longer needed after restore.
    if let Some(mut guard) = engine.guard.take() {
        if guard.kill().is_ok() {
            let _ = guard.wait();
        }
    }
    // On Windows a successful launch exits this process without emitting RunEvent::Exit.
    if let Err(e) = install() {
        let _ = engine.db.take_update(version);
        engine.note("无法启动安装程序，正在尝试恢复更新前的运行状态");
        engine.begin_session(true);
        return Err(e.context("安装程序启动失败，请检查运行日志后重试"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::{test_engine, TestDirectory};
    use std::net::TcpListener;

    #[test]
    #[ignore = "requires bundled Mihomo, uses loopback only"]
    fn update_preserves_the_core_on_failure_and_resumes_once_on_success() -> Result<()> {
        let scratch = TestDirectory(
            std::env::temp_dir().join(format!("rill-import-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0)?;
        let addr = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?;
        let mut e = test_engine(scratch.0.clone(), addr.port())?;
        e.action("start", json!({}))?;
        let session = e.running()?.session.clone();
        let version = "1.2.3";
        assert!(install_verified(
            &mut e,
            version,
            || Ok(true),
            || anyhow::bail!("proxy"),
            || panic!("must not launch installer")
        )
        .is_err());
        assert_eq!(e.running()?.session, session);
        assert!(!e.db.take_update(version)?);

        // Simulate an external change to the proxy, then a failed installer launch.
        assert!(install_verified(
            &mut e,
            version,
            || Ok(false),
            || Ok(()),
            || {
                assert!(TcpListener::bind(addr).is_ok());
                anyhow::bail!("installer")
            }
        )
        .is_err());
        assert!(e.running()?.ready());
        assert_ne!(e.running()?.session, session);
        assert_eq!(e.db.last_session()?, crate::SessionState::Core);
        assert!(!e.db.take_update(version)?);

        install_verified(&mut e, version, || Ok(false), || Ok(()), || Ok(()))?;
        assert!(e.core.is_none());
        e.begin_session(e.db.take_update(version)?);
        assert!(e.running()?.ready());
        assert!(!e.db.take_update(version)?);
        Ok(())
    }

    #[test]
    fn only_matching_release_installers_are_accepted() {
        let asset = "https://github.com/moyu-king/light-rocket/releases/download/v1.2.3/light-rocket_1.2.3_x64-setup.exe";
        assert!(valid_asset("1.2.3", asset));
        assert!(!valid_asset("1.2.4", asset));
        for other in [
            asset.replace("https:", "http:"),
            asset.replace("github.com", "github.com.example.com"),
            asset.replace("moyu-king", "another-owner"),
            asset.replace("x64", "arm64"),
        ] {
            assert!(!valid_asset("1.2.3", &other));
        }
    }
}

#[cfg(all(test, feature = "verify-release"))]
mod release_test;
