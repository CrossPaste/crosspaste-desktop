namespace CrossPaste.Core;

/// <summary>
/// Command-line launch flags shared by the Windows shell entry point and unit tests.
/// </summary>
public sealed record LaunchOptions(bool StartMinimized)
{
    public static LaunchOptions Parse(IEnumerable<string> arguments)
    {
        var startMinimized = arguments.Any(arg =>
            string.Equals(arg, "--minimize", StringComparison.OrdinalIgnoreCase));
        return new LaunchOptions(startMinimized);
    }
}
