import AppKit
import Foundation
import QuartzCore

/// Parsed configuration for opt-in runtime performance benchmarking (`CROSSPASTE_PERF_SCENARIO`).
///
/// Format: comma-separated `key=value` pairs, e.g.:
/// `idle_ms=30000,scroll_cards=1200,step_px=240,max_scroll_ms=20000,query=perf_token,settle_ms=5000`
public struct PerfScenarioConfig: Equatable, Sendable {
    public static let envKey = "CROSSPASTE_PERF_SCENARIO"

    public var idleMs: Int = 0
    public var scrollCards: Int = 0
    public var stepPx: Double = 240.0
    public var maxScrollMs: Int = 20_000
    public var query: String = ""
    public var settleMs: Int = 3_000
    public var skipOpen: Bool = false

    public init(
        idleMs: Int = 0,
        scrollCards: Int = 0,
        stepPx: Double = 240.0,
        maxScrollMs: Int = 20_000,
        query: String = "",
        settleMs: Int = 3_000,
        skipOpen: Bool = false
    ) {
        self.idleMs = idleMs
        self.scrollCards = scrollCards
        self.stepPx = stepPx
        self.maxScrollMs = maxScrollMs
        self.query = query
        self.settleMs = settleMs
        self.skipOpen = skipOpen
    }

    public static func fromEnvironment(
        _ env: [String: String] = ProcessInfo.processInfo.environment
    ) -> PerfScenarioConfig? {
        guard let raw = env[envKey]?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty
        else {
            return nil
        }
        return parse(raw)
    }

    public static func parse(_ raw: String) -> PerfScenarioConfig {
        var config = PerfScenarioConfig()
        for part in raw.split(separator: ",") {
            let trimmed = part.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            let pieces = trimmed.split(separator: "=", maxSplits: 1)
            guard pieces.count == 2 else { continue }
            let key = pieces[0].trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            let value = pieces[1].trimmingCharacters(in: .whitespacesAndNewlines)
            switch key {
            case "idle_ms":
                if let parsed = Int(value), parsed >= 0 { config.idleMs = parsed }
            case "scroll_cards":
                if let parsed = Int(value), parsed >= 0 { config.scrollCards = parsed }
            case "step_px":
                if let parsed = Double(value), parsed > 0 { config.stepPx = parsed }
            case "max_scroll_ms":
                if let parsed = Int(value), parsed >= 100 { config.maxScrollMs = parsed }
            case "query":
                config.query = value
            case "settle_ms":
                if let parsed = Int(value), parsed >= 0 { config.settleMs = parsed }
            case "skip_open":
                config.skipOpen = value == "1" || value.lowercased() == "true"
            default:
                break
            }
        }
        return config
    }
}

/// Summary statistics over collected display-synced frame intervals during a scroll sweep.
public struct PerfFrameStats: Equatable, Sendable {
    public let frames: Int
    public let durationMs: Double
    public let avgFps: Double
    public let p50FrameMs: Double
    public let p95FrameMs: Double
    public let p99FrameMs: Double
    public let maxFrameMs: Double
    /// Frames exceeding 20.0 ms (1.2x of 16.67 ms 60 Hz frame budget).
    public let droppedFrames60Hz: Int
    /// Frames exceeding 33.34 ms (> 2 frames at 60 Hz).
    public let severeJankFrames: Int
    public let refreshHz: Double

    public static func compute(
        frameTimesMs: [Double],
        durationMs: Double,
        refreshHz: Double
    ) -> PerfFrameStats {
        let count = frameTimesMs.count
        guard count > 0 else {
            return PerfFrameStats(
                frames: 0,
                durationMs: max(0, durationMs),
                avgFps: 0,
                p50FrameMs: 0,
                p95FrameMs: 0,
                p99FrameMs: 0,
                maxFrameMs: 0,
                droppedFrames60Hz: 0,
                severeJankFrames: 0,
                refreshHz: refreshHz
            )
        }
        let sorted = frameTimesMs.sorted()
        let avgFps = durationMs > 0 ? (Double(count) * 1000.0) / durationMs : 0
        let dropped60 = sorted.reduce(0) { $0 + ($1 > 20.0 ? 1 : 0) }
        let severe = sorted.reduce(0) { $0 + ($1 > 33.34 ? 1 : 0) }
        return PerfFrameStats(
            frames: count,
            durationMs: durationMs,
            avgFps: avgFps,
            p50FrameMs: percentile(sorted, 0.50),
            p95FrameMs: percentile(sorted, 0.95),
            p99FrameMs: percentile(sorted, 0.99),
            maxFrameMs: sorted.last ?? 0,
            droppedFrames60Hz: dropped60,
            severeJankFrames: severe,
            refreshHz: refreshHz
        )
    }

    private static func percentile(_ sorted: [Double], _ p: Double) -> Double {
        guard !sorted.isEmpty else { return 0 }
        let clamped = min(max(p, 0.0), 1.0)
        let index = Int((Double(sorted.count - 1) * clamped).rounded())
        return sorted[min(max(index, 0), sorted.count - 1)]
    }
}

/// Strictly opt-in in-process performance scenario driver for macOS runtime baselines.
///
/// Inactive (zero runtime overhead) unless `CROSSPASTE_PERF_SCENARIO` is set in the environment.
/// Emits flushed `CROSSPASTE_PERF_JSON:{...}` lines to `stderr` for `tools/perf/runtime_benchmark.py`.
@MainActor
final class PerfScenarioRunner: NSObject {
    private static let jsonPrefix = "CROSSPASTE_PERF_JSON:"

    private let config: PerfScenarioConfig
    private let processStartNs: UInt64
    private var hasStarted = false

    private weak var panelController: FloatingPanelController?
    private weak var store: HistoryStore?
    private weak var scrollView: VirtualizedCardScrollView?

    private var displayLink: CADisplayLink?
    private var scrollWaitToken: UInt64 = 0
    private var scrollWatchdogTask: Task<Void, Never>?
    private var oneShotDisplayLink: CADisplayLink?
    private var oneShotWaitToken: UInt64 = 0
    private var oneShotWatchdogTask: Task<Void, Never>?
    private var oneShotCompletion: (() -> Void)?
    private var scrollStartNs: UInt64 = 0
    private var lastFrameNs: UInt64 = 0
    private var frameTimesMs: [Double] = []
    private var totalDistancePx: Double = 0
    private var maxOffsetObservedPx: Double = 0
    private var lastGrowthNs: UInt64 = 0
    private var lastLoadedCount: Int = 0
    private var scrollCompletion: (() -> Void)?

    init(config: PerfScenarioConfig, processStartNs: UInt64 = DispatchTime.now().uptimeNanoseconds) {
        self.config = config
        self.processStartNs = processStartNs
        super.init()
    }

    static func fromEnvironment() -> PerfScenarioRunner? {
        guard let config = PerfScenarioConfig.fromEnvironment() else {
            return nil
        }
        return PerfScenarioRunner(config: config)
    }

    func onHostReady(
        firstLaunch: Bool,
        panelController: FloatingPanelController,
        store: HistoryStore
    ) {
        guard !hasStarted else { return }
        hasStarted = true
        self.panelController = panelController
        self.store = store

        let elapsedMs = elapsedMillis(since: processStartNs)
        emitEvent([
            "event": "host_ready",
            "process_ms": round2(elapsedMs),
            "first_launch": firstLaunch,
        ])

        Task { @MainActor [weak self] in
            await self?.runScenario()
        }
    }

    private func runScenario() async {
        if config.idleMs > 0 {
            try? await Task.sleep(nanoseconds: UInt64(config.idleMs) * 1_000_000)
        }
        emitEvent([
            "event": "idle_complete",
            "idle_ms": config.idleMs,
        ])

        if config.skipOpen {
            emitEvent(["event": "scenario_complete"])
            return
        }

        guard let panelController, let store else {
            emitEvent(["event": "scenario_complete"])
            return
        }

        // 1) First Search Window open + initial snapshot render
        panelController.suppressAutoHideForPerf = true
        let openStartNs = DispatchTime.now().uptimeNanoseconds
        panelController.showPanel()
        let syncOpenMs = elapsedMillis(since: openStartNs)

        // Wait until the initial query snapshot arrives (or timeout at 5s).
        let snapshotDeadlineNs = openStartNs + 5_000_000_000
        while DispatchTime.now().uptimeNanoseconds < snapshotDeadlineNs {
            if store.isSnapshotCurrent {
                break
            }
            try? await Task.sleep(nanoseconds: 5_000_000)
        }
        // Let AppKit + SwiftUI commit the first rendered layout pass.
        await waitNextDisplayTick(in: panelController)
        let firstFrameMs = elapsedMillis(since: openStartNs)
        let foundScrollView = panelController.findVirtualizedCardScrollView()
        emitEvent([
            "event": "search_opened",
            "open_ms": round2(syncOpenMs),
            "first_frame_ms": round2(firstFrameMs),
            "loaded_items": store.items.count,
            "active_cells": foundScrollView?.activeCellCountForTesting ?? 0,
            "recycled_pool": foundScrollView?.recycledPoolCountForTesting ?? 0,
        ])

        // 2) Long-list horizontal scrolling benchmark
        if config.scrollCards > 0, let foundScrollView {
            await runScrollBenchmark(scrollView: foundScrollView, store: store)
        }

        // 3) Search filter operation benchmark
        if !config.query.isEmpty {
            let filterStartNs = DispatchTime.now().uptimeNanoseconds
            let prevGen = store.displayedGeneration
            store.updateSearchText(config.query)
            let filterDeadlineNs = filterStartNs + 5_000_000_000
            while DispatchTime.now().uptimeNanoseconds < filterDeadlineNs {
                if store.isSnapshotCurrent && store.displayedGeneration != prevGen {
                    break
                }
                try? await Task.sleep(nanoseconds: 4_000_000)
            }
            await waitNextDisplayTick(in: panelController)
            let filterMs = elapsedMillis(since: filterStartNs)
            emitEvent([
                "event": "search_filter_complete",
                "query": config.query,
                "filter_ms": round2(filterMs),
                "matched_items": store.items.count,
            ])

            store.clearSearch()
            try? await Task.sleep(nanoseconds: 150_000_000)
        }

        // 4) Close Search Window and wait for idle teardown settlement
        panelController.suppressAutoHideForPerf = false
        let closeStartNs = DispatchTime.now().uptimeNanoseconds
        panelController.hidePanel(restoreFocus: false)
        let closeMs = elapsedMillis(since: closeStartNs)
        emitEvent([
            "event": "search_closed",
            "close_ms": round2(closeMs),
        ])

        if config.settleMs > 0 {
            try? await Task.sleep(nanoseconds: UInt64(config.settleMs) * 1_000_000)
        }
        emitEvent(["event": "scenario_complete"])
    }

    private func waitNextDisplayTick(in panelController: FloatingPanelController) async {
        // Yield once for SwiftUI state propagation, flush AppKit layout synchronously, and then
        // await an actual display-synced CADisplayLink callback (with a safety timeout).
        await Task.yield()
        guard let targetView = panelController.findVirtualizedCardScrollView()
            ?? panelController.activePanelForPerf?.contentView
        else {
            return
        }
        targetView.layoutSubtreeIfNeeded()
        oneShotWatchdogTask?.cancel()
        oneShotWatchdogTask = nil
        oneShotDisplayLink?.invalidate()
        oneShotDisplayLink = nil
        oneShotWaitToken &+= 1
        let token = oneShotWaitToken
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            self.oneShotCompletion = {
                continuation.resume()
            }
            let link = targetView.displayLink(target: self, selector: #selector(handleOneShotDisplayTick(_:)))
            link.add(to: .main, forMode: .common)
            self.oneShotDisplayLink = link
            self.oneShotWatchdogTask = Task { @MainActor [weak self] in
                do {
                    try await Task.sleep(nanoseconds: 500_000_000)
                } catch {
                    return
                }
                guard !Task.isCancelled else { return }
                self?.finishOneShotDisplayWait(token: token)
            }
        }
    }

    @objc
    private func handleOneShotDisplayTick(_ sender: CADisplayLink) {
        guard sender === oneShotDisplayLink else { return }
        finishOneShotDisplayWait(token: oneShotWaitToken)
    }

    private func finishOneShotDisplayWait(token: UInt64) {
        guard token == oneShotWaitToken, let completion = oneShotCompletion else { return }
        oneShotCompletion = nil
        oneShotWatchdogTask?.cancel()
        oneShotWatchdogTask = nil
        oneShotDisplayLink?.invalidate()
        oneShotDisplayLink = nil
        completion()
    }

    private func runScrollBenchmark(
        scrollView: VirtualizedCardScrollView,
        store: HistoryStore
    ) async {
        self.scrollView = scrollView
        self.frameTimesMs = []
        self.frameTimesMs.reserveCapacity(1200)
        self.totalDistancePx = 0
        self.maxOffsetObservedPx = 0
        self.lastLoadedCount = store.items.count
        let nowNs = DispatchTime.now().uptimeNanoseconds
        self.scrollStartNs = nowNs
        self.lastFrameNs = nowNs
        self.lastGrowthNs = nowNs

        scrollWatchdogTask?.cancel()
        scrollWatchdogTask = nil
        scrollWaitToken &+= 1
        let scrollToken = scrollWaitToken
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            self.scrollCompletion = {
                continuation.resume()
            }
            let link = scrollView.displayLink(target: self, selector: #selector(handleScrollTick(_:)))
            link.add(to: .main, forMode: .common)
            self.displayLink = link
            let watchdogMs = UInt64(self.config.maxScrollMs + 2_000)
            self.scrollWatchdogTask = Task { @MainActor [weak self] in
                do {
                    try await Task.sleep(nanoseconds: watchdogMs * 1_000_000)
                } catch {
                    return
                }
                guard !Task.isCancelled else { return }
                self?.finishScrollBenchmark(token: scrollToken)
            }
        }

        let durationMs = elapsedMillis(since: scrollStartNs)
        let refreshHz = Double(scrollView.window?.screen?.maximumFramesPerSecond ?? 60)
        let stats = PerfFrameStats.compute(
            frameTimesMs: frameTimesMs,
            durationMs: durationMs,
            refreshHz: refreshHz
        )
        let metrics = SearchWindowMetrics(searchWindowHeight: store.searchWindowHeight)
        let cardStride = Double(metrics.cardSize + SearchWindowMetrics.padding)
        let cardsTraversed = cardStride > 0 ? Int((maxOffsetObservedPx / cardStride).rounded()) : 0
        emitEvent([
            "event": "scroll_complete",
            "frames": stats.frames,
            "duration_ms": round2(stats.durationMs),
            "avg_fps": round2(stats.avgFps),
            "p50_frame_ms": round2(stats.p50FrameMs),
            "p95_frame_ms": round2(stats.p95FrameMs),
            "p99_frame_ms": round2(stats.p99FrameMs),
            "max_frame_ms": round2(stats.maxFrameMs),
            "dropped_frames_60hz": stats.droppedFrames60Hz,
            "severe_jank_frames": stats.severeJankFrames,
            "refresh_hz": round2(stats.refreshHz),
            "distance_px": round2(totalDistancePx),
            "max_offset_px": round2(maxOffsetObservedPx),
            "cards_loaded": store.items.count,
            "cards_traversed": cardsTraversed,
            "active_cells": scrollView.activeCellCountForTesting,
            "recycled_pool": scrollView.recycledPoolCountForTesting,
        ])
    }

    @objc
    private func handleScrollTick(_ sender: CADisplayLink) {
        guard sender === displayLink else { return }
        let nowNs = DispatchTime.now().uptimeNanoseconds
        let dtMs = Double(nowNs &- lastFrameNs) / 1_000_000.0
        lastFrameNs = nowNs
        if dtMs > 0 {
            frameTimesMs.append(dtMs)
        }

        guard let scrollView,
              scrollView.window != nil,
              let store,
              let documentView = scrollView.documentView
        else {
            finishScrollBenchmark()
            return
        }

        let clipView = scrollView.contentView
        let currentX = Double(clipView.bounds.origin.x)
        let maxX = max(0.0, Double(documentView.bounds.width - clipView.bounds.width))
        let metrics = SearchWindowMetrics(searchWindowHeight: store.searchWindowHeight)
        let cardStride = Double(metrics.cardSize + SearchWindowMetrics.padding)
        let targetMaxOffset = cardStride * Double(config.scrollCards)

        if store.items.count != lastLoadedCount {
            lastLoadedCount = store.items.count
            lastGrowthNs = nowNs
        }

        if maxX > currentX {
            let nextX = min(currentX + config.stepPx, maxX)
            let moved = nextX - currentX
            if moved > 0 {
                totalDistancePx += moved
                maxOffsetObservedPx = max(maxOffsetObservedPx, nextX)
                lastGrowthNs = nowNs
                clipView.scroll(to: NSPoint(x: nextX, y: clipView.bounds.origin.y))
                scrollView.reflectScrolledClipView(clipView)
            }
        }

        // Proactively trigger cursor pagination when approaching the current end of loaded cards.
        if store.hasMore && !store.isLoadingMore && (maxX - currentX) < cardStride * 12 {
            store.loadMoreIfNeeded()
        }

        let elapsedMs = elapsedMillis(since: scrollStartNs)
        let stalledMs = elapsedMillis(since: lastGrowthNs)
        let reachedTarget = targetMaxOffset > 0 && maxOffsetObservedPx >= targetMaxOffset
        let reachedEndOfList = !store.hasMore && !store.isLoadingMore && (maxX - currentX) <= 1.0 && stalledMs >= 250
        let timedOut = elapsedMs >= Double(config.maxScrollMs)
        let stalledOut = stalledMs >= 2_500

        if reachedTarget || reachedEndOfList || timedOut || stalledOut {
            finishScrollBenchmark()
        }
    }

    private func finishScrollBenchmark(token: UInt64? = nil) {
        if let token, token != scrollWaitToken {
            return
        }
        guard let completion = scrollCompletion else { return }
        scrollCompletion = nil
        scrollWatchdogTask?.cancel()
        scrollWatchdogTask = nil
        displayLink?.invalidate()
        displayLink = nil
        scrollView = nil
        completion()
    }

    private func elapsedMillis(since startNs: UInt64) -> Double {
        Double(DispatchTime.now().uptimeNanoseconds &- startNs) / 1_000_000.0
    }

    private func round2(_ value: Double) -> Double {
        (value * 100.0).rounded() / 100.0
    }

    private func emitEvent(_ payload: [String: Any]) {
        guard JSONSerialization.isValidJSONObject(payload),
              let data = try? JSONSerialization.data(withJSONObject: payload, options: [.sortedKeys]),
              let line = String(data: data, encoding: .utf8)
        else {
            return
        }
        fputs("\(Self.jsonPrefix)\(line)\n", stderr)
        fflush(stderr)
    }
}
