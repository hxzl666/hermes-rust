# Hermes Rust（hxzl666/hermes-rust）

Reformed Agent 的 Rust 分支：用一个静态 Rust 二进制运行 Hermes Agent 的
agent loop、工具、网关和 CLI/TUI，不需要 Python 或 Node.js 运行时。

本仓库是在上游 `yungSNAT/reformed-agent` 基础上维护的分支，重点是
Telegram 网关的长回复分段、重复工具调用熔断和发布二进制的实际部署验证。
上游功能面、parity 治理和文档结构保持不变。

## 当前版本

- 最新发布：**v0.25.7**（2026-12-25）
- 发布页：https://github.com/hxzl666/hermes-rust/releases/tag/v0.25.7
- 二进制名：`reformed`
- Rust 工具链：`rust-toolchain.toml` 固定为 1.99.1

最近几个版本包含的本分支改动（以 GitHub release 的 compare 为准）：

| 版本 | 改动 |
| --- | --- |
| v0.25.3 / v0.25.4 | 空转循环熔断：重复叙述（Jaccard ≥ 0.9）停轮、同一工具指纹连续 3 次停轮、仅意图表述（"let me check…"）不再算完成；孤儿 `tool_call` 先补 blocked tool-result 再熔断；中文叙述去重用 CJK 字 bigram 分词。操作侧：secret-filter 误杀修复（占位符/短值/关键词讨论放行）、覆盖未读文件拦截增加显式授权路径、`rm` 拒绝文案改为 do-not-retry 并给可逆的 trash 替代。 |
| v0.25.5 | Telegram 网关：流式回复按工具边界交错分段；三方 review 后加固分段投递。 |
| v0.25.6 | pending queue 假警告修复；重复 tool call 熔断修复。 |
| v0.25.7 | Telegram 网关：冻结分段时剥除流式光标。 |

测试证据（v0.25.4 时点）：目标测试 7/7；`hermes-agent` 全量 1492 passed / 80 failed
（与基线相同的 80 个失败，零新增）；`hermes-tools` 1592 / 16（与基线相同）。
v0.25.5–v0.25.7 的 release notes 只给了 compare 链接，未附独立测试报告。

## 发布产物

每个 release 附带 6 个包加 `SHA256SUMS`：

- Linux：`x86_64` / `aarch64` × gnu / musl
- macOS：`arm64`
- Windows：`x64`

命名如 `hermes-rust-v0.25.7-x86_64-unknown-linux-musl.tar.gz`。

gnu 构建需要 **GLIBC 2.38+**；老系统（如 glibc 2.35）用 **musl 静态包**，
没有 glibc 依赖。安装前先对 `SHA256SUMS` 校验下载文件。

## 安装

从本仓库的 release 下载对应平台的包，校验后解压，把 `reformed` 放到你选择的
`bin` 目录：

```bash
mkdir -p ~/.local/bin
tar -xzf hermes-rust-v<version>-x86_64-unknown-linux-musl.tar.gz
install -m755 reformed ~/.local/bin/reformed   # 包内若是目录，先进入该目录
reformed --version
```

然后初始化并跑网关：

```bash
reformed setup
reformed gateway run
```

部署顺序：先 push 到 GitHub，让 Actions 云构建并发布 release，再把 release
的产物下载下来部署，不要用本地构建的 artifact 直接上线。

也可以从源码构建：

```bash
cargo install --locked --path crates/hermes-cli --bin reformed --root "$HOME/.local"
```

也可以先克隆 checkout，在目录里用 cargo 构建：

```bash
git clone https://github.com/hxzl666/hermes-rust.git
cd hermes-rust
cargo build --locked --release -p hermes-cli --bin reformed
```

需要从本仓库 release 安装时，优先直接下载上面的发布包。注意上游
`scripts/install.sh` / `install.ps1` 指向 `yungSNAT/reformed-agent` 的
release，不是本仓库的发布源。

## 使用

```bash
reformed setup                 # 向导式初始化
reformed                       # 交互会话
reformed chat --query "总结这个仓库"
reformed gateway run           # 前台网关（Telegram 等平台）
reformed doctor --deep --snapshot --bundle
```

交互模式默认同一 `HERMES_HOME` 单实例；确需并行开了多个 TUI 时：

```bash
HERMES_ALLOW_PARALLEL_INTERACTIVE=1 reformed
```

从 Hermes Agent 迁入：

```bash
reformed migrate               # 只列清单，不写入
reformed migrate --apply       # 实际迁移（不搬 auth.json，需重新登录各 provider）
```

## 本分支与上游的关系

- 上游：`yungSNAT/reformed-agent`（Reformed Agent 主线）
- 再上游：`NousResearch/hermes-agent`（Python 版 Hermes Agent）
- 本仓库：`hxzl666/hermes-rust`，在上游基础上维护本分支的发布与网关修复

功能、parity 覆盖率和与上游的差异对比，见 `docs/parity/` 与上游仓的
`docs/parity/PARITY_DASHBOARD.md`；本 README 只记录本分支的版本与部署状态。

上游的完整说明（安装方式全集、Footprint 基准、`Against Hermes Agent` /
`Against OpenClaw` 对比表、Runtime features、Security 等）仍在上游仓库：
https://github.com/yungSNAT/reformed-agent

本仓库内的深入文档：

- `README_QUICKSTART.md`：快速上手
- `website/docs/`：用户指南（继承自上游，部分页面与本分支构建选项有出入）
- `docs/`：parity、demo、安全、本地后端等主题文档
- `CONTRIBUTING.md`、`AGENTS.md`：开发约定

## 工作区结构

`crates/` 下共 29 个 crate：

- 核心运行时：`hermes-agent`、`hermes-tools`、`hermes-config`、`hermes-mcp`、
  `hermes-skills`、`hermes-telemetry`
- CLI / 网关：`hermes-cli`（产物 `reformed`）、`hermes-gateway`、`hermes-http`
- 桌面与终端：`reformed-desktop`、`ui-tui/`
- 治理与同步：`hermes-parity-tools`、`hermes-upstream-sync`、
  `hermes-protocol-parity-tests`、`hermes-source-parity-tests`

完整列表以 `crates/` 目录为准。

## 开发

仓库本地 CI 是开发和发布信心的权威门禁：

```bash
CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-target} cargo run --locked -q -p hermes-parity-tools -- run-repo-ci
```

Rust 工具链由 `rust-toolchain.toml` 固定（channel 1.99.1，含 rustfmt、clippy）。
Parity 治理测试用 pytest 9.2.0；Python 路径非默认时设 `PARITY_PYTHON`。

## 许可

上游 Reformed Agent 以 MIT 发布；本仓库没有单独的 `LICENSE` / `NOTICE`
文件，沿用上游代码的许可状态。署名与来源说明见 `UPSTREAM_ATTRIBUTION.md`。
