use crate::tun::Worker;
use crate::{profile, windows};
use anyhow::{anyhow, bail, ensure, Context, Result};
use reqwest::{blocking::Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::windows::{io::OwnedHandle, process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

enum Owner {
    Local { child: Child, _job: OwnedHandle },
    Elevated(Worker),
}

pub struct Core {
    owner: Owner,
    client: Client,
    base: String,
    token: String,
    pub version: String,
    pub session: String,
    group_order: Vec<String>,
    pub node_dns: bool,
    pub unified_delay: bool,
    pub concurrent: bool,
    pub since: Instant,
    pub port: u16,
    pub tun: bool,
}

#[derive(Serialize, Deserialize)]
pub struct WorkerInfo {
    pub base: String,
    pub token: String,
    pub version: String,
    pub session: String,
    pub group_order: Vec<String>,
    pub node_dns: bool,
    pub unified_delay: bool,
    pub concurrent: bool,
    pub elapsed: u64,
    pub port: u16,
}
impl Drop for Core {
    fn drop(&mut self) {
        if matches!(self.owner, Owner::Local { .. }) && self.tun {
            // Let Mihomo release its adapter and routes before terminating the local process.
            let _ = self.call(
                Method::PATCH,
                "configs",
                Some(json!({"tun":{"enable":false}})),
            );
        }
        if let Owner::Local { child, .. } = &mut self.owner {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
fn prepare(config: &Value, port: u16, mode: &str, tun: bool) -> Result<(Vec<u8>, u16, String)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let ctl = listener.local_addr()?.port();
    let token = uuid::Uuid::new_v4().simple().to_string();
    let bytes = profile::runtime(config.clone(), port, ctl, &token, mode, tun)?;
    Ok((bytes, ctl, token))
}
fn spawn(exe: &Path, dir: &Path, bytes: &[u8], test: bool) -> Result<(Child, OwnedHandle)> {
    ensure!(exe.is_file(), "缺少 Mihomo 核心，请检查 resources 目录");
    let mut cmd = Command::new(exe);
    // Environment overrides cannot replace the pinned listeners, hooks or configuration.
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("CLASH_")
        {
            cmd.env_remove(key);
        }
    }
    if test {
        cmd.arg("-t");
    }
    let mut child = cmd
        .arg("-d")
        .arg(dir)
        .arg("-f")
        .arg("-")
        .current_dir(dir)
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(if test { Stdio::piped() } else { Stdio::null() })
        .stderr(if test { Stdio::piped() } else { Stdio::null() })
        .spawn()
        .context("启动 Mihomo 失败")?;
    match windows::contain(&child) {
        Ok(job) => {
            let sent = child
                .stdin
                .take()
                .context("无法建立配置通道")?
                .write_all(bytes);
            if sent.is_err() {
                let _ = child.kill();
                let _ = child.wait();
                bail!("核心未能读取配置");
            }
            Ok((child, job))
        }
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(e)
        }
    }
}
// Drain pipes concurrently so a long list of GEO rules cannot fill a pipe and stall -t.
// Keep only a bounded tail in memory. Raw logs must never cross the UI boundary.
fn diagnostic_stream(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut tail = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&buf[..n]);
            if tail.len() > 65536 {
                tail.drain(..tail.len() - 65536);
            }
        }
        tail
    })
}

fn validation_message(raw: &[u8]) -> String {
    let log = String::from_utf8_lossy(raw).to_lowercase();
    let line = log
        .lines()
        .rev()
        .find(|l| l.contains("level=error") || l.contains("level=fatal"))
        .unwrap_or(&log);
    let mut location = String::new();
    for (prefix, kind) in [
        ("rules[", "规则"),
        ("proxy group[", "策略组"),
        ("proxy ", "节点"),
    ] {
        if let Some((_, rest)) = line.split_once(prefix) {
            if let Ok(index) = rest
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap_or("")
                .parse::<u32>()
            {
                location = format!("第 {} 项{}，", u64::from(index) + 1, kind);
                break;
            }
        }
    }
    let why = if line.contains("rule set") && line.contains("not found") {
        "找不到引用的规则集，请检查 rule-providers"
    } else if line.contains("proxy [") && line.contains("not found") {
        "引用的节点或策略组不存在，请检查名称"
    } else if line.contains("geosite.dat") || line.contains("geoip.dat") || line.contains("geodata")
    {
        "地理数据库或分类不可用，请检查 GEOIP 国家代码和 GEOSITE 分类"
    } else if line.contains("unsupported rule type") {
        "核心不支持此规则类型，请使用 Clash Meta 规则"
    } else if line.contains("unsupport proxy type") || line.contains("unsupported proxy type") {
        "核心不支持此节点协议，请检查 type"
    } else if line.contains("duplicate") || line.contains("already exist") {
        "节点或策略组重名，请检查名称"
    } else if line.contains("not found") {
        "找不到引用的节点、策略组或提供者"
    } else if line.contains("provider") {
        "请检查集合的类型、格式和内容"
    } else if line.contains("proxy ") {
        "请检查节点参数、策略组成员和类型"
    } else {
        "请检查节点协议、策略组和规则格式"
    };
    format!("核心校验失败，{location}{why}")
}

pub fn validate(exe: &Path, dir: &Path, config: &Value, port: u16) -> Result<()> {
    crate::geo::provision(exe, dir, config)?;
    validate_runtime(exe, dir, config, port, false)
}
fn validate_runtime(exe: &Path, dir: &Path, config: &Value, port: u16, tun: bool) -> Result<()> {
    let (bytes, _, _) = prepare(config, port, "rule", tun)?;
    let (mut child, _job) = spawn(exe, dir, &bytes, true)?;
    let stdout = diagnostic_stream(child.stdout.take().context("无法读取校验结果")?);
    let stderr = diagnostic_stream(child.stderr.take().context("无法读取校验信息")?);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(25) {
        if let Some(exit) = child.try_wait()? {
            let mut output = stdout.join().unwrap_or_default();
            output.extend(stderr.join().unwrap_or_default());
            ensure!(exit.success(), "{}", validation_message(&output));
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!("核心校验超过 25 秒，请检查外部资源和网络。原配置已保留")
}
impl Core {
    pub fn start(exe: &Path, dir: &Path, config: &Value, port: u16, mode: &str) -> Result<Self> {
        Self::start_local(exe, dir, config, port, mode, false)
    }

    pub fn start_with_tun(
        exe: &Path,
        dir: &Path,
        config: &Value,
        port: u16,
        mode: &str,
    ) -> Result<Self> {
        Self::start_local(exe, dir, config, port, mode, true)
    }

    pub fn start_elevated(
        mut worker: Worker,
        config: &Value,
        port: u16,
        mode: &str,
    ) -> Result<Self> {
        let info = worker.start(config, port, mode)?;
        Self::attach(info, worker)
    }

    pub fn worker_info(&self) -> WorkerInfo {
        WorkerInfo {
            base: self.base.clone(),
            token: self.token.clone(),
            version: self.version.clone(),
            session: self.session.clone(),
            group_order: self.group_order.clone(),
            node_dns: self.node_dns,
            unified_delay: self.unified_delay,
            concurrent: self.concurrent,
            elapsed: self.since.elapsed().as_secs(),
            port: self.port,
        }
    }

    fn attach(info: WorkerInfo, worker: Worker) -> Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(2200))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        ensure!(
            info.base.starts_with("http://127.0.0.1:"),
            "高权限核心返回了无效控制地址"
        );
        Ok(Self {
            owner: Owner::Elevated(worker),
            client,
            base: info.base,
            token: info.token,
            version: info.version,
            session: info.session,
            group_order: info.group_order,
            node_dns: info.node_dns,
            unified_delay: info.unified_delay,
            concurrent: info.concurrent,
            since: Instant::now()
                .checked_sub(Duration::from_secs(info.elapsed))
                .unwrap_or_else(Instant::now),
            port: info.port,
            tun: true,
        })
    }

    fn start_local(
        exe: &Path,
        dir: &Path,
        config: &Value,
        port: u16,
        mode: &str,
        tun: bool,
    ) -> Result<Self> {
        crate::geo::provision(exe, dir, config)?;
        let probe = TcpListener::bind(("127.0.0.1", port))
            .context("本地代理端口已被占用，请在设置中更改")?;
        let (bytes, ctl, token) = prepare(config, port, mode, tun)?;
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(2200))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        drop(probe);
        let (child, job) = spawn(exe, dir, &bytes, false)?;
        let mut core = Self {
            owner: Owner::Local { child, _job: job },
            client,
            base: format!("http://127.0.0.1:{ctl}"),
            token,
            port,
            version: String::new(),
            session: uuid::Uuid::new_v4().to_string(),
            // The controller returns a map, so keep the profile's sequence before startup.
            group_order: config["proxy-groups"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| g["name"].as_str().map(str::to_owned))
                .collect(),
            node_dns: config["dns"]["proxy-server-nameserver"]
                .as_array()
                .is_some_and(|s| !s.is_empty()),
            unified_delay: config["unified-delay"] == true,
            concurrent: config["tcp-concurrent"] == true,
            since: Instant::now(),
            tun,
        };
        while core.since.elapsed() < Duration::from_secs(35) {
            std::thread::sleep(Duration::from_millis(65));
            ensure!(core.alive(), "核心提前退出，请检查配置和端口");
            if let Ok(v) = core.get("version") {
                if let Some(ver) = v["version"].as_str() {
                    if core.ready() {
                        if tun && !core.tun_ready() {
                            ensure!(
                                core.since.elapsed() < Duration::from_secs(12),
                                "RillTun 未就绪，请检查虚拟网卡、权限或其他 VPN 冲突"
                            );
                            std::thread::sleep(Duration::from_millis(200));
                            continue;
                        }
                        core.version = ver.to_owned();
                        return Ok(core);
                    }
                }
            }
        }
        bail!("核心启动超时，请检查端口和远程规则集是否可以访问")
    }
    pub fn alive(&mut self) -> bool {
        match &mut self.owner {
            Owner::Local { child, .. } => matches!(child.try_wait(), Ok(None)),
            Owner::Elevated(worker) => worker.alive(),
        }
    }
    pub fn tun_ready(&self) -> bool {
        self.get("configs").is_ok_and(|v| {
            v["tun"]["enable"] == true
                && v["tun"]["device"] == "RillTun"
                && v["tun"]["auto-route"] == true
                && windows::interface_up("RillTun")
        })
    }
    pub fn ready(&self) -> bool {
        TcpStream::connect_timeout(
            &([127, 0, 0, 1], self.port).into(),
            Duration::from_millis(400),
        )
        .is_ok()
    }
    fn call(&self, method: Method, path: &str, value: Option<Value>) -> Result<Value> {
        let mut req = self
            .client
            .request(method, format!("{}/{}", self.base, path))
            .bearer_auth(&self.token);
        if let Some(v) = value {
            req = req.json(&v);
        }
        let res = req.send().map_err(|_| anyhow!("无法连接本地核心"))?;
        ensure!(
            res.status().is_success(),
            "核心返回了错误状态 {}",
            res.status().as_u16()
        );
        if res.status().as_u16() == 204 {
            return Ok(Value::Null);
        }
        Ok(res.json()?)
    }
    pub fn get(&self, path: &str) -> Result<Value> {
        self.call(Method::GET, path, None)
    }
    pub fn mode(&self, mode: &str) -> Result<()> {
        ensure!(matches!(mode, "direct" | "rule" | "global"), "模式无效");
        self.call(Method::PATCH, "configs", Some(json!({"mode":mode})))?;
        Ok(())
    }
    pub fn select(&self, group: &str, node: &str) -> Result<()> {
        ensure!(
            !matches!(group, "." | ".." | "") && group.len() <= 1024,
            "无效策略组"
        );
        let mut endpoint = url::Url::parse("http://localhost/proxies")?;
        endpoint.path_segments_mut().unwrap().push(group);
        self.call(
            Method::PUT,
            &endpoint.path()[1..],
            Some(json!({"name":node})),
        )?;
        Ok(())
    }
    pub fn groups(&self) -> Result<Vec<Value>> {
        let res = self.get("proxies")?;
        let providers = if crate::latency::needs_providers(&res["proxies"]) {
            self.get("providers/proxies")?
        } else {
            Value::Null
        };
        crate::latency::groups(&res["proxies"], &providers["providers"], &self.group_order)
    }
    pub fn delay_request(&self, args: &Value) -> Result<reqwest::blocking::RequestBuilder> {
        ensure!(
            args["session"] == self.session,
            "核心已切换，请刷新节点列表"
        );
        crate::latency::request(&self.client, &self.base, &self.token, args)
    }
    pub fn metrics(&self, details: bool) -> Result<Value> {
        let res = self.get("connections")?;
        let a = res["connections"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut rows = Vec::new();
        if details {
            for x in a.iter().take(250) {
                let m = &x["metadata"];
                let host = m["host"]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .or(m["destinationIP"].as_str())
                    .unwrap_or("-");
                rows.push(json!({"id":x["id"],"host":host,"port":m["destinationPort"],"network":m["network"],"rule":x["rule"],
                  "up":x["upload"],"down":x["download"],"via":x["chains"].get(0)}));
            }
        }
        Ok(json!({"up":res["uploadTotal"],"down":res["downloadTotal"],"count":a.len(),"rows":rows}))
    }
    pub fn close_all_connections(&self) -> Result<()> {
        self.call(Method::DELETE, "connections", None)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Read, path::PathBuf};
    #[test]
    #[ignore = "runs bundled Mihomo in config test mode only, never activates TUN"]
    fn validate_tun_without_creating_adapter() -> Result<()> {
        let exe = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/mihomo.exe");
        let tmp = Scratch(std::env::temp_dir().join(format!("rill-test-{}", uuid::Uuid::new_v4())));
        fs::create_dir(&tmp.0)?;
        let config = profile::normalize(profile::BASE)?;
        validate_runtime(&exe, &tmp.0, &config, 7890, true)?;
        assert!(!tmp.0.join("config.yaml").exists());
        Ok(())
    }
    #[test]
    fn occupied_port_fails_before_spawn() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let err = Core::start(
            Path::new("missing.exe"),
            Path::new("."),
            &json!({}),
            listener.local_addr().unwrap().port(),
            "rule",
        )
        .err()
        .unwrap();
        assert!(err.to_string().contains("占用"));
    }

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            if self.0.parent() == Some(std::env::temp_dir().as_path())
                && self
                    .0
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("rill-test-")
            {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
    #[test]
    #[ignore = "requires bundled Mihomo, uses loopback only"]
    fn loopback_delays() -> Result<()> {
        let exe = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/mihomo.exe");
        let scratch =
            Scratch(std::env::temp_dir().join(format!("rill-test-{}", uuid::Uuid::new_v4())));
        fs::create_dir(&scratch.0)?;
        let server = TcpListener::bind(("127.0.0.1", 0))?;
        let port = server.local_addr()?.port();
        let normal = json!({"name":"香港 1 #A","type":"http","server":"127.0.0.1","port":port});
        let mut embedded = normal.clone();
        embedded["name"] = json!("区域 2");
        let cfg = json!({"proxies":[normal],"proxy-providers":{"来源":{"type":"inline","payload":[embedded]}},
            "proxy-groups":[{"type":"select","name":"Local","proxies":["DIRECT","香港 1 #A"],"use":["来源"]}],"rules":["MATCH,Local"]});
        let cfg = profile::normalize(&cfg.to_string())?;
        let proxy_port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let core = Core::start(&exe, &scratch.0, &cfg, proxy_port, "rule")?;
        let request = |name: &str, provider: Option<&str>, ms: u64| {
            crate::latency::build(
                &core.client,
                &core.base,
                &core.token,
                &json!({"name":name,"provider":provider}),
                "http://127.0.0.1:12345/generate_204",
                ms,
            )
        };
        let server_task = std::thread::spawn(move || -> Result<()> {
            server.set_nonblocking(true)?;
            for i in 0..3 {
                let start = Instant::now();
                let mut stream = loop {
                    if let Ok((stream, _)) = server.accept() {
                        break stream;
                    }
                    ensure!(
                        start.elapsed() < Duration::from_secs(5),
                        "test proxy accept timed out"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                };
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                let read = |s: &mut TcpStream| -> Result<Vec<u8>> {
                    let mut bytes = vec![];
                    while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 4096 {
                        let mut one = [0];
                        s.read_exact(&mut one)?;
                        bytes.push(one[0]);
                    }
                    Ok(bytes)
                };
                ensure!(
                    read(&mut stream)?.starts_with(b"CONNECT 127.0.0.1:12345 "),
                    "expected CONNECT"
                );
                stream.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
                ensure!(
                    read(&mut stream)?.starts_with(b"HEAD /generate_204 "),
                    "expected HEAD"
                );
                if i == 2 {
                    std::thread::sleep(Duration::from_millis(600));
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
                stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")?;
            }
            Ok(())
        });
        assert!(core.delay_request(&json!({"session":"obsolete"})).is_err());
        for (name, src) in [("香港 1 #A", None), ("区域 2", Some("来源"))] {
            let result = crate::latency::measure(request(name, src, 2000)?)?;
            assert_eq!(result["status"], "ok");
            assert!(result["delay"].as_u64().unwrap() >= 20);
        }
        let groups = core.groups()?;
        let group = groups.iter().find(|g| g["name"] == "Local").unwrap();
        assert_eq!(group["now"], "DIRECT");
        for i in [1, 2] {
            assert!(group["nodes"][i]["delay"].as_u64().unwrap() >= 20);
        }
        assert_eq!(
            crate::latency::measure(request("香港 1 #A", None, 200)?)?["status"],
            "timeout"
        );
        assert_eq!(
            crate::latency::measure(request("missing", None, 1000)?)?["status"],
            "missing"
        );
        server_task.join().unwrap()?;
        Ok(())
    }

    #[test]
    #[ignore = "requires official verified local Mihomo executable"]
    fn loopback_http() -> Result<()> {
        let exe = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/mihomo.exe");
        let scratch =
            Scratch(std::env::temp_dir().join(format!("rill-test-{}", uuid::Uuid::new_v4())));
        fs::create_dir(&scratch.0)?;
        let server = TcpListener::bind(("127.0.0.1", 0))?;
        let target = server.local_addr()?;
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let mut data = profile::normalize(include_str!("../../examples/local.yaml"))?;
        data["proxy-groups"].as_array_mut().unwrap().extend([
            json!({"name":"Z 备用","type":"select","proxies":["DIRECT","REJECT"]}),
            json!({"name":"A 备用","type":"select","proxies":["REJECT","DIRECT"]}),
        ]);
        validate(&exe, &scratch.0, &data, port)?;
        let core = Core::start(&exe, &scratch.0, &data, port, "rule")?;
        for m in ["global", "direct", "rule"] {
            core.mode(m)?;
            assert_eq!(core.get("configs")?["mode"], m);
            let groups = core.groups()?;
            let names: Vec<_> = groups.iter().filter_map(|x| x["name"].as_str()).collect();
            assert_eq!(names, ["本机策略", "Z 备用", "A 备用", "GLOBAL"]);
            assert_eq!(groups[2]["now"], "REJECT");
        }
        assert_eq!(
            core.client
                .get(format!("{}/version", core.base))
                .send()?
                .status(),
            401
        );
        for n in ["REJECT", "DIRECT"] {
            core.select("本机策略", n)?;
            assert!(core
                .groups()?
                .iter()
                .any(|g| g["name"] == "本机策略" && g["now"] == n));
        }
        let server_task = std::thread::spawn(move || -> Result<()> {
            server.set_nonblocking(true)?;
            for _ in 0..2 {
                let start = Instant::now();
                let mut s = loop {
                    if let Ok((c, _)) = server.accept() {
                        break c;
                    }
                    ensure!(start.elapsed() < Duration::from_secs(5), "origin timeout");
                    std::thread::sleep(Duration::from_millis(10));
                };
                s.set_nonblocking(false)?;
                s.set_read_timeout(Some(Duration::from_secs(3)))?;
                let mut buf = Vec::new();
                while !buf.ends_with(b"\r\n\r\n") && buf.len() < 16384 {
                    let mut one = [0];
                    s.read_exact(&mut one)?;
                    buf.push(one[0]);
                }
                ensure!(buf.starts_with(b"GET /health "), "bad origin request");
                s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nrill-ok",
                )?;
            }
            Ok(())
        });
        let mut conn = TcpStream::connect(("127.0.0.1", port))?;
        conn.set_read_timeout(Some(Duration::from_secs(5)))?;
        write!(
            conn,
            "GET http://{target}/health HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n"
        )?;
        let mut buf = String::new();
        conn.read_to_string(&mut buf)?;
        assert!(buf.contains("rill-ok"));
        let metrics = core.metrics(true)?;
        assert!(metrics.get("up").is_some());
        let mut socks = TcpStream::connect(("127.0.0.1", port))?;
        socks.set_read_timeout(Some(Duration::from_secs(3)))?;
        socks.write_all(&[5, 1, 0])?;
        let mut reply = [0; 2];
        socks.read_exact(&mut reply)?;
        assert_eq!(reply, [5, 0]);
        let mut request = vec![5, 1, 0, 1, 127, 0, 0, 1];
        request.extend_from_slice(&target.port().to_be_bytes());
        socks.write_all(&request)?;
        let mut response = [0u8; 4];
        socks.read_exact(&mut response)?;
        assert_eq!(response[0..2], [5, 0]);
        let bytes = match response[3] {
            1 => 4,
            4 => 16,
            3 => {
                let mut len = [0];
                socks.read_exact(&mut len)?;
                len[0] as usize
            }
            _ => bail!("SOCKS5 地址无效"),
        };
        socks.read_exact(&mut vec![0u8; bytes + 2])?;
        socks.write_all(b"GET /health HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
        let mut raw = String::new();
        socks.read_to_string(&mut raw)?;
        assert!(raw.contains("rill-ok"));
        server_task.join().expect("origin task")?;
        drop(socks);
        drop(core);
        TcpListener::bind(("127.0.0.1", port))?;
        Ok(())
    }
}
