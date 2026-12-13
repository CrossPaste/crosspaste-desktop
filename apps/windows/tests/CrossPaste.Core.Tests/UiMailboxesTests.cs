using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class UiMailboxesTests
{
    private sealed class QueuedUiDispatcher : IUiDispatcher
    {
        private readonly Queue<Action> _pending = new();
        public int EnqueueCount { get; private set; }
        public bool RejectEnqueues { get; set; }

        public bool TryEnqueue(Action action)
        {
            if (RejectEnqueues)
            {
                return false;
            }

            EnqueueCount++;
            _pending.Enqueue(action);
            return true;
        }

        public void DrainAll()
        {
            while (_pending.Count > 0)
            {
                _pending.Dequeue()();
            }
        }
    }

    [Fact]
    public void CoalescingMailbox_CoalescesBurstToSingleWakeupAndLatestValue()
    {
        var dispatcher = new QueuedUiDispatcher();
        var delivered = new List<int>();
        var mailbox = new UiCoalescingMailbox<int>(dispatcher, delivered.Add);

        mailbox.Push(1);
        mailbox.Push(2);
        mailbox.Push(3);

        Assert.Equal(1, dispatcher.EnqueueCount);
        Assert.Empty(delivered);

        dispatcher.DrainAll();
        Assert.Equal([3], delivered);

        // After draining, the next push schedules a fresh wakeup.
        mailbox.Push(4);
        Assert.Equal(2, dispatcher.EnqueueCount);
        dispatcher.DrainAll();
        Assert.Equal([3, 4], delivered);
    }

    [Fact]
    public void CoalescingMailbox_HandlesValueTypeDefaultValueAndReentrantPush()
    {
        var dispatcher = new QueuedUiDispatcher();
        var delivered = new List<double>();
        UiCoalescingMailbox<double>? mailbox = null;
        mailbox = new UiCoalescingMailbox<double>(dispatcher, value =>
        {
            delivered.Add(value);
            if (value == 0.0)
            {
                mailbox!.Push(0.5);
                mailbox!.Push(1.0);
            }
        });

        // Default value (0.0) must be delivered rather than skipped as default(T).
        mailbox.Push(0.0);
        Assert.Equal(1, dispatcher.EnqueueCount);

        dispatcher.DrainAll();
        Assert.Equal(1, dispatcher.EnqueueCount);
        Assert.Equal([0.0, 1.0], delivered);
    }

    [Fact]
    public void CoalescingMailbox_InvalidateDropsBufferedAndFutureValues()
    {
        var dispatcher = new QueuedUiDispatcher();
        var delivered = new List<int>();
        var mailbox = new UiCoalescingMailbox<int>(dispatcher, delivered.Add);

        mailbox.Push(42);
        mailbox.Invalidate();
        Assert.False(mailbox.IsActive);

        mailbox.Push(99);
        dispatcher.DrainAll();
        Assert.Empty(delivered);
    }

    [Fact]
    public void CoalescingMailbox_RecoversAfterRejectedEnqueue()
    {
        var dispatcher = new QueuedUiDispatcher { RejectEnqueues = true };
        var delivered = new List<int>();
        var mailbox = new UiCoalescingMailbox<int>(dispatcher, delivered.Add);

        mailbox.Push(1);
        Assert.Equal(0, dispatcher.EnqueueCount);

        dispatcher.RejectEnqueues = false;
        mailbox.Push(2);
        Assert.Equal(1, dispatcher.EnqueueCount);

        dispatcher.DrainAll();
        Assert.Equal([2], delivered);
    }

    [Fact]
    public void EventQueue_PreservesFifoOrderAndCoalescesWakeups()
    {
        var dispatcher = new QueuedUiDispatcher();
        var delivered = new List<int>();
        var queue = new UiEventQueue<int>(dispatcher, delivered.Add);

        queue.Push(10);
        queue.Push(20);
        queue.Push(30);

        Assert.Equal(1, dispatcher.EnqueueCount);
        Assert.Empty(delivered);

        dispatcher.DrainAll();
        Assert.Equal([10, 20, 30], delivered);

        // After draining, subsequent pushes schedule a fresh wakeup.
        queue.Push(40);
        queue.Push(50);
        Assert.Equal(2, dispatcher.EnqueueCount);

        dispatcher.DrainAll();
        Assert.Equal([10, 20, 30, 40, 50], delivered);
    }

    [Fact]
    public void EventQueue_InvalidateMidDrainStopsRemainingBufferedEvents()
    {
        var dispatcher = new QueuedUiDispatcher();
        var delivered = new List<int>();
        UiEventQueue<int>? queue = null;
        queue = new UiEventQueue<int>(dispatcher, value =>
        {
            delivered.Add(value);
            if (value == 1)
            {
                queue!.Invalidate();
            }
        });

        queue.Push(1);
        queue.Push(2);
        queue.Push(3);

        dispatcher.DrainAll();
        queue.Push(4);
        dispatcher.DrainAll();

        Assert.False(queue.IsActive);
        Assert.Equal([1], delivered);
    }

    [Fact]
    public void EventQueue_InvalidateBeforeDrainDropsAllBufferedEvents()
    {
        var dispatcher = new QueuedUiDispatcher();
        var delivered = new List<int>();
        var queue = new UiEventQueue<int>(dispatcher, delivered.Add);

        queue.Push(1);
        queue.Push(2);
        queue.Invalidate();
        queue.Push(3);

        dispatcher.DrainAll();
        Assert.Empty(delivered);
    }

    [Fact]
    public void EventQueue_WorksWithImmediateSynchronousDispatcherAndReentrantPush()
    {
        var delivered = new List<int>();
        UiEventQueue<int>? queue = null;
        queue = new UiEventQueue<int>(ImmediateUiDispatcher.Instance, value =>
        {
            delivered.Add(value);
            if (value == 1)
            {
                queue!.Push(2);
                queue!.Push(3);
            }
        });

        queue.Push(1);
        Assert.Equal([1, 2, 3], delivered);
    }

    [Fact]
    public void SyncProgressListenerBridge_CoalescesAndStopsAfterInvalidate()
    {
        var dispatcher = new QueuedUiDispatcher();
        var delivered = new List<SyncProgressSnapshot>();
        var bridge = new SyncProgressListenerBridge(dispatcher, delivered.Add);

        bridge.OnSnapshot(new SyncProgressSnapshot(
            Revision: 1,
            Items: [new PasteSyncProgressItem(PasteId: 5, Progress: 0.2f)]));
        bridge.OnSnapshot(new SyncProgressSnapshot(
            Revision: 2,
            Items: [new PasteSyncProgressItem(PasteId: 5, Progress: 0.8f)]));

        Assert.Equal(1, dispatcher.EnqueueCount);
        dispatcher.DrainAll();
        Assert.Single(delivered);
        Assert.Equal(2UL, delivered[0].Revision);

        bridge.Invalidate();
        bridge.OnSnapshot(new SyncProgressSnapshot(
            Revision: 3,
            Items: [new PasteSyncProgressItem(PasteId: 5, Progress: 1.0f)]));
        dispatcher.DrainAll();
        Assert.Single(delivered);
    }
}
