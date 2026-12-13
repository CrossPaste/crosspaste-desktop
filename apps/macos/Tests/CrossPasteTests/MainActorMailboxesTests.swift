import CrossPasteFFI
import XCTest
@testable import CrossPasteCore

final class MainActorMailboxesTests: XCTestCase {
    @MainActor
    func testCoalescingMailboxCoalescesBurstAndDeliversLatest() async {
        let firstBatchDone = expectation(description: "First coalesced batch delivered")
        let secondBatchDone = expectation(description: "Second batch delivered after drain")
        var delivered: [Int] = []

        let mailbox = MainActorCoalescingMailbox<Int> { value in
            delivered.append(value)
            if value == 3 {
                firstBatchDone.fulfill()
            } else if value == 4 {
                secondBatchDone.fulfill()
            }
        }

        // Push a burst synchronously before MainActor yields: only the latest value should deliver.
        mailbox.push(1)
        mailbox.push(2)
        mailbox.push(3)

        await fulfillment(of: [firstBatchDone], timeout: 2.0)
        XCTAssertEqual(delivered, [3])

        // After draining, pushing again schedules a fresh wakeup.
        mailbox.push(4)
        await fulfillment(of: [secondBatchDone], timeout: 2.0)
        XCTAssertEqual(delivered, [3, 4])
    }

    @MainActor
    func testCoalescingMailboxSupportsReentrantPushDuringDelivery() async {
        let done = expectation(description: "Reentrant value delivered")
        var delivered: [Int] = []
        var mailboxRef: MainActorCoalescingMailbox<Int>?

        let mailbox = MainActorCoalescingMailbox<Int> { value in
            delivered.append(value)
            if value == 1 {
                mailboxRef?.push(2)
                mailboxRef?.push(3)
            } else if value == 3 {
                done.fulfill()
            }
        }
        mailboxRef = mailbox

        mailbox.push(1)
        await fulfillment(of: [done], timeout: 2.0)
        XCTAssertEqual(delivered, [1, 3])
    }

    @MainActor
    func testCoalescingMailboxInvalidateDiscardsBufferedAndFutureValues() async {
        var delivered: [Int] = []
        let mailbox = MainActorCoalescingMailbox<Int> { value in
            delivered.append(value)
        }

        mailbox.push(10)
        mailbox.invalidate()
        XCTAssertFalse(mailbox.isActive)
        mailbox.push(20)

        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertTrue(delivered.isEmpty)
    }

    @MainActor
    func testEventQueuePreservesFifoOrderAcrossBurstsAndCompaction() async {
        let firstBurstDone = expectation(description: "First FIFO burst delivered")
        let secondBurstDone = expectation(description: "Second FIFO burst delivered")
        var delivered: [Int] = []
        let firstBurstCount = 80

        let queue = MainActorEventQueue<Int> { value in
            delivered.append(value)
            if value == firstBurstCount - 1 {
                firstBurstDone.fulfill()
            } else if value == firstBurstCount + 1 {
                secondBurstDone.fulfill()
            }
        }

        for i in 0..<firstBurstCount {
            queue.push(i)
        }

        await fulfillment(of: [firstBurstDone], timeout: 2.0)
        XCTAssertEqual(delivered, Array(0..<firstBurstCount))

        // After draining, subsequent pushes schedule a fresh wakeup and keep FIFO order.
        queue.push(firstBurstCount)
        queue.push(firstBurstCount + 1)

        await fulfillment(of: [secondBurstDone], timeout: 2.0)
        XCTAssertEqual(delivered, Array(0..<(firstBurstCount + 2)))
    }

    @MainActor
    func testEventQueueInvalidateStopsRemainingBufferedEventsMidDrain() async {
        let firstDelivered = expectation(description: "First event delivered before invalidation")
        var delivered: [Int] = []
        var queueRef: MainActorEventQueue<Int>?

        let queue = MainActorEventQueue<Int> { value in
            delivered.append(value)
            if value == 1 {
                queueRef?.invalidate()
                firstDelivered.fulfill()
            }
        }
        queueRef = queue

        queue.push(1)
        queue.push(2)
        queue.push(3)

        await fulfillment(of: [firstDelivered], timeout: 2.0)
        queue.push(4)
        try? await Task.sleep(nanoseconds: 50_000_000)

        XCTAssertFalse(queue.isActive)
        XCTAssertEqual(delivered, [1])
    }

    @MainActor
    func testEventQueueInvalidateBeforeDrainDropsAllBufferedEvents() async {
        var delivered: [Int] = []
        let queue = MainActorEventQueue<Int> { value in
            delivered.append(value)
        }

        queue.push(1)
        queue.push(2)
        queue.invalidate()
        queue.push(3)

        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertTrue(delivered.isEmpty)
    }

    @MainActor
    func testTransferProgressBridgeClampsCoalescesAndInvalidates() async {
        let nonFiniteDone = expectation(description: "Non-finite clamped to 0")
        let clampedHighDone = expectation(description: "Over-1 value clamped to 1")
        var delivered: [Double] = []

        let bridge = TransferProgressListenerBridge { value in
            delivered.append(value)
            if delivered.count == 1 {
                nonFiniteDone.fulfill()
            } else if delivered.count == 2 {
                clampedHighDone.fulfill()
            }
        }

        bridge.onProgress(progress: .nan)
        bridge.onProgress(progress: .infinity)
        await fulfillment(of: [nonFiniteDone], timeout: 2.0)
        XCTAssertEqual(delivered[0], 0.0, accuracy: 0.0001)

        bridge.onProgress(progress: -0.5)
        bridge.onProgress(progress: 1.75)
        await fulfillment(of: [clampedHighDone], timeout: 2.0)
        XCTAssertEqual(delivered[1], 1.0, accuracy: 0.0001)

        bridge.invalidate()
        bridge.onProgress(progress: 0.5)
        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(delivered.count, 2)
    }
}
