//! Port of Kotlin `com.crosspaste.plugin.BundledPluginInstaller`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Lists the bundled plugin directories already copied once; the scanner ignores plain files.
pub const INSTALLED_MARKER: &str = ".bundled";
const MAX_BUNDLED_MARKER_BYTES: u64 = 64 * 1024;

/// One file embedded inside a bundled sample plugin.
pub struct BundledPluginFile {
    pub name: &'static str,
    pub bytes: &'static [u8],
}

/// A sample plugin shipped inside the binary and unpacked into `<storage_root>/plugins/<directory>/`.
pub struct BundledPlugin {
    pub directory: &'static str,
    pub files: &'static [BundledPluginFile],
}

pub const BUNDLED_PLUGINS: &[BundledPlugin] = &[BundledPlugin {
    directory: "translate",
    files: &[
        BundledPluginFile {
            name: "manifest.json",
            bytes: include_bytes!("../plugins/translate/manifest.json"),
        },
        BundledPluginFile {
            name: "run.js",
            bytes: include_bytes!("../plugins/translate/run.js"),
        },
        BundledPluginFile {
            name: "run.py",
            bytes: include_bytes!("../plugins/translate/run.py"),
        },
        BundledPluginFile {
            name: "run.ps1",
            bytes: include_bytes!("../plugins/translate/run.ps1"),
        },
    ],
}];

/// Copies the plugins shipped inside the app into the plugins directory, once per plugin: a plugin
/// the user deleted or edited is never restored or overwritten. Copied plugins start disabled like
/// any other.
pub struct BundledPluginInstaller {
    plugins_dir: PathBuf,
}

impl BundledPluginInstaller {
    pub fn new(plugins_dir: PathBuf) -> Self {
        Self { plugins_dir }
    }

    pub fn install(&self) {
        if let Err(error) = self.try_install() {
            tracing::warn!(%error, "Failed to install bundled plugins");
        }
    }

    fn try_install(&self) -> std::io::Result<()> {
        let marker = self.plugins_dir.join(INSTALLED_MARKER);
        let mut installed: BTreeSet<String> = match std::fs::symlink_metadata(&marker) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "bundled plugin marker must not be a symbolic link",
                    ));
                }
                crosspaste_core::file_utils::read_regular_file_to_string_bounded(
                    &marker,
                    MAX_BUNDLED_MARKER_BYTES,
                )?
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
            Err(error) => return Err(error),
        };

        let pending: Vec<&BundledPlugin> = BUNDLED_PLUGINS
            .iter()
            .filter(|plugin| !installed.contains(plugin.directory))
            .collect();
        if pending.is_empty() {
            return Ok(());
        }

        std::fs::create_dir_all(&self.plugins_dir)?;
        for plugin in &pending {
            let target = self.plugins_dir.join(plugin.directory);
            // A folder (or link) the user already has under this name is theirs; leave it alone.
            if target.symlink_metadata().is_err() {
                copy_plugin(plugin, &target)?;
            }
            installed.insert(plugin.directory.to_owned());
        }

        if let Ok(meta) = std::fs::symlink_metadata(&marker)
            && meta.file_type().is_symlink()
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "bundled plugin marker must not be a symbolic link",
            ));
        }
        let marker_contents = installed.into_iter().collect::<Vec<_>>().join("\n");
        std::fs::write(&marker, marker_contents)?;
        Ok(())
    }
}

fn copy_plugin(plugin: &BundledPlugin, target: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(target)?;
    for file in plugin.files {
        std::fs::write(target.join(file.name), file.bytes)?;
    }
    tracing::info!("Installed bundled plugin {}", plugin.directory);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crosspaste_core::platform::Platform;
    use crosspaste_storage::Database;
    use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
    use crosspaste_storage::plugin::PluginStateDao;

    use super::*;
    use crate::compatibility::{PluginEnvironment, RUNTIME_PROCESS};
    use crate::repository::{MANIFEST_FILE_NAME, PluginRepository};

    #[test]
    fn copies_bundled_plugins_once() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        let installer = BundledPluginInstaller::new(plugins_dir.clone());

        installer.install();

        let translate_dir = plugins_dir.join("translate");
        for file in BUNDLED_PLUGINS[0].files {
            assert!(translate_dir.join(file.name).exists(), "{}", file.name);
        }
        assert_eq!(
            std::fs::read_to_string(plugins_dir.join(INSTALLED_MARKER)).unwrap(),
            "translate"
        );
    }

    #[test]
    fn deleted_or_edited_bundled_plugin_is_left_as_user_made_it() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        let translate_dir = plugins_dir.join("translate");
        let installer = BundledPluginInstaller::new(plugins_dir.clone());

        installer.install();
        let manifest = translate_dir.join(MANIFEST_FILE_NAME);
        std::fs::write(&manifest, "edited").unwrap();

        installer.install();
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), "edited");

        std::fs::remove_dir_all(&translate_dir).unwrap();
        installer.install();
        assert!(!translate_dir.exists());
    }

    #[test]
    fn existing_folder_with_same_name_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        let translate_dir = plugins_dir.join("translate");
        std::fs::create_dir_all(&translate_dir).unwrap();
        std::fs::write(translate_dir.join("mine.txt"), "x").unwrap();

        let installer = BundledPluginInstaller::new(plugins_dir);
        installer.install();

        let entries: Vec<String> = std::fs::read_dir(&translate_dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["mine.txt"]);
    }

    #[tokio::test]
    async fn bundled_translate_plugin_is_compatible_and_disabled_on_every_desktop_platform() {
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let installer = BundledPluginInstaller::new(provider.resolve(AppFileType::Plugin));
        installer.install();

        let platforms = [
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            Platform {
                name: Platform::WINDOWS.to_owned(),
                arch: "amd64".to_owned(),
                bit_mode: 64,
                version: "11".to_owned(),
            },
            Platform {
                name: Platform::LINUX.to_owned(),
                arch: "x86_64".to_owned(),
                bit_mode: 64,
                version: "24.04".to_owned(),
            },
        ];

        for platform in platforms {
            let dao = Arc::new(PluginStateDao::new(Arc::new(
                Database::open_in_memory().unwrap(),
            )));
            let environment = PluginEnvironment {
                platform: platform.clone(),
                app_version: "2.3.0".to_owned(),
                runtimes: [RUNTIME_PROCESS.to_owned()].into_iter().collect(),
            };
            let repo = PluginRepository::with_requirement_checker(
                environment,
                dao,
                provider.clone(),
                Arc::new(|_| Vec::new()),
            );
            repo.reload().await;
            let plugins = repo.current_plugins();
            assert_eq!(plugins.len(), 1);
            let plugin = &plugins[0];
            assert_eq!(plugin.problem, None, "{}", platform.name);
            assert!(!plugin.enabled);
            let manifest = plugin.manifest.as_ref().unwrap();
            assert_eq!(manifest.display_name("zh"), "翻译");
            assert_eq!(manifest.actions[0].display_name("zh"), "English");
            assert_eq!(
                manifest
                    .actions
                    .iter()
                    .find(|a| a.id == "zh-CN")
                    .unwrap()
                    .display_name("en"),
                "简体中文"
            );
        }
    }
}
