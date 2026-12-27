//! Port of Kotlin `GuidePasteDataService` and `DesktopGuidePasteDataService`.
//!
//! Seeds the 6 onboarding cards (`desktop_guide_0..4` + GitHub URL card) on first GUI launch when
//! clipboard history is empty, and refreshes unmodified guide cards when the UI language changes
//! (matching Kotlin `SwitchLanguageTaskExecutor`).

use std::sync::Arc;

use crosspaste_app::paste::content_editor::GUIDE_INDEX_KEY;
use crosspaste_app::paste::paste_service::PasteService;
use crosspaste_core::codec;
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{
    ExtraInfo, PasteCollection, PasteData, PasteItem, PasteType, create, paste_state, reader,
};
use crosspaste_core::time::now_epoch_millis;
use serde_json::Value;

use crate::error::UiError;
use crate::i18n::{I18nCatalog, LocalizationService};

/// Source app tag stored on every guide paste row (Kotlin `GuidePasteDataService.CROSSPASTE_GUIDE`).
pub const CROSSPASTE_GUIDE: &str = "CrossPaste Guide";

/// Fluent message key prefix for desktop guide cards (Kotlin `DesktopGuidePasteDataService.guideKey`).
pub const DESKTOP_GUIDE_KEY_PREFIX: &str = "desktop_guide_";

/// Repository URL used by guide card index 5 (Kotlin `GuidePasteDataService.getGuidePasteItem`).
pub const GUIDE_GITHUB_URL: &str = "https://github.com/CrossPaste/crosspaste-desktop";

const GUIDE_MAX_INDEX: usize = 5;

/// Seeds and localizes CrossPaste's built-in desktop onboarding cards.
pub struct DesktopGuidePasteDataService {
    app_instance_id: String,
    first_launch: bool,
    localization: Arc<LocalizationService>,
    paste_service: Arc<PasteService>,
}

impl DesktopGuidePasteDataService {
    pub fn new(
        app_instance_id: impl Into<String>,
        first_launch: bool,
        localization: Arc<LocalizationService>,
        paste_service: Arc<PasteService>,
    ) -> Self {
        Self {
            app_instance_id: app_instance_id.into(),
            first_launch,
            localization,
            paste_service,
        }
    }

    pub fn is_first_launch(&self) -> bool {
        self.first_launch
    }

    /// Seeds the guide records on first launch when history is empty.
    ///
    /// Never fails startup: errors are logged and swallowed so a failed seed only costs the user
    /// the onboarding cards, not the app (matching Kotlin `GuidePasteDataService.initData`).
    pub fn init_data(&self) {
        if !self.first_launch {
            return;
        }
        match self.paste_service.active_paste_size_bytes() {
            Ok(0) => {
                if let Err(error) = self.save_data() {
                    tracing::error!(%error, "Failed to seed guide paste data");
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::error!(%error, "Failed to check history size before seeding guide paste data");
            }
        }
    }

    /// Inserts guide cards `5 downTo 0` so card `0` is newest and appears first in descending order.
    pub fn save_data(&self) -> Result<(), UiError> {
        let timestamp = now_epoch_millis();
        for index in (0..=GUIDE_MAX_INDEX).rev() {
            let paste_data = self.build_guide_paste_data(index, timestamp);
            self.paste_service.insert_loaded_paste(&paste_data)?;
        }
        Ok(())
    }

    /// Refreshes unmodified guide cards in the active UI language (matching Kotlin
    /// `GuidePasteDataService.updateData` + `SwitchLanguageTaskExecutor`).
    pub fn update_data(&self) -> Result<usize, UiError> {
        let snapshots = self
            .paste_service
            .search_by_source_snapshots(CROSSPASTE_GUIDE)?;
        let mut updated_count = 0usize;
        for snapshot in &snapshots {
            let paste_data = &snapshot.paste;
            let Some(old_item) = &paste_data.paste_appear_item else {
                continue;
            };
            if old_item.user_edit_name().is_some() {
                continue;
            }
            let old_size = old_item.size();
            let Some(extra_info) = old_item.extra_info() else {
                continue;
            };
            let Some(index) = guide_index_from_extra_info(extra_info) else {
                continue;
            };
            if !is_builtin_guide_item(old_item, index) {
                continue;
            }
            let new_item = self.build_guide_paste_item(index);
            let search_content = create_search_content(
                paste_data.source.as_deref(),
                reader::get_search_content(&new_item).as_deref(),
            );
            let added_size = new_item.size() - old_size;
            if self.paste_service.update_appear_item_if_unchanged_raw(
                snapshot,
                &new_item,
                &search_content,
                added_size,
            )? {
                updated_count += 1;
            }
        }
        Ok(updated_count)
    }

    fn build_guide_paste_item(&self, index: usize) -> PasteItem {
        let extra_info = build_guide_extra_info(index);
        if index == GUIDE_MAX_INDEX {
            PasteItem::Url(create::url(Vec::new(), GUIDE_GITHUB_URL, Some(extra_info)))
        } else {
            let key = format!("{DESKTOP_GUIDE_KEY_PREFIX}{index}");
            let text = self.localization.translate(&key, &[]).replace("\\n", "\n");
            PasteItem::Text(create::text(Vec::new(), text, Some(extra_info)))
        }
    }

    fn build_guide_paste_data(&self, index: usize, create_time: i64) -> PasteData {
        let appear_item = self.build_guide_paste_item(index);
        if index == GUIDE_MAX_INDEX {
            PasteData {
                id: 0,
                app_instance_id: self.app_instance_id.clone(),
                favorite: false,
                paste_appear_item: Some(appear_item),
                paste_collection: PasteCollection::default(),
                paste_type: PasteType::URL.code,
                source: Some(CROSSPASTE_GUIDE.to_owned()),
                size: GUIDE_GITHUB_URL.len() as i64,
                hash: codec::hash_str(GUIDE_GITHUB_URL),
                create_time,
                paste_search_content: None,
                paste_state: paste_state::LOADED,
                remote: false,
                paste_uuid: PasteData::generate_paste_uuid(),
            }
        } else {
            let key = format!("{DESKTOP_GUIDE_KEY_PREFIX}{index}");
            let text = self.localization.translate(&key, &[]).replace("\\n", "\n");
            PasteData {
                id: 0,
                app_instance_id: self.app_instance_id.clone(),
                favorite: false,
                paste_appear_item: Some(appear_item),
                paste_collection: PasteCollection::default(),
                paste_type: PasteType::TEXT.code,
                source: Some(CROSSPASTE_GUIDE.to_owned()),
                size: text.len() as i64,
                hash: codec::hash_str(&text),
                create_time,
                paste_search_content: None,
                paste_state: paste_state::LOADED,
                remote: false,
                paste_uuid: PasteData::generate_paste_uuid(),
            }
        }
    }
}

fn build_guide_extra_info(index: usize) -> ExtraInfo {
    let mut map = ExtraInfo::new();
    map.insert(GUIDE_INDEX_KEY.to_owned(), Value::from(index as i64));
    map
}

fn guide_index_from_extra_info(extra_info: &ExtraInfo) -> Option<usize> {
    let value = extra_info.get(GUIDE_INDEX_KEY)?.as_i64()?;
    let index = usize::try_from(value).ok()?;
    (index <= GUIDE_MAX_INDEX).then_some(index)
}

/// Returns `true` only when `item` still matches CrossPaste's built-in onboarding content for
/// `index` (in any supported locale for text cards, or `GUIDE_GITHUB_URL` for index 5).
///
/// This protects legacy databases migrated from the Kotlin app, where editing a guide card's
/// content preserved `extraInfo.guideIndex`: any unrecognized/user-edited content is kept intact.
fn is_builtin_guide_item(item: &PasteItem, index: usize) -> bool {
    if index == GUIDE_MAX_INDEX {
        return matches!(item, PasteItem::Url(url_item) if url_item.url == GUIDE_GITHUB_URL);
    }
    let PasteItem::Text(text_item) = item else {
        return false;
    };
    let key = format!("{DESKTOP_GUIDE_KEY_PREFIX}{index}");
    let catalog = I18nCatalog::global();
    catalog.supported_locales().iter().any(|locale| {
        catalog
            .translate(&locale.code, &key, &[])
            .replace("\\n", "\n")
            == text_item.text
    })
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_storage::Database;
    use crosspaste_storage::paste::{PasteSearch, SqlPasteDao};
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;

    fn test_paste_service_and_dao(dir: &std::path::Path) -> (Arc<PasteService>, Arc<SqlPasteDao>) {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let paths = Arc::new(UserDataPathProvider::new(dir.to_path_buf()));
        let app_info = AppInfo {
            app_instance_id: "guide-test-instance".into(),
            app_version: "3.0.0".into(),
            app_revision: "1".into(),
            user_name: "tester".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let dao = Arc::new(SqlPasteDao::new(app_info, db.clone(), paths.clone()));
        let paste_service =
            crate::build_test_paste_service("guide-test-instance", db, dao.clone(), paths);
        (paste_service, dao)
    }

    #[test]
    fn init_data_skips_seeding_when_not_first_launch() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (paste_service, dao) = test_paste_service_and_dao(dir.path());
        let i18n = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let service =
            DesktopGuidePasteDataService::new("guide-test-instance", false, i18n, paste_service);

        assert!(!service.is_first_launch());
        service.init_data();

        assert_eq!(dao.get_size(true).unwrap(), 0);
    }

    #[test]
    fn init_data_does_not_seed_over_existing_history_on_first_launch() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (paste_service, dao) = test_paste_service_and_dao(dir.path());
        let existing = PasteData {
            app_instance_id: "guide-test-instance".into(),
            paste_type: PasteType::TEXT.code,
            create_time: 1000,
            paste_appear_item: Some(PasteItem::Text(create::text(
                Vec::new(),
                "existing item".into(),
                None,
            ))),
            size: 13,
            hash: codec::hash_str("existing item"),
            paste_state: paste_state::LOADED,
            ..Default::default()
        };
        dao.create_paste_data(&existing, Some(paste_state::LOADED))
            .unwrap();

        let i18n = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let service =
            DesktopGuidePasteDataService::new("guide-test-instance", true, i18n, paste_service);
        service.init_data();

        assert_eq!(dao.get_size(true).unwrap(), 13);
        let page = dao
            .search_paste_data_page(&PasteSearch::new(Vec::new(), 10), None)
            .unwrap();
        assert_eq!(page.items.len(), 1);
        assert!(dao.search_by_source(CROSSPASTE_GUIDE).unwrap().is_empty());
    }

    #[test]
    fn init_data_seeds_six_cards_in_order_and_update_data_localizes_unmodified_cards() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (paste_service, dao) = test_paste_service_and_dao(dir.path());
        let i18n = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let service = DesktopGuidePasteDataService::new(
            "guide-test-instance",
            true,
            i18n.clone(),
            paste_service,
        );

        service.init_data();

        let page = dao
            .search_paste_data_page(&PasteSearch::new(Vec::new(), 20), None)
            .unwrap();
        assert_eq!(page.items.len(), 6);
        assert_eq!(page.items[0].source.as_deref(), Some(CROSSPASTE_GUIDE));

        // Newest (index 0) appears first, GitHub URL (index 5) appears last.
        for (idx, row) in page.items.iter().enumerate() {
            let item = row.paste_appear_item.as_ref().unwrap();
            let extra = item.extra_info().unwrap();
            assert_eq!(guide_index_from_extra_info(extra), Some(idx));
            if idx == 5 {
                assert_eq!(row.paste_type, PasteType::URL.code);
                match item {
                    PasteItem::Url(u) => assert_eq!(u.url, GUIDE_GITHUB_URL),
                    other => panic!("expected URL item at index 5, got {other:?}"),
                }
            } else {
                assert_eq!(row.paste_type, PasteType::TEXT.code);
                match item {
                    PasteItem::Text(t) => {
                        assert_eq!(t.text, i18n.translate(&format!("desktop_guide_{idx}"), &[]));
                    }
                    other => panic!("expected Text item at index {idx}, got {other:?}"),
                }
            }
        }

        // A row from the same source without `guideIndex` (e.g. after user content edit) must be skipped.
        let edited_row = &page.items[0];
        let edited_item = PasteItem::Text(create::text(
            Vec::new(),
            "user customized guide 0".into(),
            None,
        ));
        let edited_search =
            create_search_content(Some(CROSSPASTE_GUIDE), Some("user customized guide 0"));
        assert!(
            dao.update_paste_appear_item_if_unchanged(
                edited_row,
                &edited_item,
                &edited_search,
                edited_item.size() - edited_row.paste_appear_item.as_ref().unwrap().size(),
            )
            .unwrap()
        );

        // Switch locale to Chinese and update guide cards.
        i18n.set_locale("zh").unwrap();
        let updated = service.update_data().unwrap();
        assert_eq!(updated, 5);

        let after = dao
            .search_paste_data_page(&PasteSearch::new(Vec::new(), 20), None)
            .unwrap();
        match after.items[0].paste_appear_item.as_ref().unwrap() {
            PasteItem::Text(t) => assert_eq!(t.text, "user customized guide 0"),
            other => panic!("expected customized text item at index 0, got {other:?}"),
        }
        match after.items[1].paste_appear_item.as_ref().unwrap() {
            PasteItem::Text(t) => {
                assert_eq!(t.text, i18n.translate("desktop_guide_1", &[]));
                assert!(t.text.contains("支持文本"));
            }
            other => panic!("expected Chinese text item at index 1, got {other:?}"),
        }
        match after.items[5].paste_appear_item.as_ref().unwrap() {
            PasteItem::Url(u) => assert_eq!(u.url, GUIDE_GITHUB_URL),
            other => panic!("expected URL item at index 5, got {other:?}"),
        }
    }

    #[test]
    fn update_data_preserves_legacy_edited_guide_cards_that_retained_guide_index() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (paste_service, dao) = test_paste_service_and_dao(dir.path());
        let i18n = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let service = DesktopGuidePasteDataService::new(
            "guide-test-instance",
            true,
            i18n.clone(),
            paste_service,
        );

        service.init_data();
        let seeded = dao
            .search_paste_data_page(&PasteSearch::new(Vec::new(), 20), None)
            .unwrap();
        assert_eq!(seeded.items.len(), 6);

        // Simulate a legacy Kotlin edit of guide card 0's text (Kotlin `TextPasteItem.copy(text)`
        // kept `extraInfo.guideIndex = 0` and did not set `userEditName`).
        let legacy_text_row = &seeded.items[0];
        let legacy_text_item = PasteItem::Text(create::text(
            Vec::new(),
            "Legacy Kotlin custom note".into(),
            Some(build_guide_extra_info(0)),
        ));
        let legacy_text_search =
            create_search_content(Some(CROSSPASTE_GUIDE), Some("Legacy Kotlin custom note"));
        assert!(
            dao.update_paste_appear_item_if_unchanged(
                legacy_text_row,
                &legacy_text_item,
                &legacy_text_search,
                legacy_text_item.size()
                    - legacy_text_row.paste_appear_item.as_ref().unwrap().size(),
            )
            .unwrap()
        );

        // Also simulate a legacy Kotlin edit of guide card 5's URL retaining `guideIndex = 5`.
        let legacy_url_row = &seeded.items[5];
        let legacy_url_item = PasteItem::Url(create::url(
            Vec::new(),
            "https://example.com/my-custom-bookmark",
            Some(build_guide_extra_info(5)),
        ));
        let legacy_url_search = create_search_content(
            Some(CROSSPASTE_GUIDE),
            Some("https://example.com/my-custom-bookmark"),
        );
        assert!(
            dao.update_paste_appear_item_if_unchanged(
                legacy_url_row,
                &legacy_url_item,
                &legacy_url_search,
                legacy_url_item.size() - legacy_url_row.paste_appear_item.as_ref().unwrap().size(),
            )
            .unwrap()
        );

        i18n.set_locale("zh").unwrap();
        let updated = service.update_data().unwrap();
        // Only unmodified guide cards 1..=4 should be refreshed.
        assert_eq!(updated, 4);

        let after = dao
            .search_paste_data_page(&PasteSearch::new(Vec::new(), 20), None)
            .unwrap();
        match after.items[0].paste_appear_item.as_ref().unwrap() {
            PasteItem::Text(t) => assert_eq!(t.text, "Legacy Kotlin custom note"),
            other => panic!("expected legacy edited text preserved at index 0, got {other:?}"),
        }
        match after.items[1].paste_appear_item.as_ref().unwrap() {
            PasteItem::Text(t) => assert_eq!(t.text, i18n.translate("desktop_guide_1", &[])),
            other => panic!("expected localized text at index 1, got {other:?}"),
        }
        match after.items[5].paste_appear_item.as_ref().unwrap() {
            PasteItem::Url(u) => assert_eq!(u.url, "https://example.com/my-custom-bookmark"),
            other => panic!("expected legacy edited URL preserved at index 5, got {other:?}"),
        }
    }

    #[test]
    fn update_data_refreshes_legacy_guide_cards_with_string_encoded_extra_info() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let paths = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = AppInfo {
            app_instance_id: "guide-test-instance".into(),
            app_version: "3.0.0".into(),
            app_revision: "1".into(),
            user_name: "tester".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let dao = Arc::new(SqlPasteDao::new(app_info, db.clone(), paths.clone()));
        let paste_service =
            crate::build_test_paste_service("guide-test-instance", db.clone(), dao.clone(), paths);
        let i18n = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let service = DesktopGuidePasteDataService::new(
            "guide-test-instance",
            true,
            i18n.clone(),
            paste_service,
        );

        service.init_data();
        let seeded = dao
            .search_paste_data_page(&PasteSearch::new(Vec::new(), 20), None)
            .unwrap();
        let card0 = &seeded.items[0];
        let PasteItem::Text(text0) = card0.paste_appear_item.as_ref().unwrap() else {
            panic!("expected Text guide item");
        };
        let legacy_appear = serde_json::json!({
            "type": PasteType::TEXT.code,
            "identifiers": "",
            "hash": text0.hash,
            "size": text0.size,
            "text": text0.text,
            "extraInfo": r#"{"guideIndex":0}"#,
        })
        .to_string();
        db.connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteAppearItem = ?1 WHERE id = ?2",
                (&legacy_appear, card0.id),
            )
            .unwrap();

        i18n.set_locale("zh").unwrap();
        let updated = service.update_data().unwrap();
        assert_eq!(updated, 6);

        let refreshed = dao.get_loaded_paste_data(card0.id).unwrap().unwrap();
        match refreshed.paste_appear_item.as_ref().unwrap() {
            PasteItem::Text(t) => assert_eq!(
                t.text,
                i18n.translate("desktop_guide_0", &[]).replace("\\n", "\n")
            ),
            other => panic!("expected localized text item, got {other:?}"),
        }
    }
}
