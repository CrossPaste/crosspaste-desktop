# i18n Style Guide

How to name keys and write values in `crates/crosspaste-ui-core/i18n/<locale>/{common,desktop}.ftl`.
Unit tests in `crates/crosspaste-ui-core/src/i18n.rs` enforce the mechanical rules; the rest is judgment, and this document is the reference for that judgment.

## How the catalogs are loaded

- `I18nCatalog` embeds all 10 desktop locales (`de`, `en`, `es`, `fa`, `fr`, `ja`, `ko`, `pt`, `zh`, `zh-Hant`) from `crates/crosspaste-ui-core/i18n/<locale>/` using [Project Fluent](https://projectfluent.org/) (`fluent-bundle`).
- Each locale is split into two files:
  - `common.ftl`: shared concepts (pairing, sync status, errors, generic actions) kept reusable across clients.
  - `desktop.ftl`: desktop-only shortcuts, tray, settings, and window controls.
- Legacy Kotlin `appConfig.json` codes such as `zh_hant` map automatically to BCP-47 `zh-Hant`.
- Persian (`fa`) sets `LayoutDirection::RightToLeft`; all other locales use left-to-right layout.
- Missing keys fall back to `en`; only if `en` is also missing does the UI render `[key]`.

## Mechanical rules (enforced by `cargo test -p crosspaste-ui-core`)

`all_ten_locales_have_identical_keys_no_duplicates_and_matching_args` checks:

- Every `.ftl` file parses cleanly with no Fluent syntax errors.
- All 10 locales define the exact same key set.
- No key is defined twice within a file or across `common.ftl` and `desktop.ftl` for the same locale.
- No empty value or fallback `[key]` rendering.
- Every locale uses the exact same named Fluent variable set (`{ $arg }`) as `en` for each key.

## Three kinds of key

Before renaming anything, decide which kind a key is.

**Identifier keys** double as a persisted configuration field, a protocol value, or an enum name. The key is data, not copy. Never rename them; change the value instead, and if one identifier needs more than one piece of copy, map identifier to copy key in code.

- Shortcut action ids, stored in the user's `shortcut-keys.properties`: `paste`, `paste_plain_text`, `paste_primary_type`, `paste_local_last`, `paste_remote_last`, `show_main`, `show_search`, `show_paste_panel`, `hide_window`, `toggle_pasteboard_monitoring`, `toggle_encrypt`
- Theme options: `light`, `system`, `dark`
- Storage statistics type names: `pasteboard`, `text`, `color`, `link`, `html`, `rtf`, `image`, `file`
- Cleanup time units: `day`, `week`, `month`, `year`

**Shared keys** live in `common.ftl` and align with concepts shared across desktop and mobile. Avoid unnecessary churn when updating them.

**Desktop-only keys** live in `desktop.ftl`. Rename only keys that are ambiguous, wrong, or hard to maintain. Do not rename for tidiness.

## Naming keys

- Name the concept in English, in `snake_case`. Keep it short and unambiguous.
- Group by feature with a prefix where one exists: `update_`, `pairing_`, `cli_`, `mcp_`, `sync_status_`.
- Suffixes carry fixed meaning: `_title`, `_desc` (explanatory text under a title), `_hint` (input placeholder or inline help), `_failed`, `_confirm`. A success state is named by its result (`copied`, `saved`), not `_successful`.
- One key, one context. If the same English word is used in two places where another language might translate it differently, use two keys.
- Never put a sentence in the key. `no_items_to_export` is a key; `please_check_if_the_ip_and_port_are_correct` is not.
- No punctuation in keys.

## Writing English values

English is the source every other language is translated from, so it is written first and reviewed against where it appears in the UI.

- Sentence case: "Copy failed", not "Copy Failed". Proper nouns keep their casing (macOS, PATH, MCP, CrossPaste).
- Periods follow the text's job. Buttons, labels, section titles, and single-sentence toasts have none. Explanatory paragraphs and multi-sentence messages end with a period.
- Leave out "please" unless the sentence is genuinely a request for a favor.
- Use the single-character ellipsis "…", never "...".
- Do not embed UI symbols in copy (no `FAQ↗`); the UI draws arrows and icons.
- Use descriptive named Fluent placeholders such as `{ $count }`, `{ $version }`, or `{ $device }` so translators can reorder them freely.
- Before changing a value, read the call site. The same old English can mean different things in different places; when it does, split the key rather than pick one wording.

Glossary:

| Avoid | Use | Notes |
|---|---|---|
| pasteboard | clipboard | pasteboard is Apple developer vocabulary; user-facing Apple, Microsoft, and Google all say clipboard |
| blacklist | block, blocked devices | |
| remark | nickname | for the user-given name of a paired device |
| token | PIN (pairing v3), pairing code (pairing v2) | name by protocol version, keep only what the screen shows |
| current device | this device | in device lists, the device the user is on |

## Writing other languages

- Translate from the revised English, never from Chinese.
- Translators get the English value, where it appears, what kind of control it is, and what each placeholder means.
- Choose words the way the platform does in that language: check the macOS, Windows, and Android UI in that language for the same concept.
- Review existing translations before rewriting them. Keep what is accurate and natural; rewrite what changed meaning, uses inconsistent terminology, or reads as a literal translation.

Chinese (`zh`, `zh-Hant`):

| Avoid | Use |
|---|---|
| 粘贴板 | 剪贴板 |
| 拷贝 | 复制 |
| 设备ID | 设备 ID (space between Chinese and Latin) |

- Full-width punctuation throughout: `，` `。` `：`.
- Do not open imperative sentences with 请 unless politeness is genuinely needed.
- Keep explanatory text short: "输入目标设备的 IP 和端口", not "请输入目标设备的 IP 地址和端口号以建立连接".
