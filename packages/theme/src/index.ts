export const colors = {
  bg: {
    canvas: "#F1D3D3",
    surface: "#F6E2E2",
    surfacePressed: "#E6C2C2",
  },
  ink: {
    primary: "#0B0D0C",
    secondary: "#4A3F3F",
    muted: "#6E5B5B",
    onSolid: "#F5F7F6",
  },
  border: {
    hairline: "#0B0D0C",
    subtle: "rgba(11, 13, 12, 0.18)",
  },
  status: {
    live: "#166534",
    warning: "#9A3412",
    error: "#991B1B",
  },
  overlay: {
    oledDim: "#050505",
    oledDimText: "#5E5454",
  },
} as const;

export const radii = {
  none: 0,
  sharp: 2,
  pillDot: 9999,
} as const;

export const spacing = {
  xs: 4,
  sm: 8,
  md: 16,
  lg: 24,
  xl: 32,
  xxl: 48,
} as const;

export const typography = {
  display: {
    desktopSize: 30,
    mobileSize: 28,
    weight: "500" as const,
    letterSpacingEm: -0.03,
    letterSpacingPx: -0.8,
  },
  body: {
    size: 15,
    weight: "400" as const,
    lineHeight: 22,
  },
  caption: {
    size: 13,
    weight: "400" as const,
    lineHeight: 18,
  },
} as const;

export const theme = {
  colors,
  radii,
  spacing,
  typography,
} as const;

export type CoherenceTheme = typeof theme;
