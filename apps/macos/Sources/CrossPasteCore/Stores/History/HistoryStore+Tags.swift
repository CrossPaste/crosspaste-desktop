import CrossPasteFFI
import Foundation

/// Load state of the tag memberships for a single paste card's context menu.
public enum PasteTagsLoadState: Equatable, Sendable {
    case loading
    case loaded(Set<Int64>)
    case failed
}

/// Draft state for an inline new tag chip being created in the tag bar,
/// matching Kotlin `SearchTagsView` (`newTag`) + `PasteTag.createDefaultPasteTag`.
public struct DraftNewTag: Equatable, Sendable {
    public let name: String
    public let color: Int64
    public let sortOrder: Int64

    public init(name: String, color: Int64, sortOrder: Int64) {
        self.name = name
        self.color = color
        self.sortOrder = sortOrder
    }
}

extension HistoryStore {
    // MARK: - Inline Tag Editing

    /// Starts inline creation of a new tag chip at the end of the tag bar,
    /// matching Kotlin `SearchTagsView.startNewTag()`.
    public func startCreatingTag() {
        isTypeMenuOpen = false
        if focusedZone == .searchInput {
            focusedZone = .tagBar
        }
        let maxSortOrder = tags.map(\.sortOrder).max() ?? 0
        let nextSortOrder = maxSortOrder + 1
        let color = SearchWindowMetrics.defaultTagColor(forNextSortOrder: maxSortOrder)
        editingTagId = nil
        draftNewTag = DraftNewTag(
            name: SearchWindowMetrics.defaultNewTagName,
            color: color,
            sortOrder: nextSortOrder
        )
    }

    /// Starts inline renaming of an existing tag chip, matching Kotlin `PasteTagScope.startEditing()`.
    public func startEditingTag(_ tagId: Int64) {
        guard tags.contains(where: { $0.id == tagId }) else { return }
        isTypeMenuOpen = false
        if focusedZone == .searchInput {
            focusedZone = .tagBar
        }
        draftNewTag = nil
        editingTagId = tagId
    }

    /// Cancels any in-progress inline tag creation or rename without mutating persisted tags.
    public func cancelTagEditing(restorePasteListFocus: Bool = true) {
        draftNewTag = nil
        editingTagId = nil
        if restorePasteListFocus {
            focusZone(.pasteList)
        }
    }

    /// Commits an inline new tag chip, matching Kotlin `NewTagChip.onSubmit`:
    /// non-blank names create the tag; blank names cancel without creating.
    public func commitNewTag(name: String) {
        guard let draft = draftNewTag else { return }
        draftNewTag = nil
        editingTagId = nil
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            createTag(name: trimmed, color: draft.color)
        }
        focusZone(.pasteList)
    }

    /// Commits an inline rename of an existing tag chip, matching Kotlin `SearchTagItem.onSubmitName`:
    /// blank names delete the tag; non-blank names rename it.
    public func commitTagRename(tagId: Int64, name: String) {
        guard editingTagId == tagId else { return }
        editingTagId = nil
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            deleteTag(tagId: tagId)
        } else {
            renameTag(tagId: tagId, name: trimmed)
        }
        focusZone(.pasteList)
    }

    // MARK: - Tag List CRUD

    public func refreshTags() {
        guard isSubscribed, let host else { return }
        let epoch = subscriptionEpoch
        tagListVersion &+= 1
        let version = tagListVersion
        tagQueue.async { [weak self] in
            guard let fetched = try? host.listTags() else { return }
            Task { @MainActor [weak self] in
                self?.applyVersionedTags(fetched, epoch: epoch, version: version)
            }
        }
    }

    public func reorderTags(orderedIds: [Int64]) {
        guard isSubscribed, !orderedIds.isEmpty, host != nil else { return }
        // Optimistically update local order immediately.
        let byId = Dictionary(uniqueKeysWithValues: tags.map { ($0.id, $0) })
        let reordered = orderedIds.compactMap { byId[$0] }
        if reordered.count == tags.count {
            tags = reordered
        }
        runTagMutation(refreshOnError: true) { host in
            try host.reorderTags(orderedIds: orderedIds)
        }
    }

    public func createTag(name: String, color: Int64) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard isSubscribed, !trimmed.isEmpty, host != nil else { return }
        runTagMutation { host in
            _ = try host.createTag(name: trimmed, color: color)
        }
    }

    public func renameTag(tagId: Int64, name: String) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard isSubscribed, !trimmed.isEmpty, host != nil else { return }
        runTagMutation { host in
            try host.renameTag(tagId: tagId, name: trimmed)
        }
    }

    public func updateTagColor(tagId: Int64, color: Int64) {
        guard isSubscribed, host != nil else { return }
        runTagMutation { host in
            try host.updateTagColor(tagId: tagId, color: color)
        }
    }

    public func deleteTag(tagId: Int64) {
        guard isSubscribed, host != nil else { return }
        runTagMutation(
            mutation: { host in
                try host.deleteTag(tagId: tagId)
            },
            onSuccess: { [weak self] in
                guard let self else { return }
                self.latestCommittedPasteTags = self.latestCommittedPasteTags.mapValues { entry in
                    (entry.version, entry.tagIds.filter { $0 != tagId })
                }
                self.pasteTagIdsByPasteId = self.pasteTagIdsByPasteId.mapValues { ids in
                    var updated = ids
                    updated.remove(tagId)
                    return updated
                }
                if let detail = self.activeDetail, detail.tagIds.contains(tagId) {
                    self.openDetail(pasteId: detail.id)
                }
            }
        )
    }

    private func runTagMutation(
        refreshOnError: Bool = false,
        mutation: @escaping @Sendable (AppHostProtocol) throws -> Void,
        onSuccess: (@MainActor () -> Void)? = nil
    ) {
        guard isSubscribed, let host else { return }
        let epoch = subscriptionEpoch
        tagListVersion &+= 1
        let version = tagListVersion
        tagQueue.async { [weak self] in
            do {
                try mutation(host)
                let fetched = try host.listTags()
                Task { @MainActor [weak self] in
                    guard let self,
                          self.applyVersionedTags(fetched, epoch: epoch, version: version)
                    else {
                        return
                    }
                    onSuccess?()
                }
            } catch {
                let message = CrossPasteErrorFormatter.describe(error)
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = message
                    if refreshOnError {
                        self.refreshTags()
                    }
                }
            }
        }
    }

    @discardableResult
    private func applyVersionedTags(
        _ fetched: [PasteTagViewModel],
        epoch: UInt64,
        version: UInt64
    ) -> Bool {
        guard isSubscribed,
              subscriptionEpoch == epoch,
              version >= lastAppliedTagVersion
        else {
            return false
        }
        lastAppliedTagVersion = version
        applyTags(fetched)
        return true
    }

    private func applyTags(_ fetched: [PasteTagViewModel]) {
        tags = fetched
        if let activeTag = selectedTagId, !fetched.contains(where: { $0.id == activeTag }) {
            selectedTagId = nil
            submitCurrentQuery()
        }
        if let editingId = editingTagId, !fetched.contains(where: { $0.id == editingId }) {
            editingTagId = nil
        }
    }

    // MARK: - Per-Paste Tag Membership Cache & Observers

    public func linkedTagIds(for pasteId: Int64) -> Set<Int64>? {
        pasteTagIdsByPasteId[pasteId]
    }

    public func pasteTagsState(for pasteId: Int64) -> PasteTagsLoadState {
        if let ids = pasteTagIdsByPasteId[pasteId] {
            return .loaded(ids)
        }
        if failedPasteTagLoads.contains(pasteId) {
            return .failed
        }
        return .loading
    }

    @discardableResult
    public func observePasteTags(
        for pasteId: Int64,
        handler: @escaping @MainActor (PasteTagsLoadState) -> Void
    ) -> UUID {
        let token = UUID()
        pasteTagsObservers[token] = (pasteId, handler)
        return token
    }

    public func removePasteTagsObserver(_ token: UUID) {
        pasteTagsObservers.removeValue(forKey: token)
    }

    private func notifyPasteTagsObservers(for pasteId: Int64) {
        guard !pasteTagsObservers.isEmpty else { return }
        let state = pasteTagsState(for: pasteId)
        let matching = pasteTagsObservers.values.filter { $0.pasteId == pasteId }
        for entry in matching {
            entry.handler(state)
        }
    }

    public func loadPasteTagsIfNeeded(pasteId: Int64, forceRetry: Bool = false) {
        guard isSubscribed, let host else { return }
        if forceRetry {
            failedPasteTagLoads.remove(pasteId)
        } else if failedPasteTagLoads.contains(pasteId) {
            return
        }
        guard pasteTagIdsByPasteId[pasteId] == nil,
              inFlightPasteTagLoads.insert(pasteId).inserted
        else {
            return
        }
        let epoch = subscriptionEpoch
        let startTagVersion = committedTagToggleVersion
        tagQueue.async { [weak self] in
            let result: Result<[Int64], Error> = Result { try host.getPasteTags(pasteId: pasteId) }
            Task { @MainActor [weak self] in
                guard let self else { return }
                if self.subscriptionEpoch == epoch {
                    self.inFlightPasteTagLoads.remove(pasteId)
                }
                guard self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                if let committed = self.latestCommittedPasteTags[pasteId],
                   committed.version > startTagVersion
                {
                    self.failedPasteTagLoads.remove(pasteId)
                    self.pasteTagIdsByPasteId[pasteId] = Set(committed.tagIds)
                } else {
                    switch result {
                    case let .success(fetched):
                        self.failedPasteTagLoads.remove(pasteId)
                        self.pasteTagIdsByPasteId[pasteId] = Set(fetched)
                    case .failure:
                        self.failedPasteTagLoads.insert(pasteId)
                    }
                }
                self.notifyPasteTagsObservers(for: pasteId)
            }
        }
    }

    public func togglePasteTag(pasteId: Int64, tagId: Int64) {
        guard isSubscribed, let host else { return }
        let epoch = subscriptionEpoch
        tagQueue.async { [weak self] in
            do {
                let updatedTagIds = try host.togglePasteTag(pasteId: pasteId, tagId: tagId)
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    // Always record the committed tag set even if the panel closed and reopened
                    // while the write was in flight so reopened previews never stay stale.
                    self.committedTagToggleVersion &+= 1
                    self.latestCommittedPasteTags[pasteId] = (self.committedTagToggleVersion, updatedTagIds)
                    if self.isSubscribed {
                        self.failedPasteTagLoads.remove(pasteId)
                        self.pasteTagIdsByPasteId[pasteId] = Set(updatedTagIds)
                        self.notifyPasteTagsObservers(for: pasteId)
                        if var detail = self.activeDetail, detail.id == pasteId {
                            detail.tagIds = updatedTagIds
                            self.activeDetail = detail
                        }
                    }
                }
            } catch {
                let message = CrossPasteErrorFormatter.describe(error)
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                    self.bannerMessage = message
                }
            }
        }
    }
}
