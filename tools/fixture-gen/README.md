# fixture-gen

`ScratchRustFixtureGenTest.kt` generates the golden fixtures from the Kotlin implementation. It runs inside crosspaste-desktop; see `docs/rewrite/golden-fixtures.md`.

- `generate` writes `crates/crosspaste-core/tests/fixtures/kotlin_golden.json` (`CROSSPASTE_FIXTURE_OUT`), including the `searchTerms` cases.
- `generateCrypto` writes `crates/crosspaste-crypto/tests/fixtures/kotlin_crypto_golden.json` (`CROSSPASTE_CRYPTO_FIXTURE_OUT`). Keys and IVs are random, so every run changes the whole file.
- `generateSchema` writes `crates/crosspaste-storage/tests/fixtures/kotlin_schema.json` (`CROSSPASTE_SCHEMA_FIXTURE_OUT`): `sqlite_master` and `user_version` of a new Kotlin database.
- `generateTask` writes `crates/crosspaste-storage/tests/fixtures/kotlin_task_golden.json` (`CROSSPASTE_TASK_FIXTURE_OUT`): task extra infos as `SqlTaskDao` stores them.
- `generateFileHashes` writes `crates/crosspaste-core/tests/fixtures/kotlin_file_hash_golden.json` (`CROSSPASTE_FILE_HASH_FIXTURE_OUT`): file hashes from the desktop `FileUtils.getFileHash`.
- `generateFileInfoTrees` writes `crates/crosspaste-core/tests/fixtures/kotlin_file_tree_golden.json` (`CROSSPASTE_FILE_TREE_FIXTURE_OUT`): `FileUtils.getFileInfoTree` and `calculateTotalSizeWithLimit` over a directory with symbolic links, and `FileNameNormalizer.normalize`.
- `generateBinaryRecords` writes `crates/crosspaste-app/src/net/plugin/kotlin_binary_records_golden.json` (`CROSSPASTE_RECORDS_FIXTURE_OUT`, with `CROSSPASTE_CRYPTO_FIXTURE_IN`): encrypted binary response bodies from the `EncryptResponse` hook.
- `ScratchPasteboardFixtureGenTest.generatePasteboard` writes `crates/crosspaste-core/tests/fixtures/kotlin_pasteboard_golden.json` (`CROSSPASTE_PASTEBOARD_FIXTURE_OUT`, with `CROSSPASTE_PASTEBOARD_HELPER` set to `pasteboard.js`): what the desktop collects from given native text, HTML, RTF, URL, file, and image pasteboards (`collected`, `released`, and `storedFiles`, with the file cases' source files created under `fixtureFiles` and listed in `files`), and the helpers collection uses. It writes the system pasteboard, so back it up and restore it with `pasteboard.js` (see `docs/rewrite/golden-fixtures.md`).
- `pasteboard.js` (JavaScript for Automation) saves, sets, and restores the macOS general pasteboard as JSON, or a named pasteboard given as the last argument (the Rust capture tests write there from this separate process).
- `checkDevDatabase` is not a fixture: it runs the Kotlin paste and tag DAOs on a copy of a real database (`CROSSPASTE_DEV_DB`, `CROSSPASTE_DEV_APP_INSTANCE_ID`) and writes the results to `CROSSPASTE_DEV_DB_CHECK_OUT`, outside the repository, for `crates/crosspaste-storage/tests/dev_database.rs` to compare.
