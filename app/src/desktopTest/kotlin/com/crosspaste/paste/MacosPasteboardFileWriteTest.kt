package com.crosspaste.paste

import com.crosspaste.paste.MacosPasteboardService.Companion.extractNativeFileWriteRequest
import com.crosspaste.paste.MacosPasteboardService.Companion.writeSerialized
import io.github.oshai.kotlinlogging.KotlinLogging
import java.awt.datatransfer.DataFlavor
import java.awt.image.BufferedImage
import java.io.ByteArrayInputStream
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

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

    @Test
    fun `writeSerialized serializes overlapping native file writes so clipboard keeps only one complete payload`() {
        val logger = KotlinLogging.logger {}
        val lock = Any()
        val firstEntered = CountDownLatch(1)
        val allowFirstToFinish = CountDownLatch(1)
        val activeWriters = AtomicInteger(0)
        val maxConcurrentWriters = AtomicInteger(0)
        // Models NSPasteboard.clearContents() + writeObjects(items) where interleaved clears append items.
        val pasteboardItems = CopyOnWriteArrayList<String>()

        val firstTransferable =
            DesktopWriteTransferable(
                linkedMapOf(DataFlavor.javaFileListFlavor to listOf(File("/tmp/remote-sync.pdf"))),
            )
        val secondTransferable =
            DesktopWriteTransferable(
                linkedMapOf(DataFlavor.javaFileListFlavor to listOf(File("/tmp/local-history.zip"))),
            )

        val threadError = AtomicReference<Throwable?>()
        val t1 =
            thread(start = true) {
                runCatching {
                    writeSerialized(
                        lock = lock,
                        transferable = firstTransferable,
                        logger = logger,
                        writeNativeFiles = { paths, _ ->
                            val concurrent = activeWriters.incrementAndGet()
                            maxConcurrentWriters.accumulateAndGet(concurrent, ::maxOf)
                            try {
                                pasteboardItems.clear()
                                firstEntered.countDown()
                                assertTrue(allowFirstToFinish.await(5, TimeUnit.SECONDS))
                                pasteboardItems.addAll(paths)
                                1
                            } finally {
                                activeWriters.decrementAndGet()
                            }
                        },
                        writeAwt = { error("AWT fallback should not be called") },
                    )
                }.onFailure { threadError.compareAndSet(null, it) }
            }

        assertTrue(firstEntered.await(5, TimeUnit.SECONDS))

        val t2Started = CountDownLatch(1)
        val t2 =
            thread(start = true) {
                runCatching {
                    t2Started.countDown()
                    writeSerialized(
                        lock = lock,
                        transferable = secondTransferable,
                        logger = logger,
                        writeNativeFiles = { paths, _ ->
                            val concurrent = activeWriters.incrementAndGet()
                            maxConcurrentWriters.accumulateAndGet(concurrent, ::maxOf)
                            try {
                                pasteboardItems.clear()
                                pasteboardItems.addAll(paths)
                                2
                            } finally {
                                activeWriters.decrementAndGet()
                            }
                        },
                        writeAwt = { error("AWT fallback should not be called") },
                    )
                }.onFailure { threadError.compareAndSet(null, it) }
            }

        assertTrue(t2Started.await(5, TimeUnit.SECONDS))
        Thread.sleep(50)
        allowFirstToFinish.countDown()

        t1.join(5_000)
        t2.join(5_000)
        threadError.get()?.let { throw it }

        assertEquals(1, maxConcurrentWriters.get(), "Concurrent clipboard writes must not overlap")
        assertEquals(
            listOf(File("/tmp/local-history.zip").absolutePath),
            pasteboardItems.toList(),
            "Clipboard must contain only a single complete payload",
        )
    }

    @Test
    fun `writeSerialized serializes native and AWT writes and falls back on native failure`() {
        val logger = KotlinLogging.logger {}
        val lock = Any()
        val firstEntered = CountDownLatch(1)
        val allowFirstToFinish = CountDownLatch(1)
        val activeWriters = AtomicInteger(0)
        val maxConcurrentWriters = AtomicInteger(0)
        val awtCalls = AtomicInteger(0)
        val threadError = AtomicReference<Throwable?>()

        val fileTransferable =
            DesktopWriteTransferable(
                linkedMapOf(DataFlavor.javaFileListFlavor to listOf(File("/tmp/a.txt"))),
            )
        val textTransferable =
            DesktopWriteTransferable(
                linkedMapOf(DataFlavor.stringFlavor to "plain text"),
            )

        val t1 =
            thread(start = true) {
                runCatching {
                    writeSerialized(
                        lock = lock,
                        transferable = fileTransferable,
                        logger = logger,
                        writeNativeFiles = { _, _ ->
                            val concurrent = activeWriters.incrementAndGet()
                            maxConcurrentWriters.accumulateAndGet(concurrent, ::maxOf)
                            try {
                                firstEntered.countDown()
                                assertTrue(allowFirstToFinish.await(5, TimeUnit.SECONDS))
                                -1 // Force fallback to AWT while holding the same lock
                            } finally {
                                activeWriters.decrementAndGet()
                            }
                        },
                        writeAwt = {
                            val concurrent = activeWriters.incrementAndGet()
                            maxConcurrentWriters.accumulateAndGet(concurrent, ::maxOf)
                            try {
                                awtCalls.incrementAndGet()
                            } finally {
                                activeWriters.decrementAndGet()
                            }
                        },
                    )
                }.onFailure { threadError.compareAndSet(null, it) }
            }

        assertTrue(firstEntered.await(5, TimeUnit.SECONDS))

        val t2 =
            thread(start = true) {
                runCatching {
                    writeSerialized(
                        lock = lock,
                        transferable = textTransferable,
                        logger = logger,
                        writeNativeFiles = { _, _ -> error("Text transferable must not use native file path") },
                        writeAwt = {
                            val concurrent = activeWriters.incrementAndGet()
                            maxConcurrentWriters.accumulateAndGet(concurrent, ::maxOf)
                            try {
                                awtCalls.incrementAndGet()
                            } finally {
                                activeWriters.decrementAndGet()
                            }
                        },
                    )
                }.onFailure { threadError.compareAndSet(null, it) }
            }

        Thread.sleep(50)
        allowFirstToFinish.countDown()

        t1.join(5_000)
        t2.join(5_000)
        threadError.get()?.let { throw it }

        assertEquals(1, maxConcurrentWriters.get(), "Native write, AWT fallback, and AWT write must not overlap")
        assertEquals(2, awtCalls.get(), "Expected both fallback AWT call and text AWT call")
    }
}
