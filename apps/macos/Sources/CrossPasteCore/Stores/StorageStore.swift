import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI
import UniformTypeIdentifiers

/// Persisted import result card state surviving navigation away and back (Kotlin `ImportOutcome`).
public struct ImportOutcomeModel: Equatable, Sendable {
    public let fileName: String
    public let result: ImportResult

    public init(fileName: String, result: ImportResult) {
        self.fileName = fileName
        self.result = result
    }
}

/// Shared observable store driving Storage Settings (statistics, cleanup, directory migration,
/// large-file destination validation) and the Import / Export pages.
///
/// Lives at Main Window / AppDelegate scope so active export/import progress and selected `.data`
/// files survive route switches (matching Kotlin `PasteImportSelection`).
@MainActor
public final class StorageStore: ObservableObject {
    // MARK: - Storage Statistics & Cleanup
    @Published public var statistics: StorageStatisticsViewModel?
    @Published public var taggedOnlyStatistics: Bool = false
    @Published public var showClearConfirmDialog: Bool = false
    @Published public var isClearingUntagged: Bool = false

    // MARK: - Storage Migration
    @Published public var pendingMigrationPath: String?
    @Published public var isMigrating: Bool = false
    @Published public var migrationProgress: Double = 0.0

    // MARK: - Export State
    @Published public var exportSelectedKinds: Set<PasteKind> = Set(StorageStore.exportableKinds)
    @Published public var exportTaggedOnly: Bool = false
    @Published public var exportSizeFilterEnabled: Bool = false
    @Published public var exportMaxFileSizeMib: Int = 512
    @Published public var isExporting: Bool = false
    @Published public var exportProgress: Double = 0.0

    // MARK: - Import State (`PasteImportSelection`)
    @Published public var selectedImportURL: URL?
    @Published public var isImporting: Bool = false
    @Published public var importProgress: Double = 0.0
    @Published public var importOutcome: ImportOutcomeModel?

    public static let exportableKinds: [PasteKind] = [
        .text, .url, .html, .rtf, .image, .file, .color,
    ]

    public let cleanTimeOptions: [CleanTimeOptionViewModel] = CrossPasteFFI.cleanTimeOptions()
    public let textRetentionOptions: [TextRetentionOptionViewModel] = CrossPasteFFI.textRetentionOptions()

    public func textRetentionOptions(for selectedMinutes: Int32) -> [TextRetentionOptionViewModel] {
        CrossPasteFFI.textRetentionOptionsForSelection(selectedMinutes: selectedMinutes)
    }

    private var host: AppHostProtocol?
    private var migrationProgressTask: Task<Void, Never>?
    private var activeExportListener: TransferProgressListenerBridge?
    private var activeImportListener: TransferProgressListenerBridge?
    private var hasSyncedDefaultExportLimit = false

    public var onRequestRelaunchAfterMigration: (() -> Void)?
    /// Invoked when storage migration failed *after* shutting down the underlying `AppHost`
    /// (leaving the origin store untouched and `app.lock` released), so the app delegate can
    /// restart a live `AppHost` and re-attach all stores before showing the failure toast.
    public var onRecoverAfterMigrationFailure: ((String) -> Void)?

    public init() {}

    public func attach(host: AppHostProtocol, defaultMaxSyncFileSizeMib: Int? = nil) {
        self.host = host
        if let limit = defaultMaxSyncFileSizeMib, !hasSyncedDefaultExportLimit {
            self.exportMaxFileSizeMib = max(0, limit)
            self.hasSyncedDefaultExportLimit = true
        }
    }

    public func detach() {
        migrationProgressTask?.cancel()
        migrationProgressTask = nil
        activeExportListener?.invalidate()
        activeExportListener = nil
        activeImportListener?.invalidate()
        activeImportListener = nil
        host = nil
    }

    public func syncDefaultExportLimitIfUnset(_ limitMib: Int) {
        guard !hasSyncedDefaultExportLimit else { return }
        exportMaxFileSizeMib = max(0, limitMib)
        hasSyncedDefaultExportLimit = true
    }

    // MARK: - Statistics & Clear Untagged

    public func refreshStatistics() {
        guard let host else { return }
        let taggedOnly = taggedOnlyStatistics
        Task.detached(priority: .userInitiated) {
            let stats = try? host.getStorageStatistics(taggedOnly: taggedOnly)
            await MainActor.run { [weak self] in
                guard let self, self.taggedOnlyStatistics == taggedOnly else { return }
                if let stats {
                    self.statistics = stats
                }
            }
        }
    }

    public func setTaggedOnlyStatistics(_ taggedOnly: Bool) {
        guard taggedOnlyStatistics != taggedOnly else { return }
        taggedOnlyStatistics = taggedOnly
        refreshStatistics()
    }

    public func clearUntaggedPastes(
        localeStore: LocaleStore,
        notificationStore: NotificationStore
    ) {
        guard let host, !isClearingUntagged else { return }
        showClearConfirmDialog = false
        isClearingUntagged = true

        Task.detached(priority: .userInitiated) {
            let result = Result { try host.clearUntaggedPastes() }
            await MainActor.run { [weak self] in
                guard let self else { return }
                self.isClearingUntagged = false
                if case let .failure(error) = result {
                    notificationStore.pushLocal(
                        title: Self.describeError(error),
                        messageType: .error
                    )
                }
                self.refreshStatistics()
            }
        }
    }

    // MARK: - Large File Destination

    public func chooseLargeFileDestination(
        currentPath: String,
        settingsStore: SettingsStore,
        localeStore: LocaleStore,
        notificationStore: NotificationStore
    ) {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        if !currentPath.isEmpty {
            panel.directoryURL = URL(fileURLWithPath: currentPath, isDirectory: true)
        }
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let selectedPath = url.path

        if let host {
            do {
                if let errorKey = try host.validateLargeFileDestination(path: selectedPath) {
                    notificationStore.pushLocal(
                        title: localeStore.t(errorKey),
                        messageType: .error,
                        durationMs: nil
                    )
                    return
                }
            } catch {
                notificationStore.pushLocal(
                    title: Self.describeError(error),
                    messageType: .error,
                    durationMs: nil
                )
                return
            }
        }

        settingsStore.update(SettingsPatch(largeFileDestinationPath: selectedPath))
    }

    // MARK: - Storage Directory Migration

    public func chooseMigrationDirectory(
        currentPath: String,
        localeStore: LocaleStore,
        notificationStore: NotificationStore
    ) {
        guard !isMigrating else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        if !currentPath.isEmpty {
            panel.directoryURL = URL(fileURLWithPath: currentPath, isDirectory: true)
        }
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let selectedPath = url.path

        if let host {
            do {
                if let errorKey = try host.checkStorageMigrationPath(path: selectedPath) {
                    notificationStore.pushLocal(
                        title: Self.translateOrRaw(errorKey, localeStore: localeStore),
                        messageType: .error,
                        durationMs: nil
                    )
                    return
                }
            } catch {
                notificationStore.pushLocal(
                    title: Self.describeError(error),
                    messageType: .error,
                    durationMs: nil
                )
                return
            }
        }

        pendingMigrationPath = selectedPath
    }

    public func cancelMigrationDialog() {
        guard !isMigrating else { return }
        pendingMigrationPath = nil
    }

    public func confirmMigration(
        localeStore: LocaleStore,
        notificationStore: NotificationStore
    ) {
        guard let targetPath = pendingMigrationPath, let host, !isMigrating else { return }
        isMigrating = true
        migrationProgress = 0.05

        migrationProgressTask?.cancel()
        migrationProgressTask = Task { @MainActor [weak self] in
            while let self, self.isMigrating, self.migrationProgress < 0.95 {
                try? await Task.sleep(nanoseconds: 100_000_000)
                guard !Task.isCancelled, self.isMigrating else { break }
                self.migrationProgress = min(0.95, self.migrationProgress + 0.015)
            }
        }

        Task.detached(priority: .userInitiated) {
            let result = Result { try host.migrateStorageAndShutdown(targetPath: targetPath) }
            let hostStoppedAfterFailure: Bool = {
                if case .failure = result {
                    return !host.isRunning()
                }
                return false
            }()
            await MainActor.run { [weak self] in
                guard let self else { return }
                self.migrationProgressTask?.cancel()
                self.migrationProgressTask = nil

                switch result {
                case .success:
                    self.migrationProgress = 1.0
                    Task { @MainActor [weak self] in
                        try? await Task.sleep(nanoseconds: 350_000_000)
                        guard let self else { return }
                        self.isMigrating = false
                        self.pendingMigrationPath = nil
                        self.onRequestRelaunchAfterMigration?()
                    }
                case let .failure(error):
                    self.isMigrating = false
                    self.migrationProgress = 0.0
                    self.pendingMigrationPath = nil
                    let message: String
                    if case let CrossPasteError.InvalidInput(key) = error {
                        message = Self.translateOrRaw(key, localeStore: localeStore)
                    } else {
                        message = Self.describeError(error)
                    }
                    if hostStoppedAfterFailure, let recover = self.onRecoverAfterMigrationFailure {
                        recover(message)
                    } else {
                        notificationStore.pushLocal(
                            title: message,
                            messageType: .error,
                            durationMs: nil
                        )
                    }
                }
            }
        }
    }

    // MARK: - Export

    public func toggleExportKind(_ kind: PasteKind) {
        guard !isExporting else { return }
        if exportSelectedKinds.contains(kind) {
            exportSelectedKinds.remove(kind)
        } else {
            exportSelectedKinds.insert(kind)
        }
    }

    public func chooseExportDirectoryAndStart(notificationStore: NotificationStore) {
        guard !isExporting, !exportSelectedKinds.isEmpty else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        guard panel.runModal() == .OK, let dirURL = panel.url else { return }
        startExport(toDirectory: dirURL, notificationStore: notificationStore)
    }

    public func startExport(toDirectory dirURL: URL, notificationStore: NotificationStore) {
        guard let host, !isExporting, !exportSelectedKinds.isEmpty else { return }
        isExporting = true
        exportProgress = 0.0

        let orderedKinds = Self.exportableKinds.filter { exportSelectedKinds.contains($0) }
        let request = ExportRequest(
            kinds: orderedKinds,
            onlyTagged: exportTaggedOnly,
            maxFileSizeMib: exportSizeFilterEnabled ? Int64(max(0, exportMaxFileSizeMib)) : nil,
            exportDir: dirURL.path
        )
        activeExportListener?.invalidate()
        let listener = TransferProgressListenerBridge { [weak self] value in
            guard let self, self.isExporting else { return }
            self.exportProgress = value
        }
        activeExportListener = listener

        Task.detached(priority: .userInitiated) {
            let result = Result { try host.exportPastes(request: request, listener: listener) }
            await MainActor.run { [weak self] in
                listener.invalidate()
                guard let self else { return }
                if self.activeExportListener === listener {
                    self.activeExportListener = nil
                }
                self.isExporting = false
                self.exportProgress = 0.0
                if case let .failure(error) = result {
                    notificationStore.pushLocal(
                        title: Self.describeError(error),
                        messageType: .error
                    )
                }
            }
        }
    }

    // MARK: - Import (`PasteImportSelection`)

    public func chooseImportFile() {
        guard !isImporting else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        if let dataType = UTType(filenameExtension: "data") {
            panel.allowedContentTypes = [dataType]
        }
        guard panel.runModal() == .OK, let url = panel.url else { return }
        selectImportFile(url)
    }

    public func selectImportFile(_ url: URL) {
        guard !isImporting else { return }
        selectedImportURL = url
        importOutcome = nil
    }

    public func clearSelectedImportFile() {
        guard !isImporting else { return }
        selectedImportURL = nil
    }

    public func dismissImportOutcome() {
        importOutcome = nil
    }

    public func startImport(notificationStore: NotificationStore) {
        guard let host, let fileURL = selectedImportURL, !isImporting else { return }
        isImporting = true
        importProgress = 0.0
        importOutcome = nil

        let fileName = fileURL.lastPathComponent
        let archivePath = fileURL.path
        activeImportListener?.invalidate()
        let listener = TransferProgressListenerBridge { [weak self] value in
            guard let self, self.isImporting else { return }
            self.importProgress = value
        }
        activeImportListener = listener

        Task.detached(priority: .userInitiated) {
            let result = Result { try host.importPastes(archivePath: archivePath, listener: listener) }
            await MainActor.run { [weak self] in
                listener.invalidate()
                guard let self else { return }
                if self.activeImportListener === listener {
                    self.activeImportListener = nil
                }
                self.isImporting = false
                self.importProgress = 0.0
                self.selectedImportURL = nil
                switch result {
                case let .success(importResult):
                    self.importOutcome = ImportOutcomeModel(fileName: fileName, result: importResult)
                    self.refreshStatistics()
                case let .failure(error):
                    self.importOutcome = ImportOutcomeModel(
                        fileName: fileName,
                        result: .failed(message: Self.describeError(error))
                    )
                    notificationStore.pushLocal(
                        title: Self.describeError(error),
                        messageType: .error
                    )
                }
            }
        }
    }

    /// Formats a local file's byte size using Rust's `format_storage_bytes` (matching Kotlin `FileUtils.formatBytes`).
    public static func formattedFileSize(at url: URL) -> String {
        let attrs = try? FileManager.default.attributesOfItem(atPath: url.path)
        let bytes = (attrs?[.size] as? NSNumber)?.int64Value ?? 0
        return CrossPasteFFI.formatStorageBytes(bytes: bytes)
    }

    private static func translateOrRaw(_ keyOrMessage: String, localeStore: LocaleStore) -> String {
        let translated = localeStore.t(keyOrMessage)
        if translated == keyOrMessage || translated == "[\(keyOrMessage)]" {
            return keyOrMessage
        }
        return translated
    }

    private static func describeError(_ error: Error) -> String {
        CrossPasteErrorFormatter.describe(error)
    }
}
