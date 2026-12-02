package com.crosspaste.paste

import com.crosspaste.paste.MacosPasteboardService.Companion.extractNativeFileWriteRequest
import java.awt.datatransfer.DataFlavor
import java.awt.image.BufferedImage
import java.io.ByteArrayInputStream
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull

class MacosPasteboardFileWriteTest {

    @Test
    fun `extracts native file write request for primary-category file transferable`() {
        val file = File("/tmp/archive.zip")
        val transferable =
            DesktopWriteTransferable(
                linkedMapOf(
                    DataFlavor.javaFileListFlavor to listOf(file),
                    LocalOnlyFlavor to true,
                ),
            )

        val request = assertNotNull(extractNativeFileWriteRequest(transferable))
        assertEquals(listOf(file.absolutePath), request.paths)
        assertNull(request.plainText)
    }

    @Test
    fun `extracts native file write request with plain text for ALL-scope file transferable`() {
        val file = File("/tmp/report.pdf")
        val transferable =
            DesktopWriteTransferable(
                linkedMapOf(
                    DataFlavor.javaFileListFlavor to listOf(file),
                    PasteDataFlavors.URI_LIST_FLAVOR to ByteArrayInputStream(file.absolutePath.encodeToByteArray()),
                    DataFlavor.stringFlavor to file.name,
                    PasteDataFlavors.URL_FLAVOR to file.toURI().toURL(),
                    LocalOnlyFlavor to true,
                ),
            )

        val request = assertNotNull(extractNativeFileWriteRequest(transferable))
        assertEquals(listOf(file.absolutePath), request.paths)
        assertEquals("report.pdf", request.plainText)
    }

    @Test
    fun `extracts multiple file paths in order`() {
        val files = listOf(File("/tmp/a.txt"), File("/tmp/b.pdf"), File("/tmp/c.zip"))
        val transferable =
            DesktopWriteTransferable(
                linkedMapOf(
                    DataFlavor.javaFileListFlavor to files,
                ),
            )

        val request = assertNotNull(extractNativeFileWriteRequest(transferable))
        assertEquals(files.map { it.absolutePath }, request.paths)
        assertNull(request.plainText)
    }

    @Test
    fun `returns null when image flavor is also present`() {
        val file = File("/tmp/photo.png")
        val transferable =
            DesktopWriteTransferable(
                linkedMapOf(
                    DataFlavor.imageFlavor to BufferedImage(1, 1, BufferedImage.TYPE_INT_ARGB),
                    DataFlavor.javaFileListFlavor to listOf(file),
                    LocalOnlyFlavor to true,
                ),
            )

        assertNull(extractNativeFileWriteRequest(transferable))
    }

    @Test
    fun `returns null when html flavor is also present`() {
        val file = File("/tmp/doc.txt")
        val transferable =
            DesktopWriteTransferable(
                linkedMapOf(
                    DataFlavor.allHtmlFlavor to "<p>doc</p>",
                    DataFlavor.javaFileListFlavor to listOf(file),
                ),
            )

        assertNull(extractNativeFileWriteRequest(transferable))
    }

    @Test
    fun `returns null when non-file URL flavor is present`() {
        val file = File("/tmp/doc.txt")
        val transferable =
            DesktopWriteTransferable(
                linkedMapOf(
                    DataFlavor.javaFileListFlavor to listOf(file),
                    PasteDataFlavors.URL_FLAVOR to java.net.URI("https://example.com").toURL(),
                    DataFlavor.stringFlavor to "https://example.com",
                ),
            )

        assertNull(extractNativeFileWriteRequest(transferable))
    }

    @Test
    fun `returns null for empty file list or non-file transferable`() {
        val emptyFiles =
            DesktopWriteTransferable(
                linkedMapOf(
                    DataFlavor.javaFileListFlavor to emptyList<File>(),
                ),
            )
        val textOnly =
            DesktopWriteTransferable(
                linkedMapOf(
                    DataFlavor.stringFlavor to "hello",
                ),
            )

        assertNull(extractNativeFileWriteRequest(emptyFiles))
        assertNull(extractNativeFileWriteRequest(textOnly))
    }
}
