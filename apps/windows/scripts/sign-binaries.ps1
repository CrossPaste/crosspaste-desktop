[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string[]]$Files,

    [string]$CertPath = $env:CROSSPASTE_SIGN_CERT_PATH,

    [string]$CertPassword = $env:CROSSPASTE_SIGN_CERT_PASSWORD,

    [string]$CertSha1 = $env:CROSSPASTE_SIGN_CERT_SHA1,

    [string]$TimestampUrl = $env:CROSSPASTE_TIMESTAMP_URL,

    [string]$Description = "CrossPaste",

    [string]$DescriptionUrl = "https://crosspaste.com",

    [string]$CertumEmail = $env:CROSSPASTE_CERTUM_EMAIL,

    [string]$CertumTotpSecret = $env:CROSSPASTE_CERTUM_TOTP_SECRET,

    [string]$CertumCard = $env:CROSSPASTE_CERTUM_CARD,

    [string]$CertumAlias = $env:CROSSPASTE_CERTUM_ALIAS,

    [string]$JsignJarPath = $env:CROSSPASTE_JSIGN_JAR_PATH,

    [string]$JsignCacheDir = $env:CROSSPASTE_JSIGN_CACHE_DIR
)

$ErrorActionPreference = "Stop"

function Resolve-SignTool {
    $cmd = Get-Command "signtool.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path -LiteralPath $kitsRoot -PathType Container) {
        $hostArch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq [System.Runtime.InteropServices.Architecture]::Arm64) { "arm64" } else { "x64" }
        $candidates = Get-ChildItem -LiteralPath $kitsRoot -Directory |
            Sort-Object Name -Descending |
            ForEach-Object {
                Join-Path $_.FullName "$hostArch\signtool.exe"
                Join-Path $_.FullName "x64\signtool.exe"
                Join-Path $_.FullName "x86\signtool.exe"
            } |
            Where-Object { Test-Path -LiteralPath $_ -PathType Leaf }
        if ($candidates) {
            return $candidates[0]
        }
    }

    throw "signtool.exe was not found on PATH or under Windows Kits 10. Install the Windows 10/11 SDK."
}

function Resolve-CertumTotpSeed {
    param([string]$RawValue)

    $trimmed = $RawValue.Trim()
    if ($trimmed -match '^otpauth://') {
        try {
            $uri = [System.Uri]$trimmed
        } catch {
            throw "Invalid otpauth:// URI supplied for Certum TOTP secret."
        }
        $query = $uri.Query.TrimStart('?')
        if ($query -match '(?:^|&)secret=([^&]+)') {
            $trimmed = [System.Uri]::UnescapeDataString($Matches[1]).Trim()
        } else {
            throw "Certum otpauth:// URI does not contain a 'secret' query parameter."
        }
    }

    if ([string]::IsNullOrWhiteSpace($trimmed)) {
        throw "Certum TOTP seed resolved to an empty value."
    }
    if ($trimmed.Contains('|')) {
        throw "Certum TOTP seed must not contain '|'."
    }
    return $trimmed
}

function Invoke-JsignCommand {
    param(
        [string]$JavaExe,
        [string[]]$Arguments
    )

    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $output = & $JavaExe @Arguments 2>&1
        $exitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }

    $lines = @($output | ForEach-Object { $_.ToString() })
    foreach ($line in $lines) {
        Write-Host $line
    }

    return @{
        ExitCode = $exitCode
        Output   = ($lines -join "`n")
    }
}

$HasCertFile = -not [string]::IsNullOrWhiteSpace($CertPath)
$HasCertSha1 = -not [string]::IsNullOrWhiteSpace($CertSha1)
$HasCertumEmail = -not [string]::IsNullOrWhiteSpace($CertumEmail)
$HasCertumSecret = -not [string]::IsNullOrWhiteSpace($CertumTotpSecret)
$HasCertumCard = -not [string]::IsNullOrWhiteSpace($CertumCard)
$HasCertumAlias = -not [string]::IsNullOrWhiteSpace($CertumAlias)
$HasCertum = $HasCertumEmail -or $HasCertumSecret -or $HasCertumCard -or $HasCertumAlias

if ($HasCertum -and ($HasCertFile -or $HasCertSha1)) {
    throw "Conflicting Authenticode signing configurations: provide either Certum Cloud credentials (-CertumEmail/-CertumTotpSecret) or signtool credentials (-CertPath/-CertSha1), not both."
}
if ($HasCertum -and (-not $HasCertumEmail -or -not $HasCertumSecret)) {
    throw "Incomplete Certum Cloud signing configuration: both -CertumEmail (CROSSPASTE_CERTUM_EMAIL) and -CertumTotpSecret (CROSSPASTE_CERTUM_TOTP_SECRET) are required."
}
if (-not $HasCertum -and -not $HasCertFile -and -not $HasCertSha1) {
    throw "No Authenticode certificate configured. Provide -CertumEmail + -CertumTotpSecret (CROSSPASTE_CERTUM_EMAIL / CROSSPASTE_CERTUM_TOTP_SECRET), -CertPath (CROSSPASTE_SIGN_CERT_PATH), or -CertSha1 (CROSSPASTE_SIGN_CERT_SHA1)."
}

if ([string]::IsNullOrWhiteSpace($TimestampUrl)) {
    $TimestampUrl = if ($HasCertum) { "http://time.certum.pl" } else { "http://timestamp.digicert.com" }
}

$resolvedFiles = @()
foreach ($file in $Files) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "File to sign does not exist: $file"
    }
    $resolvedFiles += (Resolve-Path -LiteralPath $file).Path
}

$SignToolExe = Resolve-SignTool

if ($HasCertum) {
    if ([string]::IsNullOrWhiteSpace($JsignJarPath)) {
        throw "Certum Cloud signing requires -JsignJarPath (CROSSPASTE_JSIGN_JAR_PATH) pointing to jsign.jar."
    }
    if (-not (Test-Path -LiteralPath $JsignJarPath -PathType Leaf)) {
        throw "Jsign JAR not found: $JsignJarPath"
    }
    $ResolvedJsignJar = (Resolve-Path -LiteralPath $JsignJarPath).Path

    $javaCmd = Get-Command "java" -ErrorAction SilentlyContinue
    if (-not $javaCmd) {
        throw "java was not found on PATH. Install Java 8+ to use Jsign Certum Cloud signing."
    }
    $JavaExe = $javaCmd.Source

    $trimmedEmail = $CertumEmail.Trim()
    if ($trimmedEmail.Contains('|')) {
        throw "Certum email must not contain '|'."
    }
    $resolvedSeed = Resolve-CertumTotpSeed -RawValue $CertumTotpSecret

    $javaArgs = @()
    if (-not [string]::IsNullOrWhiteSpace($JsignCacheDir)) {
        New-Item -ItemType Directory -Force -Path $JsignCacheDir | Out-Null
        $javaArgs += "-Djsign.cachedir=$JsignCacheDir"
    }
    $javaArgs += @(
        "-jar", $ResolvedJsignJar,
        "sign",
        "--storetype", "CERTUMCLOUD",
        "--storepass", "env:JSIGN_CERTUM_CREDENTIALS",
        "--alg", "SHA-256",
        "--tsaurl", $TimestampUrl,
        "--tsmode", "RFC3161",
        "--name", $Description,
        "--url", $DescriptionUrl
    )
    if (-not [string]::IsNullOrWhiteSpace($CertumCard)) {
        $javaArgs += @("--keystore", $CertumCard.Trim())
    }
    if (-not [string]::IsNullOrWhiteSpace($CertumAlias)) {
        $javaArgs += @("--alias", $CertumAlias.Trim())
    }
    $javaArgs += $resolvedFiles

    $fileSummary = ($resolvedFiles | ForEach-Object { Split-Path -Leaf $_ }) -join ", "
    Write-Host "==> Signing $($resolvedFiles.Count) file(s) with Certum SimplySign Cloud (jsign): $fileSummary"

    $maxAttempts = 4
    if (-not [string]::IsNullOrWhiteSpace($env:CROSSPASTE_CERTUM_MAX_ATTEMPTS)) {
        $parsedMaxAttempts = 0
        if ([int]::TryParse($env:CROSSPASTE_CERTUM_MAX_ATTEMPTS.Trim(), [ref]$parsedMaxAttempts) -and $parsedMaxAttempts -ge 1 -and $parsedMaxAttempts -le 10) {
            $maxAttempts = $parsedMaxAttempts
        }
    }
    $retryBaseSec = 31
    if (-not [string]::IsNullOrWhiteSpace($env:CROSSPASTE_CERTUM_RETRY_BASE_SEC)) {
        $parsedRetryBase = 0
        if ([int]::TryParse($env:CROSSPASTE_CERTUM_RETRY_BASE_SEC.Trim(), [ref]$parsedRetryBase) -and $parsedRetryBase -ge 1 -and $parsedRetryBase -le 120) {
            $retryBaseSec = $parsedRetryBase
        }
    }
    $retryablePattern = 'already been used|code.*used|invalid.*(otp|totp)|too many requests|\b429\b|temporarily unavailable|connection reset|timed out'

    $hadPrevCreds = Test-Path Env:JSIGN_CERTUM_CREDENTIALS
    $prevCreds = if ($hadPrevCreds) { $env:JSIGN_CERTUM_CREDENTIALS } else { $null }
    try {
        $env:JSIGN_CERTUM_CREDENTIALS = "$trimmedEmail|$resolvedSeed"

        $result = $null
        for ($attempt = 1; $attempt -le $maxAttempts; $attempt++) {
            $result = Invoke-JsignCommand -JavaExe $JavaExe -Arguments $javaArgs
            if ($result.ExitCode -eq 0) {
                break
            }
            if ($attempt -lt $maxAttempts -and $result.Output -match $retryablePattern) {
                $jitterSec = Get-Random -Minimum 0 -Maximum 8
                $waitSec = $retryBaseSec + $jitterSec
                Write-Warning "Certum Cloud signing failed on attempt $attempt/$maxAttempts with a retryable error; waiting ${waitSec}s (base ${retryBaseSec}s + ${jitterSec}s jitter) before retrying..."
                Start-Sleep -Seconds $waitSec
                continue
            }
            break
        }
        if ($result.ExitCode -ne 0) {
            throw "jsign Certum Cloud signing failed (exit code $($result.ExitCode))."
        }
    } finally {
        if ($hadPrevCreds) {
            $env:JSIGN_CERTUM_CREDENTIALS = $prevCreds
        } else {
            Remove-Item Env:JSIGN_CERTUM_CREDENTIALS -ErrorAction SilentlyContinue
        }
    }

    foreach ($resolvedFile in $resolvedFiles) {
        & $SignToolExe verify /pa $resolvedFile | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "signtool verify failed for $resolvedFile (exit code $LASTEXITCODE)."
        }
        $ext = [System.IO.Path]::GetExtension($resolvedFile).ToLowerInvariant()
        if ($ext -in @(".exe", ".dll")) {
            $authSig = Get-AuthenticodeSignature -LiteralPath $resolvedFile
            if ($authSig.Status -ne [System.Management.Automation.SignatureStatus]::Valid -or $null -eq $authSig.TimeStamperCertificate) {
                throw "Authenticode RFC3161 timestamp verification failed for $resolvedFile (status=$($authSig.Status), hasTimestamp=$($null -ne $authSig.TimeStamperCertificate))."
            }
        }
    }
} else {
    if ($HasCertFile -and -not (Test-Path -LiteralPath $CertPath -PathType Leaf)) {
        throw "Signing certificate file not found: $CertPath"
    }
    if ($HasCertFile) {
        $CertPath = (Resolve-Path -LiteralPath $CertPath).Path
    }

    foreach ($resolvedFile in $resolvedFiles) {
        $signArgs = @("sign", "/fd", "SHA256", "/td", "SHA256", "/tr", $TimestampUrl, "/d", $Description, "/du", $DescriptionUrl)
        if ($HasCertFile) {
            $signArgs += @("/f", $CertPath)
            if (-not [string]::IsNullOrWhiteSpace($CertPassword)) {
                $signArgs += @("/p", $CertPassword)
            }
        } else {
            $signArgs += @("/sha1", $CertSha1)
        }
        $signArgs += $resolvedFile

        Write-Host "==> Signing $(Split-Path -Leaf $resolvedFile)..."
        & $SignToolExe @signArgs
        if ($LASTEXITCODE -ne 0) {
            throw "signtool sign failed for $resolvedFile (exit code $LASTEXITCODE)."
        }

        & $SignToolExe verify /pa $resolvedFile | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "signtool verify failed for $resolvedFile (exit code $LASTEXITCODE)."
        }
        $ext = [System.IO.Path]::GetExtension($resolvedFile).ToLowerInvariant()
        if ($ext -in @(".exe", ".dll")) {
            $authSig = Get-AuthenticodeSignature -LiteralPath $resolvedFile
            if ($authSig.Status -ne [System.Management.Automation.SignatureStatus]::Valid -or $null -eq $authSig.TimeStamperCertificate) {
                throw "Authenticode RFC3161 timestamp verification failed for $resolvedFile (status=$($authSig.Status), hasTimestamp=$($null -ne $authSig.TimeStamperCertificate))."
            }
        }
    }
}

Write-Host "==> Signed and verified $($resolvedFiles.Count) file(s)."
