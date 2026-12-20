# 项目路线图

以下是我们当前的项目路线图，按“当前已支持”与“后续规划”两类组织：

```mermaid
graph LR
    B["当前已支持 (v3.0)"] --> U["后续规划"]

    B -.- B1["OCR (v1.2.3 起)"]
    B -.- B2["MCP 服务 (v1.2.8 起)"]
    B -.- B3["命令行模式 (v2.2 起)"]
    B -.- B4["插件系统 (v2.3 起)"]
    B -.- B5["原生 Rust 桌面端重写 (v3.0)"]

    U -.- U1["云剪贴板与浏览器扩展同步"]
    U -.- U2["迁移后存储与配置格式升级"]

    classDef current fill:#f9d5e5,stroke:#333,stroke-width:2px
    classDef upcoming fill:#eeac99,stroke:#333,stroke-width:2px
    class B current
    class U upcoming
```

## 当前已支持

- **OCR**（自 v1.2.3 起）：本地从图片中提取文字，全程离线，不产生任何网络请求。
- **MCP 服务**（自 v1.2.8 起）：通过 Model Context Protocol 把剪贴板历史暴露给 AI 助手使用（支持 Streamable HTTP、最新条目读取与图片内容）。
- **命令行模式**（自 v2.2 起）：在终端和 Shell 脚本中复制、粘贴、搜索、交互式选取、实时监听、配对以及以 headless 守护进程模式运行。
- **插件系统**（自 v2.3 起）：通过外部脚本/进程插件扩展剪贴板右键菜单（见 [插件文档](../plugins/README.md)）。
- **原生 Rust 桌面端重写**（v3.0）：共享 Rust 核心配合 macOS SwiftUI + AppKit、Windows WinUI 3、Linux GTK4 原生界面，启动更快、内存更低，并 100% 兼容 Kotlin 2.x 的历史数据与已配对设备。

## 后续规划

- **云剪贴板与浏览器扩展同步**：支持跨网络加密同步，并恢复桌面端与浏览器扩展的新一代协作模式。
- **迁移后存储与配置格式升级**：包括原子写入配置格式、网页 HEIC/SVG 图片保留与更多性能优化（详见 [after-migration.md](../../docs/rewrite/after-migration.md)）。

**注意**：此路线图代表当前的开发计划与方向，可能会随社区反馈和优先级变化调整。欢迎查看[贡献指南](Contributing.md)了解参与方式。
