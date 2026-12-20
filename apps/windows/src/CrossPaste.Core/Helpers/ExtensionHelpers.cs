using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Validation and formatting helpers for the built-in MCP Server settings sub-page,
/// matching Kotlin <c>McpContentView.kt</c> and macOS <c>McpExtensionView</c>, backed by
/// <c>crosspaste-ui-core</c>.
/// </summary>
public static class McpExtensionConfig
{
    public const ushort DefaultPort = 13130;
    public const int MinPort = 1024;
    public const int MaxPort = 65535;
    public const string HttpPath = "/mcp";

    public static ushort ResolvePort(ushort rawPort) =>
        CrosspasteFfiMethods.McpResolvePort(rawPort);

    public static string EndpointUrl(ushort port) =>
        CrosspasteFfiMethods.McpEndpointUrl(port);

    public static string ClaudeCommand(ushort port) =>
        CrosspasteFfiMethods.McpClaudeCommand(port);

    public static bool TryParseValidPort(string? raw, out ushort port)
    {
        if (raw is not null && CrosspasteFfiMethods.McpParseValidPort(raw) is ushort parsed)
        {
            port = parsed;
            return true;
        }

        port = 0;
        return false;
    }
}

/// <summary>
/// Validation helpers for the Extensions Proxy section (matching Kotlin <c>ProxySection.kt</c>
/// and macOS <c>ProxySectionCard</c>), backed by <c>crosspaste-ui-core</c>.
/// </summary>
public static class ProxySettingsHelper
{
    public const string ProtocolHttp = "HTTP";
    public const string ProtocolSocks = "SOCKS";

    public static string NormalizeProtocol(string? protocol) =>
        CrosspasteFfiMethods.NormalizeProxyType(protocol ?? string.Empty);

    public static bool TryValidateManualProxy(
        string? rawHost,
        string? rawPort,
        out string trimmedHost,
        out string trimmedPort)
    {
        var validated = CrosspasteFfiMethods.ValidateManualProxy(
            rawHost ?? string.Empty,
            rawPort ?? string.Empty);
        if (validated is not null)
        {
            trimmedHost = validated.Host;
            trimmedPort = validated.Port;
            return true;
        }

        trimmedHost = string.Empty;
        trimmedPort = rawPort?.Trim() ?? string.Empty;
        return false;
    }

    /// <summary>
    /// Validates and builds a strict manual proxy URI using <see cref="UriBuilder"/> so malformed
    /// hosts (paths, schemes, credentials, embedded ports, whitespace) can never alter the target
    /// port or host.
    /// </summary>
    public static bool TryBuildManualProxyUri(
        string? proxyType,
        string? rawHost,
        string? rawPort,
        out Uri? proxyUri)
    {
        proxyUri = null;
        var validated = CrosspasteFfiMethods.ValidateManualProxy(
            rawHost ?? string.Empty,
            rawPort ?? string.Empty);
        if (validated is null)
        {
            return false;
        }

        var scheme = string.Equals(NormalizeProtocol(proxyType), ProtocolSocks, StringComparison.Ordinal)
            ? "socks5"
            : "http";

        try
        {
            var builder = new UriBuilder(scheme, validated.Host, validated.PortNum);
            var candidate = builder.Uri;
            if (candidate.Port != validated.PortNum
                || !string.Equals(candidate.AbsolutePath, "/", StringComparison.Ordinal)
                || !string.IsNullOrEmpty(candidate.UserInfo)
                || !string.IsNullOrEmpty(candidate.Query)
                || !string.IsNullOrEmpty(candidate.Fragment))
            {
                return false;
            }

            proxyUri = candidate;
            return true;
        }
        catch
        {
            return false;
        }
    }
}

/// <summary>
/// Windows CLI tool status copy and action keys matching Kotlin <c>CliToolSettingView.kt</c>.
/// </summary>
public static class CliToolPresentation
{
    public static CliToolStatus DefaultProbingStatus() => new(
        State: CliSymlinkState.Probing,
        CommandName: "crosspaste-cli",
        BinaryPath: null,
        LinkPath: string.Empty,
        Shells: Array.Empty<ShellAvailability>());

    public static string TitleKey(CliSymlinkState state) => "command_line";

    public static string SubtitleKey(CliSymlinkState state, bool isDebugBuild) => state switch
    {
        CliSymlinkState.Translocated => "cli_tool_translocated_desc",
        CliSymlinkState.Conflict => "cli_tool_conflict_desc",
        CliSymlinkState.ExternallyManaged => "cli_tool_external_desc",
        CliSymlinkState.BinaryMissing => isDebugBuild ? "cli_binary_missing_dev_desc" : "cli_binary_missing_desc",
        CliSymlinkState.NotInstalled => "cli_tool_windows_path_desc",
        CliSymlinkState.NeedsRepair => "cli_tool_windows_shadowed_desc",
        _ => "install_cli_tool_desc",
    };

    public static string ActionKey(CliSymlinkState state) => state switch
    {
        CliSymlinkState.NeedsRepair => "repair",
        _ => "add_to_path",
    };

    public static bool IsActionable(CliSymlinkState state) =>
        state is CliSymlinkState.NotInstalled or CliSymlinkState.NeedsRepair;
}
