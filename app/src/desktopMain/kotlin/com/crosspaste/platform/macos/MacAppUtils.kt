package com.crosspaste.platform.macos

import com.crosspaste.platform.macos.api.MacosApi
import com.crosspaste.platform.macos.api.MacosApi.Companion.INSTANCE
import com.sun.jna.Pointer
import com.sun.jna.ptr.IntByReference
import java.awt.Rectangle

object MacAppUtils {

    fun saveAppIcon(
        bundleIdentifier: String,
        path: String,
    ) {
        INSTANCE.saveAppIcon(bundleIdentifier, path)
    }

    /** "bundleIdentifier\nlocalizedName" for the app bundle at [path], or null if it is not one. */
    fun getAppInfoAtPath(path: String): String? = MacosApi.getString(INSTANCE.getAppInfoAtPath(path))

    fun saveAppIconAtPath(
        appPath: String,
        iconPath: String,
    ): Boolean = INSTANCE.saveAppIconAtPath(appPath, iconPath)

    fun mainToBack(appName: String) {
        INSTANCE.mainToBack(appName)
    }

    fun searchToBack(appName: String) {
        INSTANCE.searchToBack(appName)
    }

    fun setWindowLevelPopUpMenu(
        windowPtr: Pointer?,
        levelOffset: Int = 0,
    ) {
        INSTANCE.setWindowLevelPopUpMenu(windowPtr, levelOffset)
    }

    fun makeWindowNonActivating(windowPtr: Pointer?) {
        INSTANCE.makeWindowNonActivating(windowPtr)
    }

    fun applyAcrylicBackground(
        windowPtr: Pointer?,
        isDark: Boolean,
    ) {
        INSTANCE.applyAcrylicBackground(windowPtr, isDark)
    }

    fun bringToFront(
        appName: String,
        showDockIcon: Boolean,
    ) {
        INSTANCE.bringToFront(appName, if (showDockIcon) 1 else 0)
    }

    fun setDockIconVisibility(
        showDockIcon: Boolean,
        restoreActivation: Boolean,
    ) {
        INSTANCE.setDockIconVisibility(if (showDockIcon) 1 else 0, if (restoreActivation) 1 else 0)
    }

    /** Retitles the "About <app>" item in the macOS application menu. */
    fun setAboutMenuItemTitle(title: String) {
        INSTANCE.setAboutMenuItemTitle(title)
    }

    fun getCurrentActiveAppInfo(): String? = MacosApi.getString(INSTANCE.getCurrentActiveAppInfo())

    fun getPasteboardChangeCount(): Int = INSTANCE.getPasteboardChangeCount()

    /**
     * Returns the distinct UTI/type strings on the general pasteboard when its
     * change count still equals [expectedChangeCount], or null if another write
     * has already landed.
     */
    fun getPasteboardTypes(expectedChangeCount: Int): Set<String>? {
        val raw = MacosApi.getString(INSTANCE.getPasteboardTypes(expectedChangeCount)) ?: return null
        if (raw.isEmpty()) return emptySet()
        return raw.split('\n').filterTo(LinkedHashSet()) { it.isNotEmpty() }
    }

    /**
     * Reads raw bytes for [typeName] from the general pasteboard when its change
     * count still equals [expectedChangeCount], or null when unavailable or moved.
     */
    fun getPasteboardData(
        expectedChangeCount: Int,
        typeName: String,
    ): ByteArray? {
        val length = IntByReference()
        val ptr = INSTANCE.getPasteboardData(expectedChangeCount, typeName, length)
        return MacosApi.getByteArray(ptr, length.value)
    }

    fun getPasteboardSourceAppInfo(expectedChangeCount: Int): String? =
        MacosApi.getString(INSTANCE.getPasteboardSourceAppInfo(expectedChangeCount))

    /**
     * Writes [paths] directly to `NSPasteboard.general` as clean `NSPasteboardItem`
     * entries carrying `public.file-url` (and optional `public.utf8-plain-text` on
     * the first item) plus the `com.crosspaste` self-origin marker. Returns the new
     * pasteboard change count on success, or -1 on failure.
     */
    fun writeFilePathsToPasteboard(
        paths: List<String>,
        plainText: String? = null,
    ): Int {
        if (paths.isEmpty()) return -1
        return INSTANCE.writeFilePathsToPasteboard(paths.toTypedArray(), paths.size, plainText)
    }

    fun isApplicationActive(): Boolean = INSTANCE.isApplicationActive() != 0

    fun isPointerOnStatusItem(): Boolean = INSTANCE.isPointerOnStatusItem() != 0

    /** Whether a full-screen app fills the display showing [bounds] (AWT coordinates). */
    fun isFullScreenAppOnDisplay(bounds: Rectangle): Boolean =
        INSTANCE.isFullScreenAppOnDisplay(
            bounds.x.toDouble(),
            bounds.y.toDouble(),
            bounds.width.toDouble(),
            bounds.height.toDouble(),
        ) != 0

    fun getRunningApplications(): List<Pair<String, String>> {
        val raw = MacosApi.getString(INSTANCE.getRunningApplications()) ?: return emptyList()
        return raw.split("\n\n").mapNotNull { entry ->
            val parts = entry.split("\n", limit = 2)
            if (parts.size == 2) Pair(parts[0], parts[1]) else null
        }
    }

    fun checkAccessibilityPermissions(): Boolean = INSTANCE.checkAccessibilityPermissions()

    fun saveIconByExt(
        ext: String,
        path: String,
    ) {
        INSTANCE.saveIconByExt(ext, path)
    }

    fun createVideoThumbnail(
        videoPath: String,
        thumbnailPath: String,
    ): Boolean = INSTANCE.createVideoThumbnail(videoPath, thumbnailPath)
}
