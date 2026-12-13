import Combine
import CrossPasteFFI
import Foundation

/// GUI-free `@MainActor` domain store coordinating the Bubble Editor (`CrossPaste Editor`)
/// edit session lifecycle, serial FIFO load/save IO, optimistic-concurrency persistence, and
/// generation-guarded completions (isomorphic with Windows `BubbleEditorStore.cs`).
@MainActor
public final class BubbleEditorStore: ObservableObject {
    @Published public private(set) var isOpen: Bool = false
    @Published public private(set) var pasteId: Int64 = 0
    @Published public internal(set) var isLoading: Bool = false
    @Published public private(set) var session: PasteEditSession?
    @Published public private(set) var loadError: String?
    @Published public private(set) var isSaving: Bool = false
    @Published public var tailCenterFraction: Double = 0.5
    @Published public var attentionFlashAlpha: Double = 0
    @Published public var themeMode: ThemeMode = .system
    @Published public var uiFontFamily: String?

    /// Invoked after a save attempt completes for the active session so the shell can display
    /// `save_successful` / `save_failed` toast feedback.
    public var onEditOutcome: ((Bool) -> Void)?

    private var activeHost: AppHostProtocol?
    private let ioQueue: DispatchQueue
    private var generation: UInt64 = 0

    public init(
        ioQueue: DispatchQueue = DispatchQueue(
            label: "com.crosspaste.macos.bubble-editor",
            qos: .userInitiated
        )
    ) {
        self.ioQueue = ioQueue
    }

    public func updateAppearance(themeMode: ThemeMode, fontFamily: String?) {
        if self.themeMode != themeMode {
            self.themeMode = themeMode
        }
        if self.uiFontFamily != fontFamily {
            self.uiFontFamily = fontFamily
        }
    }

    /// Starts a new edit session for `pasteId`, serializing the load behind any in-flight save on
    /// `ioQueue` so reopening the same item reads its committed content hash.
    public func open(pasteId: Int64, host: AppHostProtocol) {
        activeHost = host
        generation &+= 1
        let currentGeneration = generation

        isOpen = true
        self.pasteId = pasteId
        isLoading = true
        isSaving = false
        session = nil
        loadError = nil
        attentionFlashAlpha = 0

        ioQueue.async { [weak self] in
            let result: Result<PasteEditSession, Error> = Result {
                try host.loadPasteForEdit(pasteId: pasteId)
            }
            Task { @MainActor [weak self] in
                guard let self, self.generation == currentGeneration, self.isOpen else { return }
                self.isLoading = false
                switch result {
                case let .success(loaded):
                    self.session = loaded
                    self.loadError = nil
                case let .failure(error):
                    self.session = nil
                    if let cpError = error as? CrossPasteError {
                        self.loadError = AppLifecycleController.describe(cpError)
                    } else {
                        self.loadError = error.localizedDescription
                    }
                }
            }
        }
    }

    /// Ends the active edit session and invalidates any in-flight load/save completions.
    public func close() {
        generation &+= 1
        isOpen = false
        pasteId = 0
        isLoading = false
        isSaving = false
        session = nil
        loadError = nil
        attentionFlashAlpha = 0
    }

    /// Ends the active edit session and releases the retained host reference.
    public func detach() {
        close()
        activeHost = nil
    }

    public func saveText(
        pasteId: Int64,
        text: String,
        originalHash: String,
        completion: @escaping @MainActor (Bool) -> Void
    ) {
        saveCore(pasteId: pasteId, completion: completion) { host in
            try host.updatePasteTextContent(
                pasteId: pasteId,
                text: text,
                originalContentHash: originalHash
            )
        }
    }

    public func saveRichText(
        pasteId: Int64,
        document: RichTextDocument,
        originalHash: String,
        completion: @escaping @MainActor (Bool) -> Void
    ) {
        saveCore(pasteId: pasteId, completion: completion) { host in
            try host.updatePasteRichTextContent(
                pasteId: pasteId,
                document: document,
                originalContentHash: originalHash
            )
        }
    }

    private func saveCore(
        pasteId: Int64,
        completion: @escaping @MainActor (Bool) -> Void,
        operation: @escaping @Sendable (AppHostProtocol) throws -> PasteEditOutcome
    ) {
        guard let host = activeHost else {
            onEditOutcome?(false)
            completion(false)
            return
        }
        guard isOpen, self.pasteId == pasteId, !isSaving else {
            completion(false)
            return
        }
        let currentGeneration = generation
        isSaving = true
        ioQueue.async { [weak self] in
            let saved: Bool
            do {
                let outcome = try operation(host)
                saved = outcome == .updated
            } catch {
                saved = false
            }
            Task { @MainActor [weak self] in
                guard let self,
                      self.generation == currentGeneration,
                      self.isOpen,
                      self.pasteId == pasteId
                else {
                    return
                }
                self.isSaving = false
                self.onEditOutcome?(saved)
                completion(saved)
            }
        }
    }
}
