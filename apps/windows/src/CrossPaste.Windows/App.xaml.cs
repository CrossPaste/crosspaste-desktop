using CrossPaste.Core;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;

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
        _launchOptions = LaunchOptions.Parse(
            cliArgs,
            activatedByStartupTask: IsStartupTaskActivation());

        _shellCoordinator = new AppShellCoordinator(_launchOptions);
        _shellCoordinator.InitializeHost();
    }

    private static bool IsStartupTaskActivation()
    {
        if (!WindowsPackageIdentityDetector.IsPackagedStoreApp())
        {
            return false;
        }

        try
        {
            var activationArgs = AppInstance.GetCurrent().GetActivatedEventArgs();
            if (activationArgs?.Kind == ExtendedActivationKind.StartupTask)
            {
                return true;
            }
        }
        catch
        {
            // Fall through to the OS WinRT AppInstance query below.
        }

        try
        {
            var osActivationArgs = global::Windows.ApplicationModel.AppInstance.GetActivatedEventArgs();
            return osActivationArgs?.Kind
                == global::Windows.ApplicationModel.Activation.ActivationKind.StartupTask;
        }
        catch
        {
            return false;
        }
    }

    private void OnProcessExit(object? sender, EventArgs e)
    {
        _shellCoordinator?.ShutdownHostSynchronously();
    }
}
