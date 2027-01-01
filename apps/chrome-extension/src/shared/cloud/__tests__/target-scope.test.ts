import { describe, expect, it } from "vitest";
import {
  CLOUD_TARGET_SCOPE_ALL,
  EXTENSION_CLOUD_PLATFORM,
  createExcludePlatformsScope,
  createIncludeDevicesScope,
  decodeTargetScopeFromJson,
  encodeTargetScopeToJson,
  matchesTargetScope,
  mergeTargetScopes,
  normalizePlatformToken,
  type CloudTargetScope,
} from "../index";

describe("CloudTargetScope wire format, extension matching, and merging", () => {
  it("encodes and decodes exact wire JSON matching cloud-envelope-vectors.json", () => {
    expect(encodeTargetScopeToJson(CLOUD_TARGET_SCOPE_ALL)).toBe('{"type":"all"}');

    const include = createIncludeDevicesScope([
      "mac-office-01",
      "android-pixel-02",
      "mac-office-01",
    ]);
    const includeJson = encodeTargetScopeToJson(include);
    expect(includeJson).toBe(
      '{"type":"include_devices","appInstanceIds":["mac-office-01","android-pixel-02"]}',
    );
    expect(decodeTargetScopeFromJson(includeJson)).toEqual(include);

    const exclude = createExcludePlatformsScope(["macos", "ios"]);
    const excludeJson = encodeTargetScopeToJson(exclude);
    expect(excludeJson).toBe(
      '{"type":"exclude_platforms","platforms":["macos","ios"]}',
    );
    expect(decodeTargetScopeFromJson(excludeJson)).toEqual(exclude);

    const excludeWithOverride = createExcludePlatformsScope(
      ["extension"],
      ["ext-override-1"],
    );
    expect(encodeTargetScopeToJson(excludeWithOverride)).toBe(
      '{"type":"exclude_platforms","platforms":["extension"],"includeDeviceIds":["ext-override-1"]}',
    );
  });

  it("normalizes extension and desktop/mobile platform aliases consistently", () => {
    for (const token of [
      "extension",
      "Extension",
      "ChromeExtension",
      "chrome_extension",
      "chrome-extension",
      "chrome",
    ]) {
      expect(normalizePlatformToken(token), token).toBe(EXTENSION_CLOUD_PLATFORM);
    }
    expect(normalizePlatformToken("Macos")).toBe("macos");
    expect(normalizePlatformToken("darwin")).toBe("macos");
    expect(normalizePlatformToken("iOS")).toBe("iphone");
    expect(normalizePlatformToken("iPadOS")).toBe("ipad");
    expect(normalizePlatformToken("Win32")).toBe("windows");
  });

  it("evaluates extension platform matching and explicit includeDeviceIds overrides", () => {
    expect(matchesTargetScope(undefined, "ext-1", "extension")).toBe(true);
    expect(matchesTargetScope(CLOUD_TARGET_SCOPE_ALL, "ext-1", "extension")).toBe(
      true,
    );

    const includeExt = createIncludeDevicesScope(["ext-1", "mac-1"]);
    expect(matchesTargetScope(includeExt, "ext-1", "extension")).toBe(true);
    expect(matchesTargetScope(includeExt, "ext-2", "extension")).toBe(false);

    const excludeApple = createExcludePlatformsScope(["macos", "ios"]);
    expect(matchesTargetScope(excludeApple, "ext-1", "extension")).toBe(true);
    expect(matchesTargetScope(excludeApple, "mac-1", "Macos")).toBe(false);
    expect(matchesTargetScope(excludeApple, "iphone-1", "iPhone")).toBe(false);
    expect(matchesTargetScope(excludeApple, "ipad-1", "iPad")).toBe(true);

    const excludeExtension = createExcludePlatformsScope(
      ["chrome_extension"],
      ["ext-vip"],
    );
    expect(matchesTargetScope(excludeExtension, "ext-regular", "extension")).toBe(
      false,
    );
    expect(
      matchesTargetScope(excludeExtension, "ext-regular", "ChromeExtension"),
    ).toBe(false);
    expect(matchesTargetScope(excludeExtension, "ext-vip", "extension")).toBe(
      true,
    );
    expect(matchesTargetScope(excludeExtension, "win-1", "windows")).toBe(true);
  });

  it("merges scopes by exact set union including extension aliases", () => {
    const incA = createIncludeDevicesScope(["ext-a"]);
    const incB = createIncludeDevicesScope(["ext-b"]);
    expect(mergeTargetScopes(incA, incB)).toEqual(
      createIncludeDevicesScope(["ext-a", "ext-b"]),
    );

    // Normalized intersection preserves lhs wire token and matches extension aliases.
    const exExtMac = createExcludePlatformsScope(["extension", "macos"]);
    const exChromeWin = createExcludePlatformsScope([
      "ChromeExtension",
      "windows",
    ]);
    const intersected = mergeTargetScopes(exExtMac, exChromeWin);
    expect(intersected).toEqual(createExcludePlatformsScope(["extension"]));
    expect(matchesTargetScope(intersected, "ext-1", "extension")).toBe(false);
    expect(matchesTargetScope(intersected, "mac-1", "macos")).toBe(true);
    expect(matchesTargetScope(intersected, "win-1", "windows")).toBe(true);

    // Disjoint exclusions cover every platform -> all.
    const exAndroid = createExcludePlatformsScope(["android"]);
    expect(mergeTargetScopes(exExtMac, exAndroid)).toEqual(
      CLOUD_TARGET_SCOPE_ALL,
    );

    // Heterogeneous merge preserves platform exclusion and appends explicit device override.
    const merged: CloudTargetScope = mergeTargetScopes(exExtMac, incA);
    expect(merged).toEqual(
      createExcludePlatformsScope(["extension", "macos"], ["ext-a"]),
    );
    expect(matchesTargetScope(merged, "ext-a", "extension")).toBe(true);
    expect(matchesTargetScope(merged, "ext-other", "extension")).toBe(false);
    expect(matchesTargetScope(merged, "linux-1", "linux")).toBe(true);

    // Symmetric order produces same behavior.
    const mergedReverse = mergeTargetScopes(incA, exExtMac);
    expect(mergedReverse).toEqual(merged);

    expect(mergeTargetScopes(CLOUD_TARGET_SCOPE_ALL, incA)).toEqual(
      CLOUD_TARGET_SCOPE_ALL,
    );
    expect(mergeTargetScopes(incA, CLOUD_TARGET_SCOPE_ALL)).toEqual(
      CLOUD_TARGET_SCOPE_ALL,
    );
  });
});
