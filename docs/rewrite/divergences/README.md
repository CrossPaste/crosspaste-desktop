# Known, intentional divergences

Every deliberate behavior difference from the Kotlin desktop is recorded here, one bullet per difference, in the file for its area. During the migration the port matches Kotlin unless a difference is recorded; improvements that can wait are listed in [After the migration](../after-migration.md) instead.

| File | Covers |
|---|---|
| [Capture and paste content](capture.md) | Pasteboard capture, image and file naming, HTML, RTF, color, URL parsing, and search text. |
| [Sync](sync.md) | Pull, push, live receive, external destinations, source icons, WebSocket sessions, and device lifecycle notices. |
| [Network and discovery](network.md) | The HTTP client and server, encrypted bodies, ports, network interfaces, and Bonjour discovery. |
| [Identity and pairing](identity-and-pairing.md) | `appInstanceId`, `secure.data`, the platform key store, signatures, and pairing v3. |
| [Data formats and storage](data-and-storage.md) | JSON decoding of wire and stored data, `appConfig.json`, platform paths and versions, and paste storage. |
