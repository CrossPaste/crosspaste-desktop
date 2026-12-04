package com.crosspaste.platform.windows

import com.crosspaste.platform.windows.api.User32
import com.crosspaste.platform.windows.api.WndEnumProc
import com.crosspaste.platform.windows.api.windowProcessId
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.platform.win32.WinDef.HWND

/**
 * Window class name and icon id of the first tray nucleus.tray 3.0.0 creates. The native
 * side starts its per-process counter at 1000 and pre-increments it (`InterlockedIncrement`),
 * so the first icon gets 1001; a tray that is disposed and recreated gets 1002 and breaks
 * both the hit test and the balloon.
 */
internal const val TRAY_WINDOW_CLASS = "NucleusTrayWindow"
internal const val TRAY_ICON_ID = 1001

/** The window of [processId] that owns its tray icon, or null when no icon is shown. */
internal fun findTrayIconOwner(
    user32: User32,
    processId: Int,
): HWND? {
    var owner: HWND? = null
    user32.EnumWindows(
        object : WndEnumProc {
            override fun callback(
                hWnd: HWND,
                lParam: Pointer?,
            ): Boolean {
                if (user32.windowProcessId(hWnd) != processId) return true
                val name = CharArray(32)
                if (user32.GetClassNameW(hWnd, name, name.size) == 0 ||
                    Native.toString(name) != TRAY_WINDOW_CLASS
                ) {
                    return true
                }
                owner = hWnd
                return false
            }
        },
        null,
    )
    return owner
}
