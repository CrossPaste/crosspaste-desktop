#!/usr/bin/env python3
"""Cross-platform unit tests for Windows packaging, MSIX manifest, Inno Setup, and NetSparkle appcast tooling."""

from __future__ import annotations

import base64
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent
WINDOWS_DIR = SCRIPTS_DIR.parent
REPO_ROOT = WINDOWS_DIR.parent.parent

sys.path.insert(0, str(SCRIPTS_DIR))
import generate_appcast  # noqa: E402


class GenerateAppcastTests(unittest.TestCase):
    def test_keygen_sign_verify_roundtrip_and_tamper_detection(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-appcast-test-") as tmp:
            tmp_dir = Path(tmp)
            priv_path = tmp_dir / "priv.key"
            pub_path = tmp_dir / "NetSparkle_Ed25519.pub"

            rc = generate_appcast.main(
                ["keygen", "--private-out", str(priv_path), "--public-out", str(pub_path)]
            )
            self.assertEqual(rc, 0)

            priv_b64 = priv_path.read_text(encoding="utf-8").strip()
            pub_b64 = pub_path.read_text(encoding="utf-8").strip()
            self.assertEqual(len(base64.b64decode(priv_b64)), 32)
            self.assertEqual(len(base64.b64decode(pub_b64)), 32)

            x64_exe = tmp_dir / "CrossPaste-3.1.0-windows-x64-setup.exe"
            arm64_exe = tmp_dir / "CrossPaste-3.1.0-windows-arm64-setup.exe"
            store_msix = tmp_dir / "crosspaste-3.1.0-store.x64.msix"
            store_bundle = tmp_dir / "crosspaste-3.1.0-store.msixbundle"
            x64_exe.write_bytes(b"fake-x64-installer-payload" * 128)
            arm64_exe.write_bytes(b"fake-arm64-installer-payload" * 64)
            store_msix.write_bytes(b"fake-store-msix-payload")
            store_bundle.write_bytes(b"fake-store-msixbundle-payload")

            appcast_path = tmp_dir / "appcast-windows.xml"
            checksum_path = tmp_dir / "checksum.txt"
            derived_pub = tmp_dir / "derived.pub"

            rc = generate_appcast.main(
                [
                    "generate",
                    "--version",
                    "3.1.0",
                    "--full-version",
                    "3.1.0.7",
                    "--base-url",
                    "https://oss.crosspaste.com/3.1.0.7",
                    "--installer",
                    str(x64_exe),
                    "--installer",
                    str(arm64_exe),
                    "--private-key",
                    str(priv_path),
                    "--expected-public-key",
                    str(pub_path),
                    "--output",
                    str(appcast_path),
                    "--public-key-out",
                    str(derived_pub),
                    "--checksum-out",
                    str(checksum_path),
                    "--checksum-extra",
                    str(store_msix),
                    "--checksum-extra",
                    str(store_bundle),
                ]
            )
            self.assertEqual(rc, 0)
            self.assertEqual(derived_pub.read_text(encoding="utf-8").strip(), pub_b64)

            # Verify valid appcast passes end-to-end.
            rc = generate_appcast.main(
                [
                    "verify",
                    "--appcast",
                    str(appcast_path),
                    "--public-key",
                    str(pub_path),
                    "--artifacts-dir",
                    str(tmp_dir),
                ]
            )
            self.assertEqual(rc, 0)

            # Inspect XML contract expected by NetSparkleEngine.cs / CrossPasteWindowsAppCastFilter.
            tree = ET.parse(appcast_path)
            root = tree.getroot()
            items = root.findall("./channel/item")
            self.assertEqual(len(items), 2)
            enclosures = {
                item.find("enclosure").attrib[f"{{{generate_appcast.SPARKLE_NS}}}os"]: item.find("enclosure")
                for item in items
            }
            self.assertEqual(set(enclosures.keys()), {"windows-x64", "windows-arm64"})
            self.assertEqual(
                enclosures["windows-x64"].attrib["url"],
                "https://oss.crosspaste.com/3.1.0.7/CrossPaste-3.1.0-windows-x64-setup.exe",
            )
            self.assertEqual(
                enclosures["windows-arm64"].attrib[f"{{{generate_appcast.SPARKLE_NS}}}shortVersionString"],
                "3.1.0",
            )
            self.assertEqual(
                enclosures["windows-arm64"].attrib[f"{{{generate_appcast.SPARKLE_NS}}}version"],
                "3.1.0.7",
            )

            # Check SHA256 checksum.txt includes installers and extra files.
            checksum_lines = dict(
                line.split("  ", 1)[::-1]
                for line in checksum_path.read_text(encoding="utf-8").splitlines()
                if line.strip()
            )
            self.assertEqual(
                checksum_lines[x64_exe.name], hashlib.sha256(x64_exe.read_bytes()).hexdigest()
            )
            self.assertEqual(
                checksum_lines[store_msix.name], hashlib.sha256(store_msix.read_bytes()).hexdigest()
            )
            self.assertEqual(
                checksum_lines[store_bundle.name],
                hashlib.sha256(store_bundle.read_bytes()).hexdigest(),
            )

            # Tampering a single byte must cause verification to fail.
            data = bytearray(x64_exe.read_bytes())
            data[0] ^= 0xFF
            x64_exe.write_bytes(bytes(data))
            with self.assertRaises(ValueError):
                generate_appcast.verify_appcast_xml(
                    appcast_path,
                    generate_appcast.parse_public_key_raw(pub_b64),
                    artifacts_dir=tmp_dir,
                )

    def test_private_key_accepts_64_byte_expanded_and_pem_formats(self) -> None:
        priv_b64, pub_b64 = generate_appcast.generate_keypair()
        seed = base64.b64decode(priv_b64)
        pub = base64.b64decode(pub_b64)

        expanded_b64 = base64.b64encode(seed + pub).decode("ascii")
        self.assertEqual(generate_appcast.parse_private_key_seed(expanded_b64), seed)

        pem_bytes = generate_appcast._der_to_pem(
            generate_appcast.ED25519_PKCS8_PREFIX + seed, "PRIVATE KEY"
        )
        self.assertEqual(
            generate_appcast.parse_private_key_seed(pem_bytes.decode("ascii")),
            seed,
        )

    def test_rejects_unsupported_extensions(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-ext-test-") as tmp:
            zip_file = Path(tmp) / "crosspaste-3.0.0-1-windows-amd64.zip"
            zip_file.write_bytes(b"zip")
            with self.assertRaises(ValueError):
                generate_appcast.parse_installer_spec(str(zip_file))
            exe_file = Path(tmp) / "CrossPaste-3.0.0-windows-x64-setup.exe"
            exe_file.write_bytes(b"exe")
            with self.assertRaises(ValueError):
                generate_appcast.parse_installer_spec(str(exe_file), kind="portable")
        with self.assertRaises(ValueError):
            generate_appcast.validate_installer_url("https://oss.crosspaste.com/crosspaste.zip")
        with self.assertRaises(ValueError):
            generate_appcast.validate_installer_url(
                "https://oss.crosspaste.com/CrossPaste-setup.exe", kind="portable"
            )
        with self.assertRaises(ValueError):
            generate_appcast.validate_installer_url("file:///C:/CrossPaste.exe")

    def test_portable_zip_appcast_sign_verify_roundtrip(self) -> None:
        priv_b64, pub_b64 = generate_appcast.generate_keypair()
        with tempfile.TemporaryDirectory(prefix="cp-portable-appcast-") as tmp:
            tmp_dir = Path(tmp)
            amd64_zip = tmp_dir / "crosspaste-3.1.0-2-windows-amd64.zip"
            arm64_zip = tmp_dir / "crosspaste-3.1.0-2-windows-arm64.zip"
            amd64_zip.write_bytes(b"PK\x03\x04portable-amd64-payload")
            arm64_zip.write_bytes(b"PK\x03\x04portable-arm64-payload")

            appcast_path = tmp_dir / "appcast-windows-portable.xml"
            rc = generate_appcast.main(
                [
                    "generate",
                    "--kind",
                    "portable",
                    "--version",
                    "3.1.0",
                    "--full-version",
                    "3.1.0.2",
                    "--base-url",
                    "https://oss.crosspaste.com/3.1.0.2",
                    "--installer",
                    str(amd64_zip),
                    "--installer",
                    str(arm64_zip),
                    "--private-key",
                    priv_b64,
                    "--expected-public-key",
                    pub_b64,
                    "--output",
                    str(appcast_path),
                ]
            )
            self.assertEqual(rc, 0)
            self.assertEqual(
                generate_appcast.main(
                    [
                        "verify",
                        "--kind",
                        "portable",
                        "--appcast",
                        str(appcast_path),
                        "--public-key",
                        pub_b64,
                        "--artifacts-dir",
                        str(tmp_dir),
                    ]
                ),
                0,
            )
            # Installer mode verification must reject portable ZIP feed.
            with self.assertRaises(ValueError):
                generate_appcast.verify_appcast_xml(
                    appcast_path,
                    generate_appcast.parse_public_key_raw(pub_b64),
                    artifacts_dir=tmp_dir,
                    kind="installer",
                )


class WindowsPackagingConfigTests(unittest.TestCase):
    def test_msix_manifest_template_invariants(self) -> None:
        template_path = WINDOWS_DIR / "packaging" / "msix" / "AppxManifest.xml.template"
        rendered = (
            template_path.read_text(encoding="utf-8")
            .replace("__IDENTITY_NAME__", "ShenzhenCompileFutureTech.CrossPaste")
            .replace("__VERSION__", "3.0.0.0")
            .replace("__PUBLISHER__", "CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED")
            .replace("__PUBLISHER_DISPLAY_NAME__", "Shenzhen Compile Future Technology Co., Ltd")
            .replace("__ARCH__", "x64")
        )
        root = ET.fromstring(rendered)
        ns = {
            "m": "http://schemas.microsoft.com/appx/manifest/foundation/windows10",
            "uap": "http://schemas.microsoft.com/appx/manifest/uap/windows10",
            "uap3": "http://schemas.microsoft.com/appx/manifest/uap/windows10/3",
            "uap7": "http://schemas.microsoft.com/appx/manifest/uap/windows10/7",
            "uap8": "http://schemas.microsoft.com/appx/manifest/uap/windows10/8",
            "desktop": "http://schemas.microsoft.com/appx/manifest/desktop/windows10",
            "desktop2": "http://schemas.microsoft.com/appx/manifest/desktop/windows10/2",
            "rescap": "http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities",
        }

        identity = root.find("m:Identity", ns)
        self.assertIsNotNone(identity)
        self.assertEqual(identity.attrib["Name"], "ShenzhenCompileFutureTech.CrossPaste")
        self.assertEqual(identity.attrib["Version"], "3.0.0.0")
        self.assertEqual(identity.attrib["ProcessorArchitecture"], "x64")

        resource_langs = [
            node.attrib["Language"]
            for node in root.findall("m:Resources/m:Resource", ns)
        ]
        self.assertEqual(
            resource_langs,
            ["en", "zh-Hans", "zh-Hant", "de", "es", "fa", "fr", "ja", "ko", "pt-BR", "pt"],
        )

        apps = root.findall("m:Applications/m:Application", ns)
        self.assertEqual(len(apps), 1)
        self.assertEqual(apps[0].attrib["Executable"], "CrossPaste.exe")

        visual = apps[0].find("uap:VisualElements", ns)
        self.assertEqual(visual.attrib["AppListEntry"], "default")

        code_page = apps[0].find("uap7:Properties/uap8:ActiveCodePage", ns)
        self.assertEqual(code_page.text, "UTF-8")

        startup_ext = apps[0].find("m:Extensions/desktop:Extension[@Category='windows.startupTask']", ns)
        self.assertIsNotNone(startup_ext)
        self.assertEqual(startup_ext.attrib["Executable"], "CrossPaste.exe")
        self.assertEqual(startup_ext.attrib["EntryPoint"], "Windows.FullTrustApplication")
        startup_task = startup_ext.find("desktop:StartupTask", ns)
        self.assertIsNotNone(startup_task)
        self.assertEqual(startup_task.attrib["TaskId"], "CrossPasteStartupTask")
        self.assertEqual(startup_task.attrib["Enabled"], "false")
        self.assertEqual(startup_task.attrib["DisplayName"], "CrossPaste")

        protocol = apps[0].find("m:Extensions/uap:Extension[@Category='windows.protocol']/uap:Protocol", ns)
        self.assertIsNotNone(protocol)
        self.assertEqual(protocol.attrib["Name"], "crosspaste")

        alias_ext = apps[0].find("m:Extensions/uap3:Extension[@Category='windows.appExecutionAlias']", ns)
        self.assertIsNotNone(alias_ext)
        self.assertEqual(alias_ext.attrib["Executable"], r"bin\crosspaste-cli.exe")
        aliases = {
            node.attrib["Alias"] for node in alias_ext.findall(".//uap8:ExecutionAlias", ns)
        }
        self.assertEqual(aliases, {"crosspaste.exe", "crosspaste-cli.exe"})

        fw = root.find("m:Extensions/desktop2:Extension[@Category='windows.firewallRules']/desktop2:FirewallRules", ns)
        self.assertIsNotNone(fw)
        self.assertEqual(fw.attrib["Executable"], "CrossPaste.exe")
        protos = {rule.attrib["IPProtocol"] for rule in fw.findall("desktop2:Rule", ns)}
        self.assertEqual(protos, {"TCP", "UDP"})

        cap = root.find("m:Capabilities/rescap:Capability", ns)
        self.assertIsNotNone(cap)
        self.assertEqual(cap.attrib["Name"], "runFullTrust")

    def test_inno_setup_script_invariants(self) -> None:
        iss_path = WINDOWS_DIR / "packaging" / "CrossPaste.iss"
        iss_bytes = iss_path.read_bytes()
        self.assertTrue(
            iss_bytes.startswith(b"\xef\xbb\xbf"),
            "CrossPaste.iss must carry a UTF-8 BOM so Inno Setup decodes non-ASCII [CustomMessages] reliably",
        )
        iss_text = iss_bytes.decode("utf-8-sig")
        self.assertIn("AppId={{7E4B6A18-2D9C-4A8F-B1E7-5F9D2C8A3E14}", iss_text)
        self.assertIn('#define MyAppExeName "CrossPaste.exe"', iss_text)
        self.assertIn("PrivilegesRequired=lowest", iss_text)
        self.assertIn("CloseApplications=force", iss_text)
        self.assertIn("CloseApplicationsFilter=*.exe,*.dll", iss_text)
        self.assertNotIn("ValueType: none", iss_text)
        self.assertIn("Check: not IsAdminInstallMode", iss_text)
        self.assertIn("(not IsAdminInstallMode)", iss_text)
        self.assertIn("RegDeleteValue(HKEY_CURRENT_USER, 'Software\\Microsoft\\Windows\\CurrentVersion\\Run', 'CrossPaste')", iss_text)
        self.assertIn('Excludes: "*.pdb"', iss_text)
        self.assertIn('Software\\Classes\\crosspaste', iss_text)
        self.assertIn("--minimize", iss_text)
        self.assertIn("ArchitecturesAllowed=arm64", iss_text)
        self.assertIn("ArchitecturesAllowed=x64compatible", iss_text)
        self.assertIn("#ifdef MySignTool", iss_text)
        self.assertIn("SignTool=crosspaste", iss_text)
        self.assertIn("SignedUninstaller=yes", iss_text)
        self.assertIn("SignToolRetryCount=0", iss_text)
        self.assertIn('#define MySourceDir "..\\dist\\nativeaot-win-x64"', iss_text)
        self.assertIn("#ifdef MyBundledCrossMouse", iss_text)
        self.assertIn('InfoBeforeFile={#MySourceDir}\\LICENSE-CrossMouse.txt', iss_text)
        self.assertIn("[InstallDelete]", iss_text)
        self.assertIn('Name: "{app}\\plugins\\com.crosspaste.mouse"', iss_text)
        self.assertIn('Name: "{app}\\LICENSE-CrossMouse.txt"', iss_text)

        lang_dir = WINDOWS_DIR / "packaging" / "Languages"
        self.assertTrue((lang_dir / "LICENSE.txt").is_file())
        for isl_name in ("ChineseSimplified.isl", "ChineseTraditional.isl", "Farsi.isl"):
            isl_path = lang_dir / isl_name
            self.assertTrue(isl_path.is_file(), f"Missing bundled Inno Setup language file: {isl_path}")
            isl_bytes = isl_path.read_bytes()
            self.assertTrue(
                isl_bytes.startswith(b"\xef\xbb\xbf"),
                f"{isl_name} must start with a UTF-8 BOM for Inno Setup 6 compatibility",
            )
            self.assertIn(f'MessagesFile: "Languages\\{isl_name}"', iss_text)

        for lang_name in (
            "english",
            "chinesesimplified",
            "chinesetraditional",
            "farsi",
            "japanese",
            "korean",
            "german",
            "french",
            "spanish",
            "portuguese",
            "brazilianportuguese",
            "russian",
        ):
            self.assertIn(f'Name: "{lang_name}";', iss_text)
            self.assertIn(f"{lang_name}.AutoStartTask=", iss_text)
            self.assertIn(f"{lang_name}.AddCliToPathTask=", iss_text)

    def test_build_and_verify_script_invariants(self) -> None:
        build_ps1 = (SCRIPTS_DIR / "build.ps1").read_text(encoding="utf-8")
        self.assertIn("AppVersion '$AppVersion' does not match Cargo.toml workspace version", build_ps1)
        self.assertIn("^(0|[1-9][0-9]*)$", build_ps1)
        self.assertIn('$ZipArchTag = if ($Platform -eq "ARM64") { "arm64" } else { "amd64" }', build_ps1)
        self.assertIn('crosspaste-$AppVersion-$RevisionInt-windows-$ZipArchTag.zip', build_ps1)
        self.assertIn('$ZipBinStage = Join-Path $ZipStage "bin"', build_ps1)
        self.assertIn('$ZipAppBinStage = Join-Path $ZipStage "app\\bin"', build_ps1)
        self.assertIn('$RootSparklePub = Join-Path $ZipStage "NetSparkle_Ed25519.pub"', build_ps1)
        self.assertNotIn('(Join-Path $ZipBinStage "NetSparkle_Ed25519.pub")', build_ps1)
        self.assertIn("MsixSignCertPath", build_ps1)
        self.assertRegex(build_ps1, r'CertPath\s+=\s+""')
        self.assertRegex(build_ps1, r'CertPassword\s+=\s+""')
        self.assertRegex(build_ps1, r'CertSha1\s+=\s+""')
        self.assertRegex(build_ps1, r'CertumEmail\s+=\s+""')
        self.assertRegex(build_ps1, r'CertumTotpSecret\s+=\s+""')
        self.assertRegex(build_ps1, r'CertumCard\s+=\s+""')
        self.assertRegex(build_ps1, r'CertumAlias\s+=\s+""')
        self.assertRegex(build_ps1, r'JsignJarPath\s+=\s+""')
        self.assertRegex(build_ps1, r'JsignCacheDir\s+=\s+""')
        self.assertNotIn("& $SignScript -Files @($MsixPath)", build_ps1)
        self.assertIn("& dotnet build $TestProj -c $Configuration", build_ps1)
        self.assertNotIn('--filter "Category!=FfiSmoke"', build_ps1)
        self.assertIn('"/DMySignTool=1"', build_ps1)
        self.assertIn('"/Scrosspaste=$SignToolCmd"', build_ps1)
        self.assertIn("Get-AuthenticodeSignature -LiteralPath $InstallerPath", build_ps1)
        self.assertIn('[string]$PublishMode = "NativeAot"', build_ps1)
        self.assertIn("$BundledCrossMouseDir", build_ps1)
        self.assertIn("$BundledCrossMouseTag", build_ps1)
        self.assertIn("$BundledCrossMouseManifestUrl", build_ps1)
        self.assertIn("bundle_crossmouse.py", build_ps1)
        self.assertIn('"/DMyBundledCrossMouse=1"', build_ps1)
        self.assertIn("Test-ValidTimestampedAuthenticode", build_ps1)
        self.assertIn("LICENSE-CrossMouse.txt", build_ps1)

        verify_ps1 = (SCRIPTS_DIR / "verify-package.ps1").read_text(encoding="utf-8")
        self.assertIn("[switch]$ExpectBundledCrossMouse", verify_ps1)
        self.assertIn("[switch]$ExpectPureAgpl", verify_ps1)
        self.assertIn("Assert-BundledCrossMouseState", verify_ps1)
        self.assertIn('"packaging-channel.txt"', verify_ps1)
        self.assertIn("stale-upgrade-sentinel.tmp", verify_ps1)
        self.assertIn("user-data-sentinel.txt", verify_ps1)
        self.assertIn("Refusing to run -TestInstallerLifecycle", verify_ps1)
        self.assertIn("{7E4B6A18-2D9C-4A8F-B1E7-5F9D2C8A3E14}_is1", verify_ps1)
        self.assertIn("$ResolvedPortableZipPath = (Resolve-Path -LiteralPath $PortableZipPath).Path", verify_ps1)
        self.assertIn("crosspaste-$Version-$trimmedRev-windows-$ZipArchTag.zip", verify_ps1)
        self.assertIn('"bin/CrossPaste.exe"', verify_ps1)
        self.assertIn('"app/bin/crosspaste-cli.exe"', verify_ps1)
        self.assertIn('"bin/bin/crosspaste-cli.exe"', verify_ps1)
        self.assertIn('"bin/NetSparkle_Ed25519.pub"', verify_ps1)
        self.assertIn("$PortableAppcastPath", verify_ps1)
        self.assertIn('$runKeyWrite.DeleteValue("CrossPaste", $false)', verify_ps1)
        self.assertIn('$runKeyWrite.SetValue("CrossPaste", $prevRunValue, $prevRunKind)', verify_ps1)
        self.assertIn("$ResolvedMsixPath = (Resolve-Path -LiteralPath $MsixPath).Path", verify_ps1)
        self.assertIn("$MsixBundlePath", verify_ps1)
        self.assertIn("Assert-MsixArchive", verify_ps1)
        self.assertIn('"appxmetadata/appxbundlemanifest.xml"', verify_ps1)
        self.assertIn('"resources.pri"', verify_ps1)
        self.assertIn('$expectedLangs = @("en", "zh-Hans", "zh-Hant", "de", "es", "fa", "fr", "ja", "ko", "pt-BR", "pt")', verify_ps1)
        self.assertIn("[switch]$TestMsixSideload", verify_ps1)
        self.assertIn("makepri.exe", verify_ps1)
        self.assertIn("Signed uninstaller (unins000.exe) Authenticode verification PASSED", verify_ps1)
        self.assertIn("Get-AppxPackageManifest", verify_ps1)
        self.assertIn("-or $TestMsixSideload", verify_ps1)
        self.assertIn("Remove-Item -LiteralPath $entry.Path -DeleteKey -Force", verify_ps1)
        self.assertNotIn("makeappxExe bundle", verify_ps1)
        self.assertIn("Assert-NoForbiddenArchiveEntries", verify_ps1)
        self.assertIn("Assert-NoForbiddenDirectoryFiles", verify_ps1)
        for forbidden_dll in (
            '"onnxruntime.dll"',
            '"DirectML.dll"',
            '"Microsoft.Windows.AI.MachineLearning.dll"',
            '"Microsoft.Windows.Widgets.dll"',
            '"DWriteCore.dll"',
            '"NPUDetect.dll"',
        ):
            self.assertIn(forbidden_dll, verify_ps1)
        self.assertIn("in-place upgrade failed to remove legacy file", verify_ps1)

        iss_text = (WINDOWS_DIR / "packaging" / "CrossPaste.iss").read_text(encoding="utf-8")
        self.assertIn("[InstallDelete]", iss_text)
        for legacy_cleanup in (
            'Type: files; Name: "{app}\\onnxruntime.dll"',
            'Type: files; Name: "{app}\\DirectML.dll"',
            'Type: files; Name: "{app}\\DWriteCore.dll"',
            'Type: files; Name: "{app}\\Microsoft.Windows.Widgets.dll"',
            'Type: files; Name: "{app}\\Microsoft.Windows.AI.MachineLearning.dll"',
            'Type: files; Name: "{app}\\Microsoft.Windows.Internal.Vision.winmd"',
            'Type: files; Name: "{app}\\Microsoft.Windows.PrivateCommon.winmd"',
            'Type: files; Name: "{app}\\Microsoft.Windows.SemanticSearch.winmd"',
            'Type: files; Name: "{app}\\Microsoft.Windows.Vision.winmd"',
            'Type: files; Name: "{app}\\Microsoft.Windows.VisionInternal.winmd"',
            'Type: files; Name: "{app}\\WindowsAppRuntime.png"',
            'Type: files; Name: "{app}\\NpuDetect\\NPUDetect.dll"',
            'Type: dirifempty; Name: "{app}\\NpuDetect"',
            'Type: files; Name: "{app}\\WindowsAppSdk.AppxDeploymentExtensions.Desktop.dll"',
        ):
            self.assertIn(legacy_cleanup, iss_text)

        package_msix_ps1 = (SCRIPTS_DIR / "package-msix.ps1").read_text(encoding="utf-8")
        self.assertIn("GetUnresolvedProviderPathFromPSPath($OutputPath)", package_msix_ps1)
        self.assertIn('Join-Path $StageDir "resources.pri"', package_msix_ps1)
        self.assertIn('Join-Path $StageDir "packaging-channel.txt"', package_msix_ps1)
        self.assertIn('"packaging-channel.txt"', package_msix_ps1)
        self.assertIn("[switch]$ExpectBundledCrossMouse", package_msix_ps1)
        self.assertIn("[switch]$ExpectPureAgpl", package_msix_ps1)
        self.assertIn('Copy-Item -LiteralPath $AppPri -Destination $ResourcesPri -Force', package_msix_ps1)
        self.assertIn('"resources.pri"', package_msix_ps1)
        self.assertIn('$expectedLangs = @("en", "zh-Hans", "zh-Hant", "de", "es", "fa", "fr", "ja", "ko", "pt-BR", "pt")', package_msix_ps1)

        package_bundle_ps1 = (SCRIPTS_DIR / "package-msix-bundle.ps1").read_text(encoding="utf-8")
        self.assertIn("GetUnresolvedProviderPathFromPSPath($OutputPath)", package_bundle_ps1)
        self.assertIn("& $MakeAppxExe bundle /d $StageDir /p $OutputPath /bv $QuadVersion /o", package_bundle_ps1)
        self.assertIn('"appxmetadata/appxbundlemanifest.xml"', package_bundle_ps1)
        self.assertIn('"NetSparkle_Ed25519.pub"', package_bundle_ps1)
        self.assertIn('"packaging-channel.txt"', package_bundle_ps1)
        self.assertIn("$BundledCrossMouseState", package_bundle_ps1)
        self.assertIn('"resources.pri"', package_bundle_ps1)
        self.assertIn('RequiredArchitectures = @("x64", "arm64")', package_bundle_ps1)
        self.assertIn('$expectedLangs = @("en", "zh-Hans", "zh-Hant", "de", "es", "fa", "fr", "ja", "ko", "pt-BR", "pt")', package_bundle_ps1)

        sign_ps1 = (SCRIPTS_DIR / "sign-binaries.ps1").read_text(encoding="utf-8")
        self.assertIn("TimeStamperCertificate", sign_ps1)
        self.assertIn("CROSSPASTE_CERTUM_MAX_ATTEMPTS", sign_ps1)
        self.assertIn("CROSSPASTE_CERTUM_RETRY_BASE_SEC", sign_ps1)
        self.assertIn("Get-Random -Minimum 0 -Maximum 8", sign_ps1)
        self.assertIn("for ($attempt = 1; $attempt -le $maxAttempts; $attempt++)", sign_ps1)
        self.assertIn("already been used", sign_ps1)

    def test_csproj_assembly_name_and_workflows_are_manual_only(self) -> None:
        csproj = (
            WINDOWS_DIR / "src" / "CrossPaste.Windows" / "CrossPaste.Windows.csproj"
        ).read_text(encoding="utf-8")
        self.assertIn("<AssemblyName>CrossPaste</AssemblyName>", csproj)
        self.assertIn("<RootNamespace>CrossPaste.Windows</RootNamespace>", csproj)
        # Target .NET 10 LTS + CsWinRT 2.3.1 so NativeAOT includes dotnet/runtime#110762
        # (C/C++ ComWrappers AddRef without GC transition, preventing WinUI ReferenceTracker deadlocks).
        self.assertIn("<TargetFramework>net10.0-windows10.0.26100.0</TargetFramework>", csproj)
        self.assertIn("<WindowsSdkPackageVersion>10.0.26100.87</WindowsSdkPackageVersion>", csproj)
        self.assertIn('Include="Microsoft.Windows.CsWinRT" Version="2.3.1"', csproj)
        core_csproj = (
            WINDOWS_DIR / "src" / "CrossPaste.Core" / "CrossPaste.Core.csproj"
        ).read_text(encoding="utf-8")
        self.assertIn("<TargetFramework>net10.0</TargetFramework>", core_csproj)
        tests_csproj = (
            WINDOWS_DIR / "tests" / "CrossPaste.Core.Tests" / "CrossPaste.Core.Tests.csproj"
        ).read_text(encoding="utf-8")
        self.assertIn("<TargetFramework>net10.0</TargetFramework>", tests_csproj)
        # Modular Windows App SDK 1.8 packages omit unused ML (onnxruntime/DirectML), AI, Widgets, and DWriteCore DLLs.
        self.assertIn('Include="Microsoft.WindowsAppSDK.WinUI"', csproj)
        self.assertIn('Include="Microsoft.WindowsAppSDK.Foundation"', csproj)
        self.assertNotIn('Include="Microsoft.WindowsAppSDK"', csproj)

        workflows_dir = REPO_ROOT / ".github" / "workflows"
        for wf in sorted(workflows_dir.glob("windows-*.yml")):
            text = wf.read_text(encoding="utf-8")
            self.assertIn("workflow_dispatch:", text, f"{wf.name} must be workflow_dispatch-only")
            self.assertNotIn("\n  push:", text, f"{wf.name} must not trigger on push")
            self.assertNotIn("\n  pull_request:", text, f"{wf.name} must not trigger on pull_request")

        win_proto_wf = (workflows_dir / "windows-prototype.yml").read_text(encoding="utf-8")
        self.assertIn('dotnet-version: "10.0.x"', win_proto_wf)

        win_release_wf = (workflows_dir / "windows-release.yml").read_text(encoding="utf-8")
        self.assertIn('dotnet-version: "10.0.x"', win_release_wf)
        self.assertIn(
            'ARM64_ENTRY=\'{"platform":"ARM64","arch":"arm64","zip_arch":"arm64","rust_target":"aarch64-pc-windows-msvc","formats":"PortableZip,Installer,Msix","build_msix":true,"run_native_e2e":false}\'',
            win_release_wf,
        )
        self.assertIn("bundle-msix:", win_release_wf)
        self.assertIn("package-msix-bundle.ps1", win_release_wf)
        self.assertIn("MsixBundlePath = $bundlePath", win_release_wf)
        self.assertIn("dist-windows/*.msixbundle", win_release_wf)
        self.assertIn('EXPECTED_STORE_BUNDLE="crosspaste-${VER}-store.msixbundle"', win_release_wf)
        self.assertIn("Microsoft.VisualStudio.Component.VC.Tools.ARM64", win_release_wf)
        self.assertIn("TestMsixSideload", win_release_wf)
        self.assertIn("default: NativeAot", win_release_wf)
        self.assertIn("- SelfContained", win_release_wf)
        self.assertIn("$verifyArgs.RunSmoke = $true", win_release_wf)
        self.assertIn("crossmouse_release_tag:", win_release_wf)
        self.assertIn("crossmouse_manifest_url:", win_release_wf)
        self.assertIn("CROSSMOUSE_GITHUB_TOKEN:", win_release_wf)
        self.assertIn("bundled-plugins.json", win_release_wf)
        self.assertIn("$verifyArgs.ExpectBundledCrossMouse = $true", win_release_wf)
        self.assertIn("$verifyArgs.ExpectPureAgpl = $true", win_release_wf)

        msstore_wf = (workflows_dir / "windows-msstore-publish.yml").read_text(encoding="utf-8")
        self.assertIn("version: v0.4.4", msstore_wf)
        self.assertIn("Publish to Microsoft Store (x64 + ARM64)", msstore_wf)
        self.assertNotIn("arm64", msstore_wf.lower().split("inputs:", 1)[1].split("jobs:", 1)[0])

        publish_sh = (SCRIPTS_DIR / "publish-msstore.sh").read_text(encoding="utf-8")
        self.assertIn('msstore publish "$PACKAGE" --appId "$PRODUCT_ID" --noCommit', publish_sh)
        self.assertIn('msstore submission updateMetadata "$PRODUCT_ID" - < "$PATCHED_FILE"', publish_sh)
        self.assertNotIn("--inputFile", publish_sh)

    def test_publish_msstore_dry_run_validates_manifest_and_whats_new(self) -> None:
        if not shutil.which("bash") or not shutil.which("jq") or not shutil.which("unzip"):
            self.skipTest("bash, jq, and unzip are required to test publish-msstore.sh")

        script = SCRIPTS_DIR / "publish-msstore.sh"
        template = (WINDOWS_DIR / "packaging" / "msix" / "AppxManifest.xml.template").read_text(
            encoding="utf-8"
        )

        # Pick an existing version heading from crates/crosspaste-ui-core/whats-new/en.md.
        en_md = (REPO_ROOT / "crates" / "crosspaste-ui-core" / "whats-new" / "en.md").read_text(
            encoding="utf-8"
        )
        version_header = next(
            line for line in en_md.splitlines() if line.startswith("# [")
        )
        base_ver = version_header.split("[", 1)[1].split("]", 1)[0]

        def make_msix(
            path: Path,
            *,
            manifest_version: str,
            arch: str,
            crlf: bool = False,
            include_resources_pri: bool = True,
            include_channel_marker: bool = True,
            include_sparkle_pub: bool = False,
            extra_entries: int = 0,
        ) -> Path:
            manifest = (
                template.replace("__VERSION__", manifest_version)
                .replace("__IDENTITY_NAME__", "ShenzhenCompileFutureTech.CrossPaste")
                .replace("__PUBLISHER__", "CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED")
                .replace("__PUBLISHER_DISPLAY_NAME__", "Shenzhen Compile Future Technology Co., Ltd")
                .replace("__ARCH__", arch)
            )
            if crlf:
                manifest = manifest.replace("\r\n", "\n").replace("\n", "\r\n")
            with zipfile.ZipFile(path, "w") as zf:
                zf.writestr("AppxManifest.xml", manifest)
                if include_resources_pri:
                    zf.writestr("resources.pri", b"PRI-DATA")
                if include_channel_marker:
                    zf.writestr("packaging-channel.txt", "msstore\n")
                if include_sparkle_pub:
                    zf.writestr("NetSparkle_Ed25519.pub", "AAAA\n")
                for i in range(extra_entries):
                    zf.writestr(f"payload/runtime-assemblies/lib-component-{i:04d}.dll", b"")
            return path

        def make_bundle(
            path: Path,
            *,
            bundle_version: str,
            packages: list[tuple[str, str, Path]],
            crlf: bool = False,
        ) -> Path:
            pkg_lines = []
            for pkg_arch, pkg_ver, pkg_path in packages:
                pkg_lines.append(
                    f'    <Package Type="application" Version="{pkg_ver}" Architecture="{pkg_arch}" FileName="{pkg_path.name}" Offset="0" Size="{pkg_path.stat().st_size}" />'
                )
            bundle_xml = (
                '<?xml version="1.0" encoding="UTF-8" standalone="no"?>\n'
                '<Bundle SchemaVersion="4.0" xmlns="http://schemas.microsoft.com/appx/2013/bundle">\n'
                '  <Identity Name="ShenzhenCompileFutureTech.CrossPaste" Publisher="CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED" Version="'
                + bundle_version
                + '" />\n'
                "  <Packages>\n"
                + "\n".join(pkg_lines)
                + "\n  </Packages>\n"
                "</Bundle>\n"
            )
            if crlf:
                bundle_xml = bundle_xml.replace("\r\n", "\n").replace("\n", "\r\n")
            with zipfile.ZipFile(path, "w") as zf:
                zf.writestr("AppxMetadata/AppxBundleManifest.xml", bundle_xml)
                for _, _, pkg_path in packages:
                    zf.write(pkg_path, arcname=pkg_path.name)
            return path

        with tempfile.TemporaryDirectory(prefix="cp-msstore-test-") as tmp:
            tmp_dir = Path(tmp)
            x64_msix = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-store.x64.msix",
                manifest_version=f"{base_ver}.0",
                arch="x64",
            )
            arm64_msix = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-store.arm64.msix",
                manifest_version=f"{base_ver}.0",
                arch="arm64",
            )
            good_bundle = make_bundle(
                tmp_dir / f"crosspaste-{base_ver}-store.msixbundle",
                bundle_version=f"{base_ver}.0",
                packages=[
                    ("x64", f"{base_ver}.0", x64_msix),
                    ("arm64", f"{base_ver}.0", arm64_msix),
                ],
            )

            # Default mode validates multi-arch x64 + ARM64 .msixbundle via --package.
            proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(good_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, f"stderr={proc.stderr}\nstdout={proc.stdout}")
            self.assertIn(f"Bundle manifest verified: Version={base_ver}.0, Architectures=x64,arm64", proc.stdout)

            # Every section heading in the latest version across all 10 whats-new locales must
            # survive the Store 1490 UTF-16 code-unit limit (no silent section truncation).
            expected_locales = ("de", "en", "es", "fa", "fr", "ja", "ko", "pt", "zh", "zh-Hant")
            headings_by_lang: dict[str, list[str]] = {}
            for lang in expected_locales:
                lang_md = (
                    REPO_ROOT / "crates" / "crosspaste-ui-core" / "whats-new" / f"{lang}.md"
                ).read_text(encoding="utf-8")
                in_section = False
                headings: list[str] = []
                out = ""
                buf = ""

                def flush_buf() -> None:
                    nonlocal out, buf
                    if buf:
                        out = buf if not out else f"{out}\n\n{buf}"
                        buf = ""

                for line in lang_md.splitlines():
                    if line.startswith("# ["):
                        if in_section:
                            break
                        if line.startswith(f"# [{base_ver}]"):
                            in_section = True
                        continue
                    if not in_section:
                        continue
                    if line.startswith("## "):
                        flush_buf()
                        headings.append(line[3:])
                        buf = f"• {line[3:]}"
                    elif line.strip():
                        buf = line if not buf else f"{buf}\n{line}"
                flush_buf()
                self.assertEqual(len(headings), 3, f"Expected 3 headings for {base_ver} in {lang}.md")
                headings_by_lang[lang] = headings
                u16_len = len(out.encode("utf-16-le")) // 2
                self.assertLessEqual(
                    u16_len,
                    1490,
                    f"whats-new/{lang}.md exceeds Store 1490 UTF-16 limit ({u16_len})",
                )
                self.assertIn(f"  {lang:<8} chars=", proc.stdout)
                if lang in ("en", "zh"):
                    for heading in headings:
                        self.assertIn(
                            f"• {heading}",
                            proc.stdout,
                            f"Section '{heading}' from whats-new/{lang}.md was truncated from Store release notes",
                        )

            # Non-UTF-8 Python stdout encoding (e.g. Windows CP1252/GBK pipes) must not crash
            # release-notes emission on emoji or bullet characters.
            cp1252_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(good_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                env={**os.environ, "PYTHONIOENCODING": "cp1252"},
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=False,
            )
            self.assertEqual(
                cp1252_proc.returncode,
                0,
                f"stderr={cp1252_proc.stderr}\nstdout={cp1252_proc.stdout}",
            )
            self.assertEqual(cp1252_proc.stdout, proc.stdout)

            # --msix remains a backwards-compatible alias for --package.
            alias_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--msix",
                    str(good_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(alias_proc.returncode, 0, f"stderr={alias_proc.stderr}\nstdout={alias_proc.stdout}")
            self.assertIn(f"Bundle manifest verified: Version={base_ver}.0, Architectures=x64,arm64", alias_proc.stdout)

            # Download + SHA-256 checksum.txt verification defaults to crosspaste-<ver>-store.msixbundle.
            oss_root = tmp_dir / "oss"
            oss_ver_dir = oss_root / f"{base_ver}.1"
            oss_ver_dir.mkdir(parents=True)
            bundle_dest = oss_ver_dir / f"crosspaste-{base_ver}-store.msixbundle"
            shutil.copy2(good_bundle, bundle_dest)
            bundle_sha = hashlib.sha256(bundle_dest.read_bytes()).hexdigest()
            (oss_ver_dir / "checksum.txt").write_text(
                f"{bundle_sha}  {bundle_dest.name}\n", encoding="utf-8"
            )
            oss_env = dict(
                PATH=f"{Path(sys.executable).parent}:/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin",
                CROSSPASTE_OSS_BASE=oss_root.as_uri(),
            )
            oss_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                env=oss_env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(oss_proc.returncode, 0, f"stderr={oss_proc.stderr}\nstdout={oss_proc.stdout}")
            self.assertIn(f"SHA256 verified: {bundle_sha}", oss_proc.stdout)
            self.assertIn(f"Bundle manifest verified: Version={base_ver}.0, Architectures=x64,arm64", oss_proc.stdout)

            # Windows CI checkouts emit CRLF line endings inside AppxBundleManifest.xml and AppxManifest.xml.
            x64_crlf = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-crlf.x64.msix",
                manifest_version=f"{base_ver}.0",
                arch="x64",
                crlf=True,
            )
            arm64_crlf = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-crlf.arm64.msix",
                manifest_version=f"{base_ver}.0",
                arch="arm64",
                crlf=True,
            )
            crlf_bundle = make_bundle(
                tmp_dir / f"crosspaste-{base_ver}-crlf.msixbundle",
                bundle_version=f"{base_ver}.0",
                packages=[
                    ("x64", f"{base_ver}.0", x64_crlf),
                    ("arm64", f"{base_ver}.0", arm64_crlf),
                ],
                crlf=True,
            )
            crlf_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(crlf_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(crlf_proc.returncode, 0, f"stderr={crlf_proc.stderr}\nstdout={crlf_proc.stdout}")
            self.assertIn(f"Bundle manifest verified: Version={base_ver}.0, Architectures=x64,arm64", crlf_proc.stdout)

            # Passing a single-arch .msix in default bundle mode must be rejected so Partner Center
            # never marks the other architecture PendingDelete by accident.
            single_in_bundle_mode = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(x64_msix),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(single_in_bundle_mode.returncode, 0)
            self.assertIn("AppxBundleManifest.xml", single_in_bundle_mode.stderr)

            # Standalone ARM64 submissions must still be rejected in favor of the combined bundle.
            arm64_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--arch",
                    "arm64",
                    "--package",
                    str(arm64_msix),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(arm64_proc.returncode, 0)
            self.assertIn("PendingDelete", arm64_proc.stderr)

            # A bundle missing arm64 must be rejected.
            x64_only_bundle = make_bundle(
                tmp_dir / f"crosspaste-{base_ver}-x64only.msixbundle",
                bundle_version=f"{base_ver}.0",
                packages=[("x64", f"{base_ver}.0", x64_msix)],
            )
            missing_arm64_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(x64_only_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(missing_arm64_proc.returncode, 0)
            self.assertIn("arm64", missing_arm64_proc.stderr)

            # A bundle with a mismatched inner MSIX architecture must be rejected.
            mismatched_inner_bundle = make_bundle(
                tmp_dir / f"crosspaste-{base_ver}-badinner.msixbundle",
                bundle_version=f"{base_ver}.0",
                packages=[
                    ("x64", f"{base_ver}.0", x64_msix),
                    ("arm64", f"{base_ver}.0", x64_crlf),
                ],
            )
            bad_inner_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(mismatched_inner_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(bad_inner_proc.returncode, 0)
            self.assertIn("expected 'arm64'", bad_inner_proc.stderr)

            # A bundle whose inner MSIX is missing resources.pri or leaks NetSparkle_Ed25519.pub must be rejected.
            no_pri_arm64 = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-nopri.arm64.msix",
                manifest_version=f"{base_ver}.0",
                arch="arm64",
                include_resources_pri=False,
            )
            no_pri_bundle = make_bundle(
                tmp_dir / f"crosspaste-{base_ver}-nopri.msixbundle",
                bundle_version=f"{base_ver}.0",
                packages=[
                    ("x64", f"{base_ver}.0", x64_msix),
                    ("arm64", f"{base_ver}.0", no_pri_arm64),
                ],
            )
            no_pri_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(no_pri_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(no_pri_proc.returncode, 0)
            self.assertIn("resources.pri", no_pri_proc.stderr)

            leaked_sparkle_arm64 = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-sparkle.arm64.msix",
                manifest_version=f"{base_ver}.0",
                arch="arm64",
                include_sparkle_pub=True,
            )
            leaked_sparkle_bundle = make_bundle(
                tmp_dir / f"crosspaste-{base_ver}-sparkle.msixbundle",
                bundle_version=f"{base_ver}.0",
                packages=[
                    ("x64", f"{base_ver}.0", x64_msix),
                    ("arm64", f"{base_ver}.0", leaked_sparkle_arm64),
                ],
            )
            leaked_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(leaked_sparkle_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(leaked_proc.returncode, 0)
            self.assertIn("NetSparkle_Ed25519.pub", leaked_proc.stderr)

            # Missing Store packaging-channel.txt marker must be rejected.
            no_ch_arm64 = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-nochannel.arm64.msix",
                manifest_version=f"{base_ver}.0",
                arch="arm64",
                include_channel_marker=False,
            )
            no_ch_bundle = make_bundle(
                tmp_dir / f"crosspaste-{base_ver}-nochannel.msixbundle",
                bundle_version=f"{base_ver}.0",
                packages=[
                    ("x64", f"{base_ver}.0", x64_msix),
                    ("arm64", f"{base_ver}.0", no_ch_arm64),
                ],
            )
            no_ch_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(no_ch_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(no_ch_proc.returncode, 0)
            self.assertIn("packaging-channel.txt", no_ch_proc.stderr)

            # Non-zero 4th version component must be rejected for Store bundles.
            bad_rev_x64 = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-badrev.x64.msix",
                manifest_version=f"{base_ver}.9",
                arch="x64",
            )
            bad_rev_arm64 = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-badrev.arm64.msix",
                manifest_version=f"{base_ver}.9",
                arch="arm64",
            )
            bad_rev_bundle = make_bundle(
                tmp_dir / f"crosspaste-{base_ver}-badrev.msixbundle",
                bundle_version=f"{base_ver}.9",
                packages=[
                    ("x64", f"{base_ver}.9", bad_rev_x64),
                    ("arm64", f"{base_ver}.9", bad_rev_arm64),
                ],
            )
            bad_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(bad_rev_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(bad_proc.returncode, 0)
            self.assertIn("Store packages must use revision 0", bad_proc.stderr)

            # Legacy single-arch --arch x64 fallback still works and rejects non-x64 manifests.
            legacy_x64_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--arch",
                    "x64",
                    "--msix",
                    str(x64_msix),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(legacy_x64_proc.returncode, 0, f"stderr={legacy_x64_proc.stderr}\nstdout={legacy_x64_proc.stdout}")
            self.assertIn(f"Manifest verified: Version={base_ver}.0, ProcessorArchitecture=x64", legacy_x64_proc.stdout)

            legacy_bad_arch_proc = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.1",
                    "--arch",
                    "x64",
                    "--msix",
                    str(arm64_msix),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(legacy_bad_arch_proc.returncode, 0)
            self.assertIn("expected 'x64'", legacy_bad_arch_proc.stderr)

            # Missing all manifest reader tools (python3/powershell/unzip) must fail closed, never skip verification.
            restricted_bin = tmp_dir / "restricted-bin"
            restricted_bin.mkdir()
            for tool in ("bash", "jq", "awk", "grep", "tr", "cut", "mktemp", "rm", "dirname", "shasum", "sha256sum"):
                resolved = shutil.which(tool)
                if resolved:
                    (restricted_bin / tool).symlink_to(resolved)
            no_reader_proc = subprocess.run(
                [
                    str(restricted_bin / "bash"),
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(good_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                env={"PATH": str(restricted_bin)},
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(no_reader_proc.returncode, 0)
            self.assertIn("Cannot verify Store package manifest", no_reader_proc.stderr)

            # unzip-only fallback (no python3, no powershell.exe) must verify valid bundles and reject invalid ones,
            # AND preserve full UTF-16 release-notes parity across all 10 locales even under LC_ALL=C.
            unzip_only_bin = tmp_dir / "unzip-only-bin"
            unzip_only_bin.mkdir()
            for tool in ("bash", "jq", "awk", "grep", "tr", "cut", "mktemp", "rm", "dirname", "shasum", "sha256sum", "unzip"):
                resolved = shutil.which(tool)
                if resolved:
                    (unzip_only_bin / tool).symlink_to(resolved)
            unzip_good_proc = subprocess.run(
                [
                    str(unzip_only_bin / "bash"),
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(good_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                env={"PATH": str(unzip_only_bin), "LC_ALL": "C"},
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=False,
            )
            self.assertEqual(
                unzip_good_proc.returncode,
                0,
                f"stderr={unzip_good_proc.stderr}\nstdout={unzip_good_proc.stdout}",
            )
            self.assertIn(
                f"Bundle manifest verified: Version={base_ver}.0, Architectures=x64,arm64",
                unzip_good_proc.stdout,
            )
            # Non-Python jq path under LC_ALL=C must match Python UTF-16 lengths and keep all
            # 3 sections for every locale (including multi-byte fa, ja, ko, zh, zh-Hant).
            for lang in expected_locales:
                py_summary_line = next(
                    line for line in proc.stdout.splitlines() if line.startswith(f"  {lang:<8} chars=")
                )
                self.assertIn(
                    py_summary_line,
                    unzip_good_proc.stdout,
                    f"Non-Python LC_ALL=C summary mismatch for {lang}",
                )
            for zh_heading in headings_by_lang["zh"]:
                self.assertIn(f"• {zh_heading}", unzip_good_proc.stdout)
            # Large inner MSIX (>1500 entries so unzip -Z1 output exceeds OS pipe buffer) must not
            # fail with SIGPIPE (141) under pipefail in the unzip-only fallback.
            large_arm64_msix = make_msix(
                tmp_dir / f"crosspaste-{base_ver}-large.arm64.msix",
                manifest_version=f"{base_ver}.0",
                arch="arm64",
                extra_entries=1500,
            )
            large_bundle = make_bundle(
                tmp_dir / f"crosspaste-{base_ver}-large.msixbundle",
                bundle_version=f"{base_ver}.0",
                packages=[
                    ("x64", f"{base_ver}.0", x64_msix),
                    ("arm64", f"{base_ver}.0", large_arm64_msix),
                ],
            )
            unzip_large_proc = subprocess.run(
                [
                    str(unzip_only_bin / "bash"),
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(large_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                env={"PATH": str(unzip_only_bin)},
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(
                unzip_large_proc.returncode,
                0,
                f"stderr={unzip_large_proc.stderr}\nstdout={unzip_large_proc.stdout}",
            )
            self.assertIn(
                f"Bundle manifest verified: Version={base_ver}.0, Architectures=x64,arm64",
                unzip_large_proc.stdout,
            )

            unzip_bad_proc = subprocess.run(
                [
                    str(unzip_only_bin / "bash"),
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(mismatched_inner_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                env={"PATH": str(unzip_only_bin)},
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(unzip_bad_proc.returncode, 0)
            self.assertIn("expected 'arm64'", unzip_bad_proc.stderr)

            # PowerShell fallback must pass archive/work paths via env vars (never as trailing -Command args).
            fake_ps = restricted_bin / "powershell.exe"
            fake_ps.write_text(
                f"#!{sys.executable}\n"
                "import os, sys, zipfile\n"
                "assert len(sys.argv) == 5 and sys.argv[3] == '-Command', f'unexpected argv: {sys.argv}'\n"
                "assert '$env:CROSSPASTE_MSIX_PATH' in sys.argv[4]\n"
                "assert '$env:CROSSPASTE_WORK_DIR' in sys.argv[4]\n"
                "bundle = os.environ['CROSSPASTE_MSIX_PATH']\n"
                "with zipfile.ZipFile(bundle) as zf:\n"
                "    assert 'AppxMetadata/AppxBundleManifest.xml' in zf.namelist()\n"
                "print(f\"Bundle manifest verified: Version={os.environ['CROSSPASTE_EXPECTED_VERSION']}, Architectures=x64,arm64\")\n",
                encoding="utf-8",
            )
            fake_ps.chmod(0o755)
            ps_good_proc = subprocess.run(
                [
                    str(restricted_bin / "bash"),
                    str(script),
                    f"{base_ver}.1",
                    "--package",
                    str(good_bundle),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                    "--dry-run",
                ],
                env={"PATH": str(restricted_bin)},
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(
                ps_good_proc.returncode,
                0,
                f"stderr={ps_good_proc.stderr}\nstdout={ps_good_proc.stdout}",
            )
            self.assertIn(
                f"Bundle manifest verified: Version={base_ver}.0, Architectures=x64,arm64",
                ps_good_proc.stdout,
            )


    def test_publish_msstore_patches_dynamic_listing_locales(self) -> None:
        import json

        script = SCRIPTS_DIR / "publish-msstore.sh"
        template = (
            WINDOWS_DIR / "packaging" / "msix" / "AppxManifest.xml.template"
        ).read_text(encoding="utf-8")
        base_ver = "3.0.0"

        def make_msix(path: Path, *, arch: str) -> Path:
            manifest = (
                template.replace("__VERSION__", f"{base_ver}.0")
                .replace("__IDENTITY_NAME__", "ShenzhenCompileFutureTech.CrossPaste")
                .replace("__PUBLISHER__", "CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED")
                .replace("__PUBLISHER_DISPLAY_NAME__", "Shenzhen Compile Future Technology Co., Ltd")
                .replace("__ARCH__", arch)
            )
            with zipfile.ZipFile(path, "w") as zf:
                zf.writestr("AppxManifest.xml", manifest)
                zf.writestr("resources.pri", b"PRI-DATA")
                zf.writestr("packaging-channel.txt", "msstore\n")
            return path

        with tempfile.TemporaryDirectory(prefix="cp-msstore-locales-") as tmp:
            tmp_dir = Path(tmp)
            x64_msix = make_msix(tmp_dir / f"crosspaste-{base_ver}-store.x64.msix", arch="x64")
            arm64_msix = make_msix(tmp_dir / f"crosspaste-{base_ver}-store.arm64.msix", arch="arm64")
            bundle_path = tmp_dir / f"crosspaste-{base_ver}-store.msixbundle"
            bundle_xml = (
                '<?xml version="1.0" encoding="UTF-8" standalone="no"?>\n'
                '<Bundle SchemaVersion="4.0" xmlns="http://schemas.microsoft.com/appx/2013/bundle">\n'
                f'  <Identity Name="ShenzhenCompileFutureTech.CrossPaste" Publisher="CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED" Version="{base_ver}.0" />\n'
                "  <Packages>\n"
                f'    <Package Type="application" Version="{base_ver}.0" Architecture="x64" FileName="{x64_msix.name}" Offset="0" Size="{x64_msix.stat().st_size}" />\n'
                f'    <Package Type="application" Version="{base_ver}.0" Architecture="arm64" FileName="{arm64_msix.name}" Offset="0" Size="{arm64_msix.stat().st_size}" />\n'
                "  </Packages>\n"
                "</Bundle>\n"
            )
            with zipfile.ZipFile(bundle_path, "w") as zf:
                zf.writestr("AppxMetadata/AppxBundleManifest.xml", bundle_xml)
                zf.write(x64_msix, arcname=x64_msix.name)
                zf.write(arm64_msix, arcname=arm64_msix.name)

            fake_bin = tmp_dir / "fake-bin"
            fake_bin.mkdir()
            fake_msstore = fake_bin / "msstore"
            fake_msstore.write_text(
                f"#!{sys.executable}\n"
                "import os, sys\n"
                "args = sys.argv[1:]\n"
                "log_path = os.environ['FAKE_CALLS_LOG']\n"
                "with open(log_path, 'a', encoding='utf-8') as fh:\n"
                "    fh.write(' '.join(args[:2]) + '\\n')\n"
                "if args[:1] == ['publish']:\n"
                "    sys.exit(0)\n"
                "if args[:2] == ['submission', 'get']:\n"
                "    print('\\x1b[32mFound Pending Submission\\x1b[0m')\n"
                "    print(os.environ['FAKE_SUBMISSION_JSON'])\n"
                "    sys.exit(0)\n"
                "if args[:2] == ['submission', 'updateMetadata']:\n"
                "    assert len(args) == 4 and args[3] == '-', f'expected stdin marker \"-\", got: {args}'\n"
                "    payload = sys.stdin.buffer.read().decode('utf-8')\n"
                "    with open(os.environ['FAKE_PATCHED_OUT'], 'w', encoding='utf-8') as fh:\n"
                "        fh.write(payload)\n"
                "    sys.exit(0)\n"
                "if args[:2] in (['submission', 'publish'], ['submission', 'poll']):\n"
                "    sys.exit(0)\n"
                "sys.stderr.write(f'unexpected msstore args: {args}\\n')\n"
                "sys.exit(2)\n",
                encoding="utf-8",
            )
            fake_msstore.chmod(0o755)

            def run_case(name: str, payload: dict[str, object]) -> tuple[subprocess.CompletedProcess[str], Path, Path]:
                patched_out = tmp_dir / f"{name}-patched.json"
                calls_log = tmp_dir / f"{name}-calls.log"
                env = {
                    **os.environ,
                    "PATH": f"{fake_bin}:{os.environ.get('PATH', '')}",
                    "FAKE_SUBMISSION_JSON": json.dumps(payload),
                    "FAKE_PATCHED_OUT": str(patched_out),
                    "FAKE_CALLS_LOG": str(calls_log),
                }
                proc = subprocess.run(
                    [
                        "bash",
                        str(script),
                        f"{base_ver}.3190",
                        "--package",
                        str(bundle_path),
                        "--product-id",
                        "TEST_PRODUCT_ID",
                    ],
                    env=env,
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    check=False,
                )
                return proc, patched_out, calls_log

            # Case 1: bare "en" + bare "zh" (exact repro of run 51540522349)
            proc1, patched1, log1 = run_case(
                "bare-en-zh",
                {
                    "Status": "PendingCommit",
                    "Listings": {
                        "en": {"BaseListing": {"ReleaseNotes": "old-en"}},
                        "zh": {"BaseListing": {"ReleaseNotes": "old-zh"}},
                    },
                },
            )
            self.assertEqual(proc1.returncode, 0, f"stderr={proc1.stderr}\nstdout={proc1.stdout}")
            data1 = json.loads(patched1.read_text(encoding="utf-8"))
            self.assertIn("Native desktop architecture", data1["Listings"]["en"]["BaseListing"]["ReleaseNotes"])
            self.assertIn("原生桌面架构", data1["Listings"]["zh"]["BaseListing"]["ReleaseNotes"])
            calls1 = log1.read_text(encoding="utf-8")
            self.assertIn("submission updateMetadata", calls1)
            self.assertIn("submission publish", calls1)
            self.assertIn("submission poll", calls1)

            # Case 2: full 12-key multi-language submission (>35 KB JSON passed over stdin)
            padding = "x" * 2600
            multi_listings = {
                key: {"BaseListing": {"ReleaseNotes": f"old-{key}", "Description": f"desc-{key}-{padding}"}}
                for key in (
                    "en-US",
                    "zh-CN",
                    "zh-TW",
                    "zh-Hant",
                    "de-DE",
                    "es-MX",
                    "fa",
                    "fr-FR",
                    "ja",
                    "ko-KR",
                    "pt-BR",
                    "pt-PT",
                )
            }
            proc2, patched2, _ = run_case(
                "multi-12",
                {
                    "Status": "PendingCommit",
                    "Listings": multi_listings,
                },
            )
            self.assertEqual(proc2.returncode, 0, f"stderr={proc2.stderr}\nstdout={proc2.stdout}")
            raw_patched2 = patched2.read_text(encoding="utf-8")
            self.assertGreater(len(raw_patched2), 35_000, "expected >35 KB submission payload over stdin")
            data2 = json.loads(raw_patched2)
            expected_markers = {
                "en-US": "Native desktop architecture",
                "zh-CN": "原生桌面架构",
                "zh-TW": "原生桌面架構",
                "zh-Hant": "原生桌面架構",
                "de-DE": "Native Desktop-Architektur",
                "es-MX": "Arquitectura nativa",
                "fa": "معماری بومی دسکتاپ",
                "fr-FR": "Architecture native",
                "ja": "ネイティブデスクトップ構成",
                "ko-KR": "네이티브 데스크톱 아키텍처",
                "pt-BR": "Arquitetura nativa",
                "pt-PT": "Arquitetura nativa",
            }
            for key, marker in expected_markers.items():
                notes = data2["Listings"][key]["BaseListing"]["ReleaseNotes"]
                self.assertIn(marker, notes, f"wrong release notes patched for {key}")
                self.assertLessEqual(len(notes.encode("utf-16-le")) // 2, 1490)
            # Traditional Chinese must never receive Simplified Chinese copy.
            self.assertNotIn("原生桌面架构", data2["Listings"]["zh-TW"]["BaseListing"]["ReleaseNotes"])
            self.assertNotIn("原生桌面架构", data2["Listings"]["zh-Hant"]["BaseListing"]["ReleaseNotes"])

            # Case 3: valid locale without dedicated translation ("it-it") falls back to English
            proc3, patched3, _ = run_case(
                "fallback-it",
                {
                    "Status": "PendingCommit",
                    "Listings": {
                        "it-it": {"BaseListing": {"ReleaseNotes": "old-it"}},
                    },
                },
            )
            self.assertEqual(proc3.returncode, 0, f"stderr={proc3.stderr}\nstdout={proc3.stdout}")
            self.assertIn("falling back to 'en'", proc3.stderr)
            data3 = json.loads(patched3.read_text(encoding="utf-8"))
            self.assertIn("Native desktop architecture", data3["Listings"]["it-it"]["BaseListing"]["ReleaseNotes"])

            # Case 4: empty .Listings and null BaseListing fail closed without calling updateMetadata
            proc4a, patched4a, _ = run_case(
                "empty-listings",
                {"Status": "PendingCommit", "Listings": {}},
            )
            self.assertNotEqual(proc4a.returncode, 0)
            self.assertFalse(patched4a.exists())

            proc4b, patched4b, _ = run_case(
                "null-base-listing",
                {
                    "Status": "PendingCommit",
                    "Listings": {
                        "en-us": {"BaseListing": None},
                        "bad key!": {"BaseListing": {"ReleaseNotes": "nope"}},
                    },
                },
            )
            self.assertNotEqual(proc4b.returncode, 0)
            self.assertIn("en-us", proc4b.stderr)
            self.assertIn("bad key!", proc4b.stderr)
            self.assertFalse(patched4b.exists())

            # Case 5: native Windows python3.exe / jq.exe emitting CRLF under Git Bash
            real_jq = shutil.which("jq")
            assert real_jq is not None
            crlf_bin = tmp_dir / "crlf-bin"
            crlf_bin.mkdir()
            shutil.copy2(fake_msstore, crlf_bin / "msstore")

            crlf_py = crlf_bin / "python3"
            crlf_py.write_text(
                f"#!{sys.executable}\n"
                "import subprocess, sys\n"
                f"proc = subprocess.run([{sys.executable!r}, *sys.argv[1:]], capture_output=True)\n"
                "sys.stdout.buffer.write(proc.stdout.replace(b'\\n', b'\\r\\n'))\n"
                "sys.stderr.buffer.write(proc.stderr)\n"
                "sys.exit(proc.returncode)\n",
                encoding="utf-8",
            )
            crlf_py.chmod(0o755)

            crlf_jq = crlf_bin / "jq"
            crlf_jq.write_text(
                f"#!{sys.executable}\n"
                "import subprocess, sys\n"
                f"proc = subprocess.run([{real_jq!r}, *sys.argv[1:]], capture_output=True)\n"
                "sys.stdout.buffer.write(proc.stdout.replace(b'\\n', b'\\r\\n'))\n"
                "sys.stderr.buffer.write(proc.stderr)\n"
                "sys.exit(proc.returncode)\n",
                encoding="utf-8",
            )
            crlf_jq.chmod(0o755)

            patched5 = tmp_dir / "crlf-patched.json"
            calls5 = tmp_dir / "crlf-calls.log"
            env5 = {
                **os.environ,
                "PATH": f"{crlf_bin}:{os.environ.get('PATH', '')}",
                "FAKE_SUBMISSION_JSON": json.dumps(
                    {
                        "Status": "PendingCommit",
                        "Listings": {
                            "en": {"BaseListing": {"ReleaseNotes": "old-en"}},
                            "zh": {"BaseListing": {"ReleaseNotes": "old-zh"}},
                            "it-it": {"BaseListing": {"ReleaseNotes": "old-it"}},
                        },
                    }
                ),
                "FAKE_PATCHED_OUT": str(patched5),
                "FAKE_CALLS_LOG": str(calls5),
            }
            proc5 = subprocess.run(
                [
                    "bash",
                    str(script),
                    f"{base_ver}.3190",
                    "--package",
                    str(bundle_path),
                    "--product-id",
                    "TEST_PRODUCT_ID",
                ],
                env=env5,
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=False,
            )
            self.assertEqual(proc5.returncode, 0, f"stderr={proc5.stderr}\nstdout={proc5.stdout}")
            self.assertIn("falling back to 'en'", proc5.stderr)
            data5 = json.loads(patched5.read_text(encoding="utf-8"))
            self.assertIn("Native desktop architecture", data5["Listings"]["en"]["BaseListing"]["ReleaseNotes"])
            self.assertIn("原生桌面架构", data5["Listings"]["zh"]["BaseListing"]["ReleaseNotes"])
            self.assertNotIn("\r", data5["Listings"]["zh"]["BaseListing"]["ReleaseNotes"])


class MsStoreListingsUpdateTests(unittest.TestCase):
    @staticmethod
    def _load_module():
        import importlib.util
        import sys

        script = SCRIPTS_DIR / "update-msstore-listings.py"
        spec = importlib.util.spec_from_file_location("update_msstore_listings", script)
        assert spec is not None and spec.loader is not None
        module = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
        return module

    @staticmethod
    def _tiny_png() -> bytes:
        return b"\x89PNG\r\n\x1a\n" + b"\x00" * 32

    def _write_pack(self, root: Path, *, locales: dict[str, object] | None = None, as_zip: bool = False) -> Path:
        import zipfile

        pack_dir = root / "pack"
        pack_dir.mkdir(parents=True, exist_ok=True)
        if locales is None:
            locales = {
                "en": {
                    "Title": "CrossPaste",
                    "Description": "Universal clipboard",
                    "Features": ["LAN sync"],
                    "Keywords": ["clipboard"],
                    "ReleaseNotes": "v3.0.0 notes",
                    "CopyrightAndTrademarkInfo": "Copyright CrossPaste",
                    "DevStudio": "CrossPaste",
                    "Images": [{"file": "screenshots/en/01.png", "caption": "Search strip"}],
                },
                "zh": {
                    "Title": "CrossPaste",
                    "Description": "跨设备剪贴板",
                    "Features": ["局域网同步"],
                    "Keywords": ["剪贴板"],
                    "ReleaseNotes": "v3.0.0 更新",
                    "CopyrightAndTrademarkInfo": "Copyright CrossPaste",
                    "DevStudio": "CrossPaste",
                    "Images": [{"file": "screenshots/zh/01.png", "caption": "搜索栏"}],
                },
                "zh-hant": {
                    "Title": "CrossPaste",
                    "Description": "跨裝置剪貼簿",
                    "Features": ["區網同步"],
                    "Keywords": ["剪貼簿"],
                    "ReleaseNotes": "v3.0.0 更新",
                    "CopyrightAndTrademarkInfo": "Copyright CrossPaste",
                    "DevStudio": "CrossPaste",
                    "Images": [{"file": "screenshots/zh-Hant/01.png", "caption": "搜尋列"}],
                },
            }
        (pack_dir / "listings.json").write_text(json.dumps(locales, ensure_ascii=False), encoding="utf-8")
        for loc_spec in locales.values():
            if not isinstance(loc_spec, dict):
                continue
            for img in loc_spec.get("Images", []):
                if isinstance(img, dict) and isinstance(img.get("file"), str) and ".." not in img["file"] and not img["file"].startswith("/"):
                    target = pack_dir / img["file"]
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_bytes(self._tiny_png())
        if not as_zip:
            return pack_dir
        zip_path = root / "pack.zip"
        with zipfile.ZipFile(zip_path, "w") as zf:
            for item in pack_dir.rglob("*"):
                if item.is_file():
                    zf.write(item, item.relative_to(pack_dir).as_posix())
        return zip_path

    def test_workflow_invariants(self) -> None:
        wf_path = REPO_ROOT / ".github" / "workflows" / "windows-msstore-listings.yml"
        wf = wf_path.read_text(encoding="utf-8")
        self.assertIn("workflow_dispatch:", wf)
        self.assertNotIn("\n  push:", wf)
        self.assertNotIn("\n  pull_request:", wf)
        self.assertIn("environment: msstore-publish", wf)
        self.assertIn("runs-on: ubuntu-latest", wf)
        self.assertIn("group: windows-msstore-publish", wf)
        self.assertIn("contents: write", wf)
        self.assertIn("update-msstore-listings.py", wf)
        commit_block = wf.split("commit:", 1)[1].split("dry_run:", 1)[0]
        self.assertIn("default: false", commit_block)

    def test_pack_validation_accepts_zip_and_rejects_bad_inputs(self) -> None:
        mod = self._load_module()
        with tempfile.TemporaryDirectory(prefix="cp-listings-pack-") as tmp:
            root = Path(tmp)
            zip_path = self._write_pack(root, as_zip=True)
            validated = mod.load_and_validate_pack(zip_path)
            self.assertEqual([item.locale_key for item in validated], ["en", "zh", "zh-hant"])
            self.assertEqual(validated[0].images[0].zip_name, "msstore-v3-en-01.png")

            # Missing PNG
            bad_missing = root / "bad_missing"
            self._write_pack(bad_missing)
            (bad_missing / "pack" / "screenshots" / "en" / "01.png").unlink()
            with self.assertRaises(ValueError):
                mod.load_and_validate_pack(bad_missing / "pack")

            # Invalid PNG header
            bad_png = root / "bad_png"
            self._write_pack(bad_png)
            (bad_png / "pack" / "screenshots" / "en" / "01.png").write_bytes(b"not-a-png")
            with self.assertRaises(ValueError):
                mod.load_and_validate_pack(bad_png / "pack")

            # Path traversal
            bad_trav = root / "bad_trav"
            self._write_pack(
                bad_trav,
                locales={
                    "en": {
                        "Title": "CrossPaste",
                        "Description": "desc",
                        "Features": ["feat"],
                        "Keywords": [],
                        "ReleaseNotes": "notes",
                        "Images": [{"file": "../secret.png", "caption": "bad"}],
                    }
                },
            )
            with self.assertRaises(ValueError):
                mod.load_and_validate_pack(bad_trav / "pack")

            # Release notes > 1490 UTF-16 code units (emoji counts as 2 UTF-16 code units)
            bad_rn = root / "bad_rn"
            self._write_pack(
                bad_rn,
                locales={
                    "en": {
                        "Title": "CrossPaste",
                        "Description": "desc",
                        "Features": ["feat"],
                        "Keywords": [],
                        "ReleaseNotes": "🚀" * 746,  # 1492 UTF-16 units (astral emoji = 2 units each)
                        "Images": [{"file": "screenshots/en/01.png", "caption": "ok"}],
                    }
                },
            )
            with self.assertRaises(ValueError):
                mod.load_and_validate_pack(bad_rn / "pack")

    def test_patch_submission_is_idempotent_and_guards_pending_packages(self) -> None:
        import zipfile

        mod = self._load_module()
        with tempfile.TemporaryDirectory(prefix="cp-listings-patch-") as tmp:
            root = Path(tmp)
            pack = mod.load_and_validate_pack(self._write_pack(root))
            baseline = {
                "Id": "sub-1",
                "Status": "PendingCommit",
                "ApplicationPackages": [
                    {"FileName": "crosspaste-3.0.0.msixbundle", "FileStatus": "Uploaded"},
                ],
                "Listings": {
                    "en": {
                        "BaseListing": {
                            "Title": None,
                            "Images": [
                                {"FileName": "logo.png", "FileStatus": "Uploaded", "ImageType": "StoreLogoSquare"},
                                {"FileName": "old.png", "FileStatus": "Uploaded", "ImageType": "Screenshot"},
                                {"FileName": "stale-draft.png", "FileStatus": "PendingUpload", "ImageType": "Screenshot"},
                            ],
                        },
                        "PlatformOverrides": {},
                    },
                    "zh": {
                        "BaseListing": {
                            "Title": "CrossPaste",
                            "Images": [],
                        },
                        "PlatformOverrides": {},
                    },
                },
            }

            patched, summary = mod.patch_submission_listings(baseline, pack)
            self.assertEqual(summary.updated_locales, ["en", "zh"])
            self.assertEqual(summary.added_locales, ["zh-hant"])
            self.assertEqual(summary.deleted_screenshots, 1)
            self.assertEqual(len(summary.uploaded_images), 3)

            # Existing Titles preserved verbatim; new locale gets Title from pack.
            self.assertIsNone(patched["Listings"]["en"]["BaseListing"]["Title"])
            self.assertEqual(patched["Listings"]["zh"]["BaseListing"]["Title"], "CrossPaste")
            self.assertEqual(patched["Listings"]["zh-hant"]["BaseListing"]["Title"], "CrossPaste")

            # Non-Screenshot preserved; Uploaded Screenshot marked PendingDelete; stale PendingUpload dropped.
            en_images = patched["Listings"]["en"]["BaseListing"]["Images"]
            self.assertEqual(
                [(i["FileName"], i["FileStatus"], i["ImageType"]) for i in en_images],
                [
                    ("logo.png", "Uploaded", "StoreLogoSquare"),
                    ("old.png", "PendingDelete", "Screenshot"),
                    ("msstore-v3-en-01.png", "PendingUpload", "Screenshot"),
                ],
            )

            # ZIP entries match PendingUpload names 1:1.
            zip_out = root / "upload.zip"
            mod.build_upload_zip(summary.uploaded_images, zip_out)
            with zipfile.ZipFile(zip_out, "r") as zf:
                self.assertEqual(
                    sorted(zf.namelist()),
                    ["msstore-v3-en-01.png", "msstore-v3-zh-01.png", "msstore-v3-zh-hant-01.png"],
                )

            # Re-running on the patched draft drops previous PendingUpload entries idempotently.
            patched2, summary2 = mod.patch_submission_listings(patched, pack)
            self.assertEqual(summary2.deleted_screenshots, 0)
            self.assertEqual(
                len([i for i in patched2["Listings"]["en"]["BaseListing"]["Images"] if i["FileStatus"] == "PendingUpload"]),
                1,
            )

            # Fail closed when an application package is PendingUpload.
            pkg_pending = json.loads(json.dumps(baseline))
            pkg_pending["ApplicationPackages"][0]["FileStatus"] = "PendingUpload"
            with self.assertRaises(RuntimeError):
                mod.patch_submission_listings(pkg_pending, pack)

            # Fail closed when re-updating with fewer locales leaves omitted PendingUpload screenshots.
            en_only = [item for item in pack if item.locale_key == "en"]
            with self.assertRaisesRegex(RuntimeError, "msstore-v3-zh-01.png"):
                mod.patch_submission_listings(patched, en_only)

            # Fail closed when a non-Screenshot asset (e.g. StoreLogoSquare) stays PendingUpload.
            logo_pending = json.loads(json.dumps(baseline))
            logo_pending["Listings"]["en"]["BaseListing"]["Images"][0]["FileStatus"] = "PendingUpload"
            with self.assertRaisesRegex(RuntimeError, "logo.png"):
                mod.patch_submission_listings(logo_pending, pack)

            # Fail closed when a PlatformOverrides image stays PendingUpload.
            override_pending = json.loads(json.dumps(baseline))
            override_pending["Listings"]["en"]["PlatformOverrides"] = {
                "Windows10": {
                    "Images": [
                        {"FileName": "win10-shot.png", "FileStatus": "PendingUpload", "ImageType": "Screenshot"}
                    ]
                }
            }
            with self.assertRaisesRegex(RuntimeError, "win10-shot.png"):
                mod.patch_submission_listings(override_pending, pack)

            # Uploaded trailer with videoFileId and imageList[].id (no fileStatus) is allowed.
            uploaded_trailer = json.loads(json.dumps(baseline))
            uploaded_trailer["Trailers"] = [
                {
                    "Id": "1158943556954955699",
                    "VideoFileName": "Trailers\\uploaded.mp4",
                    "VideoFileId": "1159761554639123258",
                    "TrailerAssets": {
                        "en-us": {
                            "Title": "Demo",
                            "ImageList": [
                                {
                                    "FileName": "Images\\uploaded-thumb.png",
                                    "Id": "1155546904097346923",
                                }
                            ],
                        }
                    },
                }
            ]
            mod.patch_submission_listings(uploaded_trailer, pack)

            # Un-uploaded trailer video (missing videoFileId, no fileStatus) must fail closed.
            pending_trailer_video = json.loads(json.dumps(uploaded_trailer))
            pending_trailer_video["Trailers"][0]["VideoFileName"] = "Trailers\\demo.mp4"
            pending_trailer_video["Trailers"][0].pop("VideoFileId")
            with self.assertRaisesRegex(RuntimeError, r"demo\.mp4"):
                mod.patch_submission_listings(pending_trailer_video, pack)

            # Uploaded trailer video with un-uploaded thumbnail (missing id, no fileStatus) must fail closed.
            pending_trailer_thumb = json.loads(json.dumps(uploaded_trailer))
            pending_trailer_thumb["Trailers"][0]["TrailerAssets"]["en-us"]["ImageList"][0] = {
                "FileName": "Images\\thumb.png",
            }
            with self.assertRaisesRegex(RuntimeError, r"thumb\.png"):
                mod.patch_submission_listings(pending_trailer_thumb, pack)

    def test_mocked_http_draft_commit_sas_encoding_and_redaction(self) -> None:
        import contextlib
        import io
        from unittest import mock

        mod = self._load_module()
        with tempfile.TemporaryDirectory(prefix="cp-listings-http-") as tmp:
            pack = mod.load_and_validate_pack(self._write_pack(Path(tmp)))
            secret = "super-secret-value"
            token = "super-secret-token"
            raw_sas = "https://blob.example.test/container/blob?sv=2024&sig=abc+def%2Bghi&sp=rwl"

            def run_flow(
                commit: bool,
                pending_status: str | None = None,
                final_poll_status: str = "PreProcessing",
                pending_listings: dict[str, object] | None = None,
                listings_override=None,
            ):
                calls: list[tuple[str, str, dict[str, str]]] = []
                status_checks = 0

                def fake_urlopen(req, timeout=120):
                    nonlocal status_checks
                    url = req.full_url
                    method = req.get_method()
                    headers = {k.lower(): v for k, v in req.header_items()}
                    calls.append((method, url, headers))

                    if "oauth2/token" in url:
                        body = json.dumps({"access_token": token})
                    elif method == "GET" and url.endswith("/applications/PROD123"):
                        payload = (
                            {"pendingApplicationSubmission": {"id": "sub-99"}}
                            if pending_status
                            else {"pendingApplicationSubmission": None}
                        )
                        body = json.dumps(payload)
                    elif method == "GET" and url.endswith("/submissions/sub-99"):
                        body = json.dumps(
                            {
                                "id": "sub-99",
                                "status": pending_status,
                                "statusDetails": {"errors": []},
                                "applicationPackages": [],
                                "listings": pending_listings or {},
                            }
                        )
                    elif method == "POST" and url.endswith("/submissions"):
                        body = json.dumps(
                            {
                                "id": "sub-1",
                                "status": "PendingCommit",
                                "fileUploadUrl": raw_sas,
                                "applicationPackages": [],
                                "listings": {},
                            }
                        )
                    elif method == "PUT" and url.endswith("/submissions/sub-1"):
                        body = json.dumps({"id": "sub-1", "status": "PendingCommit", "fileUploadUrl": raw_sas})
                    elif method == "PUT" and url.startswith("https://blob.example.test/"):
                        self.assertEqual(headers.get("x-ms-blob-type"), "BlockBlob")
                        self.assertEqual(url, "https://blob.example.test/container/blob?sv=2024&sig=abc%2Bdef%2Bghi&sp=rwl")
                        body = ""
                    elif method == "POST" and url.endswith("/commit"):
                        body = "{}"
                    elif method == "GET" and url.endswith("/status"):
                        status_checks += 1
                        body = json.dumps(
                            {
                                "status": "CommitStarted" if status_checks == 1 else final_poll_status,
                                "statusDetails": {"errors": []},
                            }
                        )
                    else:
                        raise AssertionError(f"Unexpected HTTP call: {method} {url}")

                    class Resp:
                        status = 200

                        def read(self_inner):
                            return body.encode("utf-8")

                        def __enter__(self_inner):
                            return self_inner

                        def __exit__(self_inner, *exc):
                            return False

                    return Resp()

                buf = io.StringIO()
                with (
                    mock.patch.object(mod.urllib.request, "urlopen", side_effect=fake_urlopen),
                    mock.patch.object(mod.time, "sleep", return_value=None),
                    contextlib.redirect_stdout(buf),
                ):
                    try:
                        result = mod.run_live_update(
                            product_id="PROD123",
                            listings=pack if listings_override is None else listings_override,
                            commit=commit,
                            poll_interval_seconds=0,
                            poll_timeout_seconds=10,
                            tenant_id="tenant-1",
                            client_id="client-1",
                            client_secret=secret,
                        )
                    except Exception:
                        setattr(self, "_last_calls", calls)
                        raise
                out = buf.getvalue()
                self.assertNotIn(secret, out)
                self.assertNotIn(token, out)
                self.assertNotIn("sig=", out)
                return result, calls

            draft_res, draft_calls = run_flow(commit=False)
            self.assertFalse(draft_res["committed"])
            self.assertFalse(any(url.endswith("/commit") for _, url, _ in draft_calls))

            commit_res, commit_calls = run_flow(commit=True)
            self.assertTrue(commit_res["committed"])
            self.assertEqual(commit_res["status"], "PreProcessing")
            self.assertTrue(any(url.endswith("/commit") for _, url, _ in commit_calls))

            # Canceled, failed, uncommitted, or unknown statuses with empty errors must fail closed.
            for bad_status in ("Canceled", "PreProcessingFailed", "PendingCommit", "UnknownFutureState"):
                with self.assertRaisesRegex(RuntimeError, bad_status):
                    run_flow(commit=True, final_poll_status=bad_status)

            # Reused PendingCommit draft with uncovered PendingUpload image must abort before any PUT.
            with self.assertRaisesRegex(RuntimeError, "msstore-v3-zh-01.png"):
                run_flow(
                    commit=False,
                    pending_status="PendingCommit",
                    pending_listings={
                        "zh": {
                            "baseListing": {
                                "images": [
                                    {
                                        "fileName": "msstore-v3-zh-01.png",
                                        "fileStatus": "PendingUpload",
                                        "imageType": "Screenshot",
                                    }
                                ]
                            },
                            "platformOverrides": {},
                        }
                    },
                    listings_override=[item for item in pack if item.locale_key == "en"],
                )
            self.assertFalse(any(method == "PUT" for method, _, _ in self._last_calls))

            # Active non-PendingCommit submission must fail closed.
            for active_status in ("Certification", "PreProcessing", "Release"):
                with self.assertRaises(RuntimeError):
                    run_flow(commit=False, pending_status=active_status)

    def test_repo_msstore_pack_and_text_only_compliance_updates(self) -> None:
        import contextlib
        import io
        from unittest import mock

        mod = self._load_module()
        repo_pack = REPO_ROOT / "apps" / "windows" / "packaging" / "msstore"
        listings = mod.load_and_validate_pack(repo_pack)
        sub_cfg = mod.load_and_validate_submission_config(repo_pack)

        self.assertEqual(
            [item.locale_key for item in listings],
            ["en", "zh", "zh-hant", "de", "es", "fa", "fr", "ja", "ko", "pt-br"],
        )
        self.assertIsNotNone(sub_cfg)
        assert sub_cfg is not None
        self.assertIs(sub_cfg.has_external_in_app_products, True)
        self.assertIn("10.8.2", sub_cfg.notes_for_certification or "")
        self.assertIn("AGPL-3.0", sub_cfg.notes_for_certification or "")
        self.assertIn("CrossMouse", sub_cfg.notes_for_certification or "")

        for item in listings:
            self.assertIsNone(item.images, f"{item.locale_key} should omit Images to preserve Store screenshots")
            self.assertIsNone(item.release_notes, f"{item.locale_key} should omit ReleaseNotes to preserve release notes")
            self.assertIn("AGPL-3.0", item.description)
            self.assertIn("CrossMouse", item.description)
            self.assertIn("https://crosspaste.com", item.description)
            self.assertTrue(any("CrossMouse" in feat for feat in item.features))

        # Patch PascalCase submission: preserves Uploaded screenshots + existing ReleaseNotes,
        # applies HasExternalInAppProducts and NotesForCertification.
        pascal_baseline = {
            "Id": "sub-pascal",
            "Status": "PendingCommit",
            "HasExternalInAppProducts": False,
            "NotesForCertification": "old notes",
            "ApplicationPackages": [
                {"FileName": "crosspaste-3.0.1.msixbundle", "FileStatus": "Uploaded"},
            ],
            "Listings": {
                loc: {
                    "BaseListing": {
                        "Title": None if loc == "en" else "CrossPaste",
                        "ReleaseNotes": f"existing-{loc}-notes",
                        "Images": [
                            {
                                "FileName": f"existing-{loc}-01.png",
                                "FileStatus": "Uploaded",
                                "ImageType": "Screenshot",
                            }
                        ],
                    },
                    "PlatformOverrides": {},
                }
                for loc in ("en", "zh", "zh-hant", "de", "es", "fa", "fr", "ja", "ko", "pt-br")
            },
        }
        patched, summary = mod.patch_submission_listings(pascal_baseline, listings, submission_config=sub_cfg)
        self.assertEqual(len(summary.updated_locales), 10)
        self.assertEqual(summary.added_locales, [])
        self.assertEqual(len(summary.preserved_screenshot_locales), 10)
        self.assertEqual(summary.deleted_screenshots, 0)
        self.assertEqual(summary.uploaded_images, [])
        self.assertIs(summary.has_external_in_app_products, True)
        self.assertTrue(summary.updated_notes_for_certification)
        self.assertIs(patched["HasExternalInAppProducts"], True)
        self.assertEqual(patched["NotesForCertification"], sub_cfg.notes_for_certification)
        self.assertEqual(patched["Listings"]["en"]["BaseListing"]["ReleaseNotes"], "existing-en-notes")
        self.assertEqual(
            patched["Listings"]["en"]["BaseListing"]["Images"][0]["FileStatus"],
            "Uploaded",
        )

        # Adding a brand-new locale without Images must fail closed.
        missing_loc_baseline = json.loads(json.dumps(pascal_baseline))
        del missing_loc_baseline["Listings"]["pt-br"]
        with self.assertRaisesRegex(ValueError, "pt-br"):
            mod.patch_submission_listings(missing_loc_baseline, listings, submission_config=sub_cfg)

        # Text-only update must fail closed when a reused draft already holds an uncovered PendingUpload screenshot.
        pending_img_baseline = json.loads(json.dumps(pascal_baseline))
        pending_img_baseline["Listings"]["en"]["BaseListing"]["Images"].append(
            {
                "FileName": "orphan-pending.png",
                "FileStatus": "PendingUpload",
                "ImageType": "Screenshot",
            }
        )
        with self.assertRaisesRegex(RuntimeError, "orphan-pending.png"):
            mod.patch_submission_listings(pending_img_baseline, listings, submission_config=sub_cfg)

        # Explicit empty Images list must fail closed so screenshots cannot be wiped accidentally.
        with tempfile.TemporaryDirectory(prefix="cp-listings-empty-img-") as tmp:
            root = Path(tmp)
            self._write_pack(
                root,
                locales={
                    "en": {
                        "Title": "CrossPaste",
                        "Description": "desc",
                        "Features": ["feat"],
                        "Keywords": [],
                        "Images": [],
                    }
                },
            )
            with self.assertRaisesRegex(ValueError, "Images must contain 1"):
                mod.load_and_validate_pack(root / "pack")

        # Invalid submission.json keys / types / explicit nulls must fail closed.
        with self.assertRaisesRegex(ValueError, "Unsupported key"):
            mod.validate_submission_config({"hasExternalInAppProduct": True})
        with self.assertRaisesRegex(ValueError, "must be a boolean"):
            mod.validate_submission_config({"hasExternalInAppProducts": "true"})
        with self.assertRaisesRegex(ValueError, "must be a boolean"):
            mod.validate_submission_config({"hasExternalInAppProducts": None, "notesForCertification": "valid"})
        with self.assertRaisesRegex(ValueError, "non-empty string"):
            mod.validate_submission_config({"notesForCertification": "   "})
        with self.assertRaisesRegex(ValueError, "non-empty string"):
            mod.validate_submission_config({"hasExternalInAppProducts": True, "notesForCertification": None})

        # Embedded JSON null root fails closed; explicit --submission-config overrides corrupt embedded JSON.
        with tempfile.TemporaryDirectory(prefix="cp-listings-subcfg-") as tmp:
            root = Path(tmp)
            pack_dir = self._write_pack(root)
            (pack_dir / "submission.json").write_text("null", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "JSON object"):
                mod.load_and_validate_submission_config(pack_dir)

            (pack_dir / "submission.json").write_text("{invalid json", encoding="utf-8")
            override_cfg = root / "override.json"
            override_cfg.write_text(json.dumps({"hasExternalInAppProducts": True}), encoding="utf-8")
            validated_pack = mod.load_and_validate_pack(pack_dir)
            self.assertEqual(len(validated_pack), 3)
            loaded_override = mod.load_and_validate_submission_config(pack_dir, explicit_path=override_cfg)
            self.assertIsNotNone(loaded_override)
            assert loaded_override is not None
            self.assertIs(loaded_override.has_external_in_app_products, True)

        # Text-only live update skips Azure Blob upload (no PUT to fileUploadUrl) and still patches compliance.
        calls: list[tuple[str, str, bytes | None]] = []

        def fake_urlopen(req, timeout=120):
            url = req.full_url
            method = req.get_method()
            calls.append((method, url, req.data if isinstance(req.data, bytes) else None))
            if "oauth2/token" in url:
                body = json.dumps({"access_token": "tok"})
            elif method == "GET" and url.endswith("/applications/PROD123"):
                body = json.dumps({"pendingApplicationSubmission": None})
            elif method == "POST" and url.endswith("/submissions"):
                body = json.dumps(mod._synthetic_baseline())
            elif method == "PUT" and "/submissions/" in url:
                sent = json.loads(req.data.decode("utf-8"))
                self.assertIs(sent["hasExternalInAppProducts"], True)
                self.assertEqual(sent["notesForCertification"], sub_cfg.notes_for_certification)
                body = json.dumps({"id": "dry-run-submission", "status": "PendingCommit"})
            else:
                raise AssertionError(f"Unexpected HTTP call in text-only update: {method} {url}")

            class Resp:
                status = 200

                def read(self_inner):
                    return body.encode("utf-8")

                def __enter__(self_inner):
                    return self_inner

                def __exit__(self_inner, *exc):
                    return False

            return Resp()

        buf = io.StringIO()
        with (
            mock.patch.object(mod.urllib.request, "urlopen", side_effect=fake_urlopen),
            contextlib.redirect_stdout(buf),
        ):
            res = mod.run_live_update(
                product_id="PROD123",
                listings=listings,
                commit=False,
                poll_interval_seconds=0,
                poll_timeout_seconds=10,
                tenant_id="t",
                client_id="c",
                client_secret="s",
                submission_config=sub_cfg,
            )
        self.assertEqual(res["uploaded_screenshots"], 0)
        self.assertEqual(res["zip_bytes"], 0)
        self.assertIs(res["has_external_in_app_products"], True)
        self.assertTrue(res["updated_notes_for_certification"])
        self.assertFalse(any("blob." in url for _, url, _ in calls))

        # Workflow defaults to apps/windows/packaging/msstore when no external pack is provided.
        wf = (REPO_ROOT / ".github" / "workflows" / "windows-msstore-listings.yml").read_text(encoding="utf-8")
        self.assertIn("apps/windows/packaging/msstore", wf)
        self.assertIn("--submission-config", wf)


if __name__ == "__main__":
    unittest.main()
