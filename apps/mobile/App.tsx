import { StatusBar } from "expo-status-bar";
import { Image, StyleSheet, Text, View } from "react-native";
import { colors, spacing, typography } from "@coherence/theme";

const logoSource = require("./assets/coherence-logo.png");

export default function App() {
  return (
    <View style={styles.container}>
      <View style={styles.brand}>
        <Image
          source={logoSource}
          style={styles.logo}
          resizeMode="contain"
          accessibilityLabel="Coherence logo"
        />
        <Text style={styles.title}>Coherence Mobile</Text>
      </View>
      <StatusBar style="dark" />
    </View>
  );
}

const styles = StyleSheet.create({
  container: {
    flex: 1,
    backgroundColor: colors.bg.canvas,
    alignItems: "center",
    justifyContent: "center",
    padding: spacing.xl,
  },
  brand: {
    alignItems: "center",
    gap: spacing.md,
  },
  logo: {
    width: 64,
    height: 64,
  },
  title: {
    fontSize: typography.display.mobileSize,
    fontWeight: typography.display.weight,
    letterSpacing: typography.display.letterSpacingPx,
    color: colors.ink.primary,
  },
});
