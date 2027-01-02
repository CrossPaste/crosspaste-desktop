import XCTest
@testable import CrossPasteCore

final class PerfScenarioTests: XCTestCase {
    func testParseScenarioConfigParsesValidKeysAndIgnoresMalformedTokens() {
        let cfg = PerfScenarioConfig.parse(
            "idle_ms=30000, scroll_cards=1200, step_px=180.5, max_scroll_ms=15000, query=perf_alpha, settle_ms=4000, skip_open=1, bogus, step_px=-5"
        )
        XCTAssertEqual(cfg.idleMs, 30_000)
        XCTAssertEqual(cfg.scrollCards, 1_200)
        XCTAssertEqual(cfg.stepPx, 180.5, accuracy: 1e-6)
        XCTAssertEqual(cfg.maxScrollMs, 15_000)
        XCTAssertEqual(cfg.query, "perf_alpha")
        XCTAssertEqual(cfg.settleMs, 4_000)
        XCTAssertTrue(cfg.skipOpen)
    }

    func testFromEnvironmentReturnsNilWhenUnsetOrBlank() {
        XCTAssertNil(PerfScenarioConfig.fromEnvironment([:]))
        XCTAssertNil(PerfScenarioConfig.fromEnvironment([PerfScenarioConfig.envKey: "   "]))
    }

    func testFrameStatsComputesPercentilesAndDroppedFrames() {
        let stats = PerfFrameStats.compute(
            frameTimesMs: [16.5, 16.6, 16.7, 22.0, 40.0],
            durationMs: 111.8,
            refreshHz: 60.0
        )
        XCTAssertEqual(stats.frames, 5)
        XCTAssertEqual(stats.droppedFrames60Hz, 2)
        XCTAssertEqual(stats.severeJankFrames, 1)
        XCTAssertEqual(stats.p50FrameMs, 16.7, accuracy: 1e-6)
        XCTAssertEqual(stats.maxFrameMs, 40.0, accuracy: 1e-6)
        XCTAssertGreaterThan(stats.avgFps, 40.0)
    }
}
