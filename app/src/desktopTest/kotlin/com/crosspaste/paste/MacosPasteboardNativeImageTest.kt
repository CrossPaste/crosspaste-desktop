package com.crosspaste.paste

import com.crosspaste.app.AppFileType
import com.crosspaste.app.AppInfo
import com.crosspaste.db.paste.PasteDao
import com.crosspaste.image.DesktopImageHandler
import com.crosspaste.paste.item.ImagesPasteItem
import com.crosspaste.paste.item.PasteItem
import com.crosspaste.paste.item.getFilePaths
import com.crosspaste.paste.plugin.type.DesktopImageTypePlugin
import com.crosspaste.path.UserDataPathProvider
import com.crosspaste.platform.Platform
import com.crosspaste.utils.getJsonUtils
import io.mockk.coEvery
import io.mockk.every
import io.mockk.mockk
import kotlinx.coroutines.test.runTest
import okio.Path.Companion.toOkioPath
import java.awt.Color
import java.awt.color.ColorSpace
import java.awt.color.ICC_Profile
import java.awt.datatransfer.DataFlavor
import java.awt.datatransfer.Transferable
import java.awt.datatransfer.UnsupportedFlavorException
import java.awt.image.BufferedImage
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.util.zip.Deflater
import javax.imageio.IIOImage
import javax.imageio.ImageIO
import javax.imageio.ImageTypeSpecifier
import javax.imageio.metadata.IIOMetadataNode
import kotlin.io.path.createTempDirectory
import kotlin.math.abs
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertSame
import kotlin.test.assertTrue

class MacosPasteboardNativeImageTest {

    // Guard against PasteItem/JsonUtils circular class initialization
    private val jsonUtils = getJsonUtils()

    // Matches the DataFlavor macOS CClipboard exposes: equals DataFlavor.imageFlavor
    // (same MIME + representationClass) while reporting humanPresentableName = "image/x-java-image".
    private val macosAwtImageFlavor =
        DataFlavor("image/x-java-image;class=java.awt.Image", DesktopImageTypePlugin.X_JAVA_IMAGE)

    private fun simpleTransferable(vararg entries: Pair<DataFlavor, Any>): Transferable {
        val map = linkedMapOf(*entries)
        val flavors = map.keys.toTypedArray()
        return object : Transferable {
            override fun getTransferDataFlavors(): Array<DataFlavor> = flavors.clone()

            override fun isDataFlavorSupported(flavor: DataFlavor): Boolean = map.containsKey(flavor)

            override fun getTransferData(flavor: DataFlavor): Any =
                map[flavor] ?: throw UnsupportedFlavorException(flavor)
        }
    }

    private fun encodePng(
        width: Int,
        height: Int,
    ): ByteArray {
        val image = BufferedImage(width, height, BufferedImage.TYPE_INT_ARGB)
        val out = ByteArrayOutputStream()
        assertTrue(ImageIO.write(image, "png", out))
        return out.toByteArray()
    }

    @Test
    fun `prefers public png ahead of awt image flavor while keeping single image identity and other flavors`() {
        val htmlFlavor = DataFlavor("text/html;class=java.lang.String", "text/html")
        val pngBytes = encodePng(400, 200)
        val awtImage = BufferedImage(200, 100, BufferedImage.TYPE_INT_ARGB)
        val delegate =
            simpleTransferable(
                htmlFlavor to "<img src=\"https://example.com/shot.png\">",
                macosAwtImageFlavor to awtImage,
            )
        val queried = mutableListOf<String>()

        val wrapped =
            MacosPasteboardService.wrapWithNativeImage(
                awtContents = delegate,
                types = setOf("public.html", "public.tiff", "public.png"),
            ) { typeName ->
                queried.add(typeName)
                if (typeName == "public.png") pngBytes else byteArrayOf(1, 2, 3)
            }

        assertEquals(listOf("public.png"), queried)

        val flavors = wrapped.transferDataFlavors
        assertEquals(3, flavors.size)
        assertEquals(htmlFlavor, flavors[0])
        assertEquals(DesktopImageTypePlugin.X_JAVA_IMAGE, flavors[1].humanPresentableName)
        assertTrue(flavors[1].isRepresentationClassInputStream)
        assertEquals(DataFlavor.imageFlavor, flavors[2])
        assertEquals(DesktopImageTypePlugin.X_JAVA_IMAGE, flavors[2].humanPresentableName)

        // Native stream flavor can be read repeatedly
        val read1 = (wrapped.getTransferData(flavors[1]) as InputStream).readBytes()
        val read2 = (wrapped.getTransferData(flavors[1]) as InputStream).readBytes()
        assertContentEquals(pngBytes, read1)
        assertContentEquals(pngBytes, read2)
        assertSame(awtImage, wrapped.getTransferData(DataFlavor.imageFlavor))
    }

    @Test
    fun `falls back to public tiff when public png is absent or unreadable`() {
        val tiffBytes = byteArrayOf(0x4D, 0x4D, 0x00, 0x2A)
        val delegate = simpleTransferable(DataFlavor.imageFlavor to BufferedImage(10, 10, BufferedImage.TYPE_INT_ARGB))
        val queried = mutableListOf<String>()

        val wrapped =
            MacosPasteboardService.wrapWithNativeImage(
                awtContents = delegate,
                types = setOf("public.png", "public.tiff"),
            ) { typeName ->
                queried.add(typeName)
                if (typeName == "public.tiff") tiffBytes else null
            }

        assertEquals(listOf("public.png", "public.tiff"), queried)
        val flavors = wrapped.transferDataFlavors
        assertEquals(2, flavors.size)
        assertEquals("image/tiff", "${flavors[0].primaryType}/${flavors[0].subType}")
        assertContentEquals(tiffBytes, (wrapped.getTransferData(flavors[0]) as InputStream).readBytes())
    }

    @Test
    fun `skips native image read when clipboard carries file list`() {
        val delegate =
            simpleTransferable(
                DataFlavor.javaFileListFlavor to listOf(File("/tmp/test.png")),
                DataFlavor.imageFlavor to BufferedImage(32, 32, BufferedImage.TYPE_INT_ARGB),
            )
        var readCalls = 0

        val wrapped =
            MacosPasteboardService.wrapWithNativeImage(
                awtContents = delegate,
                types = setOf("public.file-url", "public.tiff"),
            ) {
                readCalls++
                byteArrayOf(1, 2, 3)
            }

        assertSame(delegate, wrapped)
        assertEquals(0, readCalls)
    }

    @Test
    fun `skips native image read when awt transferable does not advertise imageFlavor`() {
        val delegate = simpleTransferable(DataFlavor.stringFlavor to "hello")
        var readCalls = 0

        val wrapped =
            MacosPasteboardService.wrapWithNativeImage(
                awtContents = delegate,
                types = setOf("public.utf8-plain-text", "public.png"),
            ) {
                readCalls++
                byteArrayOf(1, 2, 3)
            }

        assertSame(delegate, wrapped)
        assertEquals(0, readCalls)
    }

    @Test
    fun `consumer saves single full-resolution image item and ignores downscaled awt image`() =
        runTest {
            val tempDir = createTempDirectory("macos-hidpi-consumer-test").toFile()
            try {
                val fullResPng = encodePng(400, 200)
                val downscaledAwtImage = BufferedImage(200, 100, BufferedImage.TYPE_INT_ARGB)
                val delegate = simpleTransferable(macosAwtImageFlavor to downscaledAwtImage)
                val wrapped =
                    MacosPasteboardService.wrapWithNativeImage(
                        awtContents = delegate,
                        types = setOf("public.png", "public.tiff"),
                    ) { fullResPng }

                val releasedItems = mutableListOf<PasteItem>()
                val consumer = createConsumer(tempDir, releasedItems)

                val result =
                    consumer.consume(
                        DesktopReadTransferable(wrapped),
                        PasteSourceContext(source = "screencapture", remote = true),
                    )
                assertTrue(result.isSuccess)
                assertEquals(1, releasedItems.size, "Must emit exactly one ImagesPasteItem")

                val imagesItem = releasedItems.single() as ImagesPasteItem
                val savedPaths = imagesItem.getFilePaths(tempPathProvider(tempDir))
                assertEquals(1, savedPaths.size)
                val savedImage = ImageIO.read(savedPaths.single().toFile())
                assertEquals(400, savedImage.width)
                assertEquals(200, savedImage.height)
            } finally {
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `consumer falls back to awt imageFlavor when native bytes cannot be decoded`() =
        runTest {
            val tempDir = createTempDirectory("macos-hidpi-fallback-test").toFile()
            try {
                val corruptBytes = byteArrayOf(0x00, 0x01, 0x02, 0x03)
                val fallbackAwtImage = BufferedImage(120, 80, BufferedImage.TYPE_INT_ARGB)
                val delegate = simpleTransferable(macosAwtImageFlavor to fallbackAwtImage)
                val wrapped =
                    MacosPasteboardService.wrapWithNativeImage(
                        awtContents = delegate,
                        types = setOf("public.tiff"),
                    ) { corruptBytes }

                val releasedItems = mutableListOf<PasteItem>()
                val consumer = createConsumer(tempDir, releasedItems)

                val result =
                    consumer.consume(
                        DesktopReadTransferable(wrapped),
                        PasteSourceContext(source = "test", remote = true),
                    )
                assertTrue(result.isSuccess)
                assertEquals(1, releasedItems.size)

                val imagesItem = releasedItems.single() as ImagesPasteItem
                val savedImage = ImageIO.read(imagesItem.getFilePaths(tempPathProvider(tempDir)).single().toFile())
                assertEquals(120, savedImage.width)
                assertEquals(80, savedImage.height)
            } finally {
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `consumer applies EXIF orientation 6 when saving native jpeg bytes`() =
        runTest {
            val tempDir = createTempDirectory("macos-exif-orientation-test").toFile()
            try {
                // 80x40 image with distinct corner blocks:
                // top-left = red, top-right = green, bottom-left = blue, bottom-right = yellow
                val raw = BufferedImage(80, 40, BufferedImage.TYPE_INT_RGB)
                val g = raw.createGraphics()
                g.color = Color(255, 0, 0)
                g.fillRect(0, 0, 40, 20)
                g.color = Color(0, 255, 0)
                g.fillRect(40, 0, 40, 20)
                g.color = Color(0, 0, 255)
                g.fillRect(0, 20, 40, 20)
                g.color = Color(255, 255, 0)
                g.fillRect(40, 20, 40, 20)
                g.dispose()

                val jpegWithExif6 = encodeJpegWithExifOrientation(raw, orientation = 6)
                val fallback = BufferedImage(10, 10, BufferedImage.TYPE_INT_RGB)
                val delegate = simpleTransferable(macosAwtImageFlavor to fallback)
                val wrapped =
                    MacosPasteboardService.wrapWithNativeImage(
                        awtContents = delegate,
                        types = setOf("public.jpeg"),
                    ) { jpegWithExif6 }

                val releasedItems = mutableListOf<PasteItem>()
                val consumer = createConsumer(tempDir, releasedItems)

                val result =
                    consumer.consume(
                        DesktopReadTransferable(wrapped),
                        PasteSourceContext(source = "Preview", remote = true),
                    )
                assertTrue(result.isSuccess)
                assertEquals(1, releasedItems.size)

                val imagesItem = releasedItems.single() as ImagesPasteItem
                val saved = ImageIO.read(imagesItem.getFilePaths(tempPathProvider(tempDir)).single().toFile())
                // Rotating 80x40 by 90 deg CW produces 40x80:
                // old top-left (red) -> top-right; old bottom-left (blue) -> top-left
                assertEquals(40, saved.width)
                assertEquals(80, saved.height)
                assertColorClose(Color(0, 0, 255), Color(saved.getRGB(5, 5)), tolerance = 20)
                assertColorClose(Color(255, 0, 0), Color(saved.getRGB(35, 5)), tolerance = 20)
                assertColorClose(Color(0, 255, 0), Color(saved.getRGB(35, 75)), tolerance = 20)
                assertColorClose(Color(255, 255, 0), Color(saved.getRGB(5, 75)), tolerance = 20)
            } finally {
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `consumer converts embedded non-sRGB PNG iCCP profile to sRGB on save`() =
        runTest {
            val tempDir = createTempDirectory("macos-iccp-srgb-test").toFile()
            try {
                // Linear RGB (128, 128, 128) converts to ~188 in sRGB (~0.5^(1/2.2) * 255),
                // whereas dropping iCCP leaves the saved PNG at 128.
                val linearProfileBytes = ICC_Profile.getInstance(ColorSpace.CS_LINEAR_RGB).data
                val pngBytes = encodePngWithIccp(80, 40, Color(128, 128, 128), linearProfileBytes)
                val downscaled = BufferedImage(40, 20, BufferedImage.TYPE_INT_ARGB)
                val delegate = simpleTransferable(macosAwtImageFlavor to downscaled)
                val wrapped =
                    MacosPasteboardService.wrapWithNativeImage(
                        awtContents = delegate,
                        types = setOf("public.png"),
                    ) { pngBytes }

                val releasedItems = mutableListOf<PasteItem>()
                val consumer = createConsumer(tempDir, releasedItems)

                val result =
                    consumer.consume(
                        DesktopReadTransferable(wrapped),
                        PasteSourceContext(source = "screencapture", remote = true),
                    )
                assertTrue(result.isSuccess)
                assertEquals(1, releasedItems.size)

                val imagesItem = releasedItems.single() as ImagesPasteItem
                val saved = ImageIO.read(imagesItem.getFilePaths(tempPathProvider(tempDir)).single().toFile())
                assertEquals(80, saved.width)
                assertEquals(40, saved.height)
                val savedColor = Color(saved.getRGB(10, 10))
                assertColorClose(Color(188, 188, 188), savedColor, tolerance = 5)
            } finally {
                tempDir.deleteRecursively()
            }
        }

    @Test
    fun `decodeNormalizedImage applies EXIF orientation 3 and 8 accurately`() {
        val raw = BufferedImage(40, 20, BufferedImage.TYPE_INT_RGB)
        val g = raw.createGraphics()
        g.color = Color(255, 0, 0)
        g.fillRect(0, 0, 20, 10)
        g.color = Color(0, 255, 0)
        g.fillRect(20, 0, 20, 10)
        g.color = Color(0, 0, 255)
        g.fillRect(0, 10, 20, 10)
        g.color = Color(255, 255, 0)
        g.fillRect(20, 10, 20, 10)
        g.dispose()

        val rotated180 = assertNotNull(DesktopImageHandler.decodeNormalizedImage(encodeJpegWithExifOrientation(raw, 3)))
        assertEquals(40, rotated180.width)
        assertEquals(20, rotated180.height)
        assertColorClose(Color(255, 255, 0), Color(rotated180.getRGB(5, 5)), tolerance = 20)
        assertColorClose(Color(255, 0, 0), Color(rotated180.getRGB(35, 15)), tolerance = 20)

        val rotated270 = assertNotNull(DesktopImageHandler.decodeNormalizedImage(encodeJpegWithExifOrientation(raw, 8)))
        assertEquals(20, rotated270.width)
        assertEquals(40, rotated270.height)
        // Rotating 90 deg CCW: old top-right (green) -> top-left; old top-left (red) -> bottom-left
        assertColorClose(Color(0, 255, 0), Color(rotated270.getRGB(5, 5)), tolerance = 20)
        assertColorClose(Color(255, 0, 0), Color(rotated270.getRGB(5, 35)), tolerance = 20)
    }

    @Test
    fun `consumer preserves untagged 8-bit and 16-bit grayscale PNG sample values and bit depth`() =
        runTest {
            val tempDir = createTempDirectory("macos-untagged-gray-test").toFile()
            try {
                // 8-bit untagged grayscale PNG with sample 128
                val gray8 = BufferedImage(40, 20, BufferedImage.TYPE_BYTE_GRAY)
                for (y in 0 until 20) {
                    for (x in 0 until 40) {
                        gray8.raster.setSample(x, y, 0, 128)
                    }
                }
                val gray8Bytes =
                    ByteArrayOutputStream()
                        .apply { assertTrue(ImageIO.write(gray8, "png", this)) }
                        .toByteArray()

                val fallback = BufferedImage(20, 10, BufferedImage.TYPE_INT_ARGB)
                val wrapped8 =
                    MacosPasteboardService.wrapWithNativeImage(
                        awtContents = simpleTransferable(macosAwtImageFlavor to fallback),
                        types = setOf("public.png"),
                    ) { gray8Bytes }
                val released8 = mutableListOf<PasteItem>()
                val consumer8 = createConsumer(tempDir, released8)
                assertTrue(
                    consumer8
                        .consume(
                            DesktopReadTransferable(wrapped8),
                            PasteSourceContext(source = "test", remote = true),
                        ).isSuccess,
                )
                val saved8 =
                    ImageIO.read(
                        (released8.single() as ImagesPasteItem)
                            .getFilePaths(tempPathProvider(tempDir))
                            .single()
                            .toFile(),
                    )
                assertEquals(BufferedImage.TYPE_BYTE_GRAY, saved8.type)
                assertEquals(128, saved8.raster.getSample(10, 10, 0))

                // 16-bit untagged grayscale PNG with sample 32768
                val gray16 = BufferedImage(40, 20, BufferedImage.TYPE_USHORT_GRAY)
                for (y in 0 until 20) {
                    for (x in 0 until 40) {
                        gray16.raster.setSample(x, y, 0, 32768)
                    }
                }
                val gray16Bytes =
                    ByteArrayOutputStream()
                        .apply { assertTrue(ImageIO.write(gray16, "png", this)) }
                        .toByteArray()

                val wrapped16 =
                    MacosPasteboardService.wrapWithNativeImage(
                        awtContents = simpleTransferable(macosAwtImageFlavor to fallback),
                        types = setOf("public.png"),
                    ) { gray16Bytes }
                val released16 = mutableListOf<PasteItem>()
                val consumer16 = createConsumer(tempDir, released16)
                assertTrue(
                    consumer16
                        .consume(
                            DesktopReadTransferable(wrapped16),
                            PasteSourceContext(source = "test", remote = true),
                        ).isSuccess,
                )
                val saved16 =
                    ImageIO.read(
                        (released16.single() as ImagesPasteItem)
                            .getFilePaths(tempPathProvider(tempDir))
                            .single()
                            .toFile(),
                    )
                assertEquals(BufferedImage.TYPE_USHORT_GRAY, saved16.type)
                assertEquals(32768, saved16.raster.getSample(10, 10, 0))
            } finally {
                tempDir.deleteRecursively()
            }
        }

    private fun encodeJpegWithExifOrientation(
        image: BufferedImage,
        orientation: Int,
    ): ByteArray {
        val rawOut = ByteArrayOutputStream()
        assertTrue(ImageIO.write(image, "jpg", rawOut))
        val jpeg = rawOut.toByteArray()
        assertTrue(jpeg.size > 2 && jpeg[0] == 0xFF.toByte() && jpeg[1] == 0xD8.toByte())

        // Minimal big-endian EXIF APP1 segment containing IFD0 with Orientation (tag 0x0112)
        val exifPayload =
            byteArrayOf(
                'E'.code.toByte(),
                'x'.code.toByte(),
                'i'.code.toByte(),
                'f'.code.toByte(),
                0,
                0,
                'M'.code.toByte(),
                'M'.code.toByte(),
                0,
                42,
                0,
                0,
                0,
                8,
                0,
                1,
                0x01,
                0x12,
                0,
                3,
                0,
                0,
                0,
                1,
                ((orientation ushr 8) and 0xFF).toByte(),
                (orientation and 0xFF).toByte(),
                0,
                0,
                0,
                0,
                0,
                0,
            )
        val segmentLength = exifPayload.size + 2
        val out = ByteArrayOutputStream(jpeg.size + exifPayload.size + 4)
        out.write(jpeg, 0, 2)
        out.write(0xFF)
        out.write(0xE1)
        out.write((segmentLength ushr 8) and 0xFF)
        out.write(segmentLength and 0xFF)
        out.write(exifPayload)
        out.write(jpeg, 2, jpeg.size - 2)
        return out.toByteArray()
    }

    private fun encodePngWithIccp(
        width: Int,
        height: Int,
        fill: Color,
        iccProfileBytes: ByteArray,
    ): ByteArray {
        val image = BufferedImage(width, height, BufferedImage.TYPE_INT_ARGB)
        val g = image.createGraphics()
        g.color = fill
        g.fillRect(0, 0, width, height)
        g.dispose()

        val writer = ImageIO.getImageWritersByFormatName("png").next()
        val out = ByteArrayOutputStream()
        try {
            val metadata = writer.getDefaultImageMetadata(ImageTypeSpecifier(image), writer.defaultWriteParam)
            val root = IIOMetadataNode("javax_imageio_png_1.0")
            val iccp = IIOMetadataNode("iCCP")
            iccp.setAttribute("profileName", "TestProfile")
            iccp.setAttribute("compressionMethod", "deflate")
            iccp.userObject = deflate(iccProfileBytes)
            root.appendChild(iccp)
            metadata.mergeTree("javax_imageio_png_1.0", root)

            ImageIO.createImageOutputStream(out).use { ios ->
                writer.output = ios
                writer.write(null, IIOImage(image, null, metadata), writer.defaultWriteParam)
            }
        } finally {
            writer.dispose()
        }
        return out.toByteArray()
    }

    private fun deflate(input: ByteArray): ByteArray {
        val deflater = Deflater()
        return try {
            deflater.setInput(input)
            deflater.finish()
            val out = ByteArrayOutputStream()
            val buffer = ByteArray(4096)
            while (!deflater.finished()) {
                val count = deflater.deflate(buffer)
                if (count > 0) out.write(buffer, 0, count)
            }
            out.toByteArray()
        } finally {
            deflater.end()
        }
    }

    private fun assertColorClose(
        expected: Color,
        actual: Color,
        tolerance: Int,
    ) {
        assertTrue(
            abs(expected.red - actual.red) <= tolerance &&
                abs(expected.green - actual.green) <= tolerance &&
                abs(expected.blue - actual.blue) <= tolerance,
            "Expected color close to $expected (tolerance=$tolerance) but got $actual",
        )
    }

    private fun tempPathProvider(root: File): UserDataPathProvider =
        mockk {
            every { resolve(isNull(), any<AppFileType>()) } returns root.toOkioPath()
            every { resolve(any(), any<String>(), any(), any()) } answers {
                firstArg<okio.Path>() / secondArg<String>()
            }
        }

    private fun createConsumer(
        tempDir: File,
        releasedItems: MutableList<PasteItem>,
    ): DesktopTransferableConsumer {
        val appInfo =
            mockk<AppInfo>(relaxed = true) {
                every { appInstanceId } returns "test-instance"
            }
        val pasteDao =
            mockk<PasteDao>(relaxed = true) {
                coEvery { createPasteData(any()) } returns 1L
            }
        val releaseService =
            mockk<PasteReleaseService>(relaxed = true) {
                coEvery { releaseLocalPasteData(any(), any(), isNull()) } answers {
                    releasedItems.addAll(secondArg<List<PasteItem>>())
                }
            }
        val imagePlugin =
            DesktopImageTypePlugin(
                appInfo = appInfo,
                imageHandler = DesktopImageHandler,
                platform = mockk<Platform>(relaxed = true),
                userDataPathProvider = tempPathProvider(tempDir),
            )
        return DesktopTransferableConsumer(
            appInfo = appInfo,
            pasteDao = pasteDao,
            pasteReleaseService = releaseService,
            pasteTypePlugins = listOf(imagePlugin),
        )
    }
}
