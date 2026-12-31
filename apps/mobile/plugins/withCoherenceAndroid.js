const fs = require("fs");
const path = require("path");
const {
  withAndroidColors,
  withAndroidManifest,
  withAndroidStyles,
  withDangerousMod,
  withGradleProperties,
  AndroidConfig,
} = require("@expo/config-plugins");

const SPLASH_BG = "#F1D3D3";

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

const SPLASH_DRAWABLE_XML = `<?xml version="1.0" encoding="utf-8"?>
<layer-list xmlns:android="http://schemas.android.com/apk/res/android">
  <item android:drawable="@color/splashscreen_background" />
  <item
    android:width="76dp"
    android:height="76dp"
    android:gravity="center">
    <bitmap
      android:gravity="fill"
      android:src="@drawable/coherence_splash_mark" />
  </item>
</layer-list>
`;

const SPLASH_V31_STYLES_XML = `<?xml version="1.0" encoding="utf-8"?>
<resources>
  <style name="Theme.App.SplashScreen" parent="AppTheme">
    <item name="android:windowBackground">@drawable/coherence_splash</item>
    <item name="android:windowSplashScreenBackground">@color/splashscreen_background</item>
    <item name="android:windowSplashScreenAnimatedIcon">@mipmap/ic_launcher_foreground</item>
  </style>
</resources>
`;

/**
 * Preserves Coherence Android hardening (allowBackup=false, minimal permissions,
 * R8 release minification, ProGuard keep rules) and branded #F1D3D3 native splash
 * across `expo prebuild` and EAS builds.
 */
module.exports = function withCoherenceAndroid(config) {
  config = withAndroidColors(config, (cfg) => {
    AndroidConfig.Colors.assignColorValue(cfg.modResults, {
      name: "splashscreen_background",
      value: SPLASH_BG,
    });
    return cfg;
  });

  config = withAndroidStyles(config, (cfg) => {
    const styles = cfg.modResults.resources?.style;
    if (Array.isArray(styles)) {
      const splashStyle = styles.find((s) => s?.$?.name === "Theme.App.SplashScreen");
      if (splashStyle && Array.isArray(splashStyle.item)) {
        const bgItem = splashStyle.item.find(
          (i) => i?.$?.name === "android:windowBackground"
        );
        if (bgItem) {
          bgItem._ = "@drawable/coherence_splash";
        } else {
          splashStyle.item.push({
            $: { name: "android:windowBackground" },
            _: "@drawable/coherence_splash",
          });
        }
      }
    }
    return cfg;
  });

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
      const platformRoot = cfg.modRequest.platformProjectRoot;
      const resDir = path.join(platformRoot, "app", "src", "main", "res");

      const logoSrc = path.join(
        cfg.modRequest.projectRoot,
        "assets",
        "coherence-logo.png"
      );
      const drawableNodpi = path.join(resDir, "drawable-nodpi");
      fs.mkdirSync(drawableNodpi, { recursive: true });
      if (fs.existsSync(logoSrc)) {
        fs.copyFileSync(
          logoSrc,
          path.join(drawableNodpi, "coherence_splash_mark.png")
        );
      }

      const drawableDir = path.join(resDir, "drawable");
      fs.mkdirSync(drawableDir, { recursive: true });
      fs.writeFileSync(
        path.join(drawableDir, "coherence_splash.xml"),
        SPLASH_DRAWABLE_XML,
        "utf8"
      );

      const valuesV31Dir = path.join(resDir, "values-v31");
      fs.mkdirSync(valuesV31Dir, { recursive: true });
      fs.writeFileSync(
        path.join(valuesV31Dir, "styles.xml"),
        SPLASH_V31_STYLES_XML,
        "utf8"
      );

      const proguardPath = path.join(platformRoot, "app", "proguard-rules.pro");
      if (fs.existsSync(proguardPath)) {
        const current = fs.readFileSync(proguardPath, "utf8");
        if (!current.includes(PROGUARD_MARKER)) {
          const prefix = current.endsWith("\n") ? "" : "\n";
          fs.writeFileSync(
            proguardPath,
            `${current}${prefix}\n${PROGUARD_RULES}\n`,
            "utf8"
          );
        }
      }
      return cfg;
    },
  ]);

  return config;
};
