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

    @MainActor
    func testManagedSubscriptionEnforcesInvalidateBeforeCancelAndCleansUpOnThrow() {
        final class FakeBridge: InvalidatableBridge, @unchecked Sendable {
            let log: NSMutableArray
            let name: String
            let lock = NSLock()
            var invalidated = false

            init(name: String, log: NSMutableArray) {
                self.name = name
                self.log = log
            }

            func invalidate() {
                lock.lock()
                invalidated = true
                log.add("invalidate:\(name)")
                lock.unlock()
            }
        }

        final class FakeHandle: @unchecked Sendable {
            let log: NSMutableArray
            let name: String

            init(name: String, log: NSMutableArray) {
                self.name = name
                self.log = log
            }

            func cancel() {
                log.add("cancel:\(name)")
            }
        }

        struct SubscribeError: Error {}

        let log = NSMutableArray()
        let sub = ManagedSubscription<FakeHandle> { $0.cancel() }

        let b1 = FakeBridge(name: "1", log: log)
        sub.attach(bridge: b1) { FakeHandle(name: "1", log: log) }
        XCTAssertTrue(sub.isAttached)

        // Replacing invalidates & cancels the previous subscription before installing the next.
        let b2 = FakeBridge(name: "2", log: log)
        sub.attach(bridge: b2) { FakeHandle(name: "2", log: log) }
        XCTAssertEqual(log as? [String], ["invalidate:1", "cancel:1"])

        // Throwing subscribe invalidates the failed bridge immediately.
        let b3 = FakeBridge(name: "3", log: log)
        XCTAssertThrowsError(try sub.attach(bridge: b3) { throw SubscribeError() })
        XCTAssertTrue(b3.invalidated)
        XCTAssertFalse(sub.isAttached)
        XCTAssertEqual(log as? [String], ["invalidate:1", "cancel:1", "invalidate:2", "cancel:2", "invalidate:3"])
    }

    @MainActor
    func testManagedSubscriptionAsyncCommitCancelsStaleHandleAfterDetach() {
        final class FakeBridge: InvalidatableBridge, @unchecked Sendable {
            func invalidate() {}
        }

        final class FakeHandle: @unchecked Sendable {
            let lock = NSLock()
            var cancelled = false
            func cancel() {
                lock.lock()
                cancelled = true
                lock.unlock()
            }
        }

        let sub = ManagedSubscription<FakeHandle> { $0.cancel() }
        let bridge1 = FakeBridge()
        sub.beginAsync(bridge: bridge1)

        // Detach before the async subscribe returns -> late commit must cancel handle immediately.
        sub.detach()
        let staleHandle = FakeHandle()
        XCTAssertFalse(sub.commitAsync(staleHandle, for: bridge1))
        XCTAssertTrue(staleHandle.cancelled)
        XCTAssertFalse(sub.isAttached)

        // Active bridge commits cleanly and detaches on demand.
        let bridge2 = FakeBridge()
        sub.beginAsync(bridge: bridge2)
        let activeHandle = FakeHandle()
        XCTAssertTrue(sub.commitAsync(activeHandle, for: bridge2))
        XCTAssertFalse(activeHandle.cancelled)
        XCTAssertTrue(sub.isAttached)

        sub.detach()
        XCTAssertTrue(activeHandle.cancelled)
        XCTAssertFalse(sub.isAttached)
    }
}
