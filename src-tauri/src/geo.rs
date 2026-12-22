use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};

fn uses_geo(value: &Value) -> bool {
    match value {
        Value::String(s) => {
            let s = s.to_ascii_uppercase();
            s.contains("GEOIP") || s.contains("GEOSITE")
        }
        Value::Array(a) => a.iter().any(uses_geo),
        Value::Object(m) => m.values().any(uses_geo),
        _ => false,
    }
}

// Mihomo looks for both files under its -d directory. Only stage pinned copies
// there, so importing a profile never needs a network fetch for these rules.
pub fn provision(exe: &Path, dir: &Path, config: &Value) -> Result<()> {
    if !uses_geo(&config["rules"])
        && !uses_geo(&config["sub-rules"])
        && !config["rule-providers"]
            .as_object()
            .is_some_and(|p| !p.is_empty())
    {
        return Ok(());
    }
    let resources = exe.parent().context("缺少核心资源目录")?;
    let manifest: Vec<Value> = serde_json::from_str(include_str!("../resources/geo-source.json"))?;
    for asset in manifest {
        let name = asset["name"].as_str().context("地理数据库清单无效")?;
        ensure!(
            matches!(name, "geoip.dat" | "geosite.dat"),
            "地理数据库文件名无效"
        );
        let path = dir.join(name);
        let data = fs::read(resources.join(name))
            .with_context(|| format!("缺少 {name}，请重新解压包含 resources 的完整程序包"))?;
        ensure!(
            format!("{:x}", Sha256::digest(&data)) == asset["sha256"],
            "{name} 文件校验失败，请重新解压完整程序包"
        );
        if fs::read(&path).is_ok_and(|existing| existing == data) {
            continue;
        }
        let tmp = dir.join(format!("geo-{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::File::create_new(&tmp).context("无法创建地理数据库缓存")?;
        let result = file.write_all(&data);
        drop(file);
        if let Err(error) = result.and_then(|_| fs::rename(&tmp, &path)) {
            let _ = fs::remove_file(&tmp);
            if !fs::read(&path).is_ok_and(|existing| existing == data) {
                return Err(error).context("地理数据库缓存写入失败，请检查应用数据目录");
            }
        }
    }
    Ok(())
}
