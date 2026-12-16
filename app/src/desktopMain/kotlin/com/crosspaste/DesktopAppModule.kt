package com.crosspaste

import coil3.ImageLoader
import coil3.PlatformContext
import coil3.memory.MemoryCache
import com.crosspaste.app.AppControl
import com.crosspaste.app.AppEnv
import com.crosspaste.app.AppExitService
import com.crosspaste.app.AppFileType
import com.crosspaste.app.AppInfo
import com.crosspaste.app.AppInfoFactory
import com.crosspaste.app.AppLaunchState
import com.crosspaste.app.AppLock
import com.crosspaste.app.AppRestartService
import com.crosspaste.app.AppStartUpService
import com.crosspaste.app.AppUpdateService
import com.crosspaste.app.AppUrls
import com.crosspaste.app.ChangelogService
import com.crosspaste.app.CrossPasteWebService
import com.crosspaste.app.DesktopAppControl
import com.crosspaste.app.DesktopAppExitService
import com.crosspaste.app.DesktopAppInfoFactory
import com.crosspaste.app.DesktopAppLaunch
import com.crosspaste.app.DesktopAppLaunchState
import com.crosspaste.app.DesktopAppRestartService
import com.crosspaste.app.DesktopAppStartUpService
import com.crosspaste.app.DesktopAppUpdateService
import com.crosspaste.app.DesktopAppUrls
import com.crosspaste.app.DesktopPidFileService
import com.crosspaste.app.EndpointInfoFactory
import com.crosspaste.app.NativeMessagingHostService
import com.crosspaste.app.ResumableUpdateDownloader
import com.crosspaste.app.UpdateMetadataFetcher
import com.crosspaste.app.WindowsZipUpdater
import com.crosspaste.cli.CliSymlinkService
import com.crosspaste.cli.JnaWindowsUserPathManager
import com.crosspaste.config.AppMetadataRepository
import com.crosspaste.config.CommonConfigManager
import com.crosspaste.config.DesktopConfigManager
import com.crosspaste.config.DesktopSimpleConfigFactory
import com.crosspaste.config.ReadWriteConfig
import com.crosspaste.config.ReadWritePort
import com.crosspaste.config.SimpleConfigFactory
import com.crosspaste.image.DesktopFileExtLoader
import com.crosspaste.image.DesktopImageHandler
import com.crosspaste.image.DesktopVideoThumbnailLoader
import com.crosspaste.image.FileExtImageLoader
import com.crosspaste.image.ImageHandler
import com.crosspaste.image.VideoThumbnailLoader
import com.crosspaste.image.coil.AppSourceFactory
import com.crosspaste.image.coil.AppSourceKeyer
import com.crosspaste.image.coil.FaviconFactory
import com.crosspaste.image.coil.GenerateImageFactory
import com.crosspaste.image.coil.GenerateImageKeyer
import com.crosspaste.image.coil.ImageKeyer
import com.crosspaste.image.coil.ImageLoaderQualifiers
import com.crosspaste.image.coil.UrlKeyer
import com.crosspaste.image.coil.UserImageFactory
import com.crosspaste.log.CrossPasteLogger
import com.crosspaste.module.ModuleDownloadManager
import com.crosspaste.module.ModuleManager
import com.crosspaste.net.AbstractResourcesClient
import com.crosspaste.net.ResourcesClient
import com.crosspaste.net.Server
import com.crosspaste.net.SyncInfoFactory
import com.crosspaste.notification.NotificationCenter
import com.crosspaste.pairing.v3.PairingCapabilityFlag
import com.crosspaste.paste.CacheManager
import com.crosspaste.paste.DesktopCacheManager
import com.crosspaste.path.AppPathProvider
import com.crosspaste.path.DesktopMigration
import com.crosspaste.path.UserDataPathProvider
import com.crosspaste.path.getPlatformPathProvider
import com.crosspaste.platform.Platform
import com.crosspaste.plugin.BundledPluginInstaller
import com.crosspaste.plugin.PluginEnvironment
import com.crosspaste.plugin.PluginRepository
import com.crosspaste.plugin.findMissingExecutables
import com.crosspaste.plugin.pluginExtraPathDirs
import com.crosspaste.presist.FilePersist
import com.crosspaste.share.AppShareService
import com.crosspaste.share.DesktopAppShareService
import com.crosspaste.sync.DesktopQRCodeGenerator
import com.crosspaste.sync.QRCodeGenerator
import com.crosspaste.ui.DesktopFontManager
import com.crosspaste.ui.base.FontManager
import com.crosspaste.utils.DesktopLocaleUtils
import com.crosspaste.utils.DeviceUtils
import com.crosspaste.utils.LocaleUtils
import com.crosspaste.utils.getFileUtils
import io.github.oshai.kotlinlogging.KLogger
import org.koin.core.module.Module
import org.koin.core.qualifier.named
import org.koin.dsl.module
import java.awt.image.BufferedImage

@Suppress("UNCHECKED_CAST")
fun desktopAppModule(
    appEnv: AppEnv,
    appMetadataRepository: AppMetadataRepository,
    appPathProvider: AppPathProvider,
    configManager: DesktopConfigManager,
    crossPasteLogger: CrossPasteLogger,
    deviceUtils: DeviceUtils,
    klogger: KLogger,
    platform: Platform,
    pairingBackend: DesktopPairingBackend,
): Module =
    module {
        // region App
        single<AppControl> { DesktopAppControl(get()) }
        single<AppEnv> { appEnv }
        single<AppExitService> { DesktopAppExitService }
        single<AppInfo> { get<AppInfoFactory>().createAppInfo() }
        single<AppInfoFactory> { DesktopAppInfoFactory(get(), get()) }
        single<AppLaunchState> { get<DesktopAppLaunchState>() }
        single<AppLock> { get<DesktopAppLaunch>() }
        single<AppRestartService> { DesktopAppRestartService(get(), get()) }
        single<AppStartUpService> { DesktopAppStartUpService(get(), get(), get(), get()) }
        single<AppUpdateService> { DesktopAppUpdateService(get(), get(), get(), get(), get(), get(), get(), get()) }
        single<AppUrls> { DesktopAppUrls }
        single<ChangelogService> { ChangelogService(get()) }
        single<CliSymlinkService> {
            val platform = get<Platform>()
            CliSymlinkService(
                appPathProvider = get(),
                platform = platform,
                windowsUserPath = if (platform.isWindows()) JnaWindowsUserPathManager() else null,
            )
        }
        single<CrossPasteWebService> { CrossPasteWebService(get(), get()) }
        single<DesktopAppLaunch> { DesktopAppLaunch(get(), get()) }
        single<DesktopAppLaunchState> { get<DesktopAppLaunch>().launchSync() }
        single<DesktopPidFileService> { DesktopPidFileService(get(), get()) }
        single<EndpointInfoFactory> { EndpointInfoFactory(get(), lazy { get<Server>() }, get()) }
        single<NativeMessagingHostService> { NativeMessagingHostService(get(), get(), get()) }
        single<ResumableUpdateDownloader> {
            ResumableUpdateDownloader(
                httpClient = { (get<ResourcesClient>() as AbstractResourcesClient).getHttpClient() },
            )
        }
        single<UpdateMetadataFetcher> { UpdateMetadataFetcher(get()) }
        single<WindowsZipUpdater> { WindowsZipUpdater(get(), get(), get(), get(), get(), get(), get(), get()) }
        // endregion

        // region Config
        single<AppMetadataRepository> { appMetadataRepository }
        single<CommonConfigManager> { configManager as CommonConfigManager }
        single<DesktopConfigManager> { configManager }
        single<DesktopPairingBackend> { pairingBackend }
        single<PairingCapabilityFlag> { pairingBackend.capabilityFlag }
        single<ReadWriteConfig<Int>>(named("readWritePort")) { ReadWritePort(get()) }
        single<SimpleConfigFactory> { DesktopSimpleConfigFactory(get()) }
        // endregion

        // region Image & Coil
        single<FileExtImageLoader> { DesktopFileExtLoader(get(), get(), get()) }
        single<ImageHandler<BufferedImage>> { DesktopImageHandler }
        single<ImageLoader>(ImageLoaderQualifiers.APP_SOURCE) {
            ImageLoader
                .Builder(get<PlatformContext>())
                .components {
                    add(AppSourceFactory(get()))
                        .add(AppSourceKeyer())
                }.memoryCache { get<MemoryCache>() }
                .build()
        }
        single<ImageLoader>(ImageLoaderQualifiers.FAVICON) {
            ImageLoader
                .Builder(get<PlatformContext>())
                .components {
                    add(FaviconFactory(get()))
                        .add(UrlKeyer())
                }.memoryCache { get<MemoryCache>() }
                .build()
        }
        single<ImageLoader>(ImageLoaderQualifiers.GENERATE_IMAGE) {
            ImageLoader
                .Builder(get<PlatformContext>())
                .components {
                    add(GenerateImageFactory(get()))
                        .add(GenerateImageKeyer())
                }.memoryCache { get<MemoryCache>() }
                .build()
        }
        single<ImageLoader>(ImageLoaderQualifiers.USER_IMAGE) {
            ImageLoader
                .Builder(get<PlatformContext>())
                .components {
                    add(UserImageFactory())
                        .add(ImageKeyer())
                }.memoryCache { get<MemoryCache>() }
                .build()
        }
        single<MemoryCache> {
            // Shared by all four ImageLoaders. Decoded bitmaps are the largest app-level
            // heap consumer; the cap is user-configurable (imageMemoryCacheSize, MB) so
            // memory-constrained machines can shrink it. Thumbnails are already sampled to
            // display size (SmartImageDisplayStrategy), so the 64 MB default keeps hundreds
            // hot; weak references let the GC reclaim evicted entries under pressure. Built
            // once at startup, so a config change takes effect after restart. Read via
            // CommonConfigManager so the value comes off the AppConfig interface (the
            // property has a default getter, keeping mobile implementations working).
            val cacheSizeMb =
                get<CommonConfigManager>().getCurrentConfig().imageMemoryCacheSize.coerceIn(16, 256)
            MemoryCache
                .Builder()
                .strongReferencesEnabled(true)
                .weakReferencesEnabled(true)
                .maxSizeBytes(cacheSizeMb * 1024L * 1024L)
                .build()
        }
        single<VideoThumbnailLoader> { DesktopVideoThumbnailLoader(get(), get()) }
        // endregion

        // region Module loader
        single<ModuleDownloadManager> { ModuleDownloadManager(get(), get()) }
        single<ModuleManager> {
            val ocrModule = get<com.crosspaste.image.OCRModule>()
            ModuleManager(
                mapOf(
                    ocrModule.moduleId to ocrModule,
                ),
            )
        }
        // endregion

        // region Plugin
        single<BundledPluginInstaller> {
            BundledPluginInstaller(
                pluginsDirectory = { get<PluginRepository>().pluginsDirectory() },
                fileSystem = getFileUtils().fileSystem,
            )
        }
        single<PluginEnvironment> {
            PluginEnvironment(
                platform = get(),
                appVersion = get<AppInfo>().appVersion,
                runtimes = setOf(PluginEnvironment.RUNTIME_PROCESS),
            )
        }
        single<PluginRepository> {
            val platform = get<Platform>()
            val extraDirs = pluginExtraPathDirs(platform)
            PluginRepository(
                environment = get(),
                pluginStateDao = get(),
                userDataPathProvider = get(),
                fileSystem = getFileUtils().fileSystem,
                findMissingRequirements = { requires ->
                    findMissingExecutables(
                        requires = requires,
                        isWindows = platform.isWindows(),
                        extraDirs = extraDirs,
                    )
                },
            )
        }
        // endregion

        // region Path
        single<AppPathProvider> { appPathProvider }
        single<DesktopMigration> { DesktopMigration(get(), get(), get(), get()) }
        single<UserDataPathProvider> { UserDataPathProvider(get(), getPlatformPathProvider(get())) }
        // endregion

        // region Infra & misc
        single<AppShareService> { DesktopAppShareService(get(), get(), get(), get()) }
        single<CacheManager> { DesktopCacheManager(get(), get()) }
        single<CrossPasteLogger> { crossPasteLogger }
        single<DeviceUtils> { deviceUtils }
        single<FilePersist> { FilePersist }
        single<FontManager> { DesktopFontManager(get()) }
        single<KLogger> { klogger }
        single<LocaleUtils> { DesktopLocaleUtils }
        single {
            val path = appPathProvider.resolve("notifications.json", AppFileType.USER)
            NotificationCenter(FilePersist.createOneFilePersist(path))
        }
        single<Platform> { platform }
        single<QRCodeGenerator> { DesktopQRCodeGenerator(get(), get(), get()) }
        single<SyncInfoFactory> { SyncInfoFactory(get(), get()) }
        // endregion
    }
