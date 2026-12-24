use super::*;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
};
use tauri::test::{mock_builder, mock_context, noop_assets};

// Serve one fixture to the actual updater plugin without opening an external connection.
fn serve(bytes: Vec<u8>) -> Result<url::Url> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/", listener.local_addr()?).parse()?;
    std::thread::spawn(move || -> std::io::Result<()> {
        let (mut conn, _) = listener.accept()?;
        conn.set_read_timeout(Some(Duration::from_secs(5)))?;
        for line in BufReader::new(&conn).lines() {
            if line?.is_empty() {
                break;
            }
        }
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        )?;
        conn.write_all(&bytes)
    });
    Ok(url)
}

#[tokio::test]
async fn verify_signed_release() -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/bundle/nsis");
    let version = env!("CARGO_PKG_VERSION");
    let file = dir.join(format!("light-rocket_{version}_x64-setup.exe"));
    let manifest = fs::read(dir.join("latest.json"))?;
    let config: Value = serde_json::from_str(include_str!("../../tauri.conf.json"))?;
    let mut context = mock_context(noop_assets());
    context.config_mut().plugins = serde_json::from_value(config["plugins"].clone())?;
    context.package_info_mut().version = "0.0.0".parse()?;
    let app = mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(context)?;
    let mut update = app
        .updater_builder()
        .endpoints(vec![serve(manifest)?])?
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()?
        .check()
        .await?
        .context("No update found")?;
    assert_eq!(update.version, version);
    assert!(valid_asset(version, update.download_url.as_str()));
    assert_eq!(
        update.signature,
        fs::read_to_string(file.with_extension("exe.sig"))?.trim()
    );
    // Redirect only the test download to loopback. Never execute the installer.
    update.download_url = serve(fs::read(&file)?)?;
    let mut verified = update.download(|_, _| {}, || {}).await?;
    assert_eq!(verified.len() as u64, file.metadata()?.len());
    update.version = "999.0.0".into();
    update.download_url = serve(verified.clone())?;
    assert!(matches!(
        update.download(|_, _| {}, || {}).await,
        Err(Error::SignedVersionMismatch { .. })
    ));
    update.version = version.into();
    verified[0] ^= 1;
    update.download_url = serve(verified)?;
    assert!(matches!(
        update.download(|_, _| {}, || {}).await,
        Err(Error::Minisign(_))
    ));
    Ok(())
}
