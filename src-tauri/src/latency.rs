//! Latency checks are made by the authenticated, local Mihomo instance.
//! Neither the destination URL nor the controller address comes from a profile.
use anyhow::{ensure, Context, Result};
use reqwest::{
    blocking::{Client, RequestBuilder},
    StatusCode,
};
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use url::Url;

pub static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);

fn segment(s: &str) -> bool {
    !matches!(s, "" | "." | "..") && s.len() <= 1024 && !s.chars().any(char::is_control)
}

fn endpoint(base: &str, node: &str, provider: Option<&str>) -> Result<Url> {
    ensure!(segment(node), "无效的节点名称");
    let mut url = Url::parse(base)?;
    let mut path = url
        .path_segments_mut()
        .map_err(|_| anyhow::anyhow!("核心地址无效"))?;
    if let Some(p) = provider {
        ensure!(segment(p), "无效的节点集合名称");
        path.extend(["providers", "proxies", p, node, "healthcheck"]);
    } else {
        path.extend(["proxies", node, "delay"]);
    }
    drop(path);
    Ok(url)
}

pub fn request(client: &Client, base: &str, token: &str, args: &Value) -> Result<RequestBuilder> {
    let dest = match args["target"].as_str() {
        Some("gstatic") => "https://www.gstatic.com/generate_204",
        Some("cloudflare") => "https://cp.cloudflare.com/generate_204",
        Some("cloudflareHttp") => "http://cp.cloudflare.com/generate_204",
        _ => anyhow::bail!("未知的延迟测试目标"),
    };
    let ms = args["timeout"].as_u64().context("请选择超时时间")?;
    ensure!(matches!(ms, 3000 | 5000 | 10000), "超时时间无效");
    build(client, base, token, args, dest, ms)
}

pub(super) fn build(
    client: &Client,
    base: &str,
    token: &str,
    args: &Value,
    dest: &str,
    ms: u64,
) -> Result<RequestBuilder> {
    let node = args["name"].as_str().context("请选择待测节点")?;
    let url = endpoint(base, node, args["provider"].as_str())?;
    Ok(client
        .get(url)
        .bearer_auth(token)
        .query(&[("url", dest), ("timeout", &ms.to_string())])
        .timeout(Duration::from_millis(ms + 1500)))
}

// Do not return raw request errors. They may include private node names.
pub fn measure(req: RequestBuilder) -> Result<Value> {
    let result = match req.send() {
        Err(e) if e.is_timeout() => {
            anyhow::bail!("本地核心未及时返回结果，已停止测速。请刷新列表或重新启动核心。")
        }
        Err(_) => anyhow::bail!("无法连接本地核心，已停止测速"),
        Ok(res) => match res.status() {
            StatusCode::GATEWAY_TIMEOUT | StatusCode::REQUEST_TIMEOUT => {
                json!({"status":"timeout"})
            }
            StatusCode::SERVICE_UNAVAILABLE => json!({"status":"failed"}),
            StatusCode::NOT_FOUND => json!({"status":"missing"}),
            StatusCode::OK => {
                let data = res.json::<Value>().context("核心返回的延迟数据无效")?;
                match data["delay"].as_u64() {
                    Some(ms @ 1..=65535) => json!({"status":"ok","delay":ms}),
                    _ => json!({"status":"failed"}),
                }
            }
            _ => anyhow::bail!("本地核心拒绝了测速请求，请刷新节点列表"),
        },
    };
    Ok(result)
}

pub fn needs_providers(proxies: &Value) -> bool {
    proxies
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .any(|g| {
            g["all"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|name| proxies.get(name).is_none())
        })
}

pub fn groups(proxies: &Value, providers: &Value, group_order: &[String]) -> Result<Vec<Value>> {
    let nodes = proxies.as_object().context("代理数据无效")?;
    // Only use real providers. Mihomo also exposes synthetic 'Compatible'
    // providers which repeat normal nodes and selector groups.
    let mut extra = HashMap::new();
    for (name, provider) in providers.as_object().into_iter().flatten() {
        if provider["vehicleType"] == "Compatible" {
            continue;
        }
        for p in provider["proxies"].as_array().into_iter().flatten() {
            if let Some(key) = p["name"].as_str() {
                extra
                    .entry(key)
                    .and_modify(|v| *v = None)
                    .or_insert(Some((name.as_str(), p)));
            }
        }
    }
    let mut items = Vec::new();
    for (name, p) in nodes {
        if let Some(all) = p["all"].as_array() {
            let options = all
                .iter()
                .filter_map(Value::as_str)
                .map(|n| {
                    let (provider, proxy) = if let Some(node) = nodes.get(n) {
                        (None, node)
                    } else if let Some(Some((provider, node))) = extra.get(n) {
                        (Some(*provider), *node)
                    } else {
                        (None, &Value::Null)
                    };
                    let latest = proxy["history"]
                        .as_array()
                        .and_then(|history| history.last());
                    let kind = proxy["type"].as_str().unwrap_or("Unknown");
                    let testable = segment(n)
                        && provider.is_none_or(segment)
                        && !proxy["all"].is_array()
                        && !matches!(
                            kind,
                            "Unknown"
                                | "Direct"
                                | "Reject"
                                | "RejectDrop"
                                | "Pass"
                                | "Compatible"
                                | "Dns"
                        )
                        && !matches!(
                            n,
                            "DIRECT"
                                | "REJECT"
                                | "REJECT-DROP"
                                | "COMPATIBLE"
                                | "PASS"
                                | "PASS-RULE"
                        );
                    json!({"name":n,"kind":kind,"provider":provider,"testable":testable,
                    "delay":latest.and_then(|h|h["delay"].as_u64()),
                    "measured":latest.and_then(|h|h["time"].as_str())})
                })
                .collect::<Vec<_>>();
            items.push(json!({"name":name,"now":p["now"],"kind":p["type"],"nodes":options}));
        }
    }
    // Preserve the order of options inside each group. Keep any core-only groups
    // (e.g. GLOBAL) available after the configured ones for the active view.
    let order: HashMap<&str, usize> = group_order
        .iter()
        .enumerate()
        .map(|(i, name)| (name.as_str(), i))
        .collect();
    items.sort_by_key(|g| {
        g["name"]
            .as_str()
            .and_then(|n| order.get(n))
            .copied()
            .unwrap_or(usize::MAX)
    });
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_names_and_fixed_destinations() {
        let url = endpoint("http://127.0.0.1:9999", "测试 1/a?b+#", Some("a/b")).unwrap();
        assert_eq!(
            url.path(),
            "/providers/proxies/a%2Fb/%E6%B5%8B%E8%AF%95%201%2Fa%3Fb+%23/healthcheck"
        );
        for invalid in ["", ".", "..", "\n"] {
            assert!(endpoint("http://localhost", invalid, None).is_err());
        }
        let client = Client::builder().no_proxy().build().unwrap();
        let mut input = json!({"name":"fixture","timeout":3000,"target":"gstatic"});
        let make = |a: &Value| request(&client, "http://127.0.0.1:9999", "local", a);
        let req = make(&input).unwrap().build().unwrap();
        assert_eq!(req.url().path(), "/proxies/fixture/delay");
        assert!(req
            .url()
            .query_pairs()
            .any(|(k, v)| k == "url" && v == "https://www.gstatic.com/generate_204"));
        assert_eq!(req.timeout(), Some(&Duration::from_millis(4500)));
        input["target"] = json!("http://example.invalid/");
        assert!(make(&input).is_err());
        input["target"] = json!("cloudflare");
        input["timeout"] = json!(5000);
        let req = make(&input).unwrap().build().unwrap();
        assert!(req
            .url()
            .query_pairs()
            .any(|(k, v)| k == "url" && v == "https://cp.cloudflare.com/generate_204"));
        input["target"] = json!("cloudflareHttp");
        let req = make(&input).unwrap().build().unwrap();
        assert!(req
            .url()
            .query_pairs()
            .any(|(k, v)| k == "url" && v == "http://cp.cloudflare.com/generate_204"));
        input["timeout"] = json!(300000);
        assert!(make(&input).is_err());
    }

    #[test]
    fn history_distinguishes_unknown_from_failure_and_skips_groups() {
        let p = json!({"g":{"type":"Selector","all":["DIRECT","REJECT","region","pending","bad","good","external"]},
            "region":{"type":"URLTest","all":["good"]},"DIRECT":{"type":"Direct"},"REJECT":{"type":"Reject"},
            "pending":{"type":"Http","history":[]}, "bad":{"type":"Http","history":[{"delay":90},{"delay":0}]},
            "good":{"type":"Http","history":[{"delay":123,"time":"recent"}]}});
        let extras =
            json!({"src":{"vehicleType":"Inline","proxies":[{"type":"Http","name":"external"}]}});
        assert!(needs_providers(&p));
        let result = groups(&p, &extras, &[]).unwrap();
        let g = &result.iter().find(|g| g["name"] == "g").unwrap()["nodes"];
        for i in 0..3 {
            assert_eq!(g[i]["testable"], false);
        }
        assert!(g[3]["delay"].is_null());
        assert_eq!(g[4]["delay"], 0);
        assert_eq!(g[5]["delay"], 123);
        assert_eq!(g[5]["measured"], "recent");
        assert_eq!(g[6]["provider"], "src");
        assert_eq!(g[6]["testable"], true);
    }
}
