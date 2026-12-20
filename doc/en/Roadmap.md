# Project Roadmap

Below is our current project roadmap, grouped into what has shipped and what we are working on next:

```mermaid
graph LR
    B["Available now (v3.0)"] --> U["Upcoming"]

    B -.- B1["OCR (since v1.2.3)"]
    B -.- B2["MCP server (since v1.2.8)"]
    B -.- B3["Command-line interface (since v2.2)"]
    B -.- B4["Plugin system (since v2.3)"]
    B -.- B5["Native Rust desktop rewrite (v3.0)"]

    U -.- U1["Cloud Clipboard & browser extension sync"]
    U -.- U2["Post-migration storage & config improvements"]

    classDef current fill:#f9d5e5,stroke:#333,stroke-width:2px
    classDef upcoming fill:#eeac99,stroke:#333,stroke-width:2px
    class B current
    class U upcoming
```

## Available now

- **OCR** *(since v1.2.3)* — extract text from images locally, with no network calls.
- **MCP server** *(since v1.2.8)* — expose clipboard history to AI assistants via the Model Context Protocol (with Streamable HTTP, latest-item lookup, and image content).
- **Command-line interface** *(since v2.2)* — copy, paste, search, pick interactively, watch, pair, and run a headless sync daemon from the terminal and shell scripts.
- **Plugin system** *(since v2.3)* — extend the clipboard right-click menu with custom process plugins and scripts (see [Plugins Guide](../plugins/README.md)).
- **Native Rust desktop rewrite** *(v3.0)* — shared Rust core with native SwiftUI + AppKit (macOS), WinUI 3 (Windows), and GTK4 (Linux) shells for faster startup, lower memory usage, and full backward compatibility with Kotlin 2.x data and paired devices.

## Upcoming

- **Cloud Clipboard & browser extension sync** — cross-network encrypted sync and renewed desktop/browser-extension cooperation.
- **Post-migration storage & config improvements** — atomic config storage format, broader web-image format retention (HEIC/SVG), and further performance refinements tracked in [after-migration.md](../../docs/rewrite/after-migration.md).

**Note**: This roadmap represents our current development plans and vision for the project. As development progresses, adjustments may be made based on community feedback and changing priorities. Check out our [Contributing Guidelines](Contributing.md) to learn how you can participate.
