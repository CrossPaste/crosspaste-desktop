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
        UnhandledException += OnWinUiUnhandledException;
        AppDomain.CurrentDomain.UnhandledException += OnDomainUnhandledException;
        TaskScheduler.UnobservedTaskException += OnUnobservedTaskException;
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

    private void OnWinUiUnhandledException(object sender, Microsoft.UI.Xaml.UnhandledExceptionEventArgs e)
    {
        var detail = e.Exception?.ToString() ?? e.Message ?? "Unknown WinUI unhandled exception";
        ShellLogger.Error("App", $"WinUI unhandled exception: {detail}");
        _ = ShellLogger.RecordCrashLog($"WinUI unhandled exception:\n{detail}");
    }

    private static void OnDomainUnhandledException(object? sender, System.UnhandledExceptionEventArgs e)
    {
        var detail = e.ExceptionObject?.ToString() ?? "Unknown AppDomain unhandled exception";
        ShellLogger.Error("App", $"AppDomain unhandled exception (isTerminating={e.IsTerminating}): {detail}");
        _ = ShellLogger.RecordCrashLog($"AppDomain unhandled exception (isTerminating={e.IsTerminating}):\n{detail}");
    }

    private static void OnUnobservedTaskException(object? sender, UnobservedTaskExceptionEventArgs e)
    {
        ShellLogger.Warn("App", $"Unobserved task exception: {e.Exception}");
    }

    private void OnProcessExit(object? sender, EventArgs e)
    {
        ShellLogger.Info("App", "Process exiting; shutting down Windows shell and host");
        _shellCoordinator?.ShutdownHostSynchronously();
    }
}
