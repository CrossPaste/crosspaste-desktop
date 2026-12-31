using System.Diagnostics;
using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Unified native shell logger routing Windows C# diagnostics into CrossPaste's rolling
/// <c>&lt;user_dir&gt;\logs\crosspaste.log</c> via <c>crosspaste_ffi.dll</c>, respecting live
/// <c>enableDebugMode</c> level switches without coupling callers to <see cref="ICrossPasteHost"/>.
/// Falls back to <see cref="Trace"/> in unit-test hosts where the native DLL is not loaded.
/// </summary>
public static class ShellLogger
{
    public static void Error(string component, string message) =>
        Emit(LogLevel.Error, component, message);

    public static void Warn(string component, string message) =>
        Emit(LogLevel.Warn, component, message);

    public static void Info(string component, string message) =>
        Emit(LogLevel.Info, component, message);

    public static void Debug(string component, string message) =>
        Emit(LogLevel.Debug, component, message);

    public static string? RecordCrashLog(string summary)
    {
        try
        {
            return CrosspasteFfiMethods.RecordShellCrashLog(summary);
        }
        catch (Exception ex) when (IsMissingNativeFfi(ex))
        {
            Trace.TraceError($"[CrashLog] {summary}");
            return null;
        }
    }

    public static string? CurrentLogFilePath()
    {
        try
        {
            return CrosspasteFfiMethods.CurrentLogFilePath();
        }
        catch (Exception ex) when (IsMissingNativeFfi(ex))
        {
            return null;
        }
    }

    private static void Emit(LogLevel level, string component, string message)
    {
        try
        {
            CrosspasteFfiMethods.ShellLog(level, component, message);
        }
        catch (Exception ex) when (IsMissingNativeFfi(ex))
        {
            Trace.WriteLine($"[{level}] [{component}] {message}");
        }
    }

    private static bool IsMissingNativeFfi(Exception ex) =>
        ex is DllNotFoundException or EntryPointNotFoundException
        || (ex is TypeInitializationException tie
            && tie.InnerException is DllNotFoundException or EntryPointNotFoundException);
}
