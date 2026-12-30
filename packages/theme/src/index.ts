export const colors = {
  bg: {
    canvas: "#F1D3D3",
    surface: "#F8E7E7",
    surfaceGlass: "rgba(248, 231, 231, 0.78)",
    surfaceRecessed: "#E7C5C5",
    surfacePressed: "#E2BDBD",
    stageDark: "#0F1110",
    stageCard: "#181B1A",
  },
  ink: {
    primary: "#0B0D0C",
    secondary: "#4A3F3F",
    muted: "#6E5B5B",
    onSolid: "#F5F7F6",
    onDarkMuted: "rgba(245, 247, 246, 0.68)",
  },
  border: {
    subtle: "rgba(11, 13, 12, 0.09)",
    medium: "rgba(11, 13, 12, 0.16)",
    highlight: "rgba(255, 255, 255, 0.55)",
    onDark: "rgba(255, 255, 255, 0.11)",
    onDarkHighlight: "rgba(255, 255, 255, 0.22)",
  },
  status: {
    live: "#22C55E",
    liveText: "#166534",
    warning: "#D97706",
    error: "#DC2626",
  },
  overlay: {
    hudDark: "rgba(18, 20, 19, 0.68)",
    hudLight: "rgba(255, 255, 255, 0.10)",
    oledDim: "#050505",
    oledDimText: "#6E6262",
  },
} as const;

export const radii = {
  sm: 10,
  md: 14,
  lg: 20,
  xl: 24,
  pill: 9999,
} as const;

export const spacing = {
  xs: 4,
  sm: 8,
  md: 16,
  lg: 24,
  xl: 32,
  xxl: 48,
} as const;

export const shadows = {
  card: "0 4px 16px rgba(42, 18, 18, 0.08)",
  raised: "0 14px 36px -10px rgba(42, 18, 18, 0.16)",
  stage: "0 22px 48px -16px rgba(24, 10, 10, 0.34)",
} as const;

export const motion = {
  pressMs: 160,
  tabMs: 240,
  sheetMs: 320,
  spring: {
    damping: 22,
    stiffness: 340,
    mass: 1,
  },
} as const;

export const typography = {
  display: {
    desktopSize: 28,
    mobileSize: 26,
    weight: "600" as const,
    letterSpacingEm: -0.025,
    letterSpacingPx: -0.6,
  },
  body: {
    size: 15,
    weight: "500" as const,
    lineHeight: 22,
  },
  caption: {
    size: 13,
    weight: "500" as const,
    lineHeight: 18,
  },
} as const;

export const theme = {
  colors,
  radii,
  spacing,
  shadows,
  motion,
  typography,
} as const;

export type CoherenceTheme = typeof theme;
