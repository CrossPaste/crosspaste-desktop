package com.crosspaste.config

import com.crosspaste.utils.getJsonUtils
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class DesktopAppConfigTest {

    private fun createDefaultConfig(): DesktopAppConfig =
        DesktopAppConfig(
            language = "en",
        )

    @Test
    fun `default config has expected values`() {
        val config = createDefaultConfig()
        assertEquals("en", config.language)
        assertEquals("", config.font)
        assertTrue(config.enableAutoStartUp)
        assertFalse(config.enableDebugMode)
        assertTrue(config.isFollowSystemTheme)
        assertFalse(config.isDarkTheme)
        assertEquals(332, config.searchWindowHeight)
        assertTrue(config.enableSearchWindowAnimation)
        assertTrue(config.showDockIcon)
        assertTrue(config.showInstallCliPrompt)
        assertFalse(config.showPastePanelButton)
        assertEquals("normal", config.pastePanelButtonSize)
        assertEquals(13129, config.port)
        assertFalse(config.enableEncryptSync)
        assertTrue(config.enableExpirationCleanup)
        assertEquals(6, config.imageCleanTimeIndex)
        assertEquals(6, config.fileCleanTimeIndex)
        assertTrue(config.enableThresholdCleanup)
        assertEquals(2048L, config.maxStorage)
        assertEquals(20, config.cleanupPercentage)
        assertTrue(config.enableDiscovery)
        assertEquals("[]", config.blacklist)
        assertTrue(config.enablePasteboardListening)
        assertTrue(config.showTutorial)
        assertEquals(32L, config.maxBackupFileSize)
        assertTrue(config.enabledSyncFileSizeLimit)
        assertEquals(512L, config.maxSyncFileSize)
        assertEquals(8L, config.maxNonFilePasteSize)
        assertTrue(config.useDefaultStoragePath)
        assertEquals("", config.storagePath)
        assertTrue(config.enableSoundEffect)
        assertTrue(config.enableUrlPreview)
        assertEquals("", config.largeFileDestinationPath)
        assertFalse(config.legacySoftwareCompatibility)
        assertTrue(config.pastePrimaryTypeOnly)
        assertEquals("", config.linuxRemoteDesktopRestoreToken)
    }

    @Test
    fun `copy with string key updates language`() {
        val config: AppConfig = createDefaultConfig()
        val updated = config.copy("language", "zh")
        assertEquals("zh", updated.language)
        assertEquals(config.port, updated.port)
    }

    @Test
    fun `copy with boolean key updates enableEncryptSync`() {
        val config: AppConfig = createDefaultConfig()
        val updated = config.copy("enableEncryptSync", true)
        assertTrue(updated.enableEncryptSync)
    }

    @Test
    fun `copy with int key updates port`() {
        val config: AppConfig = createDefaultConfig()
        val updated = config.copy("port", 8080)
        assertEquals(8080, updated.port)
    }

    @Test
    fun `copy with int key updates searchWindowHeight`() {
        val config = createDefaultConfig()
        val updated = config.copy("searchWindowHeight", 400)
        assertEquals(400, updated.searchWindowHeight)
    }

    @Test
    fun `copy with boolean key updates enableSearchWindowAnimation`() {
        val config = createDefaultConfig()
        val updated = config.copy("enableSearchWindowAnimation", false)
        assertFalse(updated.enableSearchWindowAnimation)
    }

    @Test
    fun `copy with boolean key updates showDockIcon`() {
        val config = createDefaultConfig()
        val updated = config.copy("showDockIcon", false)
        assertFalse(updated.showDockIcon)
    }

    @Test
    fun `copy with boolean key updates showInstallCliPrompt`() {
        val config = createDefaultConfig()
        val updated = config.copy("showInstallCliPrompt", false)
        assertFalse(updated.showInstallCliPrompt)
    }

    @Test
    fun `copy with boolean key updates showPastePanelButton`() {
        val config = createDefaultConfig()
        val updated = config.copy("showPastePanelButton", true)
        assertTrue(updated.showPastePanelButton)
    }

    @Test
    fun `copy with string key updates pastePanelButtonSize`() {
        // Typed as the interface: on the data class two String arguments would pick the
        // generated copy(language, font) instead of copy(key, value)
        val config: AppConfig = createDefaultConfig()
        val updated = config.copy("pastePanelButtonSize", "small") as DesktopAppConfig
        assertEquals("small", updated.pastePanelButtonSize)
    }

    @Test
    fun `legacy config without showInstallCliPrompt uses default`() {
        val config =
            getJsonUtils().JSON.decodeFromString(
                DesktopAppConfig.serializer(),
                """{"language":"zh"}""",
            )

        assertTrue(config.showInstallCliPrompt)
    }

    @Test
    fun `legacy config without showDockIcon uses default`() {
        val config =
            getJsonUtils().JSON.decodeFromString(
                DesktopAppConfig.serializer(),
                """{"language":"zh"}""",
            )

        assertTrue(config.showDockIcon)
    }

    @Test
    fun `legacy config without searchWindowHeight uses default`() {
        val config =
            getJsonUtils().JSON.decodeFromString(
                DesktopAppConfig.serializer(),
                """{"language":"zh"}""",
            )

        assertEquals(332, config.searchWindowHeight)
    }

    @Test
    fun `legacy config without enableSearchWindowAnimation uses default`() {
        val config =
            getJsonUtils().JSON.decodeFromString(
                DesktopAppConfig.serializer(),
                """{"language":"zh"}""",
            )

        assertTrue(config.enableSearchWindowAnimation)
    }

    @Test
    fun `copy updates maxNonFilePasteSize`() {
        val config: AppConfig = createDefaultConfig()
        val resized = config.copy("maxNonFilePasteSize", 16L)
        assertEquals(16L, resized.maxNonFilePasteSize)
    }

    @Test
    fun `legacy config without maxNonFilePasteSize uses default`() {
        val config =
            getJsonUtils().JSON.decodeFromString(
                DesktopAppConfig.serializer(),
                """{"language":"zh"}""",
            )

        assertEquals(8L, config.maxNonFilePasteSize)
    }

    @Test
    fun `copy with boolean key updates enableUrlPreview`() {
        val config: AppConfig = createDefaultConfig()
        val updated = config.copy("enableUrlPreview", false)
        assertFalse(updated.enableUrlPreview)
    }

    @Test
    fun `legacy config without enableUrlPreview uses default`() {
        val config =
            getJsonUtils().JSON.decodeFromString(
                DesktopAppConfig.serializer(),
                """{"language":"zh"}""",
            )

        assertTrue(config.enableUrlPreview)
    }

    @Test
    fun `copy with string key updates largeFileDestinationPath`() {
        val config: AppConfig = createDefaultConfig()
        val updated = config.copy("largeFileDestinationPath", "/tmp/big-files")
        assertEquals("/tmp/big-files", updated.largeFileDestinationPath)
    }

    @Test
    fun `legacy config keeps the default destination and ignores the dropped switch`() {
        val config =
            getJsonUtils().JSON.decodeFromString(
                DesktopAppConfig.serializer(),
                """{"language":"zh","saveLargeFilesToDownloads":false}""",
            )

        assertEquals("", config.largeFileDestinationPath)
    }

    @Test
    fun `copy with long key updates maxStorage`() {
        val config: AppConfig = createDefaultConfig()
        val updated = config.copy("maxStorage", 4096L)
        assertEquals(4096L, updated.maxStorage)
    }

    @Test
    fun `copy with unknown key does not change config`() {
        val config: AppConfig = createDefaultConfig()
        val updated = config.copy("unknownKey", "unknownValue")
        assertEquals(config.language, updated.language)
        assertEquals(config.port, updated.port)
        assertEquals(config.enableEncryptSync, updated.enableEncryptSync)
    }

    @Test
    fun `copy updates all sync content type controls`() {
        val config: AppConfig = createDefaultConfig()
        var updated = config.copy("enableSyncText", false)
        assertFalse(updated.enableSyncText)
        updated = config.copy("enableSyncUrl", false)
        assertFalse(updated.enableSyncUrl)
        updated = config.copy("enableSyncHtml", false)
        assertFalse(updated.enableSyncHtml)
        updated = config.copy("enableSyncRtf", false)
        assertFalse(updated.enableSyncRtf)
        updated = config.copy("enableSyncImage", false)
        assertFalse(updated.enableSyncImage)
        updated = config.copy("enableSyncFile", false)
        assertFalse(updated.enableSyncFile)
        updated = config.copy("enableSyncColor", false)
        assertFalse(updated.enableSyncColor)
    }

    @Test
    fun `copy chain updates multiple fields`() {
        val config: AppConfig = createDefaultConfig()
        val updated =
            config
                .copy("port", 9999)
                .copy("language", "de")
                .copy("enableEncryptSync", true)
        assertEquals(9999, updated.port)
        assertEquals("de", updated.language)
        assertTrue(updated.enableEncryptSync)
    }

    @Test
    fun `copy with string key updates linuxRemoteDesktopRestoreToken`() {
        val config: AppConfig = createDefaultConfig()
        val updated = config.copy("linuxRemoteDesktopRestoreToken", "token_123") as DesktopAppConfig
        assertEquals("token_123", updated.linuxRemoteDesktopRestoreToken)
    }

    @Test
    fun `legacy config without linuxRemoteDesktopRestoreToken uses default`() {
        val config =
            getJsonUtils().JSON.decodeFromString(
                DesktopAppConfig.serializer(),
                """{"language":"zh"}""",
            )

        assertEquals("", config.linuxRemoteDesktopRestoreToken)
    }
}
