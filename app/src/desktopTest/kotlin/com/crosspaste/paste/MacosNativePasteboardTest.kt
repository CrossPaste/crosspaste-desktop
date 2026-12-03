package com.crosspaste.paste

import com.crosspaste.image.DesktopImageHandler
import com.crosspaste.paste.plugin.type.DesktopImageTypePlugin
import com.crosspaste.platform.macos.MacAppUtils
import com.crosspaste.platform.macos.api.FileResolverCallback
import com.crosspaste.platform.macos.api.MacosApi
import com.crosspaste.test.IntegrationTest
import com.sun.jna.Pointer
import kotlinx.coroutines.runBlocking
import kotlinx.io.asSource
import kotlinx.io.buffered
import okio.Path.Companion.toOkioPath
import org.junit.jupiter.api.AfterAll
import org.junit.jupiter.api.BeforeAll
import org.junit.jupiter.api.condition.EnabledIf
import org.junit.jupiter.api.condition.EnabledOnOs
import org.junit.jupiter.api.condition.OS
import java.awt.Color
import java.awt.GraphicsEnvironment
import java.awt.Image
import java.awt.Toolkit
import java.awt.datatransfer.DataFlavor
import java.awt.datatransfer.StringSelection
import java.awt.image.BufferedImage
import java.io.File
import java.io.InputStream
import javax.imageio.ImageIO
import javax.swing.SwingUtilities
import kotlin.math.abs
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

// Drives the real general pasteboard and spawns osascript to plant foreign
// pasteboard types, so it belongs in the integration tier.
@IntegrationTest
@EnabledOnOs(OS.MAC)
@EnabledIf("isNotHeadless")
class MacosNativePasteboardTest {

    companion object {
        @JvmStatic
        fun isNotHeadless(): Boolean = !GraphicsEnvironment.isHeadless()

        private lateinit var toolkit: Toolkit

        @JvmStatic
        @BeforeAll
        fun initAwt() {
            toolkit = Toolkit.getDefaultToolkit()
        }

        @JvmStatic
        @AfterAll
        fun tearDown() {
            // Clear clipboard and drain AWT event queue to prevent the JBR shutdown race
            // where AWT's setBusy JNI call fires after the JVM starts tearing down
            try {
                toolkit.systemClipboard.setContents(StringSelection(""), null)
            } catch (_: Exception) {
            }
            SwingUtilities.invokeAndWait {}
            Thread.sleep(200)
        }
    }

    private val systemClipboard by lazy { toolkit.systemClipboard }

    private fun cleanupClipboard() {
        try {
            systemClipboard.setContents(StringSelection(""), null)
        } catch (_: Exception) {
        }
    }

    private fun pathResolver(paths: List<String>): FileResolverCallback =
        FileResolverCallback { index, buffer, bufferSize ->
            writePath(paths[index], buffer, bufferSize)
        }

    private fun writePath(
        path: String,
        buffer: Pointer,
        bufferSize: Int,
    ): Int {
        val bytes = path.toByteArray(Charsets.UTF_8)
        if (bytes.size + 1 > bufferSize) return -1
        buffer.write(0, bytes, 0, bytes.size)
        buffer.setByte(bytes.size.toLong(), 0)
        return bytes.size
    }

    @Test
    fun `writeFilesToPasteboard returns valid changeCount for single file`() {
        val tempFile = File.createTempFile("native-pb-test", ".txt")
        try {
            tempFile.writeText("test")
            val resolver = pathResolver(listOf(tempFile.absolutePath))
            val changeCount = MacosApi.INSTANCE.writeFilesToPasteboard(1, resolver)
            assertTrue(changeCount >= 0, "Expected valid changeCount, got $changeCount")
        } finally {
            tempFile.delete()
            cleanupClipboard()
        }
    }

    @Test
    fun `writeFilesToPasteboard returns valid changeCount for multiple files`() {
        val tempFiles = (1..3).map { File.createTempFile("native-pb-test-$it", ".txt") }
        try {
            tempFiles.forEach { it.writeText("content") }
            val resolver = pathResolver(tempFiles.map { it.absolutePath })
            val changeCount = MacosApi.INSTANCE.writeFilesToPasteboard(tempFiles.size, resolver)
            assertTrue(changeCount >= 0, "Expected valid changeCount, got $changeCount")
        } finally {
            tempFiles.forEach { it.delete() }
            cleanupClipboard()
        }
    }

    @Test
    fun `writeFilesToPasteboard returns -1 for zero count`() {
        val resolver = FileResolverCallback { _, _, _ -> -1 }
        val changeCount = MacosApi.INSTANCE.writeFilesToPasteboard(0, resolver)
        assertEquals(-1, changeCount, "Expected -1 for zero count")
    }

    @Test
    fun `native pasteboard single file is readable from JVM clipboard`() {
        val tempFile = File.createTempFile("native-pb-read", ".txt")
        try {
            tempFile.writeText("readable content")
            val resolver = pathResolver(listOf(tempFile.absolutePath))
            val changeCount = MacosApi.INSTANCE.writeFilesToPasteboard(1, resolver)
            assertTrue(changeCount >= 0)

            val contents = systemClipboard.getContents(null)
            assertNotNull(contents, "Clipboard contents should not be null")
            assertTrue(
                contents.isDataFlavorSupported(DataFlavor.javaFileListFlavor),
                "Clipboard should support javaFileListFlavor",
            )

            @Suppress("UNCHECKED_CAST")
            val files = contents.getTransferData(DataFlavor.javaFileListFlavor) as List<File>
            assertEquals(1, files.size, "Expected 1 file in clipboard")
            assertEquals(tempFile.absolutePath, files[0].absolutePath)
        } finally {
            tempFile.delete()
            cleanupClipboard()
        }
    }

    @Test
    fun `native pasteboard multiple files are readable from JVM clipboard`() {
        val tempFiles = (1..3).map { File.createTempFile("native-pb-multi-$it", ".txt") }
        try {
            tempFiles.forEach { it.writeText("content") }
            val resolver = pathResolver(tempFiles.map { it.absolutePath })
            val changeCount = MacosApi.INSTANCE.writeFilesToPasteboard(tempFiles.size, resolver)
            assertTrue(changeCount >= 0)

            val contents = systemClipboard.getContents(null)
            assertNotNull(contents)

            @Suppress("UNCHECKED_CAST")
            val files = contents.getTransferData(DataFlavor.javaFileListFlavor) as List<File>
            assertEquals(tempFiles.size, files.size, "Expected ${tempFiles.size} files")
            tempFiles.forEachIndexed { i, expected ->
                assertEquals(expected.absolutePath, files[i].absolutePath)
            }
        } finally {
            tempFiles.forEach { it.delete() }
            cleanupClipboard()
        }
    }

    @Test
    fun `writeFilesToPasteboard sets crosspaste marker`() {
        val tempFile = File.createTempFile("native-pb-marker", ".txt")
        try {
            tempFile.writeText("marker test")
            val resolver = pathResolver(listOf(tempFile.absolutePath))
            val writeChangeCount = MacosApi.INSTANCE.writeFilesToPasteboard(1, resolver)
            assertTrue(writeChangeCount >= 0)

            val types = assertNotNull(MacAppUtils.getPasteboardTypes(writeChangeCount))
            assertTrue(
                ClipboardConflictRules.MACOS_CROSSPASTE_TYPE in types,
                "com.crosspaste marker should be present in pasteboard types",
            )
            assertFalse(
                PasswordManagerHints.isConcealedOnMacos(types),
                "own writes must not look concealed",
            )
            assertNull(
                MacAppUtils.getPasteboardTypes(writeChangeCount - 1),
                "stale changeCount must return null",
            )
        } finally {
            tempFile.delete()
            cleanupClipboard()
        }
    }

    @Test
    fun `data provider is NOT called during write - only on read`() {
        val tempFile = File.createTempFile("native-pb-lazy", ".txt")
        try {
            tempFile.writeText("lazy verification")
            MacosApi.INSTANCE.resetProvideDataCallCount()

            val resolver = pathResolver(listOf(tempFile.absolutePath))
            val changeCount = MacosApi.INSTANCE.writeFilesToPasteboard(1, resolver)
            assertTrue(changeCount >= 0)

            // After write, the data provider should NOT have been called (lazy)
            assertEquals(
                0,
                MacosApi.INSTANCE.getProvideDataCallCount(),
                "provideDataForType should NOT be called during writeFilesToPasteboard (lazy write)",
            )

            // Now read from clipboard — this triggers the NSPasteboardItemDataProvider callback
            val contents = systemClipboard.getContents(null)
            assertNotNull(contents)
            contents.getTransferData(DataFlavor.javaFileListFlavor)

            // After read, the data provider SHOULD have been called
            assertTrue(
                MacosApi.INSTANCE.getProvideDataCallCount() > 0,
                "provideDataForType should be called when clipboard data is read (lazy provision)",
            )
        } finally {
            tempFile.delete()
            cleanupClipboard()
        }
    }

    @Test
    fun `writeFilePathsToPasteboard writes single clean NSPasteboardItem with fileURL on item 0`() {
        val tempDir =
            kotlin.io.path
                .createTempDirectory("native-pb file 测试")
                .toFile()
        val tempFile = File(tempDir, "sample archive (1).zip")
        try {
            tempFile.writeText("zip-bytes")
            val changeCount = MacAppUtils.writeFilePathsToPasteboard(listOf(tempFile.absolutePath))
            assertTrue(changeCount >= 0, "Expected valid changeCount, got $changeCount")

            val types = assertNotNull(MacAppUtils.getPasteboardTypes(changeCount))
            assertTrue(ClipboardConflictRules.MACOS_CROSSPASTE_TYPE in types)
            assertTrue("public.file-url" in types)
            assertFalse("text/uri-list" in types, "Must not declare an empty text/uri-list type")
            assertFalse("public.utf8-plain-text" in types, "Must not invent plain text when omitted")

            val inspectProcess =
                ProcessBuilder(
                    "osascript",
                    "-l",
                    "JavaScript",
                    "-e",
                    """
                    ObjC.import("AppKit");
                    var pb = $.NSPasteboard.generalPasteboard;
                    var items = pb.pasteboardItems;
                    var count = items.count;
                    var firstUrl = count > 0 ? ObjC.unwrap(items.objectAtIndex(0).stringForType($("public.file-url"))) : "";
                    count + "\n" + (firstUrl || "");
                    """.trimIndent(),
                ).start()
            val inspectOutput =
                inspectProcess.inputStream
                    .bufferedReader()
                    .readText()
                    .trim()
            assertEquals(0, inspectProcess.waitFor())
            val lines = inspectOutput.lines()
            assertEquals("1", lines[0], "Expected exactly 1 NSPasteboardItem, got: $inspectOutput")
            assertTrue(
                lines[1].startsWith("file:///") && lines[1].endsWith(".zip"),
                "Expected item[0] to carry public.file-url directly, got: ${lines[1]}",
            )

            val contents = systemClipboard.getContents(null)
            assertNotNull(contents)
            assertTrue(contents.isDataFlavorSupported(DataFlavor.javaFileListFlavor))
            @Suppress("UNCHECKED_CAST")
            val files = contents.getTransferData(DataFlavor.javaFileListFlavor) as List<File>
            assertEquals(1, files.size)
            assertEquals(tempFile.canonicalPath, files[0].canonicalPath)
        } finally {
            tempFile.delete()
            tempDir.delete()
            cleanupClipboard()
        }
    }

    @Test
    fun `writeFilePathsToPasteboard writes multiple files and optional plain text`() {
        val tempFiles =
            listOf(
                File.createTempFile("native-pb-multi-1", ".txt"),
                File.createTempFile("native-pb-multi-2", ".pdf"),
                File.createTempFile("native-pb-multi-3", ".zip"),
            )
        try {
            tempFiles.forEach { it.writeText("content") }
            val expectedText = tempFiles.joinToString("\n") { it.name }
            val changeCount =
                MacAppUtils.writeFilePathsToPasteboard(
                    paths = tempFiles.map { it.absolutePath },
                    plainText = expectedText,
                )
            assertTrue(changeCount >= 0)

            val types = assertNotNull(MacAppUtils.getPasteboardTypes(changeCount))
            assertTrue(ClipboardConflictRules.MACOS_CROSSPASTE_TYPE in types)
            assertTrue("public.file-url" in types)
            assertTrue("public.utf8-plain-text" in types)

            val contents = systemClipboard.getContents(null)
            assertNotNull(contents)
            @Suppress("UNCHECKED_CAST")
            val files = contents.getTransferData(DataFlavor.javaFileListFlavor) as List<File>
            assertEquals(tempFiles.size, files.size)
            tempFiles.forEachIndexed { i, expected ->
                assertEquals(expected.canonicalPath, files[i].canonicalPath)
            }
            assertEquals(expectedText, contents.getTransferData(DataFlavor.stringFlavor))
        } finally {
            tempFiles.forEach { it.delete() }
            cleanupClipboard()
        }
    }

    @Test
    fun `writeFilePathsToPasteboard returns -1 for empty list`() {
        assertEquals(-1, MacAppUtils.writeFilePathsToPasteboard(emptyList()))
    }

    @Test
    fun `concurrent writeFilePathsToPasteboard calls leave a single complete payload on NSPasteboard`() {
        val fileA = File.createTempFile("native-pb-concurrent-a", ".zip")
        val fileB = File.createTempFile("native-pb-concurrent-b", ".pdf")
        try {
            fileA.writeText("a")
            fileB.writeText("b")
            val expectedPaths = setOf(fileA.canonicalPath, fileB.canonicalPath)

            repeat(15) {
                val startGate = java.util.concurrent.CountDownLatch(1)
                val threadError =
                    java.util.concurrent.atomic
                        .AtomicReference<Throwable?>()
                val t1 =
                    kotlin.concurrent.thread(start = true) {
                        runCatching {
                            startGate.await()
                            assertTrue(MacAppUtils.writeFilePathsToPasteboard(listOf(fileA.absolutePath)) >= 0)
                        }.onFailure { threadError.compareAndSet(null, it) }
                    }
                val t2 =
                    kotlin.concurrent.thread(start = true) {
                        runCatching {
                            startGate.await()
                            assertTrue(MacAppUtils.writeFilePathsToPasteboard(listOf(fileB.absolutePath)) >= 0)
                        }.onFailure { threadError.compareAndSet(null, it) }
                    }
                startGate.countDown()
                t1.join(5_000)
                t2.join(5_000)
                threadError.get()?.let { throw it }

                val contents = systemClipboard.getContents(null)
                assertNotNull(contents)
                @Suppress("UNCHECKED_CAST")
                val files = contents.getTransferData(DataFlavor.javaFileListFlavor) as List<File>
                assertEquals(
                    1,
                    files.size,
                    "Concurrent writes must not merge files from two pastes; got ${files.map { it.name }}",
                )
                assertTrue(
                    files[0].canonicalPath in expectedPaths,
                    "Expected one of $expectedPaths, got ${files[0].canonicalPath}",
                )
            }
        } finally {
            fileA.delete()
            fileB.delete()
            cleanupClipboard()
        }
    }

    @Test
    fun `getPasteboardTypes detects concealed types`() {
        try {
            val process =
                ProcessBuilder(
                    "osascript",
                    "-l",
                    "JavaScript",
                    "-e",
                    """
                    ObjC.import("AppKit");
                    var pb = $.NSPasteboard.generalPasteboard;
                    pb.clearContents;
                    pb.setStringForType($("secret-pass"), $("public.utf8-plain-text"));
                    pb.setStringForType($(""), $("org.nspasteboard.ConcealedType"));
                    """.trimIndent(),
                ).start()
            val exitCode = process.waitFor()
            assertEquals(0, exitCode, "osascript should set concealed type on pasteboard")

            val count = MacAppUtils.getPasteboardChangeCount()
            assertTrue(count > 0, "change count should be greater than 0")
            val types = assertNotNull(MacAppUtils.getPasteboardTypes(count))
            assertFalse(ClipboardConflictRules.MACOS_CROSSPASTE_TYPE in types)
            assertTrue(PasswordManagerHints.isConcealedOnMacos(types), "concealed type should be detected")
        } finally {
            cleanupClipboard()
        }
    }

    @Test
    fun `getPasteboardTypes detects transient types`() {
        try {
            val process =
                ProcessBuilder(
                    "osascript",
                    "-l",
                    "JavaScript",
                    "-e",
                    """
                    ObjC.import("AppKit");
                    var pb = $.NSPasteboard.generalPasteboard;
                    pb.clearContents;
                    pb.setStringForType($("transient-pass"), $("public.utf8-plain-text"));
                    pb.setStringForType($(""), $("org.nspasteboard.TransientType"));
                    """.trimIndent(),
                ).start()
            val exitCode = process.waitFor()
            assertEquals(0, exitCode, "osascript should set transient type on pasteboard")

            val count = MacAppUtils.getPasteboardChangeCount()
            assertTrue(count > 0, "change count should be greater than 0")
            val types = assertNotNull(MacAppUtils.getPasteboardTypes(count))
            assertFalse(ClipboardConflictRules.MACOS_CROSSPASTE_TYPE in types)
            assertTrue(PasswordManagerHints.isConcealedOnMacos(types), "transient type should be detected")
        } finally {
            cleanupClipboard()
        }
    }

    @Test
    fun `getPasteboardTypes exposes Xcode device pasteboard sync marker`() {
        try {
            val process =
                ProcessBuilder(
                    "osascript",
                    "-l",
                    "JavaScript",
                    "-e",
                    """
                    ObjC.import("AppKit");
                    var pb = $.NSPasteboard.generalPasteboard;
                    pb.clearContents;
                    pb.setStringForType($("synced-text"), $("public.utf8-plain-text"));
                    pb.setStringForType($(""), $("com.apple.coredevice.dtpasteboardd.sync"));
                    """.trimIndent(),
                ).start()
            val exitCode = process.waitFor()
            assertEquals(0, exitCode, "osascript should set device sync type on pasteboard")

            val count = MacAppUtils.getPasteboardChangeCount()
            val types = assertNotNull(MacAppUtils.getPasteboardTypes(count))
            assertNotNull(ClipboardConflictRules.APPLE_XCODE_SYNC.match(ClipboardMetadata(types = types)))
            assertNull(ClipboardConflictRules.APPLE_UNIVERSAL_CLIPBOARD.match(ClipboardMetadata(types = types)))
            assertFalse(PasswordManagerHints.isConcealedOnMacos(types))
        } finally {
            cleanupClipboard()
        }
    }

    @Test
    fun `getPasteboardTypes exposes Universal Clipboard marker`() {
        try {
            val process =
                ProcessBuilder(
                    "osascript",
                    "-l",
                    "JavaScript",
                    "-e",
                    """
                    ObjC.import("AppKit");
                    var pb = $.NSPasteboard.generalPasteboard;
                    pb.clearContents;
                    pb.setStringForType($("synced-text"), $("public.utf8-plain-text"));
                    pb.setStringForType($(""), $("com.apple.is-remote-clipboard"));
                    """.trimIndent(),
                ).start()
            val exitCode = process.waitFor()
            assertEquals(0, exitCode, "osascript should set Universal Clipboard type on pasteboard")

            val count = MacAppUtils.getPasteboardChangeCount()
            val types = assertNotNull(MacAppUtils.getPasteboardTypes(count))
            assertNotNull(ClipboardConflictRules.APPLE_UNIVERSAL_CLIPBOARD.match(ClipboardMetadata(types = types)))
            assertFalse(PasswordManagerHints.isConcealedOnMacos(types))
        } finally {
            cleanupClipboard()
        }
    }

    @Test
    fun `getPasteboardTypes exposes RustDesk owner marker`() {
        try {
            val process =
                ProcessBuilder(
                    "osascript",
                    "-l",
                    "JavaScript",
                    "-e",
                    """
                    ObjC.import("AppKit");
                    var pb = $.NSPasteboard.generalPasteboard;
                    pb.clearContents;
                    pb.setStringForType($("remote-text"), $("public.utf8-plain-text"));
                    pb.setStringForType($("client"), $("dyn.com.rustdesk.owner"));
                    """.trimIndent(),
                ).start()
            val exitCode = process.waitFor()
            assertEquals(0, exitCode, "osascript should set RustDesk owner marker on pasteboard")

            val count = MacAppUtils.getPasteboardChangeCount()
            val types = assertNotNull(MacAppUtils.getPasteboardTypes(count))
            val action = ClipboardConflictRules.RUSTDESK.match(ClipboardMetadata(types = types))
            assertEquals(
                ClipboardConflictAction.Capture(
                    sourceOverride = ClipboardConflictRules.RUSTDESK_SOURCE,
                    syncPolicy = ClipboardSyncPolicy.LocalOnly,
                ),
                action,
            )
            assertFalse(PasswordManagerHints.isConcealedOnMacos(types))
        } finally {
            cleanupClipboard()
        }
    }

    @Test
    fun `getPasteboardSourceAppInfo resolves org nspasteboard source when changeCount matches`() {
        try {
            val process =
                ProcessBuilder(
                    "osascript",
                    "-l",
                    "JavaScript",
                    "-e",
                    """
                    ObjC.import("AppKit");
                    var pb = $.NSPasteboard.generalPasteboard;
                    pb.clearContents;
                    pb.setStringForType($("from-calculator"), $("public.utf8-plain-text"));
                    pb.setStringForType($("com.apple.calculator"), $("org.nspasteboard.source"));
                    """.trimIndent(),
                ).start()
            val exitCode = process.waitFor()
            assertEquals(0, exitCode, "osascript should set org.nspasteboard.source on pasteboard")

            val changeCount = MacAppUtils.getPasteboardChangeCount()
            assertEquals(
                "com.apple.calculator\nCalculator",
                MacAppUtils.getPasteboardSourceAppInfo(changeCount),
            )
            assertNull(
                MacAppUtils.getPasteboardSourceAppInfo(changeCount - 1),
                "stale changeCount must return null",
            )
        } finally {
            cleanupClipboard()
        }
    }

    @Test
    fun `getPasteboardSourceAppInfo returns null when org nspasteboard source is absent`() {
        try {
            systemClipboard.setContents(StringSelection("plain-text"), null)
            val changeCount = MacAppUtils.getPasteboardChangeCount()
            assertNull(MacAppUtils.getPasteboardSourceAppInfo(changeCount))
        } finally {
            cleanupClipboard()
        }
    }

    @Test
    fun `getPasteboardData preserves full physical resolution for 144 DPI HiDPI PNG on NSPasteboard`() {
        val tempPng = File.createTempFile("native-pb-hidpi-", ".png")
        try {
            val source = BufferedImage(400, 200, BufferedImage.TYPE_INT_ARGB)
            assertTrue(ImageIO.write(source, "png", tempPng))
            assertEquals(
                0,
                ProcessBuilder("sips", "-s", "dpiWidth", "144", "-s", "dpiHeight", "144", tempPng.absolutePath)
                    .start()
                    .waitFor(),
                "sips should tag PNG as 144 DPI",
            )
            val expectedBytes = tempPng.readBytes()

            val writeProcess =
                ProcessBuilder(
                    "osascript",
                    "-l",
                    "JavaScript",
                    "-e",
                    """
                    ObjC.import("AppKit");
                    var data = $.NSData.dataWithContentsOfFile(${jsQuoted(tempPng.absolutePath)});
                    var pb = $.NSPasteboard.generalPasteboard;
                    pb.clearContents;
                    pb.setDataForType(data, $("public.png"));
                    """.trimIndent(),
                ).start()
            assertEquals(0, writeProcess.waitFor(), "osascript should write 144 DPI PNG to NSPasteboard")

            val changeCount = MacAppUtils.getPasteboardChangeCount()
            val types = assertNotNull(MacAppUtils.getPasteboardTypes(changeCount))
            assertTrue("public.png" in types)

            // Confirm stale changeCount returns null and matching changeCount returns exact bytes
            assertNull(MacAppUtils.getPasteboardData(changeCount - 1, "public.png"))
            val rawBytes = assertNotNull(MacAppUtils.getPasteboardData(changeCount, "public.png"))
            assertContentEquals(expectedBytes, rawBytes)

            val awtContents = assertNotNull(systemClipboard.getContents(null))
            val awtImage = awtContents.getTransferData(DataFlavor.imageFlavor) as Image
            assertEquals(200, awtImage.getWidth(null), "AWT CImage downscales 144 DPI PNG to logical width")
            assertEquals(100, awtImage.getHeight(null), "AWT CImage downscales 144 DPI PNG to logical height")

            val wrapped =
                MacosPasteboardService.wrapWithNativeImage(awtContents, types) { typeName ->
                    MacAppUtils.getPasteboardData(changeCount, typeName)
                }
            val nativeFlavor = wrapped.transferDataFlavors.first { it.isRepresentationClassInputStream }
            val awtFlavor = wrapped.transferDataFlavors.first { it == DataFlavor.imageFlavor }
            assertEquals(DesktopImageTypePlugin.X_JAVA_IMAGE, nativeFlavor.humanPresentableName)
            assertEquals(awtFlavor.humanPresentableName, nativeFlavor.humanPresentableName)
            val decoded = ImageIO.read(wrapped.getTransferData(nativeFlavor) as InputStream)
            assertEquals(400, decoded.width)
            assertEquals(200, decoded.height)
        } finally {
            tempPng.delete()
            cleanupClipboard()
        }
    }

    @Test
    fun `getPasteboardData preserves full physical resolution for 144 DPI HiDPI TIFF on NSPasteboard`() {
        val tempPng = File.createTempFile("native-pb-hidpi-tiff-", ".png")
        try {
            val source = BufferedImage(400, 200, BufferedImage.TYPE_INT_ARGB)
            assertTrue(ImageIO.write(source, "png", tempPng))
            assertEquals(
                0,
                ProcessBuilder("sips", "-s", "dpiWidth", "144", "-s", "dpiHeight", "144", tempPng.absolutePath)
                    .start()
                    .waitFor(),
                "sips should tag PNG as 144 DPI",
            )

            val writeProcess =
                ProcessBuilder(
                    "osascript",
                    "-l",
                    "JavaScript",
                    "-e",
                    """
                    ObjC.import("AppKit");
                    var data = $.NSData.dataWithContentsOfFile(${jsQuoted(tempPng.absolutePath)});
                    var rep = $.NSBitmapImageRep.imageRepWithData(data);
                    var tiff = rep.TIFFRepresentation;
                    var pb = $.NSPasteboard.generalPasteboard;
                    pb.clearContents;
                    pb.setDataForType(tiff, $("public.tiff"));
                    """.trimIndent(),
                ).start()
            assertEquals(0, writeProcess.waitFor(), "osascript should write 144 DPI TIFF to NSPasteboard")

            val changeCount = MacAppUtils.getPasteboardChangeCount()
            val types = assertNotNull(MacAppUtils.getPasteboardTypes(changeCount))
            assertTrue("public.tiff" in types)
            assertFalse("public.png" in types)

            val awtContents = assertNotNull(systemClipboard.getContents(null))
            val wrapped =
                MacosPasteboardService.wrapWithNativeImage(awtContents, types) { typeName ->
                    MacAppUtils.getPasteboardData(changeCount, typeName)
                }
            val nativeFlavor = wrapped.transferDataFlavors.first { it.isRepresentationClassInputStream }
            val awtFlavor = wrapped.transferDataFlavors.first { it == DataFlavor.imageFlavor }
            assertEquals(DesktopImageTypePlugin.X_JAVA_IMAGE, nativeFlavor.humanPresentableName)
            assertEquals(awtFlavor.humanPresentableName, nativeFlavor.humanPresentableName)
            val decoded = ImageIO.read(wrapped.getTransferData(nativeFlavor) as InputStream)
            assertEquals(400, decoded.width)
            assertEquals(200, decoded.height)
        } finally {
            tempPng.delete()
            cleanupClipboard()
        }
    }

    @Test
    fun `native capture preserves Display P3 colors and full 144 DPI resolution for PNG and TIFF`() {
        val tempPng = File.createTempFile("native-pb-p3-", ".png")
        val tempTiff = File.createTempFile("native-pb-p3-", ".tiff")
        val savedPngOut = File.createTempFile("native-pb-p3-saved-png-", ".png")
        val savedTiffOut = File.createTempFile("native-pb-p3-saved-tiff-", ".png")
        try {
            val genProcess =
                ProcessBuilder(
                    "swift",
                    "-e",
                    """
                    import CoreGraphics
                    import Foundation
                    import ImageIO

                    let width = 80, height = 40
                    let cs = CGColorSpace(name: CGColorSpace.displayP3)!
                    let ctx = CGContext(
                        data: nil, width: width, height: height,
                        bitsPerComponent: 8, bytesPerRow: width * 4,
                        space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                    )!
                    ctx.setFillColor(red: 210.0/255.0, green: 89.0/255.0, blue: 60.0/255.0, alpha: 1.0)
                    ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
                    let img = ctx.makeImage()!
                    let props: [CFString: Any] = [kCGImagePropertyDPIWidth: 144, kCGImagePropertyDPIHeight: 144]

                    func save(_ uti: CFString, _ path: String) {
                        let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL, uti, 1, nil)!
                        CGImageDestinationAddImage(dest, img, props as CFDictionary)
                        CGImageDestinationFinalize(dest)
                    }
                    save("public.png" as CFString, ${jsQuoted(tempPng.absolutePath)})
                    save("public.tiff" as CFString, ${jsQuoted(tempTiff.absolutePath)})
                    """.trimIndent(),
                ).start()
            assertEquals(0, genProcess.waitFor(), "swift should generate 144 DPI Display P3 PNG and TIFF")

            for ((file, pbType, outFile) in listOf(
                Triple(tempPng, "public.png", savedPngOut),
                Triple(tempTiff, "public.tiff", savedTiffOut),
            )) {
                val writeProcess =
                    ProcessBuilder(
                        "osascript",
                        "-l",
                        "JavaScript",
                        "-e",
                        """
                        ObjC.import("AppKit");
                        var data = $.NSData.dataWithContentsOfFile(${jsQuoted(file.absolutePath)});
                        var pb = $.NSPasteboard.generalPasteboard;
                        pb.clearContents;
                        pb.setDataForType(data, $(${jsQuoted(pbType)}));
                        """.trimIndent(),
                    ).start()
                assertEquals(0, writeProcess.waitFor(), "osascript should write $pbType to NSPasteboard")

                val changeCount = MacAppUtils.getPasteboardChangeCount()
                val types = assertNotNull(MacAppUtils.getPasteboardTypes(changeCount))
                val awtContents = assertNotNull(systemClipboard.getContents(null))

                // Capture AWT reference sRGB color (downscaled to 40x20, color-converted by CoreGraphics)
                val awtImage = awtContents.getTransferData(DataFlavor.imageFlavor) as Image
                assertEquals(40, awtImage.getWidth(null))
                assertEquals(20, awtImage.getHeight(null))
                val awtSrgb = BufferedImage(40, 20, BufferedImage.TYPE_INT_ARGB)
                val g = awtSrgb.createGraphics()
                g.drawImage(awtImage, 0, 0, null)
                g.dispose()
                val awtColor = Color(awtSrgb.getRGB(10, 10))

                // Run the real DesktopImageHandler readImage + writeImage pipeline on the native bytes
                val wrapped =
                    MacosPasteboardService.wrapWithNativeImage(awtContents, types) { typeName ->
                        MacAppUtils.getPasteboardData(changeCount, typeName)
                    }
                val nativeFlavor = wrapped.transferDataFlavors.first { it.isRepresentationClassInputStream }
                val stream = wrapped.getTransferData(nativeFlavor) as InputStream
                val decoded =
                    runBlocking {
                        assertNotNull(DesktopImageHandler.readImage(stream.asSource().buffered()))
                    }
                assertTrue(runBlocking { DesktopImageHandler.writeImage(decoded, "png", outFile.toOkioPath()) })

                val saved = ImageIO.read(outFile)
                assertEquals(80, saved.width, "$pbType must preserve full 144 DPI pixel width")
                assertEquals(40, saved.height, "$pbType must preserve full 144 DPI pixel height")
                val savedColor = Color(saved.getRGB(10, 10))
                assertTrue(
                    abs(awtColor.red - savedColor.red) <= 2 &&
                        abs(awtColor.green - savedColor.green) <= 2 &&
                        abs(awtColor.blue - savedColor.blue) <= 2,
                    "$pbType color mismatch: AWT sRGB=$awtColor vs saved=$savedColor",
                )
            }
        } finally {
            tempPng.delete()
            tempTiff.delete()
            savedPngOut.delete()
            savedTiffOut.delete()
            cleanupClipboard()
        }
    }

    private fun jsQuoted(value: String): String = "\"" + value.replace("\\", "\\\\").replace("\"", "\\\"") + "\""
}
