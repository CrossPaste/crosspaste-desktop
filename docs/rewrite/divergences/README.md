# Known, intentional divergences

Every deliberate behavior difference from the Kotlin desktop is recorded here, one bullet per difference, in the file for its area.

| File | Covers |
|---|---|
| [Capture and paste content](capture.md) | Pasteboard capture, image and file naming, HTML, RTF, color, URL parsing, and search text. |
| [Sync](sync.md) | Pull, push, live receive, external destinations, source icons, WebSocket sessions, and device lifecycle notices. |
| [Network and discovery](network.md) | The HTTP client and server, encrypted bodies, ports, network interfaces, and Bonjour discovery. |
| [Identity and pairing](identity-and-pairing.md) | `appInstanceId`, `secure.data`, the platform key store, signatures, and pairing v3. |
| [Data formats and storage](data-and-storage.md) | JSON decoding of wire and stored data, `appConfig.json`, platform paths and versions, and paste storage. |
| [UI, shells, and CLI](ui-and-shells.md) | Card metrics, external URL and file opening, native shell media/escaping, monotonic UI timers, and CLI editing/formatting. |
