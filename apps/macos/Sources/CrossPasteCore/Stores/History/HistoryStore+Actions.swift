import AppKit
import CrossPasteFFI
import Foundation

/// Target for the native macOS color picker sheet when editing a `Color` paste item.
public struct ColorEditTarget: Identifiable, Equatable, Sendable {
    public let pasteId: Int64
    public let initialArgb: Int32

    public var id: Int64 { pasteId }

    public init(pasteId: Int64, initialArgb: Int32) {
        self.pasteId = pasteId
        self.initialArgb = initialArgb
    }
}

extension HistoryStore {
    // MARK: - Clipboard & Card Mutations

    public func deletePaste(pasteId: Int64) {
        guard let host else { return }
        latestCommittedPasteTags.removeValue(forKey: pasteId)
        pasteTagIdsByPasteId.removeValue(forKey: pasteId)
        failedPasteTagLoads.remove(pasteId)
        inFlightPasteTagLoads.remove(pasteId)
        if activeDetail?.id == pasteId || pendingDetailPasteId == pasteId {
            closeDetail()
        }
        actionQueue.async { [weak self] in
            do {
                try host.deletePaste(pasteId: pasteId)
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    if self.activeDetail?.id == pasteId || self.pendingDetailPasteId == pasteId {
                        self.closeDetail()
                    }
                }
            } catch {
                let message = CrossPasteErrorFormatter.describe(error)
                Task { @MainActor [weak self] in
                    self?.bannerMessage = message
                }
            }
        }
    }

    public func copyPaste(pasteId: Int64, mode: PasteWriteMode = .default) {
        guard let host else { return }
        clipboardWriteQueue.async { [weak self] in
            do {
                _ = try host.copyPaste(pasteId: pasteId, mode: mode, updateCreateTime: false)
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.pushFeedback(self.localeStore.t("copy_successful"), type: .success)
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.pushFeedback(self.localeStore.t("copy_failed"), type: .error)
                }
            }
        }
    }

    public func updatePasteTitle(
        pasteId: Int64,
        title: String,
        completion: @escaping @MainActor (Bool) -> Void
    ) {
        guard let host else {
            completion(false)
            return
        }
        actionQueue.async { [weak self] in
            do {
                try host.updatePasteTitle(pasteId: pasteId, title: title)
                Task { @MainActor [weak self] in
                    if let idx = self?.items.firstIndex(where: { $0.id == pasteId }) {
                        self?.items[idx].title = title
                    }
                    completion(true)
                }
            } catch {
                let message = CrossPasteErrorFormatter.describe(error)
                Task { @MainActor [weak self] in
                    self?.bannerMessage = message
                    completion(false)
                }
            }
        }
    }

    public func cutPaste(pasteId: Int64) {
        guard let host else { return }
        let delayMs = Self.cutUndoDelayMs
        clipboardWriteQueue.async { [weak self] in
            do {
                _ = try host.cutPaste(pasteId: pasteId, undoDelayMs: delayMs)
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.pendingCutTimer?.invalidate()
                    self.pendingCutPasteId = pasteId
                    self.pushFeedback(self.localeStore.t("copy_successful"), type: .success)
                    self.pendingCutTimer = Timer.scheduledTimer(
                        withTimeInterval: Double(delayMs) / 1000.0,
                        repeats: false
                    ) { [weak self] _ in
                        Task { @MainActor [weak self] in
                            if self?.pendingCutPasteId == pasteId {
                                self?.pendingCutPasteId = nil
                                self?.pendingCutTimer = nil
                            }
                        }
                    }
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.pushFeedback(self.localeStore.t("copy_failed"), type: .error)
                }
            }
        }
    }

    public func cancelCut() {
        pendingCutTimer?.invalidate()
        pendingCutTimer = nil
        guard let pasteId = pendingCutPasteId, let host else {
            pendingCutPasteId = nil
            return
        }
        pendingCutPasteId = nil
        actionQueue.async { [weak self] in
            do {
                try host.cancelCut(pasteId: pasteId)
            } catch {
                let message = CrossPasteErrorFormatter.describe(error)
                Task { @MainActor [weak self] in
                    self?.pushFeedback(message, type: .error)
                }
            }
        }
    }

    // MARK: - Connected Devices & Sync

    public func refreshConnectedDevices() {
        guard isSubscribed, let host else { return }
        let epoch = subscriptionEpoch
        actionQueue.async { [weak self] in
            guard let devices = try? host.listConnectedDevices() else { return }
            Task { @MainActor [weak self] in
                guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                if self.connectedDevices != devices {
                    self.connectedDevices = devices
                }
            }
        }
    }

    func startConnectedDevicesTimer() {
        stopConnectedDevicesTimer()
        let timer = Timer.scheduledTimer(withTimeInterval: 2.0, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.refreshConnectedDevices()
            }
        }
        connectedDevicesTimer = timer
    }

    func stopConnectedDevicesTimer() {
        connectedDevicesTimer?.invalidate()
        connectedDevicesTimer = nil
    }

    public func syncPasteToDevice(pasteId: Int64, device: ConnectedDeviceViewModel) {
        guard let host else { return }
        actionQueue.async { [weak self] in
            do {
                try host.syncPasteToDevice(pasteId: pasteId, targetAppInstanceId: device.appInstanceId)
                Task { @MainActor [weak self] in
                    self?.pushFeedback("Sent to \(device.displayName)", type: .info)
                }
            } catch {
                let message = CrossPasteErrorFormatter.describe(error)
                Task { @MainActor [weak self] in
                    self?.pushFeedback(message, type: .error)
                }
            }
        }
    }

    public func downloadCloudOriginalImage(pasteId: Int64) {
        guard !downloadingOriginalPasteIds.contains(pasteId), let host else { return }
        downloadingOriginalPasteIds.insert(pasteId)
        actionQueue.async { [weak self] in
            let loaded: Bool
            do {
                loaded = try host.ensureCloudOriginalImageLoaded(pasteId: pasteId)
            } catch {
                loaded = false
            }
            Task { @MainActor [weak self] in
                guard let self else { return }
                self.downloadingOriginalPasteIds.remove(pasteId)
                if loaded {
                    if self.activeDetail?.id == pasteId,
                       self.activeDetail?.cloudOriginalPending == true,
                       self.pendingDetailPasteId != pasteId
                    {
                        self.openDetail(pasteId: pasteId)
                    }
                } else {
                    self.pushFeedback(
                        self.localeStore.t("cloud_original_download_failed"),
                        type: .warning
                    )
                }
            }
        }
    }

    /// Reloads the currently open paste detail sheet when a background or card-initiated cloud
    /// original-image download completes and clears `cloudOriginalPending` in the live snapshot.
    func refreshActiveDetailIfCloudOriginalUpgraded(fromUpdatedItems updatedItems: [PasteCardViewModel]) {
        guard let detail = activeDetail,
              detail.cloudOriginalPending,
              pendingDetailPasteId != detail.id
        else {
            return
        }
        if let updated = updatedItems.first(where: { $0.id == detail.id }),
           !updated.cloudOriginalPending
        {
            openDetail(pasteId: detail.id)
        }
    }

    // MARK: - Image OCR

    public func updateOCRLanguageConfig(_ config: String) {
        ocrLanguageConfig = config
    }

    public func extractTextFromImage(path: String) {
        runOcrAndRecord(paths: [path])
    }

    /// Extracts text from every image in `card` in order (matching Kotlin
    /// `ExtractTextMenuContributor.extractText`), joining non-empty results with `\n` and
    /// recording + copying the combined text once.
    public func extractTextFromPaste(_ card: PasteCardViewModel) {
        let fallbackPaths = [card.thumbnailPath ?? card.primaryFilePath]
            .compactMap { $0 }
            .filter { MacOSOCREligibility.isSupportedRasterExtension($0) }
        let needsDetailLookup = (card.fileCount ?? 1) > 1 || fallbackPaths.isEmpty
        if needsDetailLookup, let activeHost = host {
            let pasteId = card.id
            actionQueue.async { [weak self] in
                let detailPaths: [String]
                if let detail = try? activeHost.getPasteDetail(pasteId: pasteId) {
                    let raster = detail.filePaths.filter { MacOSOCREligibility.isSupportedRasterExtension($0) }
                    let existing = raster.filter { MacOSOCREligibility.regularFileExists(atPath: $0) }
                    detailPaths = existing.isEmpty ? raster : existing
                } else {
                    detailPaths = []
                }
                let paths = detailPaths.isEmpty ? fallbackPaths : detailPaths
                Task { @MainActor [weak self] in
                    guard let self, !paths.isEmpty else { return }
                    self.runOcrAndRecord(paths: paths)
                }
            }
            return
        }
        guard !fallbackPaths.isEmpty else { return }
        runOcrAndRecord(paths: fallbackPaths)
    }

    private func runOcrAndRecord(paths: [String]) {
        let activeHost = host
        let languageConfig = ocrLanguageConfig
        ocrRecognizer(paths, languageConfig) { [weak self] result in
            guard let self else { return }
            switch result {
            case let .success(text):
                guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                    return
                }
                if let activeHost {
                    self.actionQueue.async { [weak self] in
                        do {
                            let outcome = try activeHost.recordExtractedText(text: text)
                            Task { @MainActor [weak self] in
                                guard let self, let outcome else { return }
                                if outcome.writtenToClipboard {
                                    self.pushFeedback(self.localeStore.t("copy_successful"), type: .success)
                                } else {
                                    self.pushFeedback(self.localeStore.t("copy_failed"), type: .error)
                                }
                            }
                        } catch {
                            Task { @MainActor [weak self] in
                                guard let self else { return }
                                self.pushFeedback(self.localeStore.t("copy_failed"), type: .error)
                            }
                        }
                    }
                } else {
                    let written = Self.writeLocalOnlyPlainTextToPasteboard(text)
                    self.pushFeedback(
                        self.localeStore.t(written ? "copy_successful" : "copy_failed"),
                        type: written ? .success : .error
                    )
                }
            case let .failure(error):
                self.pushFeedback(error.localizedDescription, type: .error)
            }
        }
    }

    private static func writeLocalOnlyPlainTextToPasteboard(_ text: String) -> Bool {
        let item = NSPasteboardItem()
        item.setString(text, forType: .string)
        item.setData(Data(), forType: NSPasteboard.PasteboardType("com.crosspaste"))
        NSPasteboard.general.clearContents()
        return NSPasteboard.general.writeObjects([item])
    }

    // MARK: - Open, Color Edit & Detail Inspection

    public func openPasteItem(_ card: PasteCardViewModel) {
        let action = PasteFileKindHelper.resolveOpenAction(for: card)
        switch action {
        case let .openURL(url):
            if NSWorkspace.shared.open(url) {
                onRequestHideForExternalOpen?()
            } else {
                pushFeedback(localeStore.t("failed_to_open_link"), type: .error)
            }
        case .invalidURL:
            pushFeedback(localeStore.t("failed_to_open_link"), type: .error)
        case let .openColorPicker(pasteId, initialArgb):
            activeDetail = nil
            activeColorEdit = ColorEditTarget(pasteId: pasteId, initialArgb: initialArgb)
        case let .openRtfTempFile(pasteId):
            openRtfInExternalApp(pasteId: pasteId)
        case let .openFileWithDefaultApp(path):
            let url = URL(fileURLWithPath: path)
            if NSWorkspace.shared.open(url) {
                onRequestHideForExternalOpen?()
            } else {
                pushFeedback(localeStore.t("failed_to_open_file"), type: .error)
            }
        case let .revealInFinder(path):
            let url = URL(fileURLWithPath: path)
            NSWorkspace.shared.activateFileViewerSelecting([url])
            onRequestHideForExternalOpen?()
        case .fileNotFound:
            pushFeedback(localeStore.t("file_not_found"), type: .error)
        case let .openBubbleEditor(pasteId), let .openDetail(pasteId):
            openDetail(pasteId: pasteId)
        }
    }

    private func openRtfInExternalApp(pasteId: Int64) {
        guard let host else {
            openDetail(pasteId: pasteId)
            return
        }
        actionQueue.async { [weak self] in
            do {
                let path = try host.prepareRtfTempFile(pasteId: pasteId)
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    let url = URL(fileURLWithPath: path)
                    if NSWorkspace.shared.open(url) {
                        self.onRequestHideForExternalOpen?()
                    } else {
                        self.pushFeedback(self.localeStore.t("failed_to_open_rtf_pasteboard"), type: .error)
                    }
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.pushFeedback(self.localeStore.t("failed_to_open_rtf_pasteboard"), type: .error)
                }
            }
        }
    }

    public func closeColorPicker() {
        activeColorEdit = nil
    }

    public func saveEditedColor(pasteId: Int64, newArgb: Int32, originalArgb: Int32) {
        activeColorEdit = nil
        guard let host else { return }
        actionQueue.async { [weak self] in
            do {
                let outcome = try host.updatePasteColor(
                    pasteId: pasteId,
                    newColorArgb: newArgb,
                    originalColorArgb: originalArgb
                )
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    switch outcome {
                    case .updated:
                        self.pushFeedback(self.localeStore.t("save_successful"), type: .success)
                    case .conflict, .notEditable, .invalidContent:
                        self.pushFeedback(self.localeStore.t("save_failed"), type: .error)
                    }
                }
            } catch {
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.pushFeedback(self.localeStore.t("save_failed"), type: .error)
                }
            }
        }
    }

    /// Asynchronous detail fetch used by drag-and-drop providers so full text, rich HTML/RTF,
    /// and multi-file paths load off the main thread without blocking UI interaction.
    public func loadDetailForDragAsync(
        pasteId: Int64,
        completion: @escaping @Sendable (PasteDetailViewModel?) -> Void
    ) {
        guard let host else {
            completion(nil)
            return
        }
        actionQueue.async {
            let detail = try? host.getPasteDetail(pasteId: pasteId)
            completion(detail)
        }
    }

    public func openDetail(pasteId: Int64) {
        guard isSubscribed, let host else { return }
        detailRequestToken &+= 1
        let token = detailRequestToken
        let epoch = subscriptionEpoch
        let startTagVersion = committedTagToggleVersion
        pendingDetailPasteId = pasteId
        isLoadingDetail = true
        actionQueue.async { [weak self] in
            do {
                var detail = try host.getPasteDetail(pasteId: pasteId)
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          self.detailRequestToken == token
                    else {
                        return
                    }
                    if let committed = self.latestCommittedPasteTags[pasteId],
                       committed.version > startTagVersion
                    {
                        detail.tagIds = committed.tagIds
                    }
                    self.pendingDetailPasteId = nil
                    self.isLoadingDetail = false
                    self.failedPasteTagLoads.remove(pasteId)
                    self.pasteTagIdsByPasteId[pasteId] = Set(detail.tagIds)
                    self.activeDetail = detail
                }
            } catch {
                let message = CrossPasteErrorFormatter.describe(error)
                Task { @MainActor [weak self] in
                    guard let self,
                          self.isSubscribed,
                          self.subscriptionEpoch == epoch,
                          self.detailRequestToken == token
                    else {
                        return
                    }
                    self.pendingDetailPasteId = nil
                    self.isLoadingDetail = false
                    self.bannerMessage = message
                }
            }
        }
    }

    public func closeDetail() {
        detailRequestToken &+= 1
        pendingDetailPasteId = nil
        isLoadingDetail = false
        activeDetail = nil
    }
}
