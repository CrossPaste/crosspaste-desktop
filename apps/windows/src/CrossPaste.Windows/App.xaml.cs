using CrossPaste.Core;
using Microsoft.UI.Xaml;

namespace CrossPaste.Windows;

public partial class App : Application
{
    private AppShellCoordinator? _shellCoordinator;
    private LaunchOptions _launchOptions = new(StartMinimized: false);

    public App()
    {
        InitializeComponent();
        AppDomain.CurrentDomain.ProcessExit += OnProcessExit;
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        var cliArgs = Environment.GetCommandLineArgs().Skip(1);
        _launchOptions = LaunchOptions.Parse(cliArgs);

        _shellCoordinator = new AppShellCoordinator(_launchOptions);
        _shellCoordinator.InitializeHost();
    }

    private void OnProcessExit(object? sender, EventArgs e)
    {
        _shellCoordinator?.ShutdownHostSynchronously();
    }
}
