import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Storage Settings (`StorageSettingsContentView.kt` + `StorageStatisticsView.kt` + `DesktopStoragePathManager.kt`)

public struct StorageSettingsView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var storageStore: StorageStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        storageStore: StorageStore,
        notificationStore: NotificationStore
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.storageStore = storageStore
        self.notificationStore = notificationStore
    }

    public var body: some View {
        let s = settingsStore.snapshot
        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.tiny) {
                // 1. Storage Statistics
                storageStatisticsHeader
                storageStatisticsCard

                // 2. Storage Directory (`DesktopStoragePathManager.kt`)
                SettingSectionHeader(
                    title: localeStore.t("storage_directory"),
                    topPadding: CrossPasteUISize.medium
                )
                storageDirectoryCard(snapshot: s)

                // 3. Size Limits (`SizeLimitsCard`)
                SettingSectionHeader(
                    title: localeStore.t("size_limits"),
                    topPadding: CrossPasteUISize.medium
                )
                sizeLimitsCard(snapshot: s)

                // 4. Automatic Cleanup (`StorageSettingsContentView.kt`)
                SettingSectionHeader(
                    title: localeStore.t("auto_cleanup_settings"),
                    topPadding: CrossPasteUISize.medium
                )
                autoCleanupCard(snapshot: s)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .task {
            while !Task.isCancelled {
                storageStore.refreshStatistics()
                try? await Task.sleep(nanoseconds: 5_000_000_000)
            }
        }
    }

    // MARK: - Storage Statistics Section

    private var storageStatisticsHeader: some View {
        HStack {
            Text(localeStore.t("storage_statistics"))
                .font(theme.font(size: 14, weight: .semibold))
                .foregroundStyle(theme.sectionTitleColor)
            Spacer()
            CrossPasteAnimatedSegmentedControl(
                items: [false, true],
                selectedItem: storageStore.taggedOnlyStatistics,
                label: { taggedOnly in
                    localeStore.t(taggedOnly ? "tagged" : "all")
                }
            ) { taggedOnly in
                storageStore.setTaggedOnlyStatistics(taggedOnly)
            }
        }
        .padding(.horizontal, CrossPasteUISize.tiny)
        .padding(.bottom, CrossPasteUISize.tiny3X)
    }

    private var storageStatisticsCard: some View {
        let stats = storageStore.statistics
        let rows: [(key: String, icon: CrossPasteIcon, color: Color, count: Int64?, size: String?)] = [
            ("pasteboard", .tag, Color(argb: theme.iconColors.blue.color), stats?.pasteCount, stats?.pasteSizeFormatted),
            ("text", .article, Color(argb: theme.palette.pasteTypeIcons.text.color), stats?.textCount, stats?.textSizeFormatted),
            ("color", .palette, Color(argb: theme.palette.pasteTypeIcons.color.color), stats?.colorCount, stats?.colorSizeFormatted),
            ("link", .link, Color(argb: theme.palette.pasteTypeIcons.url.color), stats?.urlCount, stats?.urlSizeFormatted),
            ("html", .code, Color(argb: theme.palette.pasteTypeIcons.html.color), stats?.htmlCount, stats?.htmlSizeFormatted),
            ("rtf", .docs, Color(argb: theme.palette.pasteTypeIcons.rtf.color), stats?.rtfCount, stats?.rtfSizeFormatted),
            ("image", .image, Color(argb: theme.palette.pasteTypeIcons.image.color), stats?.imageCount, stats?.imageSizeFormatted),
            ("file", .folder, Color(argb: theme.palette.pasteTypeIcons.file.color), stats?.fileCount, stats?.fileSizeFormatted),
        ]

        return SettingSectionCard {
            // Table header (`48 pt` height)
            HStack(spacing: 0) {
                Text(localeStore.t("type"))
                    .font(theme.font(size: 13, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text(localeStore.t("count"))
                    .font(theme.font(size: 13, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .frame(width: 72, alignment: .trailing)
                Text(localeStore.t("size"))
                    .font(theme.font(size: 13, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .frame(width: 96, alignment: .trailing)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .frame(height: CrossPasteUISize.xxxxLarge)

            SettingRowDivider(leadingInset: 0)

            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                HStack(spacing: 0) {
                    HStack(spacing: CrossPasteUISize.xLarge) {
                        CrossPasteIconView(row.icon, size: CrossPasteUISize.large2X)
                            .foregroundStyle(row.color)
                        Text(localeStore.t(row.key))
                            .font(theme.font(size: 14, weight: .medium))
                            .foregroundStyle(theme.onSurface)
                            .lineLimit(1)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)

                    Group {
                        if let count = row.count {
                            Text("\(count)")
                                .font(.system(size: 13, design: .monospaced))
                                .foregroundStyle(theme.onSurfaceVariant)
                        } else {
                            ProgressView()
                                .controlSize(.small)
                        }
                    }
                    .frame(width: 72, alignment: .trailing)

                    Group {
                        if let size = row.size {
                            Text(size)
                                .font(.system(size: 13, design: .monospaced))
                                .foregroundStyle(theme.onSurfaceVariant)
                        } else {
                            ProgressView()
                                .controlSize(.small)
                        }
                    }
                    .frame(width: 96, alignment: .trailing)
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .frame(height: CrossPasteUISize.xxxxLarge)

                if index < rows.count - 1 {
                    SettingRowDivider(leadingInset: CrossPasteUISize.xxxLarge)
                }
            }

            SettingRowDivider(leadingInset: 0)

            // Clear all untagged items row
            HStack(spacing: CrossPasteUISize.medium) {
                SettingIconBadge(icon: .delete, iconColor: theme.iconColors.red)
                Text(localeStore.t("clear_untagged_pasteboards"))
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(2)
                Spacer(minLength: CrossPasteUISize.tiny)
                StorageActionPillButton(
                    title: localeStore.t("clear_now"),
                    style: .destructive,
                    isEnabled: !storageStore.isClearingUntagged
                ) {
                    storageStore.showClearConfirmDialog = true
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, 12)
            .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
        }
    }

    // MARK: - Storage Directory Section (`DesktopStoragePathManager.kt`)

    private func storageDirectoryCard(snapshot s: SettingsSnapshot) -> some View {
        let displayPath = s.effectiveStoragePath.isEmpty ? "Default" : s.effectiveStoragePath
        let subtitleKey = s.useDefaultStoragePath ? "storage_path_default" : "storage_path_custom"
        return SettingSectionCard {
            HStack(spacing: CrossPasteUISize.medium) {
                SettingIconBadge(icon: .folder, iconColor: theme.iconColors.amber)
                VStack(alignment: .leading, spacing: 3) {
                    Text(displayPath)
                        .font(theme.font(size: 13.5, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .lineLimit(2)
                        .truncationMode(.middle)
                        .help(displayPath)
                    Text(localeStore.t(subtitleKey))
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(1)
                }
                Spacer(minLength: CrossPasteUISize.tiny)
                StorageActionPillButton(
                    title: localeStore.t("change"),
                    style: .tonal,
                    isEnabled: !storageStore.isMigrating
                ) {
                    storageStore.chooseMigrationDirectory(
                        currentPath: s.effectiveStoragePath,
                        localeStore: localeStore,
                        notificationStore: notificationStore
                    )
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, 12)
            .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
        }
    }

    // MARK: - Size Limits Section (`SizeLimitsCard`)

    private func sizeLimitsCard(snapshot s: SettingsSnapshot) -> some View {
        let resolvedDest = s.resolvedLargeFileDestinationPath.isEmpty
            ? s.largeFileDestinationPath
            : s.resolvedLargeFileDestinationPath
        let hasCustomDest = !s.largeFileDestinationPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty

        return SettingSectionCard {
            SettingCounterRow(
                title: localeStore.t("max_non_file_paste_size"),
                subtitle: localeStore.t("max_non_file_paste_size_desc"),
                icon: .title,
                iconColor: theme.iconColors.cyan,
                isSmall: false,
                value: s.maxNonFilePasteSizeMib,
                minimum: 1,
                maximum: 64,
                step: 1,
                unit: "MB"
            ) { nextValue in
                settingsStore.update(SettingsPatch(maxNonFilePasteSizeMib: nextValue))
            }

            SettingRowDivider()

            SettingCounterRow(
                title: localeStore.t("file_storage_limit"),
                subtitle: localeStore.t("file_storage_limit_desc"),
                icon: .archive,
                iconColor: theme.iconColors.green,
                isSmall: false,
                value: s.maxBackupFileSizeMib,
                minimum: 0,
                step: 1,
                unit: "MB"
            ) { nextValue in
                settingsStore.update(SettingsPatch(maxBackupFileSizeMib: nextValue))
            }

            SettingRowDivider()

            HStack(spacing: CrossPasteUISize.medium) {
                SettingIconBadge(icon: .download, iconColor: theme.iconColors.amber)
                VStack(alignment: .leading, spacing: 3) {
                    Text(localeStore.t("large_file_destination"))
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .lineLimit(1)
                    Text(resolvedDest)
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(2)
                        .truncationMode(.middle)
                        .help(resolvedDest)
                }
                Spacer(minLength: CrossPasteUISize.tiny)
                HStack(spacing: CrossPasteUISize.tiny) {
                    if hasCustomDest {
                        StorageActionPillButton(
                            title: localeStore.t("use_default_folder"),
                            style: .text
                        ) {
                            settingsStore.update(SettingsPatch(largeFileDestinationPath: ""))
                        }
                    }
                    StorageActionPillButton(
                        title: localeStore.t("change"),
                        style: .tonal
                    ) {
                        storageStore.chooseLargeFileDestination(
                            currentPath: resolvedDest,
                            settingsStore: settingsStore,
                            localeStore: localeStore,
                            notificationStore: notificationStore
                        )
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, 12)
            .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
        }
    }

    // MARK: - Automatic Cleanup Section

    private func autoCleanupCard(snapshot s: SettingsSnapshot) -> some View {
        let retentionOptions = storageStore.cleanTimeOptions.map { option in
            (option.index, "\(option.quantity) \(localeStore.t(option.unitKey))")
        }
        let textRetentionOptions: [(Int32, String)] = storageStore
            .textRetentionOptions(for: s.textRetentionMinutes)
            .map { option in
                let label = option.quantity == 0
                    ? localeStore.t(option.unitKey)
                    : "\(option.quantity) \(localeStore.t(option.unitKey))"
                return (option.minutes, label)
            }

        return SettingSectionCard {
            SettingSwitchRow(
                title: localeStore.t("expiration_cleanup"),
                icon: .hourglassEmpty,
                iconColor: theme.iconColors.amber,
                isOn: s.enableExpirationCleanup
            ) { enabled in
                settingsStore.update(SettingsPatch(enableExpirationCleanup: enabled))
            }

            if s.enableExpirationCleanup {
                SettingRowDivider()
                StorageDropdownRow(
                    title: localeStore.t("text_retention_period"),
                    subtitle: localeStore.t("text_retention_period_desc"),
                    icon: .article,
                    iconColor: theme.iconColors.blue,
                    selectedIndex: s.textRetentionMinutes,
                    options: textRetentionOptions
                ) { nextMinutes in
                    settingsStore.update(SettingsPatch(textRetentionMinutes: nextMinutes))
                }

                if s.textRetentionMinutes > 0 {
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("clear_clipboard_on_text_expire"),
                        subtitle: localeStore.t("clear_clipboard_on_text_expire_desc"),
                        icon: .contentPaste,
                        iconColor: theme.iconColors.cyan,
                        isOn: s.clearSystemClipboardOnExpire
                    ) { enabled in
                        settingsStore.update(SettingsPatch(clearSystemClipboardOnExpire: enabled))
                    }
                }

                SettingRowDivider()
                StorageDropdownRow(
                    title: localeStore.t("image_retention_period"),
                    icon: .image,
                    iconColor: theme.iconColors.green,
                    selectedIndex: s.imageCleanTimeIndex,
                    options: retentionOptions
                ) { nextIndex in
                    settingsStore.update(SettingsPatch(imageCleanTimeIndex: nextIndex))
                }

                SettingRowDivider()
                StorageDropdownRow(
                    title: localeStore.t("file_retention_period"),
                    icon: .docs,
                    iconColor: theme.iconColors.purple,
                    selectedIndex: s.fileCleanTimeIndex,
                    options: retentionOptions
                ) { nextIndex in
                    settingsStore.update(SettingsPatch(fileCleanTimeIndex: nextIndex))
                }
            }

            SettingRowDivider()

            SettingSwitchRow(
                title: localeStore.t("threshold_cleanup"),
                icon: .autoDelete,
                iconColor: theme.iconColors.red,
                isOn: s.enableThresholdCleanup
            ) { enabled in
                settingsStore.update(SettingsPatch(enableThresholdCleanup: enabled))
            }

            if s.enableThresholdCleanup {
                SettingRowDivider()
                SettingCounterRow(
                    title: localeStore.t("maximum_storage"),
                    icon: .storage,
                    iconColor: theme.iconColors.blue,
                    isSmall: false,
                    value: s.maxStorageMib,
                    minimum: 256,
                    step: 1,
                    unit: "MB",
                    commitOnSubmitOnly: true
                ) { nextValue in
                    settingsStore.update(SettingsPatch(maxStorageMib: nextValue))
                }

                SettingRowDivider()
                SettingCounterRow(
                    title: localeStore.t("cleanup_percentage"),
                    icon: .percent,
                    iconColor: theme.iconColors.yellow,
                    isSmall: false,
                    value: Int64(s.cleanupPercentage),
                    minimum: 10,
                    maximum: 50,
                    step: 1,
                    unit: "%",
                    commitOnSubmitOnly: true
                ) { nextValue in
                    settingsStore.update(SettingsPatch(cleanupPercentage: Int32(nextValue)))
                }
            }
        }
    }
}

// MARK: - Storage Modal Overlay (`ClearUntaggedConfirmDialog`, `CleaningProgressDialog`, `MigrationStorageDialog`)

public struct StorageModalOverlay: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var storageStore: StorageStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        storageStore: StorageStore,
        notificationStore: NotificationStore
    ) {
        self.localeStore = localeStore
        self.storageStore = storageStore
        self.notificationStore = notificationStore
    }

    public var body: some View {
        if storageStore.isClearingUntagged {
            modalShell(dismissOnClickOutside: false, onDismiss: {}) {
                cleaningProgressDialog
            }
        } else if storageStore.showClearConfirmDialog {
            modalShell(dismissOnClickOutside: true, onDismiss: {
                storageStore.showClearConfirmDialog = false
            }) {
                clearConfirmDialog
            }
        } else if let migrationPath = storageStore.pendingMigrationPath {
            modalShell(
                dismissOnClickOutside: !storageStore.isMigrating,
                onDismiss: { storageStore.cancelMigrationDialog() }
            ) {
                migrationDialog(targetPath: migrationPath)
            }
        }
    }

    private func modalShell<Content: View>(
        dismissOnClickOutside: Bool,
        onDismiss: @escaping () -> Void,
        @ViewBuilder content: () -> Content
    ) -> some View {
        ZStack {
            Color.black.opacity(theme.isDark ? 0.56 : 0.34)
                .ignoresSafeArea()
                .contentShape(Rectangle())
                .onTapGesture {
                    if dismissOnClickOutside {
                        onDismiss()
                    }
                }

            content()
                .frame(width: 360)
                .background(
                    RoundedRectangle(cornerRadius: 24, style: .continuous)
                        .fill(theme.surfaceContainerHigh)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 24, style: .continuous)
                        .stroke(theme.outlineVariant, lineWidth: 1)
                )
                .shadow(
                    color: Color.black.opacity(theme.isDark ? 0.45 : 0.18),
                    radius: 24,
                    x: 0,
                    y: 10
                )
        }
        .transition(.opacity)
    }

    private var clearConfirmDialog: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.delete, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.error)
                Text(localeStore.t("clear_untagged_pasteboards"))
                    .font(theme.font(size: 19, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
                Spacer(minLength: 0)
            }
            .padding(.top, CrossPasteUISize.tiny)

            Text(localeStore.t("clear_untagged_pasteboards_confirm_desc"))
                .font(theme.font(size: 13.5, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .lineSpacing(3)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, CrossPasteUISize.medium)
                .padding(.bottom, CrossPasteUISize.xLarge)

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer(minLength: 0)
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text
                ) {
                    storageStore.showClearConfirmDialog = false
                }
                CrossPasteDialogButton(
                    title: localeStore.t("delete"),
                    type: .error
                ) {
                    storageStore.clearUntaggedPastes(
                        localeStore: localeStore,
                        notificationStore: notificationStore
                    )
                }
            }
        }
        .padding(CrossPasteUISize.xLarge)
    }

    private var cleaningProgressDialog: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.delete, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.error)
                Text(localeStore.t("cleaning_in_progress"))
                    .font(theme.font(size: 19, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
                Spacer(minLength: 0)
            }
            .padding(.top, CrossPasteUISize.tiny)

            VStack(spacing: CrossPasteUISize.xLarge) {
                Text(localeStore.t("cleaning_untagged_in_progress_desc"))
                    .font(theme.font(size: 13.5, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineSpacing(3)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
                ProgressView()
                    .controlSize(.regular)
            }
            .padding(.top, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.tiny)
        }
        .padding(CrossPasteUISize.xLarge)
    }

    private func migrationDialog(targetPath: String) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.storage, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("storage_migration_title"))
                    .font(theme.font(size: 19, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
                Spacer(minLength: 0)
            }
            .padding(.top, CrossPasteUISize.tiny)

            VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                Text(localeStore.t("storage_migration_desc"))
                    .font(theme.font(size: 13.5, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineSpacing(3)
                    .fixedSize(horizontal: false, vertical: true)

                VStack(alignment: .leading, spacing: 4) {
                    Text(localeStore.t("storage_migration_path"))
                        .font(theme.font(size: 11.5, weight: .medium))
                        .foregroundStyle(theme.onSurfaceVariant)
                    Text(targetPath)
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(theme.onSurface)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .fill(theme.surfaceContainerLow)
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .stroke(theme.outlineVariant, lineWidth: 1)
                        )
                }

                if storageStore.isMigrating {
                    ProgressView(value: storageStore.migrationProgress, total: 1.0)
                        .progressViewStyle(.linear)
                        .tint(theme.primary)
                }
            }
            .padding(.top, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.xLarge)

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer(minLength: 0)
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text,
                    isEnabled: !storageStore.isMigrating
                ) {
                    storageStore.cancelMigrationDialog()
                }
                CrossPasteDialogButton(
                    title: localeStore.t("confirm"),
                    type: .tonal,
                    isEnabled: !storageStore.isMigrating,
                    isLoading: storageStore.isMigrating
                ) {
                    storageStore.confirmMigration(
                        localeStore: localeStore,
                        notificationStore: notificationStore
                    )
                }
            }
        }
        .padding(CrossPasteUISize.xLarge)
    }
}

// MARK: - Export Route (`PasteExportContentView.kt`)

public struct ExportRouteView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var storageStore: StorageStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        storageStore: StorageStore,
        notificationStore: NotificationStore
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.storageStore = storageStore
        self.notificationStore = notificationStore
    }

    public var body: some View {
        VStack(spacing: 0) {
            MainWindowScrollView {
                VStack(spacing: CrossPasteUISize.tiny) {
                    SettingSectionHeader(title: localeStore.t("select_export_type"))

                    SettingSectionCard {
                        WrappingFlowLayout(spacing: CrossPasteUISize.tiny) {
                            ForEach(StorageStore.exportableKinds, id: \.self) { kind in
                                ExportTypeChipView(
                                    kind: kind,
                                    label: localeStore.t(Self.labelKey(for: kind)),
                                    isSelected: storageStore.exportSelectedKinds.contains(kind),
                                    isEnabled: !storageStore.isExporting
                                ) {
                                    storageStore.toggleExportKind(kind)
                                }
                            }
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .padding(.vertical, CrossPasteUISize.small2X)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }

                    SettingSectionHeader(
                        title: localeStore.t("advanced_filtering"),
                        topPadding: CrossPasteUISize.medium
                    )

                    SettingSectionCard {
                        SettingSwitchRow(
                            title: localeStore.t("export_tagged_only"),
                            icon: .sell,
                            iconColor: theme.iconColors.green,
                            isOn: storageStore.exportTaggedOnly
                        ) { enabled in
                            guard !storageStore.isExporting else { return }
                            storageStore.exportTaggedOnly = enabled
                        }
                        .disabled(storageStore.isExporting)

                        SettingRowDivider()

                        SettingSwitchRow(
                            title: localeStore.t("max_back_up_file_size"),
                            icon: .storage,
                            iconColor: theme.iconColors.amber,
                            isOn: storageStore.exportSizeFilterEnabled
                        ) { enabled in
                            guard !storageStore.isExporting else { return }
                            storageStore.exportSizeFilterEnabled = enabled
                        }
                        .disabled(storageStore.isExporting)

                        if storageStore.exportSizeFilterEnabled {
                            SettingRowDivider()
                            SettingCounterRow(
                                title: localeStore.t("max_back_up_file_size"),
                                icon: .storage,
                                iconColor: theme.iconColors.amber,
                                isSmall: false,
                                value: Int64(storageStore.exportMaxFileSizeMib),
                                minimum: 0,
                                step: 1,
                                unit: "MB",
                                isEnabled: !storageStore.isExporting
                            ) { nextValue in
                                storageStore.exportMaxFileSizeMib = Int(nextValue)
                            }
                        }
                    }
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.bottom, CrossPasteUISize.medium)
            }

            // Bottom action bar (`InnerScaffold.bottomBar`)
            VStack(spacing: CrossPasteUISize.tiny) {
                if storageStore.isExporting {
                    ProgressView(value: storageStore.exportProgress, total: 1.0)
                        .progressViewStyle(.linear)
                        .tint(theme.primary)
                        .padding(.horizontal, CrossPasteUISize.tiny)
                }
                Button {
                    storageStore.chooseExportDirectoryAndStart(notificationStore: notificationStore)
                } label: {
                    Text(
                        storageStore.isExporting
                            ? "\(Int(storageStore.exportProgress * 100))%"
                            : localeStore.t("export")
                    )
                    .font(theme.font(size: 14, weight: .semibold))
                    .foregroundStyle(
                        storageStore.isExporting || storageStore.exportSelectedKinds.isEmpty
                            ? theme.onSurface.opacity(0.38)
                            : theme.onPrimary
                    )
                    .frame(maxWidth: .infinity)
                    .frame(height: 40)
                    .background(
                        Capsule()
                            .fill(
                                storageStore.isExporting || storageStore.exportSelectedKinds.isEmpty
                                    ? theme.onSurface.opacity(0.12)
                                    : theme.primary
                            )
                    )
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .disabled(storageStore.isExporting || storageStore.exportSelectedKinds.isEmpty)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, CrossPasteUISize.small2X)
        }
        .onAppear {
            storageStore.syncDefaultExportLimitIfUnset(Int(settingsStore.snapshot.maxSyncFileSizeMib))
        }
    }

    public static func labelKey(for kind: PasteKind) -> String {
        switch kind {
        case .text: return "text"
        case .url: return "link"
        case .html: return "html"
        case .rtf: return "rtf"
        case .image: return "image"
        case .file: return "file"
        case .color: return "color"
        case .unknown: return "text"
        }
    }
}

// MARK: - Import Route (`PasteImportContentView.kt`)

public struct ImportRouteView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var storageStore: StorageStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        storageStore: StorageStore,
        notificationStore: NotificationStore
    ) {
        self.localeStore = localeStore
        self.storageStore = storageStore
        self.notificationStore = notificationStore
    }

    public var body: some View {
        VStack(spacing: 0) {
            MainWindowScrollView {
                VStack(spacing: CrossPasteUISize.medium) {
                    SettingSectionCard {
                        if let url = storageStore.selectedImportURL {
                            selectedFileRow(url: url)
                        } else {
                            emptyFilePicker
                        }
                    }

                    if let outcome = storageStore.importOutcome {
                        importOutcomeCard(outcome: outcome)
                    }

                    inlineAlertCard(
                        title: localeStore.t("import_data_merge_notice"),
                        message: nil,
                        messageType: .info,
                        onDismiss: nil
                    )
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.bottom, CrossPasteUISize.medium)
            }

            // Bottom action bar (`ImportBottomBar`)
            VStack(spacing: CrossPasteUISize.tiny) {
                if storageStore.isImporting {
                    ProgressView(value: storageStore.importProgress, total: 1.0)
                        .progressViewStyle(.linear)
                        .tint(theme.primary)
                        .padding(.horizontal, CrossPasteUISize.tiny)
                }
                let canImport = storageStore.selectedImportURL != nil && !storageStore.isImporting
                Button {
                    storageStore.startImport(notificationStore: notificationStore)
                } label: {
                    Text(
                        storageStore.isImporting
                            ? localeStore.t(
                                "importing_progress",
                                ["percent": "\(Int(storageStore.importProgress * 100))"]
                            )
                            : localeStore.t("import")
                    )
                    .font(theme.font(size: 14, weight: .semibold))
                    .foregroundStyle(canImport ? theme.onPrimary : theme.onSurface.opacity(0.38))
                    .frame(maxWidth: .infinity)
                    .frame(height: 40)
                    .background(
                        Capsule()
                            .fill(canImport ? theme.primary : theme.onSurface.opacity(0.12))
                    )
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .disabled(!canImport)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, CrossPasteUISize.small2X)
        }
    }

    private var emptyFilePicker: some View {
        VStack(spacing: 0) {
            ZStack {
                RoundedRectangle(cornerRadius: CrossPasteUISize.xxLarge, style: .continuous)
                    .fill(theme.primaryContainer)
                    .frame(width: 64, height: 64)
                CrossPasteIconView(.uploadFile, size: 32)
                    .foregroundStyle(theme.onPrimaryContainer)
            }

            Text(localeStore.t("select_import_file"))
                .font(theme.font(size: 16, weight: .medium))
                .foregroundStyle(theme.onSurface)
                .multilineTextAlignment(.center)
                .padding(.top, CrossPasteUISize.medium)

            Text(localeStore.t("import_file_hint"))
                .font(theme.font(size: 12.5, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .multilineTextAlignment(.center)
                .padding(.top, CrossPasteUISize.tiny3X)

            Button {
                storageStore.chooseImportFile()
            } label: {
                Text(localeStore.t("browse_files"))
                    .font(theme.font(size: 13.5, weight: .semibold))
                    .foregroundStyle(theme.onPrimary)
                    .padding(.horizontal, 20)
                    .frame(height: 36)
                    .background(Capsule().fill(theme.primary))
            }
            .buttonStyle(.plain)
            .padding(.top, CrossPasteUISize.medium)
        }
        .padding(.vertical, CrossPasteUISize.xLarge)
        .padding(.horizontal, CrossPasteUISize.medium)
        .frame(maxWidth: .infinity)
    }

    private func selectedFileRow(url: URL) -> some View {
        let sizeText = StorageStore.formattedFileSize(at: url)
        let parentPath = url.deletingLastPathComponent().path
        let details = parentPath.isEmpty ? sizeText : "\(sizeText) · \(parentPath)"
        let enabled = !storageStore.isImporting

        return HStack(spacing: CrossPasteUISize.medium) {
            SettingIconBadge(icon: .folderZip, iconColor: theme.iconColors.amber)
            VStack(alignment: .leading, spacing: 3) {
                Text(url.lastPathComponent)
                    .font(theme.font(size: 14, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(details)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(details)
            }
            Spacer(minLength: CrossPasteUISize.tiny)
            HStack(spacing: 4) {
                StorageActionPillButton(
                    title: localeStore.t("change"),
                    style: .text,
                    isEnabled: enabled
                ) {
                    storageStore.chooseImportFile()
                }
                Button {
                    storageStore.clearSelectedImportFile()
                } label: {
                    CrossPasteIconView(.close, size: CrossPasteUISize.large)
                        .foregroundStyle(enabled ? theme.onSurfaceVariant : theme.onSurface.opacity(0.3))
                        .frame(width: 28, height: 28)
                        .contentShape(Circle())
                }
                .buttonStyle(.plain)
                .disabled(!enabled)
                .help(localeStore.t("remove"))
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 12)
        .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
    }

    private func importOutcomeCard(outcome: ImportOutcomeModel) -> some View {
        let (title, messageType): (String, NotificationMessageType) = {
            switch outcome.result {
            case .failed:
                return (localeStore.t("import_fail"), .error)
            case let .completed(successCount, totalCount):
                if totalCount == 0 {
                    return (localeStore.t("nothing_to_import"), .warning)
                } else if successCount == 0 {
                    return (localeStore.t("import_fail"), .error)
                } else if successCount < totalCount {
                    return (
                        localeStore.t(
                            "import_result_partial",
                            ["imported": "\(successCount)", "total": "\(totalCount)"]
                        ),
                        .warning
                    )
                } else {
                    return (
                        localeStore.t("import_result_all", ["count": "\(successCount)"]),
                        .success
                    )
                }
            }
        }()

        return inlineAlertCard(
            title: title,
            message: outcome.fileName,
            messageType: messageType
        ) {
            storageStore.dismissImportOutcome()
        }
    }

    private func inlineAlertCard(
        title: String,
        message: String?,
        messageType: NotificationMessageType,
        onDismiss: (() -> Void)?
    ) -> some View {
        let (icon, accent, containerBg, containerFg): (CrossPasteIcon, Color, Color, Color) = {
            switch messageType {
            case .info:
                return (.infoFilled, theme.infoColor, theme.infoContainer, theme.infoOnContainer)
            case .success:
                return (.checkCircleFilled, theme.successColor, theme.successContainer, theme.successOnContainer)
            case .warning:
                return (.warningFilled, theme.warningColor, theme.warningContainer, theme.warningOnContainer)
            case .error:
                return (.errorFilled, theme.error, theme.errorContainer, theme.onErrorContainer)
            }
        }()

        return HStack(alignment: message == nil ? .center : .top, spacing: CrossPasteUISize.small2X) {
            CrossPasteIconView(icon, size: 18)
                .foregroundStyle(accent)
                .padding(.top, message == nil ? 0 : 1)

            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(theme.font(size: 13, weight: .medium))
                    .foregroundStyle(containerFg)
                    .fixedSize(horizontal: false, vertical: true)
                if let message, !message.isEmpty {
                    Text(message)
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(containerFg.opacity(0.8))
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }

            Spacer(minLength: 4)

            if let onDismiss {
                Button(action: onDismiss) {
                    CrossPasteIconView(.close, size: 14)
                        .foregroundStyle(containerFg.opacity(0.8))
                        .frame(width: 24, height: 24)
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .background(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(containerBg)
        )
    }
}

// MARK: - Supporting Controls

private enum StorageActionPillStyle {
    case tonal
    case text
    case destructive
}

private struct StorageActionPillButton: View {
    let title: String
    let style: StorageActionPillStyle
    var isEnabled: Bool = true
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(theme.font(size: 12, weight: .semibold))
                .foregroundStyle(foreground)
                .lineLimit(1)
                .padding(.horizontal, CrossPasteUISize.small2X)
                .frame(height: CrossPasteUISize.xxLarge)
                .background(Capsule().fill(background))
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .disabled(!isEnabled)
        .onHover { isHovered = $0 }
    }

    private var background: Color {
        guard isEnabled else { return theme.onSurface.opacity(0.10) }
        switch style {
        case .tonal:
            return isHovered ? theme.secondaryContainer.opacity(0.85) : theme.secondaryContainer
        case .text:
            return isHovered ? theme.primary.opacity(0.08) : Color.clear
        case .destructive:
            return isHovered ? theme.error.opacity(0.88) : theme.error
        }
    }

    private var foreground: Color {
        guard isEnabled else { return theme.onSurface.opacity(0.38) }
        switch style {
        case .tonal: return theme.onSecondaryContainer
        case .text: return theme.primary
        case .destructive: return theme.onError
        }
    }
}

private struct StorageDropdownRow: View {
    let title: String
    var subtitle: String? = nil
    let icon: CrossPasteIcon
    let iconColor: IconColorPair
    let selectedIndex: Int32
    let options: [(Int32, String)]
    let onSelect: (Int32) -> Void

    @Environment(\.crossPasteTheme) private var theme

    private var selectedLabel: String {
        options.first(where: { $0.0 == selectedIndex })?.1
            ?? options.first?.1
            ?? ""
    }

    var body: some View {
        HStack(spacing: CrossPasteUISize.medium) {
            SettingIconBadge(icon: icon, iconColor: iconColor)
            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: CrossPasteUISize.tiny)
            Menu {
                ForEach(options, id: \.0) { index, label in
                    Button {
                        onSelect(index)
                    } label: {
                        if index == selectedIndex {
                            Label(label, systemImage: "checkmark")
                        } else {
                            Text(label)
                        }
                    }
                }
            } label: {
                HStack(spacing: 4) {
                    Text(selectedLabel)
                        .font(theme.font(size: 13, weight: .medium))
                        .foregroundStyle(theme.onSurface)
                    CrossPasteIconView(.expandMore, size: 16)
                        .foregroundStyle(theme.onSurfaceVariant)
                }
                .padding(.horizontal, 12)
                .frame(height: 32)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(theme.surfaceContainerHighest)
                )
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 12)
        .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
    }
}

private struct ExportTypeChipView: View {
    let kind: PasteKind
    let label: String
    let isSelected: Bool
    let isEnabled: Bool
    let onToggle: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    private var typeIcon: CrossPasteIcon {
        switch kind {
        case .text, .unknown: return .article
        case .url: return .link
        case .html: return .code
        case .rtf: return .docs
        case .image: return .image
        case .file: return .folder
        case .color: return .palette
        }
    }

    private var chipColors: (fg: Color, bg: Color) {
        let pair: IconColorPair
        switch kind {
        case .text, .unknown: pair = theme.palette.pasteTypeIcons.text
        case .url: pair = theme.palette.pasteTypeIcons.url
        case .html: pair = theme.palette.pasteTypeIcons.html
        case .rtf: pair = theme.palette.pasteTypeIcons.rtf
        case .image: pair = theme.palette.pasteTypeIcons.image
        case .file: pair = theme.palette.pasteTypeIcons.file
        case .color: pair = theme.palette.pasteTypeIcons.color
        }
        return (Color(argb: pair.color), Color(argb: pair.bgColor))
    }

    var body: some View {
        let colors = chipColors
        Button(action: onToggle) {
            HStack(spacing: 6) {
                CrossPasteIconView(typeIcon, size: CrossPasteUISize.large)
                    .foregroundStyle(isSelected ? colors.fg : theme.onSurfaceVariant)
                Text(label)
                    .font(theme.font(size: 12.5, weight: isSelected ? .medium : .regular))
                    .foregroundStyle(isSelected ? colors.fg : theme.onSurface)
                    .lineLimit(1)
            }
            .padding(.horizontal, 12)
            .frame(height: CrossPasteUISize.xxLarge)
            .background(
                Capsule().fill(isSelected ? colors.bg : Color.clear)
            )
            .overlay(
                Capsule()
                    .stroke(isSelected ? Color.clear : theme.outlineVariant, lineWidth: 1)
            )
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .disabled(!isEnabled)
        .opacity(isEnabled ? 1.0 : 0.55)
    }
}

/// Horizontal wrapping layout matching Compose `FlowRow`.
private struct WrappingFlowLayout: Layout {
    var spacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let maxWidth = proposal.width ?? .infinity
        var x: CGFloat = 0
        var y: CGFloat = 0
        var lineHeight: CGFloat = 0
        var usedWidth: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > 0 && x + size.width > maxWidth {
                x = 0
                y += lineHeight + spacing
                lineHeight = 0
            }
            lineHeight = max(lineHeight, size.height)
            x += size.width + spacing
            usedWidth = max(usedWidth, min(x - spacing, maxWidth))
        }
        return CGSize(width: usedWidth, height: y + lineHeight)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        var y = bounds.minY
        var lineHeight: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > bounds.minX && x + size.width > bounds.maxX {
                x = bounds.minX
                y += lineHeight + spacing
                lineHeight = 0
            }
            subview.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
            lineHeight = max(lineHeight, size.height)
            x += size.width + spacing
        }
    }
}
