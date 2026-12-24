# 发布 Windows x64 更新

## 准备签名密钥

客户端信任 `src-tauri/tauri.conf.json` 中的公钥。每个版本都要使用与其配对的同一把签名私钥。脚本优先读取 `TAURI_SIGNING_PRIVATE_KEY`，也支持在原构建机上用当前 Windows 账户解密 `~/.tauri/light-rocket.key.dpapi`。如果使用有密码的 Tauri 私钥，同时提供 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。

**首次发布前，请在受信任的密码管理器中备份原始私钥。** 仅复制 DPAPI 文件到新电脑无法解密。请在原账户中用 PowerShell 将密钥导入受信任的保管工具，避免打印密钥或把它写入项目、日志或发布附件。更换公钥后，使用旧公钥的客户端无法直接验证新包。

## 生成和验证

1. 将 `package.json`、`src-tauri/Cargo.toml` 和 `src-tauri/tauri.conf.json` 的版本设为相同的 `X.Y.Z`，更新 `RELEASE_NOTES.md`。客户端按纯文本显示这些内容。
2. 在 Windows x64 上使用 PowerShell 7、pnpm 和 Rust。首次构建可运行 `pwsh -File scripts/build.ps1 -SkipBundle` 安装依赖、准备资源并测试。如需更新 Rust 锁文件，先运行 `cargo check --manifest-path src-tauri/Cargo.toml`。
3. 在项目根目录运行 `pnpm run release`。脚本校验内置资源，使用 Tauri 生成 NSIS 安装程序和版本签名，再用本地回环地址让更新插件读取清单、下载并验签。测试还会核对错误版本和损坏的安装包会被拒绝。该命令不会安装或上传文件。
4. 发布前在隔离的 Windows 测试机上检查安装、自动重启、代理恢复及 TUN 授权。普通的 `pnpm run package` 仍可用于本机测试，请从下面的已验证目录取发布文件。

## 上传到 GitHub Releases

在 `moyu-king/light-rocket` 创建标签为 `vX.Y.Z` 的发行草稿。将 `src-tauri/target/releases/vX.Y.Z/` 内四个文件原名上传。

| 文件 | 用途 |
| --- | --- |
| `light-rocket_X.Y.Z_x64-setup.exe` | 安装包 |
| `light-rocket_X.Y.Z_x64-setup.exe.sig` | Tauri 更新签名 |
| `light-rocket_X.Y.Z_x64-setup.exe.sha256` | 手动下载校验 |
| `latest.json` | 更新清单，包含版本、说明、签名及固定版本的安装包地址 |

确认四个附件均可用后，再发布为最新稳定版。检查 [latest.json](https://github.com/moyu-king/light-rocket/releases/latest/download/latest.json) 是否可匿名读取，且版本和下载地址与本次发布一致。切勿用同一个标签覆盖已发布的安装包。若要修复它，请发布更高版本。
