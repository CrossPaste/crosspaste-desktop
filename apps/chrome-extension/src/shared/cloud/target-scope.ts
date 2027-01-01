/**
 * Shared CrossPaste Cloud recipient filter (`CloudTargetScope`) and platform token
 * normalization, wire-compatible with `crates/crosspaste-core/src/cloud.rs` and
 * `crates/crosspaste-crypto/tests/fixtures/cloud-envelope-vectors.json`.
 */

export const EXTENSION_CLOUD_PLATFORM = "extension" as const;

export type CloudTargetScope =
  | { readonly type: "all" }
  | {
      readonly type: "include_devices";
      readonly appInstanceIds: readonly string[];
    }
  | {
      readonly type: "exclude_platforms";
      readonly platforms: readonly string[];
      readonly includeDeviceIds?: readonly string[];
    };

export const CLOUD_TARGET_SCOPE_ALL: CloudTargetScope = Object.freeze({
  type: "all",
});

/**
 * Normalizes LAN platform names (`Macos`, `iPhone`, `iPad`, `ChromeExtension`) and
 * cloud registration tokens (`macos`, `ios`, `ipados`, `extension`, `chrome_extension`, ...)
 * into a canonical lowercase token for cross-channel matching and scope merging.
 */
export function normalizePlatformToken(raw: string): string {
  switch (raw.trim().toLowerCase()) {
    case "macos":
    case "mac":
    case "darwin":
      return "macos";
    case "windows":
    case "win":
    case "win32":
      return "windows";
    case "linux":
      return "linux";
    case "iphone":
    case "ios":
      return "iphone";
    case "ipad":
    case "ipados":
      return "ipad";
    case "android":
      return "android";
    case "harmonyos":
    case "harmony":
      return "harmonyos";
    case "extension":
    case "chromeextension":
    case "chrome_extension":
    case "chrome-extension":
    case "chrome":
      return EXTENSION_CLOUD_PLATFORM;
    default:
      return raw.trim().toLowerCase();
  }
}

function dedupePreserveOrder(values: Iterable<string>): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const value of values) {
    if (!seen.has(value)) {
      seen.add(value);
      out.push(value);
    }
  }
  return out;
}

function unionPreserveOrder(
  lhs: readonly string[],
  rhs: readonly string[],
): string[] {
  return dedupePreserveOrder([...lhs, ...rhs]);
}

export function createIncludeDevicesScope(
  appInstanceIds: Iterable<string>,
): CloudTargetScope {
  return {
    type: "include_devices",
    appInstanceIds: dedupePreserveOrder(appInstanceIds),
  };
}

export function createExcludePlatformsScope(
  platforms: Iterable<string>,
  includeDeviceIds: Iterable<string> = [],
): CloudTargetScope {
  const normalizedIncludes = dedupePreserveOrder(includeDeviceIds);
  const scope: {
    type: "exclude_platforms";
    platforms: string[];
    includeDeviceIds?: string[];
  } = {
    type: "exclude_platforms",
    platforms: dedupePreserveOrder(platforms),
  };
  if (normalizedIncludes.length > 0) {
    scope.includeDeviceIds = normalizedIncludes;
  }
  return scope;
}

/** Evaluates whether `(appInstanceId, platformName)` is a recipient of `scope`. */
export function matchesTargetScope(
  scope: CloudTargetScope | null | undefined,
  appInstanceId: string,
  platformName: string = EXTENSION_CLOUD_PLATFORM,
): boolean {
  if (!scope || scope.type === "all") {
    return true;
  }
  if (scope.type === "include_devices") {
    return scope.appInstanceIds.includes(appInstanceId);
  }
  if (scope.includeDeviceIds?.includes(appInstanceId)) {
    return true;
  }
  if (scope.platforms.length === 0) {
    return true;
  }
  const candidate = normalizePlatformToken(platformName);
  return !scope.platforms.some(
    (excluded) => normalizePlatformToken(excluded) === candidate,
  );
}

/**
 * Merges two recipient scopes by exact set union (matching `crates/crosspaste-core/src/cloud.rs`):
 * - `all` absorbs any other scope.
 * - `include_devices` merges by device ID union.
 * - `exclude_platforms` merges by normalized platform intersection and explicit device union:
 *   `(¬P1 ∪ I1) ∪ (¬P2 ∪ I2) = ¬(P1 ∩ P2) ∪ (I1 ∪ I2)`.
 * - Heterogeneous merges keep platform exclusions intact while unioning explicit devices:
 *   `(¬P ∪ I) ∪ D = ¬P ∪ (I ∪ D)`.
 */
export function mergeTargetScopes(
  lhs: CloudTargetScope,
  rhs: CloudTargetScope,
): CloudTargetScope {
  if (lhs.type === "all" || rhs.type === "all") {
    return CLOUD_TARGET_SCOPE_ALL;
  }
  if (lhs.type === "include_devices" && rhs.type === "include_devices") {
    return createIncludeDevicesScope(
      unionPreserveOrder(lhs.appInstanceIds, rhs.appInstanceIds),
    );
  }
  if (lhs.type === "exclude_platforms" && rhs.type === "include_devices") {
    if (lhs.platforms.length === 0) return CLOUD_TARGET_SCOPE_ALL;
    return createExcludePlatformsScope(
      lhs.platforms,
      unionPreserveOrder(lhs.includeDeviceIds ?? [], rhs.appInstanceIds),
    );
  }
  if (lhs.type === "include_devices" && rhs.type === "exclude_platforms") {
    if (rhs.platforms.length === 0) return CLOUD_TARGET_SCOPE_ALL;
    return createExcludePlatformsScope(
      rhs.platforms,
      unionPreserveOrder(rhs.includeDeviceIds ?? [], lhs.appInstanceIds),
    );
  }

  if (lhs.type === "exclude_platforms" && rhs.type === "exclude_platforms") {
    const rhsNormalized = new Set(rhs.platforms.map(normalizePlatformToken));
    const intersection = lhs.platforms.filter((platform) =>
      rhsNormalized.has(normalizePlatformToken(platform)),
    );
    if (intersection.length === 0) {
      return CLOUD_TARGET_SCOPE_ALL;
    }
    return createExcludePlatformsScope(
      intersection,
      unionPreserveOrder(lhs.includeDeviceIds ?? [], rhs.includeDeviceIds ?? []),
    );
  }

  return CLOUD_TARGET_SCOPE_ALL;
}

/**
 * Produces the canonical wire JSON object for `scope` (exact key order, omitting
 * `includeDeviceIds` when empty to match `cloud-envelope-vectors.json`).
 */
export function toWireTargetScope(scope: CloudTargetScope): CloudTargetScope {
  switch (scope.type) {
    case "all":
      return { type: "all" };
    case "include_devices":
      return createIncludeDevicesScope(scope.appInstanceIds);
    case "exclude_platforms":
      return createExcludePlatformsScope(
        scope.platforms,
        scope.includeDeviceIds ?? [],
      );
  }
}

/** Validates and parses an untrusted JSON value into a `CloudTargetScope`. */
export function parseTargetScope(raw: unknown): CloudTargetScope {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("targetScope must be a JSON object");
  }
  const obj = raw as Record<string, unknown>;
  switch (obj.type) {
    case "all":
      return { type: "all" };
    case "include_devices": {
      if (!Array.isArray(obj.appInstanceIds)) {
        throw new Error("include_devices.appInstanceIds must be a string array");
      }
      const ids: string[] = [];
      for (const entry of obj.appInstanceIds) {
        if (typeof entry !== "string") {
          throw new Error("include_devices.appInstanceIds elements must be strings");
        }
        ids.push(entry);
      }
      return createIncludeDevicesScope(ids);
    }
    case "exclude_platforms": {
      if (!Array.isArray(obj.platforms)) {
        throw new Error("exclude_platforms.platforms must be a string array");
      }
      const platforms: string[] = [];
      for (const entry of obj.platforms) {
        if (typeof entry !== "string") {
          throw new Error("exclude_platforms.platforms elements must be strings");
        }
        platforms.push(entry);
      }
      const includeDeviceIds: string[] = [];
      if (obj.includeDeviceIds !== undefined && obj.includeDeviceIds !== null) {
        if (!Array.isArray(obj.includeDeviceIds)) {
          throw new Error("exclude_platforms.includeDeviceIds must be a string array");
        }
        for (const entry of obj.includeDeviceIds) {
          if (typeof entry !== "string") {
            throw new Error(
              "exclude_platforms.includeDeviceIds elements must be strings",
            );
          }
          includeDeviceIds.push(entry);
        }
      }
      return createExcludePlatformsScope(platforms, includeDeviceIds);
    }
    default:
      throw new Error(`Unsupported targetScope type: ${String(obj.type)}`);
  }
}

export function encodeTargetScopeToJson(scope: CloudTargetScope): string {
  return JSON.stringify(toWireTargetScope(scope));
}

export function decodeTargetScopeFromJson(raw: string): CloudTargetScope {
  return parseTargetScope(JSON.parse(raw));
}
