import AppKit
import Carbon.HIToolbox
import CrossPasteFFI
import Foundation

/// Outcome of clicking a row in the Floating Paste Panel.
public enum PastePanelPasteOutcome: Equatable, Sendable {
    case ignoredBusy
    case pastedAutomatically(pasteId: Int64)
    case copiedManualPasteRequired(pasteId: Int64)
    case failed(message: String)
}

/// Main-actor view model for the Floating Paste Panel (`CrossPaste Paste Panel`), porting Kotlin
/// `PastePanelViewModel.kt` 1:1:
/// - Unfiltered newest-first clipboard history with live updates and cursor pagination (`PAGE_SIZE = 50`).
/// - Highlights the last pasted item by stable `pasteId` so newly captured items never shift it.
/// - Resets highlight and loaded page count every time the panel opens (`onShown`).
/// - Guards against double-click duplicate pastes with a `500 ms` repeat-press lock (`REPEAT_PRESS_GUARD`).
/// - Writes the clipboard with `local_only = true` and `update_create_time = false` (via `pasteSelected`)
///   so history order stays stable while walking through items.
@MainActor
public final class PastePanelStore: ObservableObject {
    @Published public private(set) var items: [PasteCardViewModel] = []
    @Published public private(set) var highlightedPasteId: Int64?
    @Published public private(set) var hasMore: Bool = false
    @Published public private(set) var isLoadingMore: Bool = false
    @Published public private(set) var themeMode: ThemeMode = .system
    @Published public private(set) var uiFontFamily: String?

    public let localeStore: LocaleStore
    /// Resolves the configured system paste keystroke + display label from `ShortcutsStore`.
    public var pasteShortcutProvider: (() -> (keyCode: CGKeyCode, flags: CGEventFlags, display: String))?
    /// Invoked right before dispatching a synthetic paste keystroke so global hotkeys are
    /// temporarily suppressed.
    public var onBeforeSendPasteKeystroke: (() -> Void)?
    private let notificationStore: NotificationStore?
    private let permissionChecker: AccessibilityPermissionChecking
    private let keystrokeDispatcher: PasteKeystrokeDispatching
    private let frontmostApplicationProvider: @MainActor () -> FrontmostApplicationIdentity?
    private let pageSize: UInt32
    private let repeatPressGuardNanoseconds: UInt64

    private let workQueue: DispatchQueue
    private let paginationQueue = DispatchQueue(
        label: "com.crosspaste.macos.paste-panel.pagination",
        qos: .userInitiated,
        attributes: .concurrent
    )
    private var host: AppHostProtocol?
    private let subscription = ManagedSubscription<any SubscriptionHandleProtocol> { $0.cancel() }
    private var subscriptionEpoch: UInt64 = 0
    private var isSubscribed: Bool = false
    private var lastAppliedRevision: UInt64 = 0
    private var firstPageItems: [PasteCardViewModel] = []
    private var extraPageItems: [PasteCardViewModel] = []
    /// Upper bound on rows retained beyond page 1; advances only on explicit `loadMore()` calls
    /// so continuous live captures while the panel stays open never expand the loaded window.
    private var loadedExtraLimit: Int = 0
    private var nextCursor: HistoryCursor?
    private var isRefreshingTail: Bool = false
    private var pendingLoadMore: Bool = false
    private var isPasteInFlight: Bool = false

    public init(
        localeStore: LocaleStore,
        notificationStore: NotificationStore? = nil,
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        keystrokeDispatcher: PasteKeystrokeDispatching = SystemPasteKeystrokeDispatcher(),
        frontmostApplicationProvider: @escaping @MainActor () -> FrontmostApplicationIdentity? = {
            FrontmostApplicationIdentity.current()
        },
        pageSize: UInt32 = PastePanelMetrics.pageSize,
        repeatPressGuardNanoseconds: UInt64 = PastePanelMetrics.repeatPressGuardNanoseconds,
        workQueue: DispatchQueue = ClipboardWriteQueue.shared
    ) {
        self.localeStore = localeStore
        self.notificationStore = notificationStore
        self.permissionChecker = permissionChecker
        self.keystrokeDispatcher = keystrokeDispatcher
        self.frontmostApplicationProvider = frontmostApplicationProvider
        self.pageSize = max(1, pageSize)
        self.repeatPressGuardNanoseconds = repeatPressGuardNanoseconds
        self.workQueue = workQueue
    }

    public var highlightedIndex: Int {
        guard let highlightedPasteId else { return -1 }
        return items.firstIndex(where: { $0.id == highlightedPasteId }) ?? -1
    }

    public func updateThemeMode(_ mode: ThemeMode) {
        if themeMode != mode {
            themeMode = mode
        }
    }

    public func updateUIFontFamily(_ family: String?) {
        if uiFontFamily != family {
            uiFontFamily = family
        }
    }

    /// Mirrors Kotlin `PastePanelViewModel.onShown()`: every open starts fresh with nothing
    /// highlighted and the first page subscribed.
    public func onShown(host: AppHostProtocol) {
        onHidden()

        self.host = host
        self.highlightedPasteId = nil
        self.isSubscribed = true
        self.lastAppliedRevision = 0
        self.firstPageItems = []
        self.extraPageItems = []
        self.loadedExtraLimit = 0
        self.nextCursor = nil
        self.hasMore = false
        self.isLoadingMore = false
        self.isRefreshingTail = false
        self.pendingLoadMore = false

        let epoch = subscriptionEpoch
        let query = makeQuery(after: nil)
        let bridge = HistoryListenerBridge { [weak self] snapshot in
            self?.applySnapshot(snapshot)
        }
        self.subscription.beginAsync(bridge: bridge, cancelPreviousOn: workQueue)

        workQueue.async { [weak self] in
            do {
                let handle = try host.subscribeHistory(initialQuery: query, listener: bridge)
                Task { @MainActor [weak self] in
                    guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else {
                        handle.cancel()
                        return
                    }
                    self.subscription.commitAsync(handle, for: bridge)
                }
            } catch {
                // Keep store idle if host is shutting down.
            }
        }
    }

    public func onHidden() {
        subscriptionEpoch &+= 1
        isSubscribed = false
        isLoadingMore = false
        isRefreshingTail = false
        pendingLoadMore = false
        loadedExtraLimit = 0
        subscription.detach(cancelOn: workQueue)
        host = nil
    }

    /// Loads the next page of history items when the tail comes into view.
    public func loadMore() {
        guard isSubscribed, !isLoadingMore, let host else {
            return
        }
        if isRefreshingTail {
            // Defer until the in-flight tail refresh reconciles `nextCursor` and `hasMore`.
            pendingLoadMore = true
            return
        }
        guard hasMore, let cursor = nextCursor else {
            return
        }
        isLoadingMore = true
        let epoch = subscriptionEpoch
        let expectedRevision = lastAppliedRevision
        let expectedCursor = cursor
        let query = makeQuery(after: cursor)

        paginationQueue.async { [weak self] in
            let page = try? host.queryHistoryPage(query: query)
            Task { @MainActor [weak self] in
                guard let self, self.isSubscribed, self.subscriptionEpoch == epoch else { return }
                self.applyNextPage(
                    page,
                    expectedRevision: expectedRevision,
                    expectedCursor: expectedCursor
                )
            }
        }
    }

    private func applyNextPage(
        _ page: HistorySnapshot?,
        expectedRevision: UInt64,
        expectedCursor: HistoryCursor
    ) {
        guard lastAppliedRevision == expectedRevision,
              nextCursor == expectedCursor,
              !isRefreshingTail
        else {
            // Discard stale page fetched against an older revision or cursor.
            if isRefreshingTail {
                pendingLoadMore = true
            }
            return
        }

        isLoadingMore = false
        guard let page else { return }
        if !page.items.isEmpty {
            loadedExtraLimit += Int(pageSize)
            extraPageItems.append(contentsOf: page.items)
        }
        nextCursor = page.nextCursor
        hasMore = page.hasMore && page.nextCursor != nil
        rebuildVisibleItems()
    }

    /// Writes `item` to the clipboard (preserving history order) and pastes into the currently
    /// focused app without activating CrossPaste. Double-clicks arriving within
    /// `repeatPressGuardNanoseconds` are dropped.
    public func paste(
        item: PasteCardViewModel,
        onComplete: (@MainActor (PastePanelPasteOutcome) -> Void)? = nil
    ) {
        guard !isPasteInFlight else {
            onComplete?(.ignoredBusy)
            return
        }
        guard let host else {
            onComplete?(.failed(message: "Service unavailable."))
            return
        }

        isPasteInFlight = true
        let pasteId = item.id
        let pasteEpoch = subscriptionEpoch
        let guardNs = repeatPressGuardNanoseconds
        let checker = permissionChecker
        let dispatcher = keystrokeDispatcher
        let initialTarget = frontmostApplicationProvider()
        let shortcut = pasteShortcutProvider?()
            ?? (keyCode: CGKeyCode(kVK_ANSI_V), flags: .maskCommand, display: "⌘V")

        workQueue.async { [weak self] in
            do {
                let outcome = try host.pasteSelected(pasteId: pasteId, mode: .default)
                let targetTrusted: Bool
                if let initialTarget {
                    targetTrusted = checker.isAccessibilityTrusted(
                        forTargetBundleIdentifier: initialTarget.bundleIdentifier
                    )
                } else {
                    targetTrusted = false
                }
                let canAutoPasteInitially = outcome.writtenToClipboard
                    && outcome.readyToPaste
                    && targetTrusted

                Task { @MainActor [weak self] in
                    guard let self else { return }
                    guard outcome.writtenToClipboard else {
                        self.isPasteInFlight = false
                        onComplete?(.failed(message: "Failed to write item to clipboard."))
                        return
                    }

                    // Re-verify that the same authorized target app is still frontmost right
                    // before injecting synthetic paste keystrokes.
                    let stillSameTarget = initialTarget != nil
                        && self.frontmostApplicationProvider() == initialTarget

                    let result: PastePanelPasteOutcome
                    if canAutoPasteInitially && stillSameTarget {
                        self.onBeforeSendPasteKeystroke?()
                        dispatcher.sendPasteKeystroke(
                            keyCode: shortcut.keyCode,
                            flags: shortcut.flags
                        )
                        result = .pastedAutomatically(pasteId: pasteId)
                    } else {
                        self.notifyManualPasteRequired(shortcut: shortcut.display)
                        result = .copiedManualPasteRequired(pasteId: pasteId)
                    }

                    if self.subscriptionEpoch == pasteEpoch {
                        self.highlightedPasteId = pasteId
                    }
                    onComplete?(result)

                    if guardNs > 0 {
                        try? await Task.sleep(nanoseconds: guardNs)
                    }
                    self.isPasteInFlight = false
                }
            } catch {
                Task { @MainActor [weak self] in
                    self?.isPasteInFlight = false
                    onComplete?(.failed(message: CrossPasteErrorFormatter.describe(error)))
                }
            }
        }
    }

    /// Direct snapshot injection helper for deterministic unit testing.
    public func applySnapshotForTesting(_ snapshot: HistorySnapshot) {
        isSubscribed = true
        applySnapshot(snapshot)
    }

    /// Direct host injection helper for unit tests that exercise `paste(item:)` without starting
    /// a live subscription stream.
    public func attachHostForTesting(_ host: AppHostProtocol) {
        self.host = host
    }

    private func makeQuery(after cursor: HistoryCursor?) -> HistoryQuery {
        HistoryQuery(
            generation: 1,
            searchText: "",
            kindFilter: [],
            localOnly: nil,
            tagId: nil,
            limit: pageSize,
            after: cursor
        )
    }

    private func applySnapshot(_ snapshot: HistorySnapshot) {
        guard isSubscribed else { return }
        if snapshot.revision < lastAppliedRevision {
            return
        }
        lastAppliedRevision = snapshot.revision
        firstPageItems = snapshot.items

        if isLoadingMore {
            // An in-flight `loadMore()` was issued against an older revision/cursor.
            // Mark it pending so it retries against the reconciled cursor once this refresh settles.
            pendingLoadMore = true
            isLoadingMore = false
        }

        if loadedExtraLimit == 0 || extraPageItems.isEmpty || !snapshot.hasMore || snapshot.items.isEmpty {
            isRefreshingTail = false
            extraPageItems = []
            loadedExtraLimit = 0
            nextCursor = snapshot.nextCursor
            hasMore = snapshot.hasMore && snapshot.nextCursor != nil
            rebuildVisibleItems()
            if pendingLoadMore {
                pendingLoadMore = false
                if hasMore {
                    loadMore()
                }
            }
            return
        }

        guard let boundary = snapshot.items.last else {
            isRefreshingTail = false
            extraPageItems = []
            loadedExtraLimit = 0
            nextCursor = snapshot.nextCursor
            hasMore = snapshot.hasMore && snapshot.nextCursor != nil
            rebuildVisibleItems()
            return
        }

        // Preserve previously loaded rows strictly older than the refreshed first page's tail in
        // `(createdAtMs, id)` keyset order, capped to `loadedExtraLimit` so live captures never
        // expand the loaded window without explicit user pagination.
        var seenIds = Set(snapshot.items.map(\.id))
        let contiguousTail = Array(
            items
                .filter { candidate in
                    Self.isStrictlyOlder(candidate, than: boundary) && seenIds.insert(candidate.id).inserted
                }
                .prefix(loadedExtraLimit)
        )

        if contiguousTail.isEmpty {
            isRefreshingTail = false
            extraPageItems = []
            loadedExtraLimit = 0
            nextCursor = snapshot.nextCursor
            hasMore = snapshot.hasMore && snapshot.nextCursor != nil
            rebuildVisibleItems()
            if pendingLoadMore {
                pendingLoadMore = false
                if hasMore {
                    loadMore()
                }
            }
            return
        }

        guard let cursor = snapshot.nextCursor, let host else {
            isRefreshingTail = false
            extraPageItems = contiguousTail
            nextCursor = snapshot.nextCursor
            hasMore = false
            pendingLoadMore = false
            rebuildVisibleItems()
            return
        }

        isRefreshingTail = true
        extraPageItems = contiguousTail
        rebuildVisibleItems()

        let targetExtraCount = loadedExtraLimit
        let epoch = subscriptionEpoch
        let expectedRevision = snapshot.revision
        let pageLimit = pageSize
        let fallbackCursor = snapshot.nextCursor
        let fallbackHasMore = snapshot.hasMore && snapshot.nextCursor != nil

        paginationQueue.async { [weak self] in
            var collected: [PasteCardViewModel] = []
            var currentCursor: HistoryCursor? = cursor
            var more = true
            var succeeded = true

            while collected.count < targetExtraCount, let activeCursor = currentCursor {
                let remaining = targetExtraCount - collected.count
                let limit = min(pageLimit, UInt32(max(1, remaining)))
                let query = HistoryQuery(
                    generation: 1,
                    searchText: "",
                    kindFilter: [],
                    localOnly: nil,
                    tagId: nil,
                    limit: limit,
                    after: activeCursor
                )
                guard let page = try? host.queryHistoryPage(query: query) else {
                    succeeded = false
                    break
                }
                collected.append(contentsOf: page.items)
                currentCursor = page.nextCursor
                more = page.hasMore && page.nextCursor != nil
                if page.items.isEmpty || !more {
                    break
                }
            }

            let finalCollected = collected
            let finalCursor = currentCursor
            let finalMore = more
            let finalSucceeded = succeeded
            Task { @MainActor [weak self] in
                guard let self,
                      self.isSubscribed,
                      self.subscriptionEpoch == epoch,
                      self.lastAppliedRevision == expectedRevision
                else {
                    return
                }
                self.isRefreshingTail = false
                if finalSucceeded {
                    self.extraPageItems = Array(finalCollected.prefix(self.loadedExtraLimit))
                    self.nextCursor = finalCursor
                    self.hasMore = finalMore && finalCursor != nil
                } else {
                    self.extraPageItems = []
                    self.loadedExtraLimit = 0
                    self.nextCursor = fallbackCursor
                    self.hasMore = fallbackHasMore
                }
                self.rebuildVisibleItems()
                if self.pendingLoadMore {
                    self.pendingLoadMore = false
                    if self.hasMore {
                        self.loadMore()
                    }
                }
            }
        }
    }

    private static func isStrictlyOlder(
        _ candidate: PasteCardViewModel,
        than boundary: PasteCardViewModel
    ) -> Bool {
        if candidate.createdAtMs != boundary.createdAtMs {
            return candidate.createdAtMs < boundary.createdAtMs
        }
        return candidate.id < boundary.id
    }

    private func rebuildVisibleItems() {
        var seen = Set<Int64>()
        var merged: [PasteCardViewModel] = []
        merged.reserveCapacity(firstPageItems.count + extraPageItems.count)
        for item in firstPageItems {
            if seen.insert(item.id).inserted {
                merged.append(item)
            }
        }
        for item in extraPageItems {
            if seen.insert(item.id).inserted {
                merged.append(item)
            }
        }
        items = merged
    }

    private func notifyManualPasteRequired(shortcut: String) {
        guard let notificationStore else { return }
        notificationStore.pushLocal(
            title: localeStore.t("copy_successful"),
            message: localeStore.t("paste_manually_required", ["shortcut": shortcut]),
            messageType: .info,
            durationMs: 3_000
        )
    }
}
