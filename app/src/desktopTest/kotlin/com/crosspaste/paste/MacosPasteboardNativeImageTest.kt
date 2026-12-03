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
import java.awt.datatransfer.DataFlavor
import java.awt.datatransfer.Transferable
import java.awt.datatransfer.UnsupportedFlavorException
import java.awt.image.BufferedImage
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import javax.imageio.ImageIO
import kotlin.io.path.createTempDirectory
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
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
