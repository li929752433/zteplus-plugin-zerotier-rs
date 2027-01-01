# zerotier-rs 第三方开源许可与来源说明

> 标志说明：本插件（名称 **zerotier-rs**，ID zerotier-rs）由 AI（人工智能）编写，介绍页中的 ssets/ai-badge.svg 即「由 AI 编写」标志。


## 1. 插件纯 Rust 控制器（本仓库自研实现）
- 位置：本仓库 `src/`（Rust）与 `web/`（内嵌 HTML/CSS/JS）。
- 许可证：MIT（见仓库 `LICENSE`）。
- 不使用任何 Go 代码或 Go 运行时；Rust 依赖：`serde`、`serde_json`、`libc`、`lzma-rs`（纯 Rust xz 解压）。

## 2. 参考实现与网络钩子脚本
- 网络钩子脚本（`scripts/net_up.sh`、`net_down.sh`、`policy_sync.sh`、`br0_fwd.sh` 等）与配置字段约定参考自社区插件 [PLACirno/zteplus-plugin-zerotier](https://github.com/PLACirno/zteplus-plugin-zerotier)（MIT License），由 Rust 控制器原生调用与驱动。

## 3. ZeroTier One 静态内核
- 上游官方发行：https://download.zerotier.com/RELEASES/1.4.6/dist/static-binaries/zerotier-one.aarch64.gz
- 版本：ZeroTier One v1.4.6（官方未修改静态 aarch64 ELF，`DT_NEEDED=0`）。
- SHA-256（固定校验）：`c2078466e22b81f40244cab49f59f3bcff3f2096fca9d5882e14fe0f15cbde45`（也记录于 `tools/zerotier-one.sha256`）。
- 版权：ZeroTier, Inc.，适用 ZeroTier BSL 1.1（Change Date 2026-01-01 后转为 Apache-2.0；亦可在 https://github.com/zerotier/ZeroTierOne 获取对应源码）。

## 4. ZTEPlus rpkg 官方打包工具
- 上游仓库：https://github.com/MiohalationM/zteplus
- 仅用于 CI 中的 `rpkg lint` / `rpkg pack` / `rpkg verify` 打包与校验。
