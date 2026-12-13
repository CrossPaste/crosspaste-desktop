using System.Globalization;
using System.Net;
using System.Net.Sockets;
using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Validation and formatting helpers for the built-in MCP Server settings sub-page,
/// matching Kotlin <c>McpContentView.kt</c> and macOS <c>McpExtensionView</c>.
/// </summary>
public static class McpExtensionConfig
{
    public const ushort DefaultPort = 13130;
    public const int MinPort = 1024;
    public const int MaxPort = 65535;
    public const string HttpPath = "/mcp";

    public static ushort ResolvePort(ushort rawPort) =>
        rawPort >= MinPort ? rawPort : DefaultPort;

    public static string EndpointUrl(ushort port) =>
        $"http://127.0.0.1:{ResolvePort(port)}{HttpPath}";

    public static string ClaudeCommand(ushort port) =>
        $"claude mcp add --transport http crosspaste {EndpointUrl(port)}";

    public static bool TryParseValidPort(string? raw, out ushort port)
    {
        if (!string.IsNullOrWhiteSpace(raw)
            && int.TryParse(raw.Trim(), out var parsed)
            && parsed >= MinPort
            && parsed <= MaxPort)
        {
            port = (ushort)parsed;
            return true;
        }

        port = 0;
        return false;
    }
}

/// <summary>
/// Validation helpers for the Extensions Proxy section (matching Kotlin <c>ProxySection.kt</c>
/// and macOS <c>ProxySectionCard</c>).
/// </summary>
public static class ProxySettingsHelper
{
    public const string ProtocolHttp = "HTTP";
    public const string ProtocolSocks = "SOCKS";

    public static string NormalizeProtocol(string? protocol) =>
        string.Equals(protocol?.Trim(), ProtocolSocks, StringComparison.OrdinalIgnoreCase)
            ? ProtocolSocks
            : ProtocolHttp;

    public static bool TryValidateManualProxy(
        string? rawHost,
        string? rawPort,
        out string trimmedHost,
        out string trimmedPort)
    {
        return TryValidateManualProxyCore(rawHost, rawPort, out trimmedHost, out trimmedPort, out _);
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
        if (!TryValidateManualProxyCore(rawHost, rawPort, out var cleanHost, out _, out var portNum))
        {
            return false;
        }

        var scheme = string.Equals(NormalizeProtocol(proxyType), ProtocolSocks, StringComparison.Ordinal)
            ? "socks5"
            : "http";

        try
        {
            var builder = new UriBuilder(scheme, cleanHost, portNum);
            var candidate = builder.Uri;
            if (candidate.Port != portNum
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

    private static bool TryValidateManualProxyCore(
        string? rawHost,
        string? rawPort,
        out string normalizedHost,
        out string trimmedPort,
        out int portNum)
    {
        normalizedHost = string.Empty;
        trimmedPort = rawPort?.Trim() ?? string.Empty;
        portNum = 0;

        var candidateHost = rawHost?.Trim() ?? string.Empty;
        if (string.IsNullOrEmpty(candidateHost))
        {
            return false;
        }

        if (!int.TryParse(trimmedPort, out portNum) || portNum < 1 || portNum > 65535)
        {
            return false;
        }

        foreach (var ch in candidateHost)
        {
            if (char.IsWhiteSpace(ch) || ch is '/' or '\\' or '?' or '#' or '@')
            {
                return false;
            }
        }

        if (candidateHost.StartsWith('[') || candidateHost.EndsWith(']'))
        {
            if (!candidateHost.StartsWith('[') || !candidateHost.EndsWith(']') || candidateHost.Length <= 2)
            {
                return false;
            }

            var inner = candidateHost[1..^1];
            if (!IsValidIpv6WithOptionalNumericScope(inner))
            {
                return false;
            }

            normalizedHost = inner;
            return true;
        }

        if (IsValidIpv6WithOptionalNumericScope(candidateHost))
        {
            normalizedHost = candidateHost;
            return true;
        }

        if (candidateHost.Contains('%'))
        {
            return false;
        }

        var hostType = Uri.CheckHostName(candidateHost);
        switch (hostType)
        {
            case UriHostNameType.IPv4:
                if (candidateHost.Contains(':')
                    || !IPAddress.TryParse(candidateHost, out var ipv4)
                    || ipv4.AddressFamily != AddressFamily.InterNetwork)
                {
                    return false;
                }
                normalizedHost = candidateHost;
                return true;

            case UriHostNameType.Dns:
                if (candidateHost.Contains(':'))
                {
                    return false;
                }
                normalizedHost = candidateHost;
                return true;

            default:
                return false;
        }
    }

    /// <summary>
    /// Validates an IPv6 address literal with an optional Windows numeric interface scope ID
    /// (e.g. <c>fe80::1%12</c>), rejecting non-numeric zone names and malformed suffixes.
    /// </summary>
    private static bool IsValidIpv6WithOptionalNumericScope(string value)
    {
        if (string.IsNullOrEmpty(value))
        {
            return false;
        }

        var percentIndex = value.IndexOf('%');
        if (percentIndex >= 0)
        {
            var baseAddress = value[..percentIndex];
            var scopePart = value[(percentIndex + 1)..];
            if (string.IsNullOrEmpty(baseAddress)
                || string.IsNullOrEmpty(scopePart)
                || baseAddress.Contains('%')
                || !uint.TryParse(scopePart, NumberStyles.None, CultureInfo.InvariantCulture, out _))
            {
                return false;
            }

            if (!IPAddress.TryParse(baseAddress, out var baseIp)
                || baseIp.AddressFamily != AddressFamily.InterNetworkV6)
            {
                return false;
            }
        }

        return IPAddress.TryParse(value, out var ip)
            && ip.AddressFamily == AddressFamily.InterNetworkV6;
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
