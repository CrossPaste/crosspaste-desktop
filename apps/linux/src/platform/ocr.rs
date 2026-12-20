//! Linux OCR runtime backed by system `tesseract` CLI.
//!
//! Mirrors Kotlin `DesktopOCRModule.kt` and `ExtractTextMenuContributor.kt` without bundling
//! heavy native C++/JavaCPP libraries:
//! - Probes the system `tesseract` binary and its installed `.traineddata` languages
//!   (`tesseract --list-langs`, plus optional custom `TESSDATA_PREFIX` / `CROSSPASTE_OCR_TESSDATA`).
//! - Maps Kotlin's 10 supported OCR languages (`eng`, `chi_sim`, `chi_tra`, `jpn`, `kor`, `deu`,
//!   `fra`, `spa`, `por`, `fas`) with display labels and priority-preserving `+` serialization.
//! - Extracts text sequentially from one or more image files with `--psm 6`, bounded per-image
//!   timeout protection, and CJK spurious-space cleanup matching Kotlin `DesktopOCRModule`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const OCR_IMAGE_TIMEOUT: Duration = Duration::from_secs(30);

/// Metadata for one Kotlin-supported Tesseract language pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownOcrLanguage {
    pub tess_code: &'static str,
    pub display_name: &'static str,
}

/// Canonical list of OCR languages matching Kotlin `DesktopOCRModule.getTrainedDataName`.
pub const KNOWN_OCR_LANGUAGES: [KnownOcrLanguage; 10] = [
    KnownOcrLanguage {
        tess_code: "eng",
        display_name: "English",
    },
    KnownOcrLanguage {
        tess_code: "chi_sim",
        display_name: "简体中文",
    },
    KnownOcrLanguage {
        tess_code: "chi_tra",
        display_name: "繁體中文",
    },
    KnownOcrLanguage {
        tess_code: "jpn",
        display_name: "日本語",
    },
    KnownOcrLanguage {
        tess_code: "kor",
        display_name: "한국어",
    },
    KnownOcrLanguage {
        tess_code: "deu",
        display_name: "Deutsch",
    },
    KnownOcrLanguage {
        tess_code: "fra",
        display_name: "Français",
    },
    KnownOcrLanguage {
        tess_code: "spa",
        display_name: "Español",
    },
    KnownOcrLanguage {
        tess_code: "por",
        display_name: "Português",
    },
    KnownOcrLanguage {
        tess_code: "fas",
        display_name: "فارسی",
    },
];

/// Detected Linux Tesseract installation and available language packs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LinuxOcrEnvironment {
    pub binary_path: Option<PathBuf>,
    pub version_line: Option<String>,
    pub installed_languages: Vec<String>,
    pub custom_tessdata_dir: Option<PathBuf>,
}

impl LinuxOcrEnvironment {
    pub fn is_available(&self) -> bool {
        self.binary_path.is_some()
    }

    pub fn has_language(&self, tess_code: &str) -> bool {
        self.installed_languages.iter().any(|l| l == tess_code)
    }
}

/// Structured OCR failure so the UI can navigate to OCR Settings when setup is incomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrFailure {
    /// `tesseract` executable was not found on PATH.
    TesseractMissing,
    /// No configured OCR languages are ready/installed (matches Kotlin navigating to OCR Settings).
    LanguagesNotReady,
    /// Execution failed (timeout, bad image, or non-zero exit code).
    ExecutionFailed(String),
}

/// Splits Kotlin's `+`-delimited `ocrLanguage` config string into unique, trimmed codes preserving
/// priority order.
pub fn split_ocr_languages(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split('+') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

/// Joins ordered Tesseract language codes back into Kotlin's `ocrLanguage` format (`"chi_sim+eng"`).
pub fn join_ocr_languages(langs: &[String]) -> String {
    let mut out = Vec::new();
    for lang in langs {
        let trimmed = lang.trim();
        if !trimmed.is_empty() && !out.iter().any(|e: &String| e == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out.join("+")
}

/// Resolves the effective language list to pass to `tesseract -l`, preserving user priority order
/// and filtering out uninstalled codes.
pub fn resolve_effective_languages(
    configured: &str,
    installed: &[String],
) -> Result<Vec<String>, OcrFailure> {
    let requested = split_ocr_languages(configured);
    if requested.is_empty() {
        return Err(OcrFailure::LanguagesNotReady);
    }
    let available: Vec<String> = requested
        .into_iter()
        .filter(|code| installed.iter().any(|inst| inst == code))
        .collect();
    if available.is_empty() {
        return Err(OcrFailure::LanguagesNotReady);
    }
    Ok(available)
}

/// Parses the stdout/stderr output of `tesseract --list-langs` into sorted language codes
/// (skipping header lines and the `osd` script-detection pack).
pub fn parse_tesseract_list_langs(output: &str) -> Vec<String> {
    let mut langs = BTreeSet::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("List of available languages")
            || trimmed.contains(' ')
            || trimmed.contains(':')
            || trimmed.eq_ignore_ascii_case("osd")
        {
            continue;
        }
        langs.insert(trimmed.to_owned());
    }
    langs.into_iter().collect()
}

/// Probes the local system for `tesseract`, its version, and installed `.traineddata` packs.
pub fn probe_linux_ocr() -> LinuxOcrEnvironment {
    let binary_path = find_tesseract_binary();
    let custom_tessdata_dir = std::env::var_os("CROSSPASTE_OCR_TESSDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_dir());

    let Some(ref bin) = binary_path else {
        return LinuxOcrEnvironment {
            binary_path: None,
            version_line: None,
            installed_languages: Vec::new(),
            custom_tessdata_dir,
        };
    };

    let version_line = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .ok()
        .and_then(|out| {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let first = stdout
                .lines()
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            first.map(str::to_owned).or_else(|| {
                let stderr = String::from_utf8_lossy(&out.stderr);
                stderr
                    .lines()
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
        });

    let mut installed = BTreeSet::new();
    let mut cmd = Command::new(bin);
    cmd.arg("--list-langs").stdin(Stdio::null());
    if let Some(ref dir) = custom_tessdata_dir {
        cmd.arg("--tessdata-dir").arg(dir);
    }
    if let Ok(out) = cmd.output() {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        for lang in parse_tesseract_list_langs(&combined) {
            installed.insert(lang);
        }
    }

    // Also include any `.traineddata` files directly inside `custom_tessdata_dir`.
    if let Some(ref dir) = custom_tessdata_dir
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("traineddata")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && !stem.eq_ignore_ascii_case("osd")
            {
                installed.insert(stem.to_owned());
            }
        }
    }

    LinuxOcrEnvironment {
        binary_path,
        version_line,
        installed_languages: installed.into_iter().collect(),
        custom_tessdata_dir,
    }
}

fn find_tesseract_binary() -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("tesseract");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for fallback in ["/usr/bin/tesseract", "/usr/local/bin/tesseract"] {
        let p = Path::new(fallback);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    None
}

/// Raster image extensions supported by Tesseract/Leptonica OCR (excluding vector formats like SVG).
const OCR_SUPPORTED_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "pnm", "pbm", "pgm", "ppm",
];

/// Returns `true` when `path` points to an existing raster image file supported by Tesseract OCR.
///
/// Mirrors macOS `MacOSOCREligibility.canExtractText` and Windows `WindowsOcrEligibility.CanExtractText`.
pub fn can_extract_text_from_image_path(path: Option<&str>) -> bool {
    let Some(raw) = path.map(str::trim).filter(|p| !p.is_empty()) else {
        return false;
    };
    let file_path = Path::new(raw);
    if !file_path.is_file() {
        return false;
    }
    let Some(ext) = file_path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    OCR_SUPPORTED_EXTENSIONS.contains(&lower.as_str())
}

/// Runs Tesseract OCR sequentially over `image_paths` and returns the cleaned extracted text.
///
/// Mirrors Kotlin `ExtractTextMenuContributor` and Windows `WindowsOcrService`: if one image in a
/// multi-image paste fails (corrupt, unsupported, or timed out), logs the failure and continues so
/// text extracted from the remaining images is preserved. Returns the first error only when no
/// image succeeded.
pub fn extract_text_from_images(
    image_paths: &[String],
    configured_languages: &str,
) -> Result<String, OcrFailure> {
    let env = probe_linux_ocr();
    let Some(ref bin) = env.binary_path else {
        return Err(OcrFailure::TesseractMissing);
    };
    let effective_langs =
        resolve_effective_languages(configured_languages, &env.installed_languages)?;
    let lang_arg = effective_langs.join("+");

    let existing: Vec<&Path> = image_paths
        .iter()
        .map(Path::new)
        .filter(|p| p.is_file())
        .collect();

    extract_text_from_paths_with(&existing, |path| {
        run_tesseract_single_image(
            bin,
            path,
            &lang_arg,
            env.custom_tessdata_dir.as_deref(),
            OCR_IMAGE_TIMEOUT,
        )
    })
}

fn extract_text_from_paths_with<F>(paths: &[&Path], mut run_single: F) -> Result<String, OcrFailure>
where
    F: FnMut(&Path) -> Result<String, OcrFailure>,
{
    let mut sections = Vec::new();
    let mut any_succeeded = false;
    let mut first_error: Option<OcrFailure> = None;

    for &path in paths {
        match run_single(path) {
            Ok(text) => {
                any_succeeded = true;
                let cleaned = clean_cjk_spacing(&text);
                if !cleaned.is_empty() {
                    sections.push(cleaned);
                }
            }
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = ?err,
                    "OCR failed for one image; continuing with remaining images"
                );
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
    }

    if any_succeeded {
        Ok(sections.join("\n\n"))
    } else if let Some(err) = first_error {
        Err(err)
    } else {
        Ok(String::new())
    }
}

fn run_tesseract_single_image(
    bin: &Path,
    image_path: &Path,
    lang_arg: &str,
    custom_tessdata_dir: Option<&Path>,
    timeout: Duration,
) -> Result<String, OcrFailure> {
    let mut cmd = Command::new(bin);
    cmd.arg(image_path)
        .arg("stdout")
        .arg("-l")
        .arg(lang_arg)
        .arg("--psm")
        .arg("6")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = custom_tessdata_dir {
        cmd.arg("--tessdata-dir").arg(dir);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| OcrFailure::ExecutionFailed(format!("Failed to launch tesseract: {e}")))?;

    // Drain stdout and stderr concurrently on helper threads so pipe buffers never deadlock.
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
        }
        buf
    });
    let stderr_reader = std::thread::spawn(move || -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(OcrFailure::ExecutionFailed(
                        "OCR timed out while processing image.".into(),
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(OcrFailure::ExecutionFailed(format!(
                    "Failed waiting for tesseract: {e}"
                )));
            }
        }
    };

    let stdout_bytes = stdout_reader.join().unwrap_or_default();
    let stderr_bytes = stderr_reader.join().unwrap_or_default();

    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("tesseract exited with status {status}")
        } else {
            stderr
        };
        return Err(OcrFailure::ExecutionFailed(detail));
    }

    Ok(String::from_utf8_lossy(&stdout_bytes).into_owned())
}

/// Removes spurious spaces inserted between adjacent CJK characters by Tesseract while preserving
/// Latin, numeric, and Korean word spacing (matches Kotlin `DesktopOCRModule.shouldAddSpace` and
/// Windows `WindowsOcrTextFormatter`).
pub fn clean_cjk_spacing(raw: &str) -> String {
    let mut lines_out = Vec::new();
    for raw_line in raw.replace("\r\n", "\n").lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let chars: Vec<char> = trimmed.chars().collect();
        let mut line = String::with_capacity(trimmed.len());
        let mut i = 0usize;
        while i < chars.len() {
            let ch = chars[i];
            if ch == ' ' {
                // Collapse multiple spaces and check neighbors across the gap.
                let prev = line.chars().last();
                let mut j = i;
                while j < chars.len() && chars[j] == ' ' {
                    j += 1;
                }
                let next = chars.get(j).copied();
                if let (Some(p), Some(n)) = (prev, next) {
                    let drop_space = is_cjk_no_space_char(p) && is_cjk_no_space_char(n);
                    if !drop_space {
                        line.push(' ');
                    }
                }
                i = j;
            } else {
                line.push(ch);
                i += 1;
            }
        }
        if !line.is_empty() {
            lines_out.push(line);
        }
    }
    lines_out.join("\n")
}

/// Characters from Chinese / Japanese scripts and full-width CJK punctuation that do not use
/// inter-word spaces (Korean Hangul intentionally excluded because Korean uses word spaces).
fn is_cjk_no_space_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3000..=0x303F   // CJK Symbols and Punctuation
        | 0x3040..=0x309F // Hiragana
        | 0x30A0..=0x30FF // Katakana
        | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        | 0xFF00..=0xFFEF // Halfwidth and Fullwidth Forms
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_and_join_ocr_languages_deduplicates_preserving_priority() {
        assert_eq!(
            split_ocr_languages(" chi_sim + eng + chi_sim + jpn "),
            vec!["chi_sim", "eng", "jpn"]
        );
        assert_eq!(
            join_ocr_languages(&["chi_sim".into(), "eng".into(), "chi_sim".into()]),
            "chi_sim+eng"
        );
        assert!(split_ocr_languages("  +  ").is_empty());
    }

    #[test]
    fn parse_tesseract_list_langs_filters_header_and_osd() {
        let sample = "\
List of available languages in \"/usr/share/tesseract-ocr/5/tessdata/\" (4):
chi_sim
eng
jpn
osd
";
        assert_eq!(
            parse_tesseract_list_langs(sample),
            vec!["chi_sim", "eng", "jpn"]
        );
    }

    #[test]
    fn resolve_effective_languages_filters_missing_and_detects_not_ready() {
        let installed = vec!["chi_sim".to_owned(), "eng".to_owned()];
        assert_eq!(
            resolve_effective_languages("jpn+chi_sim+eng", &installed),
            Ok(vec!["chi_sim".to_owned(), "eng".to_owned()])
        );
        assert_eq!(
            resolve_effective_languages("", &installed),
            Err(OcrFailure::LanguagesNotReady)
        );
        assert_eq!(
            resolve_effective_languages("jpn+kor", &installed),
            Err(OcrFailure::LanguagesNotReady)
        );
    }

    #[test]
    fn clean_cjk_spacing_removes_spurious_cjk_spaces_while_keeping_latin_and_korean() {
        assert_eq!(clean_cjk_spacing("你 好 ， 世 界 ！"), "你好，世界！");
        assert_eq!(
            clean_cjk_spacing("Hello   world from CrossPaste"),
            "Hello world from CrossPaste"
        );
        assert_eq!(
            clean_cjk_spacing("使 用 CrossPaste 同步 剪 贴 板"),
            "使用 CrossPaste 同步剪贴板"
        );
        // Korean preserves word spaces
        assert_eq!(
            clean_cjk_spacing("한국어 텍스트 추출"),
            "한국어 텍스트 추출"
        );
        // Multi-line preserves line breaks and strips blank lines
        assert_eq!(
            clean_cjk_spacing("第 一 行\r\n\r\nSecond line\n"),
            "第一行\nSecond line"
        );
    }

    #[test]
    fn can_extract_text_requires_existing_raster_image() {
        let dir = std::env::temp_dir().join(format!(
            "crosspaste-ocr-eligibility-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("shot.png");
        let svg = dir.join("vector.svg");
        let missing = dir.join("missing.png");
        std::fs::write(&png, b"fake").unwrap();
        std::fs::write(&svg, b"<svg/>").unwrap();

        assert!(can_extract_text_from_image_path(png.to_str()));
        assert!(!can_extract_text_from_image_path(svg.to_str()));
        assert!(!can_extract_text_from_image_path(missing.to_str()));
        assert!(!can_extract_text_from_image_path(None));
        assert!(!can_extract_text_from_image_path(Some("   ")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_image_ocr_preserves_other_images_when_one_fails() {
        let p1 = Path::new("good1.png");
        let p2 = Path::new("corrupt.png");
        let p3 = Path::new("good2.png");
        let result = extract_text_from_paths_with(&[p1, p2, p3], |p| match p.to_str() {
            Some("good1.png") => Ok("你 好".into()),
            Some("corrupt.png") => Err(OcrFailure::ExecutionFailed("corrupt image".into())),
            Some("good2.png") => Ok("World".into()),
            _ => unreachable!(),
        });
        assert_eq!(result, Ok("你好\n\nWorld".to_owned()));

        let all_fail = extract_text_from_paths_with(&[p2], |_| {
            Err(OcrFailure::ExecutionFailed("corrupt image".into()))
        });
        assert_eq!(
            all_fail,
            Err(OcrFailure::ExecutionFailed("corrupt image".into()))
        );
    }
}
