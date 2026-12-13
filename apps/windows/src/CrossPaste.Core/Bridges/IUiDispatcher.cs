namespace CrossPaste.Core;

/// <summary>
/// Minimal UI thread marshaling abstraction so <see cref="HistoryStore"/> and controllers stay
/// independent of WinUI and directly unit-testable.
/// </summary>
public interface IUiDispatcher
{
    bool TryEnqueue(Action action);
}

/// <summary>
/// Synchronous dispatcher for unit tests and non-UI harnesses.
/// </summary>
public sealed class ImmediateUiDispatcher : IUiDispatcher
{
    public static ImmediateUiDispatcher Instance { get; } = new();

    public bool TryEnqueue(Action action)
    {
        action();
        return true;
    }
}
