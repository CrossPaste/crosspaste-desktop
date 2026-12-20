using System.Collections;
using QRCoder;

namespace CrossPaste.Core;

/// <summary>
/// Rendered BGRA32 pixel buffer for a QR code bitmap.
/// </summary>
public sealed record QrCodeBitmapData(int Width, int Height, int ModuleCount, byte[] BgraPixels);

/// <summary>
/// Renders crisp, pixel-aligned QR code bitmaps matching Kotlin <c>DesktopQRCodeImage.kt</c>
/// and macOS <c>PairingQRCodeRenderer</c> (512×512 with ZXing's 4-module quiet zone, pure white
/// background, and integer nearest-neighbor scaling with zero antialiasing).
/// </summary>
public static class QrCodeBitmapRenderer
{
    public static QrCodeBitmapData? Render(
        string? payload,
        int pixelSize = PairingCodeMetrics.QrBitmapSize,
        int quietZoneModules = PairingCodeMetrics.QrQuietZoneModules)
    {
        if (string.IsNullOrEmpty(payload) || pixelSize <= 0 || quietZoneModules < 0)
        {
            return null;
        }

        QRCodeData qrData;
        try
        {
            using var generator = new QRCodeGenerator();
            qrData = generator.CreateQrCode(payload, QRCodeGenerator.ECCLevel.L);
        }
        catch (QRCoder.Exceptions.DataTooLongException)
        {
            return null;
        }
        catch (ArgumentException)
        {
            return null;
        }

        using (qrData)
        {
            var core = ExtractCoreModules(qrData.ModuleMatrix);
            if (core is null)
            {
                return null;
            }

            return RenderMatrix(core, pixelSize, quietZoneModules);
        }
    }

    /// <summary>
    /// Renders a square boolean module matrix (without quiet zone) into a centered BGRA32 buffer.
    /// </summary>
    public static QrCodeBitmapData? RenderMatrix(
        bool[,] coreModules,
        int pixelSize = PairingCodeMetrics.QrBitmapSize,
        int quietZoneModules = PairingCodeMetrics.QrQuietZoneModules)
    {
        var inputHeight = coreModules.GetLength(0);
        var inputWidth = coreModules.GetLength(1);
        if (inputWidth <= 0 || inputHeight <= 0 || pixelSize <= 0 || quietZoneModules < 0)
        {
            return null;
        }

        var qrWidth = inputWidth + quietZoneModules * 2;
        var qrHeight = inputHeight + quietZoneModules * 2;
        var multiple = Math.Max(1, Math.Min(pixelSize / qrWidth, pixelSize / qrHeight));
        var drawWidth = inputWidth * multiple;
        var drawHeight = inputHeight * multiple;
        var leftPadding = (pixelSize - drawWidth) / 2;
        var topPadding = (pixelSize - drawHeight) / 2;

        var pixels = new byte[pixelSize * pixelSize * 4];
        // Pure opaque white background (BGRA = 0xFF, 0xFF, 0xFF, 0xFF).
        Array.Fill(pixels, (byte)0xFF);

        for (var my = 0; my < inputHeight; my++)
        {
            for (var mx = 0; mx < inputWidth; mx++)
            {
                if (!coreModules[my, mx])
                {
                    continue;
                }

                var startX = leftPadding + mx * multiple;
                var startY = topPadding + my * multiple;
                var endX = Math.Min(pixelSize, startX + multiple);
                var endY = Math.Min(pixelSize, startY + multiple);

                for (var py = Math.Max(0, startY); py < endY; py++)
                {
                    var rowOffset = py * pixelSize * 4;
                    for (var px = Math.Max(0, startX); px < endX; px++)
                    {
                        var idx = rowOffset + px * 4;
                        pixels[idx] = 0x00;     // B
                        pixels[idx + 1] = 0x00; // G
                        pixels[idx + 2] = 0x00; // R
                        pixels[idx + 3] = 0xFF; // A
                    }
                }
            }
        }

        return new QrCodeBitmapData(pixelSize, pixelSize, Math.Max(inputWidth, inputHeight), pixels);
    }

    private static bool[,]? ExtractCoreModules(List<BitArray>? matrix)
    {
        if (matrix is null || matrix.Count == 0)
        {
            return null;
        }

        var height = matrix.Count;
        var width = matrix[0].Count;
        var minRow = height;
        var maxRow = -1;
        var minCol = width;
        var maxCol = -1;

        for (var r = 0; r < height; r++)
        {
            var row = matrix[r];
            for (var c = 0; c < row.Count; c++)
            {
                if (row[c])
                {
                    if (r < minRow) minRow = r;
                    if (r > maxRow) maxRow = r;
                    if (c < minCol) minCol = c;
                    if (c > maxCol) maxCol = c;
                }
            }
        }

        if (maxRow < minRow || maxCol < minCol)
        {
            return null;
        }

        var coreHeight = maxRow - minRow + 1;
        var coreWidth = maxCol - minCol + 1;
        var core = new bool[coreHeight, coreWidth];
        for (var r = 0; r < coreHeight; r++)
        {
            var row = matrix[minRow + r];
            for (var c = 0; c < coreWidth; c++)
            {
                core[r, c] = row[minCol + c];
            }
        }

        return core;
    }
}
