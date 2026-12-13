package com.crosspaste.ui

import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.WindowPosition
import kotlin.test.Test
import kotlin.test.assertEquals

class SearchWindowPositionTest {
    @Test
    fun `animation enabled offsets search window vertically by progress`() {
        val basePosition = WindowPosition(x = 120.dp, y = 700.dp)

        assertEquals(
            WindowPosition(x = 120.dp, y = 1032.dp),
            computeSearchWindowPosition(
                basePosition = basePosition,
                windowHeight = 332.dp,
                enableAnimation = true,
                animatedProgress = 1f,
            ),
        )
        assertEquals(
            WindowPosition(x = 120.dp, y = 866.dp),
            computeSearchWindowPosition(
                basePosition = basePosition,
                windowHeight = 332.dp,
                enableAnimation = true,
                animatedProgress = 0.5f,
            ),
        )
        assertEquals(
            basePosition,
            computeSearchWindowPosition(
                basePosition = basePosition,
                windowHeight = 332.dp,
                enableAnimation = true,
                animatedProgress = 0f,
            ),
        )
    }

    @Test
    fun `animation disabled places search window immediately at final position`() {
        val basePosition = WindowPosition(x = 120.dp, y = 700.dp)

        assertEquals(
            basePosition,
            computeSearchWindowPosition(
                basePosition = basePosition,
                windowHeight = 332.dp,
                enableAnimation = false,
                animatedProgress = 1f,
            ),
        )
        assertEquals(
            basePosition,
            computeSearchWindowPosition(
                basePosition = basePosition,
                windowHeight = 332.dp,
                enableAnimation = false,
                animatedProgress = 0.5f,
            ),
        )
    }
}
