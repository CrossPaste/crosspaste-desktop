package com.crosspaste.image

import androidx.compose.ui.unit.IntSize
import com.crosspaste.utils.getFileUtils
import com.crosspaste.utils.noOptionParent
import com.drew.imaging.ImageMetadataReader
import com.drew.metadata.Directory
import com.drew.metadata.Metadata
import com.drew.metadata.bmp.BmpHeaderDirectory
import com.drew.metadata.exif.ExifIFD0Directory
import com.drew.metadata.gif.GifHeaderDirectory
import com.drew.metadata.heif.HeifDirectory
import com.drew.metadata.jpeg.JpegDirectory
import com.drew.metadata.photoshop.PsdHeaderDirectory
import com.drew.metadata.png.PngDirectory
import com.drew.metadata.webp.WebpDirectory
import io.ktor.utils.io.ByteReadChannel
import io.ktor.utils.io.jvm.javaio.toInputStream
import kotlinx.io.Source
import kotlinx.io.asInputStream
import okio.Path
import org.w3c.dom.Node
import java.awt.Transparency
import java.awt.color.ColorSpace
import java.awt.color.ICC_ColorSpace
import java.awt.color.ICC_Profile
import java.awt.geom.AffineTransform
import java.awt.image.BufferedImage
import java.awt.image.ColorConvertOp
import java.awt.image.ComponentColorModel
import java.awt.image.DataBuffer
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.util.zip.Inflater
import javax.imageio.ImageIO
import javax.imageio.metadata.IIOMetadata
import javax.imageio.metadata.IIOMetadataNode

private typealias SizeExtractor = (Metadata) -> IntSize?

object DesktopImageHandler : ImageHandler<BufferedImage> {

    private val fileUtils = getFileUtils()

    private val specialFormatWriteMap: Map<String, ImageWriter<BufferedImage>> =
        mapOf(
            "webp" to WebpImageWriter(),
        )

    private val extractors =
        listOf<SizeExtractor>(
            // JPEG
            { m -> m.dir<JpegDirectory> { IntSize(it.imageWidth, it.imageHeight) } },
            // PNG
            { m ->
                m.dir<PngDirectory> {
                    IntSize(
                        it.getInt(PngDirectory.TAG_IMAGE_WIDTH),
                        it.getInt(PngDirectory.TAG_IMAGE_HEIGHT),
                    )
                }
            },
            // WebP
            { m ->
                m.dir<WebpDirectory> {
                    IntSize(
                        it.getInt(WebpDirectory.TAG_IMAGE_WIDTH),
                        it.getInt(WebpDirectory.TAG_IMAGE_HEIGHT),
                    )
                }
            },
            // GIF
            { m ->
                m.dir<GifHeaderDirectory> {
                    IntSize(
                        it.getInt(GifHeaderDirectory.TAG_IMAGE_WIDTH),
                        it.getInt(GifHeaderDirectory.TAG_IMAGE_HEIGHT),
                    )
                }
            },
            // BMP
            { m ->
                m.dir<BmpHeaderDirectory> {
                    IntSize(
                        it.getInt(BmpHeaderDirectory.TAG_IMAGE_WIDTH),
                        it.getInt(BmpHeaderDirectory.TAG_IMAGE_HEIGHT),
                    )
                }
            },
            // HEIC / AVIF
            { m ->
                m.dir<HeifDirectory> {
                    IntSize(
                        it.getInt(HeifDirectory.TAG_IMAGE_WIDTH),
                        it.getInt(HeifDirectory.TAG_IMAGE_HEIGHT),
                    )
                }
            },
            // PSD
            { m ->
                m.dir<PsdHeaderDirectory> {
                    IntSize(
                        it.getInt(PsdHeaderDirectory.TAG_IMAGE_WIDTH),
                        it.getInt(PsdHeaderDirectory.TAG_IMAGE_HEIGHT),
                    )
                }
            },
        )

    override suspend fun writeImage(
        image: BufferedImage,
        formatName: String,
        imagePath: Path,
    ): Boolean =
        specialFormatWriteMap[formatName]?.writeImage(image, formatName, imagePath) ?: run {
            fileUtils.createDir(imagePath.noOptionParent)
            if (!ImageIO.write(image, formatName, imagePath.toFile())) {
                val convertedImage =
                    BufferedImage(image.width, image.height, BufferedImage.TYPE_INT_RGB)

                val g2d = convertedImage.createGraphics()
                g2d.drawImage(image, 0, 0, null)
                g2d.dispose()

                ImageIO.write(convertedImage, formatName, imagePath.toFile())
            } else {
                true
            }
        }

    override suspend fun readImage(imagePath: Path): BufferedImage? =
        runCatching {
            decodeNormalizedImage(imagePath.toFile().readBytes())
        }.getOrNull()

    override suspend fun readImage(source: Source): BufferedImage? =
        runCatching {
            decodeNormalizedImage(source.asInputStream().readBytes())
        }.getOrNull()

    override suspend fun readImage(byteReadChannel: ByteReadChannel): BufferedImage? =
        runCatching {
            decodeNormalizedImage(byteReadChannel.toInputStream().readBytes())
        }.getOrNull()

    private const val PNG_METADATA_FORMAT = "javax_imageio_png_1.0"
    private const val MAX_ICC_PROFILE_BYTES = 8 * 1024 * 1024

    /**
     * Decodes [bytes] via ImageIO while preserving visual fidelity across formats
     * whose metadata (embedded ICC profiles such as Display P3, and EXIF orientation)
     * would otherwise be lost when re-encoding via [writeImage].
     */
    internal fun decodeNormalizedImage(bytes: ByteArray): BufferedImage? {
        if (bytes.isEmpty()) return null
        val (decoded, embeddedPngIcc) = readWithOptionalPngIcc(bytes) ?: return null
        val srgb = convertToSrgb(decoded, embeddedPngIcc)
        val orientation = readExifOrientation(bytes)
        return applyExifOrientation(srgb, orientation)
    }

    private fun readWithOptionalPngIcc(bytes: ByteArray): Pair<BufferedImage, ColorSpace?>? {
        ImageIO.createImageInputStream(ByteArrayInputStream(bytes))?.use { iis ->
            val readers = ImageIO.getImageReaders(iis)
            if (!readers.hasNext()) return null
            val reader = readers.next()
            return try {
                reader.setInput(iis, true, false)
                val image = reader.read(0) ?: return null
                // JDK's PNGImageReader ignores the PNG iCCP chunk and tags the
                // resulting BufferedImage with a default color space (CS_sRGB or CS_GRAY),
                // so recover the embedded ICC profile from PNG metadata when present.
                val embeddedPngIcc =
                    if (image.colorModel.colorSpace.isDefaultUntaggedColorSpace()) {
                        runCatching {
                            extractPngIccProfile(reader.getImageMetadata(0))?.let { iccBytes ->
                                ICC_ColorSpace(ICC_Profile.getInstance(iccBytes))
                            }
                        }.getOrNull()
                    } else {
                        null
                    }
                image to embeddedPngIcc
            } finally {
                reader.dispose()
            }
        }
        return null
    }

    private fun extractPngIccProfile(metadata: IIOMetadata?): ByteArray? {
        if (metadata == null || PNG_METADATA_FORMAT !in metadata.metadataFormatNames) return null
        val root = metadata.getAsTree(PNG_METADATA_FORMAT)
        val iccpNode = findMetadataNode(root, "iCCP") ?: return null
        val compressed = iccpNode.userObject as? ByteArray ?: return null
        return inflateBounded(compressed, MAX_ICC_PROFILE_BYTES)
    }

    private fun findMetadataNode(
        node: Node,
        targetName: String,
    ): IIOMetadataNode? {
        if (node.nodeName == targetName && node is IIOMetadataNode) {
            return node
        }
        val children = node.childNodes
        for (i in 0 until children.length) {
            findMetadataNode(children.item(i), targetName)?.let { return it }
        }
        return null
    }

    private fun inflateBounded(
        compressed: ByteArray,
        maxBytes: Int,
    ): ByteArray? {
        val inflater = Inflater()
        return try {
            inflater.setInput(compressed)
            val out = ByteArrayOutputStream()
            val buffer = ByteArray(4096)
            while (!inflater.finished()) {
                val count = inflater.inflate(buffer)
                if (count == 0) {
                    if (inflater.needsInput() || inflater.needsDictionary()) break
                } else {
                    if (out.size() + count > maxBytes) return null
                    out.write(buffer, 0, count)
                }
            }
            out.toByteArray().takeIf { it.isNotEmpty() }
        } finally {
            inflater.end()
        }
    }

    private fun ColorSpace.isDefaultUntaggedColorSpace(): Boolean =
        isCS_sRGB || this == ColorSpace.getInstance(ColorSpace.CS_GRAY)

    private fun convertToSrgb(
        image: BufferedImage,
        explicitSourceCs: ColorSpace?,
    ): BufferedImage {
        if (explicitSourceCs == null && image.colorModel.colorSpace.isDefaultUntaggedColorSpace()) {
            return image
        }
        val sourceCs = explicitSourceCs ?: image.colorModel.colorSpace
        if (sourceCs.isCS_sRGB) return image

        return runCatching {
            val hasAlpha = image.colorModel.hasAlpha()
            val sourceForConvert =
                if (explicitSourceCs != null && image.colorModel.colorSpace.isDefaultUntaggedColorSpace()) {
                    tagImageWithColorSpace(image, sourceCs) ?: return image
                } else {
                    image
                }
            val dest =
                BufferedImage(
                    image.width,
                    image.height,
                    if (hasAlpha) BufferedImage.TYPE_INT_ARGB else BufferedImage.TYPE_INT_RGB,
                )
            ColorConvertOp(null).filter(sourceForConvert, dest)
            dest
        }.getOrElse { image }
    }

    private fun tagImageWithColorSpace(
        image: BufferedImage,
        colorSpace: ColorSpace,
    ): BufferedImage? {
        val hasAlpha = image.colorModel.hasAlpha()
        val transparency = if (hasAlpha) Transparency.TRANSLUCENT else Transparency.OPAQUE
        val transferType = image.raster.transferType
        val isSupportedComponentRaster =
            image.colorModel is ComponentColorModel &&
                image.colorModel.numColorComponents == colorSpace.numComponents &&
                (transferType == DataBuffer.TYPE_BYTE || transferType == DataBuffer.TYPE_USHORT)

        if (isSupportedComponentRaster) {
            val taggedCm =
                ComponentColorModel(
                    colorSpace,
                    hasAlpha,
                    image.isAlphaPremultiplied,
                    transparency,
                    transferType,
                )
            return BufferedImage(taggedCm, image.raster, image.isAlphaPremultiplied, null)
        }

        if (colorSpace.numComponents != 3) return null
        val expanded =
            BufferedImage(
                image.width,
                image.height,
                if (hasAlpha) BufferedImage.TYPE_4BYTE_ABGR else BufferedImage.TYPE_3BYTE_BGR,
            )
        val g2d = expanded.createGraphics()
        g2d.drawImage(image, 0, 0, null)
        g2d.dispose()
        val taggedCm =
            ComponentColorModel(
                colorSpace,
                hasAlpha,
                false,
                transparency,
                DataBuffer.TYPE_BYTE,
            )
        return BufferedImage(taggedCm, expanded.raster, false, null)
    }

    private fun readExifOrientation(bytes: ByteArray): Int =
        runCatching {
            val metadata = ImageMetadataReader.readMetadata(ByteArrayInputStream(bytes))
            metadata
                .getFirstDirectoryOfType(ExifIFD0Directory::class.java)
                ?.getInteger(ExifIFD0Directory.TAG_ORIENTATION)
                ?: 1
        }.getOrDefault(1)

    private fun applyExifOrientation(
        image: BufferedImage,
        orientation: Int,
    ): BufferedImage {
        if (orientation !in 2..8) return image
        val w = image.width.toDouble()
        val h = image.height.toDouble()
        val swapsDimensions = orientation in 5..8
        val destWidth = if (swapsDimensions) image.height else image.width
        val destHeight = if (swapsDimensions) image.width else image.height
        val transform =
            when (orientation) {
                2 -> AffineTransform(-1.0, 0.0, 0.0, 1.0, w, 0.0)
                3 -> AffineTransform(-1.0, 0.0, 0.0, -1.0, w, h)
                4 -> AffineTransform(1.0, 0.0, 0.0, -1.0, 0.0, h)
                5 -> AffineTransform(0.0, 1.0, 1.0, 0.0, 0.0, 0.0)
                6 -> AffineTransform(0.0, 1.0, -1.0, 0.0, h, 0.0)
                7 -> AffineTransform(0.0, -1.0, -1.0, 0.0, h, w)
                8 -> AffineTransform(0.0, -1.0, 1.0, 0.0, 0.0, w)
                else -> return image
            }
        val destType =
            when (image.type) {
                BufferedImage.TYPE_BYTE_GRAY,
                BufferedImage.TYPE_USHORT_GRAY,
                -> image.type
                else -> if (image.colorModel.hasAlpha()) BufferedImage.TYPE_INT_ARGB else BufferedImage.TYPE_INT_RGB
            }
        val dest = BufferedImage(destWidth, destHeight, destType)
        val g2d = dest.createGraphics()
        g2d.drawImage(image, transform, null)
        g2d.dispose()
        return dest
    }

    override suspend fun readSize(imagePath: Path): IntSize? =
        runCatching {
            val metadata = ImageMetadataReader.readMetadata(imagePath.toFile())
            extractors.firstNotNullOfOrNull { extractor -> extractor(metadata) }?.let { size ->
                // Skia (and so Coil) decodes JPEGs already rotated by their EXIF
                // orientation, so report the size the image is displayed at.
                if (metadata.swapsWidthHeight()) IntSize(size.height, size.width) else size
            }
        }.getOrNull()

    // EXIF orientations 5–8 rotate by 90°/270°.
    private fun Metadata.swapsWidthHeight(): Boolean =
        getFirstDirectoryOfType(ExifIFD0Directory::class.java)
            ?.getInteger(ExifIFD0Directory.TAG_ORIENTATION) in 5..8

    private inline fun <reified T : Directory> Metadata.dir(block: (T) -> IntSize?): IntSize? =
        runCatching {
            val directory = this.getFirstDirectoryOfType(T::class.java)
            if (directory != null) {
                block(directory)
            } else {
                null
            }
        }.getOrNull()
}
