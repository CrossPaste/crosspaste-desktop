# CrossPaste Pairing v3 QR URI（`crosspaste://pair`）协议与三阶段迁移设计

> **关联 Issue**：CrossPaste/crosspaste-desktop#5370  
> **适用仓库**：`CrossPaste/crosspaste-desktop`（Rust + macOS / Windows / Linux）与 `CrossPaste/crosspaste-mobile`（KMP + Android / iOS）  
> **状态**：Phase 1 冻结规范（2026-12-25）

---

## 1. 背景与目标

### 1.1 现状与安全前提

在 Issue #5370 提出后，桌面端（`ccf742dc9` / PR #297）与移动端（`f8f76643` / PR #2801，v2.5.0）已上线 Protocol v4 TLS 1.3 与 QR `tlsCertSpkiSha256` 严格 Pinning：
- 对于双端已升级 v4 的扫码配对，局域网主动 MITM 拦截 token 或替换公钥的问题已被 TLS 1.3 Server SPKI Pinning 阻断；
- 但应用层仍保留整套 legacy v1 QR 代码路径（旧旋转 Base64 `SyncInfo` 载荷、`POST /sync/trust`、`TrustRequest`/`TrustResponse`、6 位随机 bearer token、独立 `qr_rate_limiter` 与 `PairingVersionCoordinator` v1 互斥分支）；
- 旧 Base64 编码的完整 `SyncInfo` JSON 体积约 510–700 字符（QR Version 15–19），模块密集，且不支持 `crosspaste://` 统一 URI 体系。

### 1.2 核心目标

1. **统一采用 `crosspaste://pair?...` URI 载荷**：二维码体积缩减一半以上（约 250 字符，QR Version 9–11），支持结构化版本演进（`v=1`）与未来版本清晰降级提示。
2. **扫码直接驱动 Pairing v3（SPAKE2/P-256 + TLS v4 Channel Binding）**：携带 128-bit 高熵 30 秒轮换密钥 `s`、响应方签名公钥指纹 `k` 与 TLS SPKI 指纹 `t`，**免手输 PIN、一扫即连**，即使在极端无 TLS 降级环境下依然抗局域网主动 MITM 与离线猜测。
3. **零破坏三阶段平滑升级（Reader-before-Writer）**：先让移动端与服务端具备新协议识别和接收能力、暂不切换二维码输出；待新移动端覆盖后再统一切换为 `crosspaste://` 二维码并在二维码旁展示最低版本提示；最后彻底退役 `POST /sync/trust`。
4. **零侵入冻结协议**：不修改现有手动 Pairing v3 的冻结 canonical codec（`crates/crosspaste-crypto/src/pairing/transcript_codec.rs`）和 `Spake2P256` 密码学后端（Rust 与 Kotlin 逐字节复用）。

---

## 2. 三阶段零破坏演进路线（Reader-before-Writer）

| 阶段 | Desktop（被扫方 / 展示 QR） | Mobile（扫码方 + 被扫方） | 对老设备兼容性 | 退出门禁 |
|---|---|---|---|---|
| **阶段 1**（双能力就绪，不切写端） | • 实现 `crosspaste://pair` 编解码器<br>• 新增服务端 `POST /sync/pairing/v3/qr/intent` 及 QR-v3 状态机<br>• **默认仍输出旧 Base64 QR**（提供内部/环境变量开关 `CROSSPASTE_QR_FORMAT=uri` 供联调）<br>• 保留 `POST /sync/trust` | • 扫码器按前缀双轨解析：`crosspaste://pair?...` 走 QR-v3，否则走旧 Base64<br>• 遇到未来版本 `v > 1` 提示“请更新 CrossPaste”<br>• 移动端服务端同步支持 `/sync/pairing/v3/qr/intent`<br>• 移动端展示 QR **默认仍输出旧 Base64** | **100% 全版本兼容**<br>（旧/新双端任意组合均无感配对） | Desktop + Android + iOS 均已发版，且双端开关打开后跨平台真机扫码 E2E 与黄金向量全绿 |
| **阶段 2**（切换写端 + 版本提示） | • 默认输出 `crosspaste://pair?v=1&...` QR 码<br>• 二维码旁展示最低移动端版本提示（含“改用配对码”指引）<br>• 暂留 `POST /sync/trust` 兼容缓冲 | • 移动端展示 QR 默认输出 `crosspaste://pair?v=1&...`<br>• 二维码旁展示同样最低版本提示<br>• 扫码端兼容老桌面端旧 Base64 QR | 新移动端 ↔ 新/老桌面端全兼容；**未升级的老移动端**扫码失败时可按屏幕提示升级，或直接使用既有 6 位配对码（Pairing v3 PIN）完成配对 | 线上移动端达到目标最低版本的活跃占比满足发布阈值 |
| **阶段 3**（#5370 Phase 2 清理） | • 移除 `POST /sync/trust`、`TrustRequest`/`TrustResponse`、旧旋转编码 `qr_code.rs` 与 legacy 6 位 QR token<br>• 精简 `PairingVersionCoordinator` | • 移除移动端 `/sync/trust` 路由与旧 Base64 QR 解码分支<br>• 彻底清理 `QrBearerToken` 与 legacy v1 代码 | 仅支持 ≥ 阶段 1 版本的客户端扫码（老端仍可手动 PIN 配对） | 全平台回归测试通过，无 legacy v1 依赖残留 |

---

## 3. `crosspaste://pair` URI 规范（v1 冻结格式）

### 3.1 URI 语法

```text
crosspaste://pair?v=1&id=<appInstanceId>&p=<port>&h=<hosts>&qid=<qrTokenId>&s=<qrSecret>&k=<signKeyFp>[&t=<tlsSpki>][&n=<deviceName>][&pl=<platform>]
```

- **Scheme**：小写固定 `crosspaste`
- **Authority / Host**：小写固定 `pair`（不允许 `userinfo`、端口、非空路径或 fragment）
- **最大总长度**：解析器硬限制 **1024 UTF-8 字节**，超出直接拒收。

### 3.2 参数表

| 参数 | 必填 | 格式与编码 | 长度 / 约束 | 用途与安全语义 |
|---|---|---|---|---|
| `v` | 必填 | 十进制正整数 | 本规范固定为 `1` | QR URI 格式版本；解析器见到 `v > 1` 时返回 `UnsupportedVersion(v)` 触发升级提示 |
| `id` | 必填 | UTF-8 字符串（RFC 3986 编码） | 1–64 UTF-16 码元 | 被扫方 `appInstanceId`；用于 Onboarding 预选设备校验、自连拦截与 `targetAppInstanceId` 绑定 |
| `p` | 必填 | 十进制无符号整数 | `1..=65535` | 被扫方监听端口（TCP/TLS 单端口双栈复用） |
| `h` | 必填 | 逗号分隔 IP 字面量列表 | 1–4 个 IP；合法 IPv4 或非链路本地 IPv6 字面量（不含 `[]`、端口或 `%zone`） | 无 mDNS / 跨子网 / Tailscale 场景下的直连候选地址；按优先级排序（RFC1918 IPv4 > CGNAT `100.64.0.0/10` > 其他 IPv4 > 全局/ULA IPv6；排除 loopback、unspecified、multicast 与 `fe80::/10`） |
| `qid` | 必填 | Base64URL **无填充**（RFC 4648 §5） | 原始 **8 字节**（11 ASCII 字符） | 当前 QR 槽位标识（非秘密）；用于匹配 30s 活跃槽位或 5s 换代宽限槽位，并绑定进 `PairingQrIntentV3` 签名与 `negotiated_capabilities` |
| `s` | 必填 | Base64URL **无填充**（RFC 4648 §5） | 原始 **16 字节 / 128-bit** CSPRNG（22 ASCII 字符） | **高熵一次性视觉在场秘密**；直接作为 SPAKE2 password（不落网传输），30s 轮换、成功后立即轮换作废 |
| `k` | 必填 | Base64URL **无填充**（RFC 4648 §5） | 原始 **32 字节**（43 ASCII 字符） | `SHA-256(acceptorSignPublicKey)` 完整摘要；发起方收到 `PairingOfferV3` 时必须在发送 `proof` 前常量时间校验 |
| `t` | 可选 | Base64URL **无填充**（RFC 4648 §5） | 若存在必须为原始 **32 字节**（43 ASCII 字符） | 被扫方 TLS 证书 SPKI SHA-256 指纹；存在时发起方**强制**以严格 Server SPKI Pinning TLS 1.3 发起首包 `qr/intent`，禁止降级明文 |
| `n` | 可选 | RFC 3986 percent-encoded UTF-8 | 解码后最多 64 UTF-16 码元（生成端截断至 32 UTF-8 字节字符边界以内以控体积） | 展示用设备名称（未认证 hint；配对完成后被真实 `SyncInfo` 覆盖） |
| `pl` | 可选 | 小写 ASCII 标识 | 最多 16 字符：`macos` / `windows` / `linux` / `android` / `ios` | 展示用平台图标提示（未认证 hint） |

### 3.3 严格编解码规则（防解析差异与参数污染）

1. **禁止重复键（防 HPP 攻击）**：若 query 中任意参数名出现超过 1 次，解析器必须直接拒绝。
2. **严格 Base64URL 无填充**：`qid`/`s`/`k`/`t` 只接受 `[A-Za-z0-9_-]`，拒绝 `=` 填充、空白、换行与非规范尾位。
3. **严格 RFC 3986 Percent-Encoding**：编码端使用 `%20` 编码空格、`%2B` 编码 `+`；解码端**禁止**将 `+` 转为空格。
4. **未知可选参数容忍（仅在 `v == 1` 内）**：解析器在 `v == 1` 时忽略未知非核心 query 键；当 `v > 1` 时立即返回 `UnsupportedVersion(v)`。
5. **地址列表解析**：对 `h` 先做 RFC 3986 解码（兼容系统 URL 解析器将 `:` / `,` 转为 `%3A` / `%2C`），再按 `,` 切分；每个元素必须通过严格 IP 字面量校验（拒绝域名、loopback、unspecified、multicast、`fe80::/10` 等非可路由地址）。

### 3.4 外部 Deep Link / 系统相机扫码安全边界

- **App 内扫码器（`QRCameraView` / `OnboardingQRScanView`）**：用户在 App 内主动扫码，识别到 `crosspaste://pair?...` 后可直接驱动 QR-v3 自动配对。
- **外部 URL Scheme / 系统相机 Deep Link**：阶段 1–2 禁止外部 Deep Link 静默触发配对；若未来支持系统相机唤起 App，必须先弹出显式确认页展示目标设备名 `n`、IP 地址与公钥短指纹 `display(k)`，仅在用户确认后才发起握手。

---

## 4. QR-driven Pairing v3 协议设计

### 4.1 架构原则

- **新增 1 个专用入口**：`POST /sync/pairing/v3/qr/intent`（旧服务端直接返回 HTTP `404`，绝不误弹手动 PIN 卡片或消耗手动 PIN 失败锁定预算）。
- **新增 1 个专用 DTO 与签名域**：`PairingQrIntentV3`（签名 domain 为 `"CrossPaste-Pairing-v3-QR-Intent"`，field `0..8` 对齐 `PairingIntentV3`，新增 field `9` = `qr_token_id`），彻底消除手动 `intent` 与 QR `intent` 间的跨模式混淆。
- **完全复用后续 3 个端点与 DTO**：`PairingOfferV3`、`POST /sync/pairing/v3/proof`、`POST /sync/pairing/v3/commit`、`POST /sync/pairing/v3/cancel` 全部零修改复用。
- **完全复用 `Spake2PakeProvider`**：Rust 与 Kotlin 的 SPAKE2 实现均接受任意长度纯 ASCII 密码；将 22 字符 Base64URL 的 `s` 直接传入 `create_session(role, s, context)`，两边派生出的标量 `w` 逐字节一致。

### 4.2 `PairingQrIntentV3` DTO 与 Canonical 编码

```json
{
  "protocolVersion": 3,
  "requestId": "<Base64 16B>",
  "initiatorAppInstanceId": "...",
  "targetAppInstanceId": "...",
  "initiatorDisplayName": "...",
  "initiatorSignPublicKey": "<Base64>",
  "initiatorCryptPublicKey": "<Base64>",
  "initiatorNonce": "<Base64 16B>",
  "supportedCiphersuites": ["SPAKE2-P256-SHA256-HKDF-SHA256-HMAC-SHA256"],
  "qrTokenId": "<Base64 8B>",
  "signature": "<Base64>",
  "initiatorTlsSpkiSha256": "<optional Base64 32B>"
}
```

```text
DOMAIN_QR_INTENT = "CrossPaste-Pairing-v3-QR-Intent"

encode_qr_intent_signature_payload(qr_intent):
  domain = DOMAIN_QR_INTENT
  field 0: int(protocol_version)
  field 1: bytes(request_id)                    // 16B
  field 2: string(initiator_app_instance_id)
  field 3: string(target_app_instance_id)
  field 4: string(initiator_display_name)
  field 5: bytes(initiator_sign_public_key)
  field 6: bytes(initiator_crypt_public_key)
  field 7: bytes(initiator_nonce)               // 16B
  field 8: strings(supported_ciphersuites)
  field 9: bytes(qr_token_id)                   // 8B

qr_intent_hash = SHA-256(payload || u32_be(signature.len()) || signature)
```

`qr_intent_hash` 填入 `PairingOfferV3.request_hash` 与 `PairingTranscript.intent_hash`。

### 4.3 `negotiated_capabilities` 确定性构造规则

复用冻结的 `PairingTranscript` field `16`（`negotiated_capabilities: Vec<String>`），按固定顺序写入：

1. **索引 0（必填）**：`qr_v3:<16-char lowercase hex of qr_token_id>`
2. **索引 1（启用 TLS v4 时必填）**：`tls_mtls_v4:<64-char initiator_spki_hex>:<64-char acceptor_spki_hex>`

- 带 TLS v4 的 QR-v3 会话：`["qr_v3:<16-hex>", "tls_mtls_v4:<64-hex>:<64-hex>"]`
- 极端无 TLS 降级 QR-v3 会话：`["qr_v3:<16-hex>"]`

### 4.4 TLS 1.3 强绑定与防降级规则

- **QR URI 含 `t`**：Initiator 首包 `qr/intent` 强制走 `post_session_pinned_mtls`（严格校验服务端证书 SPKI == `t`），禁止降级明文，携带 `initiatorTlsSpkiSha256` 并核对 `offer.acceptorTlsSpkiSha256 == Some(t)`。Acceptor 核对 `observed_client_spki == initiatorTlsSpkiSha256` 与 SPKI 反查唯一性；若槽位签发时带有 `t` 但请求走明文 HTTP，直接拒绝 `PAIRING_IDENTITY_INVALID`。
- **QR URI 不含 `t`（仅用于 TLS 不可用构建）**：Initiator 仍强制常量时间核对 `SHA-256(offer.acceptorSignPublicKey) == k` + 128-bit SPAKE2 双向确认。Acceptor 仅在该槽位签发时未绑定 TLS 时才允许明文 `qr/intent`。

### 4.5 配对后 `SyncInfo` 同步

- **Acceptor 侧**：与现有 Pairing v3 一致，Initiator 在 `POST /sync/pairing/v3/commit` 附带 `crosspaste-sync-info` 头，Acceptor 等 `ResponseFlushHandle` flush 后异步注册 Peer。
- **Initiator 侧**：`commit_ack` 验证并原子持久化密钥与 TLS Pin 后，在已认证的 `(connectedHost, port)` 调用 `GET /sync/syncInfo` 拉取完整 `SyncInfo`，校验 `appInstanceId == qr.id`，并始终补入实际握手成功的 `(connectedHost, qr.port)` 以兼容 `enableDiscovery = false`。

---

## 5. Acceptor 生命周期与安全防御

1. **双槽位 + 5 秒宽限 + 成功后立即轮换**：
   - `QrTokenService` 每 30 秒生成新 `ActiveQrSlot { qr_token_id: [u8; 8], qr_secret: Zeroizing<String>, tls_spki_bound: bool, legacy_token: i32 }`，轮换时旧槽位移入 `grace_slot` 保留 **5 秒** 后清零销毁；
   - 某个 `qr_token_id` 对应的 QR-v3 会话完成 `commit` 后，立即销毁该槽位并强制轮换生成新 QR 码（幂等 `commit` 重试走 `PairingReceiptCache`，不受影响）；
   - `QrTokenService::stop()` 立即清空两个槽位并取消尚未进入 `Committing` 的活跃 QR 会话。
2. **严格门禁**：`POST /sync/pairing/v3/qr/intent` 仅在 `QrTokenService` 活跃且命中 `current_slot` 或未过期 `grace_slot` 且接受窗口未锁定时受理；远程 `GET /sync/showPairingCode` 绝不激活 `QrTokenService`。
3. **并发互斥与防 DoS**：
   - 与 `/sync/pairing/v3/intent`、`/sync/trust` 共享 `PairingVersionCoordinator::lock_peer(&caller)`；
   - QR 会话 TTL = 60 秒，固定 `token_generation = 1`，不启动 PIN 轮换协程，最多 1 次 proof 尝试，失败直接 `Failed`；
   - 同一 `qr_token_id` 累计 3 次 proof 失败立即强制轮换 QR 码；
   - IP + 全局限流（不按可伪造 `appInstanceId` 扣减他人预算）。
4. **UI 隔离与脱敏**：
   - `PairingSession.mode = PairingMode::Qr` 的会话不进入手动 PIN 弹窗卡片队列（`subscribe_ui_sessions` 仅发布 `ManualPin` 会话）；
   - 日志与错误消息禁止打印完整 URI 或 `s=` 原文，统一使用 `redact_qr_uri`。

---

## 6. UI 变更与阶段 2 最低版本提示

- **阶段 1**：二维码展示页 UI 不变；移动端扫码器识别到 `v > 1` 时提示更新（`二维码版本过新，请更新 CrossPaste 后再试` / `This QR code requires a newer version of CrossPaste. Please update and try again.`）。
- **阶段 2**：切换默认生成 `crosspaste://pair?v=1&...`，全平台二维码页下方展示次要提示（`qr_min_version_hint`，`{minVersion}` 默认预留 `2.6.0`）：
  - 中文：`需要 CrossPaste 移动端 v{minVersion} 及以上版本扫码，旧版本请先更新或改用配对码连接`
  - 英文：`Requires CrossPaste Mobile v{minVersion} or later to scan. Update older versions or pair with a code.`

---

## 7. 跨端黄金测试向量

同源 JSON 向量文件位于 `crates/crosspaste-core/tests/fixtures/pairing_v3_qr_vectors.json`，供 Rust（`crosspaste-desktop`）与 Kotlin（`crosspaste-mobile`）CI 强制逐字节校验：

- 完整 TLS v4 URI（250 chars）：
  `crosspaste://pair?v=1&id=acc-inst-001&p=13129&h=192.168.1.42,fd7a:115c:a1e0::1&qid=obLD1OX2Bxg&s=EBESExQVFhcYGRobHB0eHw&k=NSMCSJvC_PAlzwDNqDCAM_l6yHcSzpC0181yxY5MOvk&t=zMzMzMzMzMzMzMzMzMzMzMzMzMzMzMzMzMzMzMzMzMw&n=MacBook%20Pro%20%28Alice%29&pl=macos`
- `encode_qr_intent_signature_payload` SHA-256：`a35a85c6176eae0d86975e03903be25082526163b784da39633b960c8be73984`（长度 `280` 字节）
- `qr_intent_hash`：`00d5d89f3d1fc0be4f142a6a81518e2d729065f567b0c7b479af63d39495c3c5`
- SPAKE2 `w`（IKM = `"EBESExQVFhcYGRobHB0eHw"`）：`31b2eb8d85aa4c160f61a1060253ea83674217c76e30badd1124da6252b782b3`
- `transcript_hash`（带 TLS v4）：`9765157ded9172b5bfe2249fc5c1af84c9f251e6867d68d6792e239aaf406257`
- `transcript_hash`（无 TLS 降级）：`6a338dfd97e2a9a17c30a6b68103ac49e16f65abe2ef68a2c656109a48b13a91`
