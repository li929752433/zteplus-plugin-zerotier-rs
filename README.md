# zerotier-rs — 纯 Rust 重写的 ZeroTier 插件

<p align="left">
  <a href="https://github.com/li929752433/zteplus-plugin-zerotier-rs">
    <img src="assets/ai-badge.svg" alt="由 AI 编写 · Written by AI" height="28">
  </a>
  <img alt="Language: Rust" src="https://img.shields.io/badge/Language-Pure%20Rust-orange?style=flat-square">
  <img alt="Plugin ID" src="https://img.shields.io/badge/Plugin%20ID-zerotier--rs-blue?style=flat-square">
</p>

> 🤖 **AI 编写标志**：本项目代码（含 Rust 控制器、内嵌中文 Web 界面、构建脚本与 GitHub Actions 云编译流水线）均由 **AI（人工智能）编写**，并在真实中兴路由器 ZTEPlus 上完成了安装与运行测试。

`zerotier-rs` 是基于 [ZeroTier 官方静态内核](https://download.zerotier.com/RELEASES/1.4.6/dist/static-binaries/zerotier-one.aarch64.gz)（v1.4.6）与 **100% 纯 Rust 重写的控制器 + 内嵌 Web 界面**的 [ZTEPlus](https://github.com/MiohalationM/zteplus)（RPKG v1）异地组网插件。

## 为什么这样实现？

- 社区已有的 ZTEPlus ZeroTier 插件（`PLACirno/zteplus-plugin-zerotier`）控制器是 **Go** 编写的（约 2–4 MB 二进制、十几 MB 常驻内存）。
- `zerotier-rs` 将**控制端、配置管理、进程守护、网络同步、HTTP API 和中文管理页全部用 Rust 重写**（仓库无 `.go` 文件、不链接 C 库，musl 全静态）：
  - 控制器 `zerotier-ctl` 压缩后约 **284 KiB**，自身内存占用约 **728 KiB**；
  - 官方 `zerotier-one` 内核也以 `.xz` 形式存放在闪存（`bin/zerotier-one.xz`），运行时由纯 Rust 解压器（`lzma-rs`）释放到 tmpfs（`${RPKG_RUNTIME_DIR}/cache/zerotier-one`）执行——**规避 `/Plugin` 的 `noexec` 挂载限制，并大幅减小闪存占用**。
- ZeroTier 的 VL1/VL2 全网协议栈本身由 C++ 实现（官方未提供完整的纯 Rust 网络节点库），为了保证**能与 ZeroTier Central / 官方根节点真实互通**，网络内核使用官方未修改静态二进制并强制校验 SHA-256；其余插件逻辑全部为纯 Rust。

## 功能与原理

1. 控制器启动 → 解压内核到 tmpfs → 生成 `${RPKG_DATA_DIR}/zerotier-one/local.conf` → 拉起 `zerotier-one -p<port> <home>`（`PR_SET_PDEATHSIG` + 独立进程组，控制器退出内核必随之退出）。
2. 每 1.5 秒通过 `zerotier-cli` 模式（`argv[0]=zerotier-cli`，无需 symlink）读取 `info` / `listnetworks` / `listpeers`（带超时保护），按 `settings.json` 自动 `join` / `leave` 网络（20 秒冷却）。
3. 网络授权并下发配置产生 `zt*` 接口后，写 `net.env` 并调用 `scripts/net_up.sh`；接口消失或退出时调用 `net_down.sh` 清理。
4. 路由与安全边界：
   - 不修改全局 `/proc/sys/net/ipv4/ip_forward`（保留原厂 FFE 硬件加速）；
   - 仅操作 `zt*` 接口与 `ZTEPLUS_PLUG_ZEROTIER_{IN,FWD,NAT}` 专属链，不触碰 `zteclash` 或其它插件链；
   - 策略路由镜像表 `92` + `pref 41 iif br0 lookup 92`（仅在 `zt` 接口存在且策略开关开启时生效）；
   - `allowManaged` 默认 `true`，`allowGlobal` / `allowDefault` / `allowDNS` 默认 `false`（不接管默认出口与 DNS）；
   - 管理页仅监听 `127.0.0.1:${RPKG_ADMIN_PORT}`，通过 ZTEPlus 面板菜单「zerotier-rs」同源访问（无独立密码，由面板会话保护）。

## 安装与使用步骤

1. 下载 Release 中的 `zerotier-rs-arm64.rpkg`（或在面板通过仓库链接 `li929752433/zteplus-plugin-zerotier-rs` 查找），在面板 → 插件 → 本地导入后点击「启动」。
2. 左侧菜单打开 **zerotier-rs**，等待状态卡出现 **ZeroTier 地址**（首次生成身份约 10–30 秒，状态显示「在线」）。
3. 填入你在 [ZeroTier Central](https://my.zerotier.com/) 创建的 16 位 Network ID → 保存并应用。
4. 到 ZeroTier Central 的 Members 列表找到本机地址，勾选 **Authorize**。
5. 局域网互通（可选）：在 Central 的 Managed Routes 添加家里 LAN 网段（如 `192.168.21.0/24`），Via 指向本机 ZeroTier 地址，保持界面「外部 ZeroTier 设备访问局域网时做源地址伪装」开启（默认开）。

## 开源与许可

- 控制器代码：MIT（由 AI 编写）。
- 官方 ZeroTier One 内核：ZeroTier BSL 1.1 / Apache-2.0，版权 ZeroTier, Inc.（详见 `THIRD_PARTY_NOTICES.md`）。
