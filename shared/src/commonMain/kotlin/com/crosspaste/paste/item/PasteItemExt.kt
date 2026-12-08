package com.crosspaste.paste.item

import com.crosspaste.app.AppFileType
import com.crosspaste.config.isInside
import com.crosspaste.path.UserDataPathProvider
import com.crosspaste.utils.getFileUtils
import okio.Path
import okio.Path.Companion.toPath

private val fileUtils = getFileUtils()

fun UrlPasteItem.getRenderingFilePath(
    pasteCoordinate: PasteCoordinate,
    userDataPathProvider: UserDataPathProvider,
): Path {
    getMarketingPath()?.let { return it.toPath() }

    val contentAddressedPath =
        getGeneratedRenderingFilePath(
            pasteCoordinate = pasteCoordinate,
            userDataPathProvider = userDataPathProvider,
            fileName = "openGraphImage-$hash.png",
        )
    if (fileUtils.existFile(contentAddressedPath)) return contentAddressedPath

    val legacyPath = getLegacyRenderingFilePath(pasteCoordinate, userDataPathProvider)
    return legacyPath.takeIf(fileUtils::existFile) ?: contentAddressedPath
}

fun UrlPasteItem.getLegacyRenderingFilePath(
    pasteCoordinate: PasteCoordinate,
    userDataPathProvider: UserDataPathProvider,
): Path =
    getGeneratedRenderingFilePath(
        pasteCoordinate = pasteCoordinate,
        userDataPathProvider = userDataPathProvider,
        fileName = UrlPasteItem.OPEN_GRAPH_IMAGE,
    )

fun UrlPasteItem.clearRenderingFiles(
    pasteCoordinate: PasteCoordinate,
    userDataPathProvider: UserDataPathProvider,
) {
    if (getMarketingPath() != null) return

    listOf(
        getRenderingFilePath(pasteCoordinate, userDataPathProvider),
        getLegacyRenderingFilePath(pasteCoordinate, userDataPathProvider),
    ).distinct().forEach { path ->
        if (fileUtils.existFile(path)) {
            fileUtils.deleteFile(path)
        }
    }
}

private fun getGeneratedRenderingFilePath(
    pasteCoordinate: PasteCoordinate,
    userDataPathProvider: UserDataPathProvider,
    fileName: String,
): Path {
    val basePath = userDataPathProvider.resolve(appFileType = AppFileType.OPEN_GRAPH)
    val relativePath =
        fileUtils.createPasteRelativePath(
            pasteCoordinate = pasteCoordinate,
            fileName = fileName,
        )
    return userDataPathProvider.resolve(basePath, relativePath, autoCreate = false, isFile = true)
}

/**
 * Returns the path segments of [relativePath] when it is a safe relative managed-storage
 * path owned by [ownerCoordinate] (`<appInstanceId>/<date>/<id>/<file...>`), or null if
 * the path is absolute, traverses with `.`/`..`, or belongs to another paste or device.
 */
internal fun ownedManagedRelativeSegments(
    relativePath: String,
    ownerCoordinate: PasteCoordinate,
): List<String>? {
    if (ownerCoordinate.id <= 0) return null
    val parsed = relativePath.toPath()
    if (parsed.isAbsolute) return null
    val segments = parsed.segments
    if (segments.size <= 3 || segments.any { it == ".." || it == "." }) return null
    if (segments[0] != ownerCoordinate.appInstanceId || segments[2] != ownerCoordinate.id.toString()) {
        return null
    }
    return segments
}

fun PasteItem.clear(
    clearResource: Boolean = true,
    userDataPathProvider: UserDataPathProvider,
    ownerCoordinate: PasteCoordinate? = null,
) {
    when (this) {
        is FilesPasteItem, is ImagesPasteItem -> {
            val pasteFiles = this as PasteFiles
            if (clearResource && pasteFiles.basePath == null) {
                val managedRoot =
                    userDataPathProvider.resolve(
                        appFileType = pasteFiles.getAppFileType(),
                        autoCreate = false,
                    )
                for (relativePath in pasteFiles.relativePathList) {
                    val segments =
                        if (ownerCoordinate != null) {
                            ownedManagedRelativeSegments(relativePath, ownerCoordinate) ?: continue
                        } else {
                            val parsed = relativePath.toPath()
                            if (parsed.isAbsolute ||
                                parsed.segments.isEmpty() ||
                                parsed.segments.any { it == ".." || it == "." }
                            ) {
                                continue
                            }
                            parsed.segments
                        }
                    val path =
                        userDataPathProvider.resolve(
                            basePath = managedRoot,
                            path = segments.joinToString("/"),
                            autoCreate = false,
                            isFile = true,
                        )
                    if (isInside(path, managedRoot)) {
                        fileUtils.deleteFile(path)
                    }
                }
            }
        }
        else -> {}
    }
}

fun PasteItem.bindItem(
    pasteCoordinate: PasteCoordinate,
    destinationPath: String? = null,
): PasteItem =
    when (this) {
        is FilesPasteItem -> {
            val (newBasePath, newRelativePathList) = bindFilePaths(pasteCoordinate, destinationPath)
            FilesPasteItem(
                identifiers = identifiers,
                count = count,
                hash = hash,
                size = size,
                basePath = newBasePath,
                relativePathList = newRelativePathList,
                fileInfoTreeMap = fileInfoTreeMap,
                extraInfo = extraInfo,
            )
        }
        is ImagesPasteItem -> {
            val (newBasePath, newRelativePathList) = bindFilePaths(pasteCoordinate, destinationPath)
            ImagesPasteItem(
                identifiers = identifiers,
                count = count,
                hash = hash,
                size = size,
                basePath = newBasePath,
                relativePathList = newRelativePathList,
                fileInfoTreeMap = fileInfoTreeMap,
                extraInfo = extraInfo,
            )
        }
        else -> this.bind(pasteCoordinate, destinationPath)
    }
