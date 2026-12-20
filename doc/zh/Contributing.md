# 贡献指南

## 介绍

欢迎阅读 CrossPaste 的贡献指南。我们感谢您的参与，并希望您的贡献能帮助我们改进项目。

## 入门

1. 安装 Rust `1.89+`（推荐使用 [rustup](https://rustup.rs/)）。
2. 参考根目录 [README](../../README.zh-CN.md#-开发起步) 以及对应平台的开发文档配置环境：
   - macOS：[apps/macos/README.md](../../apps/macos/README.md)
   - Windows：[apps/windows/README.md](../../apps/windows/README.md)
   - Linux：[apps/linux/README.md](../../apps/linux/README.md)
3. 阅读 [docs/REWRITE.md](../../docs/REWRITE.md) 与 [docs/LICENSING.md](../../docs/LICENSING.md)，了解协议兼容性、UI 1:1 对齐和许可证约束。

## 如何贡献

我们欢迎各种形式的贡献，包括但不限于：

- 报告错误
- 提交功能请求
- 提交代码改进
- 更新文档与翻译

贡献步骤：

1. Fork 仓库
2. 基于 `main` 创建独立分支（`git checkout -b feat/my-change`）
3. 参照[提交信息 Emoji 规范](CommitMessage.md)提交更改
4. 推送到您的分支（`git push origin feat/my-change`）
5. 打开一个 Pull Request

## 报告问题

如果您发现了一个错误，请提交一个[问题报告](https://github.com/CrossPaste/crosspaste-desktop/issues/new?template=bug.yml)。在提交之前，请确认该问题尚未被报告，并附上操作系统、CrossPaste 版本以及复现步骤。

## 拉取请求指南

为确保代码质量，请在提交 PR 前完成以下检查：

- Rust 格式化、静态检查与单元测试：
  ```bash
  cargo fmt --all -- --check
  cargo clippy --all-targets -- -D warnings
  cargo test
  ```
- 修改 `apps/linux` 时，同时验证 GTK 壳层（`cargo clippy -p crosspaste-linux --all-targets` 和 `python3 apps/linux/scripts/check-deps.py`）。
- 修改 `apps/macos` 或 `apps/windows` 时，请在对应平台本地构建并运行测试（`apps/macos/scripts/build.sh` / `swift test`，或 `apps/windows/scripts/build.ps1` / `dotnet test`）。
- 提供充分的单元测试覆盖，涉及协议格式时保持 golden fixtures 通过。
- 在拉取请求描述中详细说明您的更改。
- 使用项目的 [commit message 风格](CommitMessage.md)。

## 联系信息

如果您有任何问题或需要进一步的帮助，请联系我们：

- 邮件：support@crosspaste.com
- GitHub Issues：[问题链接](https://github.com/CrossPaste/crosspaste-desktop/issues)
