using System.Runtime.CompilerServices;
using Xunit;

namespace CrossPaste.Core.Tests;

/// <summary>
/// Structural boundary checks enforcing <c>docs/rewrite/ui-patterns.md</c> Hard Boundary Rules:
/// - L4 Views under <c>CrossPaste.Windows/Views/</c> never reference <c>ICrossPasteHost</c>,
///   <c>AppHost</c>, <c>AppLifecycleController</c>, <c>MemoryPressureReleaser</c>, or subscription
///   mailbox primitives directly.
/// - L2 <c>CrossPaste.Core</c> never references WinUI (<c>Microsoft.UI.Xaml</c>) or
///   <c>CrossPaste.Windows</c>.
/// </summary>
public sealed class ArchitectureBoundaryTests
{
    private static readonly string[] ForbiddenViewTokens =
    [
        "ICrossPasteHost",
        "AppHost",
        "AppLifecycleController",
        "MemoryPressureReleaser",
        "UiCoalescingMailbox",
        "UiEventQueue",
        "ManagedSubscription",
        "CoalescingListenerBridge",
    ];

    private static readonly string[] ForbiddenCoreTokens =
    [
        "Microsoft.UI.Xaml",
        "CrossPaste.Windows",
    ];

    [Fact]
    public void ViewsLayer_NeverReferencesHostOrLifecycleControllerDirectly()
    {
        var windowsProjectRoot = ResolveWindowsProjectRoot();
        var viewsDir = Path.Combine(windowsProjectRoot, "Views");
        Assert.True(Directory.Exists(viewsDir), $"Views directory not found at '{viewsDir}'.");

        var violations = new List<string>();
        foreach (var filePath in Directory.EnumerateFiles(viewsDir, "*.cs", SearchOption.AllDirectories))
        {
            var content = File.ReadAllText(filePath);
            var relative = Path.GetRelativePath(windowsProjectRoot, filePath).Replace('\\', '/');
            foreach (var token in ForbiddenViewTokens)
            {
                if (content.Contains(token, StringComparison.Ordinal))
                {
                    violations.Add($"{relative} references forbidden L2/L3 host symbol '{token}'");
                }
            }
        }

        Assert.True(
            violations.Count == 0,
            "L4 View boundary violations found:\n" + string.Join('\n', violations));
    }

    [Fact]
    public void ShellControllers_LiveUnderControllersDirectoryAndAppShellPartialIsRemoved()
    {
        var windowsProjectRoot = ResolveWindowsProjectRoot();
        Assert.True(File.Exists(Path.Combine(windowsProjectRoot, "Controllers", "AppShellCoordinator.cs")));
        Assert.True(File.Exists(Path.Combine(windowsProjectRoot, "Controllers", "TrayController.cs")));
        Assert.True(File.Exists(Path.Combine(windowsProjectRoot, "Controllers", "PastePanelWindowController.cs")));
        Assert.False(File.Exists(Path.Combine(windowsProjectRoot, "Views", "Search", "MainWindow.AppShell.cs")));
        Assert.False(File.Exists(Path.Combine(windowsProjectRoot, "Views", "PastePanel", "PastePanelWindowController.cs")));
    }

    [Fact]
    public void CoreLayer_NeverReferencesWinUiOrShellProject()
    {
        var coreProjectRoot = ResolveCoreProjectRoot();
        Assert.True(Directory.Exists(coreProjectRoot), $"Core directory not found at '{coreProjectRoot}'.");

        var violations = new List<string>();
        foreach (var filePath in Directory.EnumerateFiles(coreProjectRoot, "*.cs", SearchOption.AllDirectories))
        {
            var relative = Path.GetRelativePath(coreProjectRoot, filePath).Replace('\\', '/');
            if (relative.StartsWith("obj/", StringComparison.OrdinalIgnoreCase)
                || relative.StartsWith("bin/", StringComparison.OrdinalIgnoreCase)
                || relative.StartsWith("Generated/", StringComparison.OrdinalIgnoreCase))
            {
                continue;
            }

            var content = File.ReadAllText(filePath);
            foreach (var token in ForbiddenCoreTokens)
            {
                if (content.Contains(token, StringComparison.Ordinal))
                {
                    violations.Add($"{relative} references forbidden GUI/shell token '{token}'");
                }
            }
        }

        Assert.True(
            violations.Count == 0,
            "L2 CrossPaste.Core boundary violations found:\n" + string.Join('\n', violations));
    }

    [Fact]
    public void HistoryStoreSubmodules_LiveUnderStoresHistoryDirectoryAndMonolithIsRemoved()
    {
        var coreProjectRoot = ResolveCoreProjectRoot();
        var historyDir = Path.Combine(coreProjectRoot, "Stores", "History");
        Assert.True(File.Exists(Path.Combine(historyDir, "HistoryStore.cs")));
        Assert.True(File.Exists(Path.Combine(historyDir, "HistoryStore.Pagination.cs")));
        Assert.True(File.Exists(Path.Combine(historyDir, "HistoryStore.Tags.cs")));
        Assert.True(File.Exists(Path.Combine(historyDir, "HistoryStore.Actions.cs")));
        Assert.False(File.Exists(Path.Combine(coreProjectRoot, "Stores", "HistoryStore.cs")));
    }

    private static string ResolveWindowsProjectRoot([CallerFilePath] string testFilePath = "")
    {
        var testDir = Path.GetDirectoryName(testFilePath)
            ?? throw new InvalidOperationException("Unable to resolve test directory.");
        return Path.GetFullPath(Path.Combine(testDir, "..", "..", "src", "CrossPaste.Windows"));
    }

    private static string ResolveCoreProjectRoot([CallerFilePath] string testFilePath = "")
    {
        var testDir = Path.GetDirectoryName(testFilePath)
            ?? throw new InvalidOperationException("Unable to resolve test directory.");
        return Path.GetFullPath(Path.Combine(testDir, "..", "..", "src", "CrossPaste.Core"));
    }
}
