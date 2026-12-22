use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose, Engine as _};
use serde_json::{json, Map, Value};
use std::io::Read;
use std::time::Duration;
use url::Url;

pub const BASE: &str = "proxies: []\nproxy-groups: []\nrules:\n  - MATCH,DIRECT\n";
const MAX: usize = 8 * 1024 * 1024;

fn secure_url(u: &Url) -> bool {
    u.scheme() == "https" && u.host().is_some() && u.username().is_empty() && u.password().is_none()
}

fn read_limited(src: impl Read) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    src.take(MAX as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| anyhow!("订阅读取失败，连接中断或压缩数据损坏"))?;
    ensure!(data.len() <= MAX, "订阅超过 8 MiB");
    Ok(data)
}

fn decode_body(data: Vec<u8>) -> Result<String> {
    let data = if data.starts_with(&[0x1f, 0x8b]) {
        read_limited(flate2::read::MultiGzDecoder::new(data.as_slice()))?
    } else {
        data
    };
    let mut text =
        String::from_utf8(data).map_err(|_| anyhow!("订阅不是 UTF-8 文本，请选择 Clash 格式"))?;
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    ensure!(
        !trimmed.is_empty(),
        "订阅服务器返回空内容，请检查订阅有效期"
    );
    if trimmed.starts_with('<') {
        bail!("订阅服务器返回网页，请从服务商复制 Clash 订阅地址，或检查是否需要登录");
    }
    if !trimmed.contains(':') {
        let compact: Vec<u8> = trimmed
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        if let Some(decoded) = [
            general_purpose::STANDARD,
            general_purpose::STANDARD_NO_PAD,
            general_purpose::URL_SAFE,
            general_purpose::URL_SAFE_NO_PAD,
        ]
        .iter()
        .find_map(|codec| String::from_utf8(codec.decode(&compact).ok()?).ok())
        {
            if decoded.contains(':') {
                text = decoded;
            }
        }
    }
    Ok(text)
}

fn check_status(code: u16) -> Result<()> {
    match code {
        200..=299 => Ok(()),
        300..=399 => bail!("订阅跳转失败（HTTP {code}），请使用最终 HTTPS 地址"),
        401 | 403 => bail!("订阅服务器拒绝访问（HTTP {code}），请检查订阅权限和有效期"),
        404 | 410 => bail!("订阅地址不存在或已失效（HTTP {code}），请重新复制地址"),
        429 => bail!("订阅访问过于频繁（HTTP 429），请稍后再试"),
        _ => bail!("订阅服务器返回 HTTP {code}，请检查服务状态"),
    }
}

pub fn download(url: &str) -> Result<String> {
    let u = Url::parse(url.trim()).context("订阅地址格式不正确")?;
    ensure!(
        secure_url(&u),
        "订阅需使用 HTTPS，地址不能含登录用户名或密码"
    );
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .no_proxy()
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > 5 || !secure_url(attempt.url()) {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("Clash.Meta light-rocket/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("无法初始化 HTTPS 下载")?;
    let r = client
        .get(u)
        .header("Accept-Encoding", "gzip")
        .send()
        .map_err(|e| {
            if e.is_timeout() {
                anyhow!("订阅下载超时，请检查能否直连订阅服务器")
            } else if e.is_connect() {
                anyhow!("无法直连订阅服务器，请检查域名、网络和 HTTPS 证书")
            } else {
                anyhow!("订阅请求失败，请检查 HTTPS 地址和跳转设置")
            }
        })?;
    check_status(r.status().as_u16())?;
    decode_body(read_limited(r)?)
}
fn check(v: &Value, depth: usize) -> Result<()> {
    ensure!(depth <= 24, "配置嵌套过深");
    match v {
        Value::Object(o) => {
            for (k, item) in o {
                let key = k.to_ascii_lowercase();
                if matches!(
                    key.as_str(),
                    "private-key-path"
                        | "ca-path"
                        | "ca"
                        | "certificate"
                        | "client-cert"
                        | "client-key"
                        | "client-certificate"
                        | "client-private-key"
                        | "certificate-path"
                        | "external-controller"
                        | "external-ui"
                        | "script"
                        | "tunnels"
                        | "listeners"
                        | "tproxy-port"
                        | "redir-port"
                        | "tun"
                        | "plugin-path"
                        | "external-controller-pipe"
                        | "external-controller-unix"
                ) {
                    bail!("配置中含不允许的字段 {key}");
                }
                check(item, depth + 1)?;
            }
        }
        Value::Array(a) => {
            for item in a {
                check(item, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

// Preserve the subscription's DNS for proxy hosts only. A resolver URL may include
// a private query string. Keep it inside the protected profile and out of the UI.
fn proxy_resolver(raw: &str) -> bool {
    if raw.len() > 4096 || raw.contains(['#', '\\']) || raw.chars().any(char::is_whitespace) {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !secure_url(&url) || url.port() == Some(0) || !raw.starts_with("https://") {
        return false;
    }
    match url.host() {
        Some(url::Host::Ipv4(ip)) => {
            !ip.is_loopback()
                && !ip.is_private()
                && !ip.is_link_local()
                && !ip.is_multicast()
                && !ip.is_broadcast()
                && ip.octets()[0] != 0
        }
        Some(url::Host::Ipv6(ip)) => {
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_unique_local()
                && !ip.is_unicast_link_local()
                && !ip.is_multicast()
                && ip.to_ipv4().is_none()
        }
        Some(url::Host::Domain(host)) => {
            let host = host.trim_end_matches('.');
            host.contains('.') && !host.ends_with(".localhost") && !host.ends_with(".local")
        }
        None => false,
    }
}

fn import_network(obj: &serde_yaml_ng::Mapping, out: &mut Map<String, Value>) {
    for key in ["tcp-concurrent", "unified-delay"] {
        if let Some(value) = obj.get(key).and_then(|v| v.as_bool()) {
            out.insert(key.to_owned(), json!(value));
        }
    }
    let Some(dns) = obj.get("dns").and_then(|d| d.as_mapping()) else {
        return;
    };
    if dns.get("enable").and_then(|v| v.as_bool()) != Some(true) {
        return;
    }
    let Some(items) = dns.get("proxy-server-nameserver") else {
        return;
    };
    let mut resolvers = Vec::new();
    for item in items
        .as_sequence()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(items))
    {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| proxy_resolver(s)) {
            if !resolvers.contains(&s) {
                resolvers.push(s);
            }
            if resolvers.len() == 8 {
                break;
            }
        }
    }
    if !resolvers.is_empty() {
        let ipv6 = dns.get("ipv6").and_then(|v| v.as_bool()).unwrap_or(true);
        out.insert(
            "dns".into(),
            json!({
                "enable":true, "ipv6":ipv6, "enhanced-mode":"redir-host",
                "default-nameserver":["system"], "nameserver":["system"],
                "proxy-server-nameserver":resolvers
            }),
        );
    }
}

// The client owns listeners, local DNS policy and controller credentials.
fn import_providers(section: &str, items: &mut Value) -> Result<()> {
    let providers = items
        .as_object_mut()
        .with_context(|| format!("{section} 必须为映射"))?;
    for (i, p) in providers.values_mut().enumerate() {
        let number = i + 1;
        let fields = p
            .as_object_mut()
            .with_context(|| format!("{section} 第 {number} 项格式错误"))?;
        // Never pass an imported file path to Mihomo. HTTP rule cache names are generated
        // from the URL by the core, and inline data stays in the encrypted profile.
        fields.retain(|k, _| !k.eq_ignore_ascii_case("path"));
        match fields.get("type").and_then(Value::as_str) {
            Some("inline") => {
                ensure!(
                    fields.get("payload").is_some_and(Value::is_array),
                    "{section} 第 {number} 项缺少 payload 列表"
                );
            }
            Some("http") if section == "rule-providers" => {
                let url = fields
                    .get("url")
                    .and_then(Value::as_str)
                    .and_then(|s| Url::parse(s).ok());
                ensure!(
                    url.as_ref().is_some_and(secure_url),
                    "第 {number} 个远程规则集需要有效 HTTPS 地址"
                );
                let limit = fields
                    .get("size-limit")
                    .and_then(Value::as_u64)
                    .filter(|n| *n > 0)
                    .unwrap_or(u64::MAX);
                fields.insert("size-limit".into(), json!(limit.min(32 * 1024 * 1024)));
            }
            Some("http") => bail!(
                "第 {number} 个节点集合是远程提供者。请使用含完整节点的 Clash 订阅或内联 payload"
            ),
            Some("file") => bail!("{section} 第 {number} 项引用本机文件，请将内容内联到配置中"),
            _ => bail!("{section} 第 {number} 项类型无效"),
        }
        check(p, 0)?;
    }
    Ok(())
}

fn validate_rules(rules: &Value, providers: &Value, scope: &str) -> Result<()> {
    for (i, rule) in rules
        .as_array()
        .with_context(|| format!("{scope}必须为列表"))?
        .iter()
        .enumerate()
    {
        let n = i + 1;
        let line = rule
            .as_str()
            .with_context(|| format!("{scope}第 {n} 条应为文本"))?;
        let mut fields = line.split(',').map(str::trim);
        let kind = fields.next().unwrap_or_default();
        ensure!(
            !kind.eq_ignore_ascii_case("SCRIPT"),
            "{scope}第 {n} 条是 SCRIPT，当前核心不支持，请改用 Clash Meta 规则订阅"
        );
        if kind.eq_ignore_ascii_case("RULE-SET") {
            let id = fields.next().unwrap_or_default();
            ensure!(
                providers.get(id).is_some(),
                "{scope}第 {n} 条 RULE-SET 缺少对应的 rule-providers 定义，请使用完整配置"
            );
        }
    }
    Ok(())
}

pub fn normalize(raw: &str) -> Result<Value> {
    ensure!(raw.len() <= MAX, "配置超过 8 MiB");
    let raw = raw.trim_start_matches('\u{feff}').trim_end();
    ensure!(!raw.is_empty(), "配置内容为空");
    if raw
        .lines()
        .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .is_some_and(|l| {
            l.trim()
                .split_once("://")
                .is_some_and(|(s, _)| s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'+'))
        })
    {
        bail!("收到的是链接列表，请使用服务商提供的 Clash 或 Clash Meta 格式订阅");
    }
    let mut doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(raw).map_err(|e| {
        if let Some(pos) = e.location() {
            anyhow!(
                "YAML 解析失败（第 {} 行，第 {} 列），请检查缩进、引号或重复字段",
                pos.line(),
                pos.column()
            )
        } else {
            anyhow!("配置解析失败，请提供完整 Clash YAML 文件")
        }
    })?;
    doc.apply_merge()
        .map_err(|_| anyhow!("YAML 合并失败，请检查锚点和 << 引用"))?;
    let obj = doc
        .as_mapping_mut()
        .context("未识别为 Clash 配置，请确认订阅返回 YAML 而非错误信息")?;
    if obj
        .get("script")
        .is_some_and(|x| !x.is_null() && x.as_mapping().is_none_or(|m| !m.is_empty()))
    {
        bail!("当前核心不支持 script 脚本，请使用规则模式的 Clash Meta 配置");
    }
    let mut out = Map::new();
    import_network(obj, &mut out);
    for k in [
        "proxies",
        "proxy-groups",
        "rules",
        "sub-rules",
        "rule-providers",
        "proxy-providers",
    ] {
        let Some(item) = obj.remove(k).filter(|v| !v.is_null()) else {
            continue;
        };
        let mut v = serde_json::to_value(item).with_context(|| format!("{k} 格式不正确"))?;
        match k {
            "proxy-providers" | "rule-providers" => import_providers(k, &mut v)?,
            "sub-rules" => ensure!(v.is_object(), "sub-rules 必须为映射"),
            _ => {
                ensure!(v.is_array(), "字段 {k} 必须为列表");
                check(&v, 0)?;
            }
        }
        out.insert(k.to_owned(), v);
    }
    let mut v = Value::Object(out);
    let mut names = Vec::new();
    for (i, p) in v["proxies"].as_array().into_iter().flatten().enumerate() {
        let n = p["name"].as_str().unwrap_or("");
        ensure!(
            !n.trim().is_empty() && p["type"].is_string(),
            "第 {} 个节点名称或类型无效",
            i + 1
        );
        names.push(n.to_owned());
    }
    let providers = v["proxy-providers"]
        .as_object()
        .map(|o| o.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let group = v["proxy-groups"].as_array().and_then(|a| a.first());
    let default = if let Some(g) = group {
        g["name"].as_str().context("策略组缺少名称")?.to_owned()
    } else if !names.is_empty() || !providers.is_empty() {
        let mut alias = String::from("light-rocket");
        while names.contains(&alias) {
            alias.push('+');
        }
        let mut group = json!({"name":alias,"type":"select","proxies":names});
        if !providers.is_empty() {
            group["use"] = json!(providers);
        }
        v["proxy-groups"] = json!([group]);
        alias
    } else {
        ensure!(
            v["rules"].as_array().is_some_and(|a| !a.is_empty()),
            "未找到可用节点、策略组或规则，请检查订阅格式和有效期"
        );
        "DIRECT".to_owned()
    };
    if v["rules"].as_array().is_none_or(Vec::is_empty) {
        v["rules"] = json!([format!("MATCH,{default}")]);
    }
    validate_rules(&v["rules"], &v["rule-providers"], "规则")?;
    if let Some(sub) = v["sub-rules"].as_object() {
        for rules in sub.values() {
            validate_rules(rules, &v["rule-providers"], "子规则")?;
        }
    }
    Ok(v)
}

pub fn node_count(config: &Value) -> usize {
    let direct = config["proxies"].as_array().map_or(0, Vec::len);
    direct
        + config["proxy-providers"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .map(|p| p["payload"].as_array().map_or(0, Vec::len))
            .sum::<usize>()
}

pub fn runtime(
    mut data: Value,
    port: u16,
    ctl: u16,
    token: &str,
    mode: &str,
    tun: bool,
) -> Result<Vec<u8>> {
    ensure!(
        port >= 1024 && port != ctl,
        "端口需为 1024 到 65535，且不能与控制端口重复"
    );
    ensure!(matches!(mode, "rule" | "global" | "direct"), "模式无效");
    let mut fixed = json!({"mixed-port":port,"bind-address":"127.0.0.1","allow-lan":false,
      "external-controller":format!("127.0.0.1:{ctl}"),"secret":token,"mode":mode,
      "geodata-mode":true,"geo-auto-update":false,"log-level":"warning","ipv6":true,"tun":{"enable":false},"profile":{"store-selected":false}});
    if tun {
        fixed["tun"] = json!({"enable":true,"device":"RillTun","stack":"gvisor","mtu":1500,"auto-route":true,
          "auto-detect-interface":true,"strict-route":false,"dns-mode":"disabled","dns-hijack":[]});
        // Keep the existing Windows resolvers. Recover domains for routing where possible.
        fixed["sniffer"] = json!({"enable":true,"override-destination":false,
            "sniff":{"HTTP":{"ports":[80,8080]},"TLS":{"ports":[443,8443]},"QUIC":{"ports":[443]}}});
    }
    data.as_object_mut()
        .context("无效配置")?
        .extend(fixed.as_object().unwrap().clone());
    Ok(serde_json::to_vec_pretty(&data)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn node_dns_is_restricted_and_preserves_query_and_connection_options() -> Result<()> {
        let raw = r#"
dns:
  enable: true
  listen: 0.0.0.0:53
  ipv6: false
  nameserver: ['http://localhost/']
  enhanced-mode: fake-ip
  nameserver-policy: {'+.test': '8.8.8.8'}
  proxy-server-nameserver:
    - 'https://1.1.1.1:8443/dns-query/test?tag=mock-private'
    - 'https://1.1.1.1:8443/dns-query/test?tag=mock-private'
    - 'https://resolver.example.org/dns-query'
    - 'http://127.0.0.1:80'
    - 'https://user:secret@resolver.example.org'
    - 'https://resolver.example.org/dns-query#skip-cert-verify=true'
    - 'https://[::ffff:127.0.0.1]/dns-query'
    - 'https://169.254.169.254/'
    - 'https://localhost/'
    - 'https://10.1.0.1/'
    - 'file:///other'
  fallback: ['8.8.8.8']
tcp-concurrent: true
unified-delay: true
tun: {enable: true}
rules: ['MATCH,DIRECT']
"#;
        let config = normalize(raw)?;
        let result: Value =
            serde_json::from_slice(&runtime(config, 7890, 9999, "local", "rule", false)?)?;
        assert_eq!(
            result["dns"],
            json!({
                "enable":true, "ipv6":false, "enhanced-mode":"redir-host",
                "nameserver":["system"], "default-nameserver":["system"],
                "proxy-server-nameserver":["https://1.1.1.1:8443/dns-query/test?tag=mock-private","https://resolver.example.org/dns-query"]
            })
        );
        assert_eq!(result["tcp-concurrent"], true);
        assert_eq!(result["unified-delay"], true);
        assert_eq!(result["tun"]["enable"], false);
        Ok(())
    }
    #[test]
    fn ordinary_profiles_keep_system_resolution() -> Result<()> {
        for dns in [
            "{}",
            "{enable: false, proxy-server-nameserver: ['https://1.1.1.1/dns-query']}",
            "{enable: true, proxy-server-nameserver: ['https://127.0.0.1/dns-query']}",
            "{enable: true, nameserver: [1.1.1.1]}",
        ] {
            let v = normalize(&format!(
                "dns: {dns}\ntcp-concurrent: 'yes'\nunified-delay: false\n{BASE}"
            ))?;
            assert!(v.get("dns").is_none());
            assert!(v.get("tcp-concurrent").is_none());
            assert_eq!(v["unified-delay"], false);
        }
        Ok(())
    }
    #[test]
    fn no_control_override() {
        let config=normalize("allow-lan: true\nexternal-controller: 0.0.0.0:1\nsecret: foo\ntun: { enable: true }\nrules: [\"MATCH,DIRECT\"]").unwrap();
        let out: Value =
            serde_json::from_slice(&runtime(config, 7890, 9999, "bar", "rule", false).unwrap())
                .unwrap();
        assert_eq!(out["allow-lan"], false);
        assert_eq!(out["secret"], "bar");
        assert_eq!(out["tun"]["enable"], false);
        assert_eq!(out["external-controller"], "127.0.0.1:9999");
    }
    #[test]
    fn automatic_group() {
        let v = normalize("proxies:\n - {name: Local, type: http, server: 127.0.0.1, port: 8888}")
            .unwrap();
        assert_eq!(v["proxy-groups"][0]["proxies"][0], "Local");
        assert_eq!(v["rules"][0], "MATCH,light-rocket");
    }
    #[test]
    fn untrusted_subscription_urls_are_rejected_locally() {
        for url in [
            "http://localhost/config",
            "file:///config",
            "https://user:pw@localhost/a",
        ] {
            assert!(download(url).is_err());
        }
    }
    #[test]
    fn rejects_unsupported() {
        for raw in [
            "foo",
            "{foo: 12}",
            "proxies: []\nrules: ['RULE-SET,gg,DIRECT']",
            "proxy-providers: {x: {type: file}}",
            "proxies: [",
        ] {
            assert!(normalize(raw).is_err());
        }
    }
    #[test]
    fn geo_rules_and_yaml_merges_keep_order() -> Result<()> {
        let v = normalize(concat!("\u{feff}", include_str!("../../examples/geo.yaml")))?;
        assert_eq!(v["proxy-groups"][0]["proxies"], json!(["DIRECT", "REJECT"]));
        assert_eq!(v["rules"].as_array().unwrap().len(), 6);
        assert_eq!(v["rules"][0], "RULE-SET,local-only,REJECT");
        assert_eq!(v["rules"][1], "GEOIP,LAN,DIRECT,no-resolve");
        assert_eq!(v["rules"][2], "GEOIP,CN,DIRECT,no-resolve");
        assert_eq!(v["rules"][3], "GEOSITE,cn,本机策略");
        assert_eq!(v["sub-rules"]["local-tcp"][0], "MATCH,本机策略");
        assert_eq!(
            v["rule-providers"]["local-only"]["payload"][0],
            "+.example.test"
        );
        Ok(())
    }
    #[test]
    fn remote_rules_have_no_user_selected_cache_paths() -> Result<()> {
        let raw="rule-providers:\n  remote: {type: http, behavior: domain, url: 'https://example.invalid/rules', path: '../../other', size-limit: 0}\nrules: ['RULE-SET,remote,DIRECT','MATCH,REJECT']";
        let v = normalize(raw)?;
        let provider = &v["rule-providers"]["remote"];
        assert!(provider.get("path").is_none());
        assert_eq!(provider["size-limit"], 32 * 1024 * 1024);
        for bad in ["http://", "file://", "https://demo:pw@"] {
            assert!(normalize(&raw.replace("https://", bad)).is_err());
        }
        assert!(normalize(&raw.replace("type: http", "type: file")).is_err());
        Ok(())
    }
    #[test]
    fn embedded_providers_do_not_fall_back_to_direct() -> Result<()> {
        let v=normalize("proxy-providers: {data: {type: inline, payload: [{name: local, type: http, server: 127.0.0.1, port: 18888}]}}")?;
        assert_eq!(node_count(&v), 1);
        assert_eq!(v["proxy-groups"][0]["use"], json!(["data"]));
        assert_eq!(v["rules"][0], "MATCH,light-rocket");
        Ok(())
    }
    #[test]
    fn private_inputs_stay_out_of_import_errors() {
        for (input, expected) in [
            (
                "rules: ['MATCH,DIRECT','SCRIPT,demo-secret,DIRECT']",
                "第 2 条",
            ),
            ("rules: ['RULE-SET,demo-secret,REJECT']", "rule-providers"),
            ("proxies: [demo-secret\n", "列"),
            ("proxies: []\nrules: []", "未找到"),
            ("ss://demo-secret", "链接列表"),
        ] {
            let err = normalize(input).unwrap_err().to_string();
            assert!(err.contains(expected), "{err}");
            assert!(!err.contains("demo-secret"));
        }
        assert!(decode_body(b"<html>demo-secret".to_vec())
            .unwrap_err()
            .to_string()
            .contains("网页"));
        for status in [302, 403, 404, 429, 502] {
            assert!(check_status(status)
                .unwrap_err()
                .to_string()
                .contains(&status.to_string()));
        }
    }
    #[test]
    fn subscription_transport_handles_compression_and_encoded_yaml() -> Result<()> {
        use std::io::Write;
        let text = include_str!("../../examples/geo.yaml");
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(general_purpose::STANDARD.encode(text).as_bytes())?;
        assert_eq!(
            normalize(&decode_body(encoder.finish()?)?)?,
            normalize(text)?
        );
        assert!(read_limited(std::io::repeat(0)).is_err());
        Ok(())
    }
    #[test]
    fn invalid_port_and_mode() {
        assert!(runtime(json!({}), 12, 15, "", "direct", false).is_err());
        assert!(runtime(json!({}), 7890, 7890, "", "direct", false).is_err());
        assert!(runtime(json!({}), 7890, 7891, "", "other", false).is_err());
    }
    #[test]
    fn tun_runtime_overrides_imported_tun_and_keeps_safe_routes() -> Result<()> {
        let config = normalize("tun: {enable: false, stack: system}\nrules: ['MATCH,DIRECT']")?;
        let out: Value =
            serde_json::from_slice(&runtime(config, 7890, 9999, "bar", "rule", true)?)?;
        assert_eq!(out["tun"]["enable"], true);
        assert_eq!(out["tun"]["stack"], "gvisor");
        assert_eq!(out["tun"]["auto-route"], true);
        assert_eq!(out["tun"]["auto-detect-interface"], true);
        assert_eq!(out["tun"]["device"], "RillTun");
        assert_eq!(out["tun"]["strict-route"], false);
        assert_eq!(out["tun"]["dns-hijack"], json!([]));
        assert_eq!(out["sniffer"]["override-destination"], false);
        assert_eq!(out["tun"]["dns-mode"], "disabled");
        Ok(())
    }
}
