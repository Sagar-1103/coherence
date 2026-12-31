const fs = require("fs");
const path = require("path");
const {
  withAndroidManifest,
  withDangerousMod,
  withGradleProperties,
  AndroidConfig,
} = require("@expo/config-plugins");

const BLOCKED_PERMISSIONS = new Set([
  "android.permission.SYSTEM_ALERT_WINDOW",
  "android.permission.READ_EXTERNAL_STORAGE",
  "android.permission.WRITE_EXTERNAL_STORAGE",
]);

const PROGUARD_MARKER = "# Coherence native Expo module keep rules";
const PROGUARD_RULES = [
  PROGUARD_MARKER,
  "-keep class expo.modules.coherencestream.** { *; }",
  "-keepclassmembers class expo.modules.coherencestream.** { *; }",
].join("\n");

/**
 * Preserves Coherence Android hardening (allowBackup=false, minimal permissions,
 * R8 release minification, and ProGuard keep rules) across `expo prebuild`.
 */
module.exports = function withCoherenceAndroid(config) {
  config = withAndroidManifest(config, (cfg) => {
    const manifest = cfg.modResults.manifest;
    const app = AndroidConfig.Manifest.getMainApplicationOrThrow(cfg.modResults);
    app.$["android:allowBackup"] = "false";

    if (Array.isArray(manifest["uses-permission"])) {
      manifest["uses-permission"] = manifest["uses-permission"].filter(
        (perm) => !BLOCKED_PERMISSIONS.has(perm?.$?.["android:name"])
      );
    }

    return cfg;
  });

  config = withGradleProperties(config, (cfg) => {
    const upsert = (key, value) => {
      const existing = cfg.modResults.find(
        (item) => item.type === "property" && item.key === key
      );
      if (existing) {
        existing.value = value;
      } else {
        cfg.modResults.push({ type: "property", key, value });
      }
    };

    upsert("android.enableMinifyInReleaseBuilds", "true");
    upsert("android.enablePngCrunchInReleaseBuilds", "true");
    return cfg;
  });

  config = withDangerousMod(config, [
    "android",
    (cfg) => {
      const proguardPath = path.join(
        cfg.modRequest.platformProjectRoot,
        "app",
        "proguard-rules.pro"
      );
      if (fs.existsSync(proguardPath)) {
        const current = fs.readFileSync(proguardPath, "utf8");
        if (!current.includes(PROGUARD_MARKER)) {
          const prefix = current.endsWith("\n") ? "" : "\n";
          fs.writeFileSync(proguardPath, `${current}${prefix}\n${PROGUARD_RULES}\n`, "utf8");
        }
      }
      return cfg;
    },
  ]);

  return config;
};
