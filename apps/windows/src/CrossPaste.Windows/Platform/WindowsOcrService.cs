using System.IO;
using CrossPaste.Core;
using Windows.Globalization;
using Windows.Graphics.Imaging;
using Windows.Media.Ocr;

namespace CrossPaste.Windows;

internal enum WindowsOcrStatus
{
    Succeeded,
    NoLanguagePacksInstalled,
    Failed,
}

internal sealed record WindowsOcrOutcome(
    WindowsOcrStatus Status,
    string Text,
    string? ErrorMessage = null);

/// <summary>
/// Native Windows OCR engine backed by WinRT <see cref="OcrEngine"/> (<c>Windows.Media.Ocr</c>).
/// Supports system user-profile language (Auto) and explicit installed Windows OCR language packs
/// (Custom), EXIF orientation, oversized-image downscaling to <see cref="OcrEngine.MaxImageDimension"/>,
/// CJK spacing cleanup via <see cref="WindowsOcrTextFormatter"/>, and multi-image joining.
/// </summary>
internal static class WindowsOcrService
{
    public static IReadOnlyList<WindowsOcrLanguageInfo> GetAvailableLanguages()
    {
        try
        {
            var available = OcrEngine.AvailableRecognizerLanguages;
            if (available is null || available.Count == 0)
            {
                return Array.Empty<WindowsOcrLanguageInfo>();
            }

            var list = new List<WindowsOcrLanguageInfo>(available.Count);
            foreach (var lang in available)
            {
                if (ToLanguageInfo(lang) is WindowsOcrLanguageInfo info)
                {
                    list.Add(info);
                }
            }

            list.Sort((a, b) => string.Compare(a.DisplayName, b.DisplayName, StringComparison.CurrentCultureIgnoreCase));
            return list;
        }
        catch
        {
            return Array.Empty<WindowsOcrLanguageInfo>();
        }
    }

    /// <summary>
    /// Resolves the exact fallback language that <see cref="CreateEngine"/> uses when Auto mode is
    /// active or when a saved custom language pack is no longer installed: first
    /// <see cref="OcrEngine.TryCreateFromUserProfileLanguages"/>, then the first creatable engine
    /// in WinRT <see cref="OcrEngine.AvailableRecognizerLanguages"/> order.
    /// </summary>
    public static WindowsOcrLanguageInfo? GetEffectiveFallbackLanguageInfo()
    {
        try
        {
            var available = OcrEngine.AvailableRecognizerLanguages;
            var engine = TryCreateFallbackEngine(available);
            return ToLanguageInfo(engine?.RecognizerLanguage);
        }
        catch
        {
            return null;
        }
    }

    /// <summary>
    /// Runs Windows native OCR sequentially across <paramref name="imagePaths"/> on a background
    /// thread and joins non-empty results with <c>\n</c> (matching Kotlin
    /// <c>ExtractTextMenuContributor.extractText</c> and macOS <c>ImageOCRService</c>).
    /// </summary>
    public static Task<WindowsOcrOutcome> RecognizeTextAsync(
        IReadOnlyList<string> imagePaths,
        string? legacyOcrLanguage = null,
        WindowsOcrPreferencesStore? preferencesStore = null)
    {
        if (imagePaths.Count == 0)
        {
            return Task.FromResult(new WindowsOcrOutcome(WindowsOcrStatus.Succeeded, string.Empty));
        }

        return Task.Run(async () =>
        {
            try
            {
                var (engine, noPacks) = CreateEngine(legacyOcrLanguage, preferencesStore ?? WindowsOcrPreferencesStore.Default);
                if (noPacks)
                {
                    return new WindowsOcrOutcome(WindowsOcrStatus.NoLanguagePacksInstalled, string.Empty);
                }

                if (engine is null)
                {
                    return new WindowsOcrOutcome(
                        WindowsOcrStatus.Failed,
                        string.Empty,
                        "Unable to initialize Windows OCR engine.");
                }

                var parts = new List<string>(imagePaths.Count);
                var anySucceeded = false;
                string? firstError = null;

                foreach (var path in imagePaths)
                {
                    try
                    {
                        var recognized = await RecognizeSingleImageAsync(engine, path).ConfigureAwait(false);
                        anySucceeded = true;
                        if (!string.IsNullOrWhiteSpace(recognized))
                        {
                            parts.Add(recognized);
                        }
                    }
                    catch (Exception ex)
                    {
                        firstError ??= ex.Message;
                    }
                }

                if (!anySucceeded && firstError is not null)
                {
                    return new WindowsOcrOutcome(WindowsOcrStatus.Failed, string.Empty, firstError);
                }

                var combined = WindowsOcrTextFormatter.JoinImageResults(parts);
                return new WindowsOcrOutcome(WindowsOcrStatus.Succeeded, combined);
            }
            catch (Exception ex)
            {
                return new WindowsOcrOutcome(WindowsOcrStatus.Failed, string.Empty, ex.Message);
            }
        });
    }

    private static (OcrEngine? Engine, bool NoLanguagePacksInstalled) CreateEngine(
        string? legacyOcrLanguage,
        WindowsOcrPreferencesStore preferencesStore)
    {
        var available = OcrEngine.AvailableRecognizerLanguages;
        if (available is null || available.Count == 0)
        {
            return (null, true);
        }

        var installedTags = new List<string>(available.Count);
        foreach (var lang in available)
        {
            if (!string.IsNullOrWhiteSpace(lang.LanguageTag))
            {
                installedTags.Add(lang.LanguageTag);
            }
        }

        if (installedTags.Count == 0)
        {
            return (null, true);
        }

        var config = preferencesStore.Load(legacyOcrLanguage, installedTags);
        var effectiveTag = WindowsOcrLanguageCatalog.ResolveEffectiveLanguageTag(config, installedTags);
        if (!string.IsNullOrEmpty(effectiveTag))
        {
            var explicitEngine = OcrEngine.TryCreateFromLanguage(new Language(effectiveTag));
            if (explicitEngine is not null)
            {
                return (explicitEngine, false);
            }
        }

        return (TryCreateFallbackEngine(available), false);
    }

    private static OcrEngine? TryCreateFallbackEngine(IReadOnlyList<Language>? available)
    {
        var profileEngine = OcrEngine.TryCreateFromUserProfileLanguages();
        if (profileEngine is not null)
        {
            return profileEngine;
        }

        if (available is null)
        {
            return null;
        }

        foreach (var lang in available)
        {
            var fallback = OcrEngine.TryCreateFromLanguage(lang);
            if (fallback is not null)
            {
                return fallback;
            }
        }

        return null;
    }

    private static WindowsOcrLanguageInfo? ToLanguageInfo(Language? lang)
    {
        if (lang is null || string.IsNullOrWhiteSpace(lang.LanguageTag))
        {
            return null;
        }

        return new WindowsOcrLanguageInfo(
            LanguageTag: lang.LanguageTag,
            DisplayName: !string.IsNullOrWhiteSpace(lang.DisplayName) ? lang.DisplayName : lang.LanguageTag,
            NativeName: !string.IsNullOrWhiteSpace(lang.NativeName) ? lang.NativeName : lang.LanguageTag);
    }

    private static async Task<string> RecognizeSingleImageAsync(OcrEngine engine, string path)
    {
        if (string.IsNullOrWhiteSpace(path) || !File.Exists(path))
        {
            throw new FileNotFoundException("Image file not found for OCR.", path);
        }

        await using var fileStream = new FileStream(
            path,
            FileMode.Open,
            FileAccess.Read,
            FileShare.ReadWrite | FileShare.Delete);
        using var ras = fileStream.AsRandomAccessStream();

        var decoder = await BitmapDecoder.CreateAsync(ras).AsTask().ConfigureAwait(false);
        var maxDim = OcrEngine.MaxImageDimension;
        var (scaledWidth, scaledHeight) = WindowsOcrTextFormatter.ComputeScaledDimensions(
            decoder.PixelWidth,
            decoder.PixelHeight,
            maxDim);

        var transform = new BitmapTransform();
        if (scaledWidth != decoder.PixelWidth || scaledHeight != decoder.PixelHeight)
        {
            transform.ScaledWidth = scaledWidth;
            transform.ScaledHeight = scaledHeight;
            transform.InterpolationMode = BitmapInterpolationMode.Linear;
        }

        using var bitmap = await decoder.GetSoftwareBitmapAsync(
            BitmapPixelFormat.Bgra8,
            BitmapAlphaMode.Premultiplied,
            transform,
            ExifOrientationMode.RespectExifOrientation,
            ColorManagementMode.DoNotColorManage).AsTask().ConfigureAwait(false);

        var ocrResult = await engine.RecognizeAsync(bitmap).AsTask().ConfigureAwait(false);
        if (ocrResult?.Lines is null || ocrResult.Lines.Count == 0)
        {
            return string.Empty;
        }

        var formattedLines = new List<string>(ocrResult.Lines.Count);
        foreach (var line in ocrResult.Lines)
        {
            if (line.Words is not null && line.Words.Count > 0)
            {
                var words = new string[line.Words.Count];
                for (var i = 0; i < line.Words.Count; i++)
                {
                    words[i] = line.Words[i].Text ?? string.Empty;
                }
                formattedLines.Add(WindowsOcrTextFormatter.FormatLine(words));
            }
            else if (!string.IsNullOrWhiteSpace(line.Text))
            {
                formattedLines.Add(line.Text.Trim());
            }
        }

        return WindowsOcrTextFormatter.JoinLines(formattedLines);
    }
}
