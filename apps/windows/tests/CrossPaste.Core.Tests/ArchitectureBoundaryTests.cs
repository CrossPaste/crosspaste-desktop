using System.Runtime.CompilerServices;
using Xunit;

namespace CrossPaste.Core.Tests;

/// <summary>
/// Structural boundary checks enforcing <c>docs/rewrite/ui-patterns.md</c> Hard Boundary Rule #1:
/// L4 Views under <c>CrossPaste.Windows/Views/</c> must never reference <c>ICrossPasteHost</c>,
/// <c>AppLifecycleController</c>, or <c>MemoryPressureReleaser</c> directly.
/// </summary>
public sealed class ArchitectureBoundaryTests
{
    private static readonly string[] ForbiddenViewTokens =
    [
        "ICrossPasteHost",
        "AppLifecycleController",
        "MemoryPressureReleaser",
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

    private static string ResolveWindowsProjectRoot([CallerFilePath] string testFilePath = "")
    {
        var testDir = Path.GetDirectoryName(testFilePath)
            ?? throw new InvalidOperationException("Unable to resolve test directory.");
        return Path.GetFullPath(Path.Combine(testDir, "..", "..", "src", "CrossPaste.Windows"));
    }
}
