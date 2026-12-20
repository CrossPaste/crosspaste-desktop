using CrossPaste.Core;
using Microsoft.UI.Dispatching;

namespace CrossPaste.Windows;

internal sealed class DispatcherQueueUiDispatcher : IUiDispatcher
{
    private readonly DispatcherQueue _queue;

    public DispatcherQueueUiDispatcher(DispatcherQueue queue)
    {
        _queue = queue;
    }

    public bool TryEnqueue(Action action) => _queue.TryEnqueue(() => action());
}
