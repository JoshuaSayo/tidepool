// Tidepool's look: deep water, a teal tide line, calm controls.
// Kept apart from Tidarr's files so upstream UI updates still merge cleanly.
import { alpha, createTheme } from "@mui/material";

export const tide = {
  abyss: "#060e1a",
  deep: "#0b1626",
  surface: "#0f1d31",
  raised: "#14263f",
  teal: "#4fd1c5",
  tealLight: "#8ff0e4",
  tealDark: "#2a9d92",
  sky: "#8ea8ff",
  text: "#e7eef8",
  muted: "#91a4bf",
  line: "rgba(145, 164, 191, 0.16)",
};

/** Narrow screens (MUI's xs). */
const PHONE = "@media (max-width: 599.95px)";

export const tideGradient = `linear-gradient(135deg, ${tide.tealLight} 0%, ${tide.teal} 45%, #4f8cff 100%)`;

const fontFamily = [
  "Inter",
  '"Segoe UI Variable Text"',
  '"Segoe UI"',
  "system-ui",
  "-apple-system",
  "Roboto",
  '"Helvetica Neue"',
  "Arial",
  "sans-serif",
].join(",");

export const tidepoolTheme = createTheme({
  palette: {
    mode: "dark",
    primary: { main: tide.teal, light: tide.tealLight, dark: tide.tealDark, contrastText: "#03201c" },
    secondary: { main: tide.sky, contrastText: "#0b1430" },
    success: { main: "#4ade80" },
    warning: { main: "#fbbf24" },
    error: { main: "#f87171" },
    info: { main: "#60a5fa" },
    // Tidarr paints whole pages with the paper color: keep it close to the
    // page so screens read as one surface; cards, menus and dialogs set their own.
    background: { default: tide.abyss, paper: tide.abyss },
    text: { primary: tide.text, secondary: tide.muted },
    divider: tide.line,
    action: {
      hover: alpha(tide.teal, 0.08),
      selected: alpha(tide.teal, 0.16),
    },
  },
  shape: { borderRadius: 12 },
  typography: {
    fontFamily,
    h1: { fontSize: 28, fontWeight: 700, letterSpacing: "-0.02em" },
    h2: { fontSize: 22, fontWeight: 700, letterSpacing: "-0.01em" },
    h3: { fontWeight: 700 },
    button: { textTransform: "none", fontWeight: 600, letterSpacing: 0 },
  },
  components: {
    MuiCssBaseline: {
      styleOverrides: {
        html: { backgroundColor: tide.abyss },
        body: {
          minHeight: "100vh",
          backgroundColor: tide.abyss,
          scrollbarColor: `${alpha(tide.muted, 0.35)} transparent`,
        },
        "::selection": { background: alpha(tide.teal, 0.35) },
        "*::-webkit-scrollbar": { width: 10, height: 10 },
        "*::-webkit-scrollbar-thumb": {
          background: alpha(tide.muted, 0.3),
          borderRadius: 10,
          border: "2px solid transparent",
          backgroundClip: "padding-box",
        },
        "*::-webkit-scrollbar-track": { background: "transparent" },
        a: { color: tide.sky },
      },
    },
    MuiPaper: {
      styleOverrides: {
        root: { backgroundImage: "none" },
      },
    },
    MuiCard: {
      styleOverrides: {
        root: {
          backgroundColor: tide.surface,
          border: `1px solid ${alpha(tide.muted, 0.1)}`,
          borderRadius: 16,
          transition: "border-color 160ms ease, transform 160ms ease, box-shadow 160ms ease",
          "&:hover": {
            borderColor: alpha(tide.teal, 0.35),
            boxShadow: `0 10px 30px -18px ${alpha(tide.teal, 0.6)}`,
          },
        },
      },
    },
    MuiPopover: {
      styleOverrides: {
        paper: { backgroundColor: tide.raised, border: `1px solid ${tide.line}` },
      },
    },
    MuiAppBar: {
      styleOverrides: {
        root: {
          backgroundColor: alpha(tide.abyss, 0.82),
          backgroundImage: `radial-gradient(900px 140px at 12% 0%, ${alpha(tide.teal, 0.14)}, transparent 70%),
            radial-gradient(700px 120px at 95% 0%, ${alpha("#4f8cff", 0.12)}, transparent 70%)`,
          backdropFilter: "blur(14px) saturate(140%)",
          boxShadow: "none",
          borderBottom: `1px solid ${tide.line}`,
        },
      },
    },
    MuiButton: {
      defaultProps: { disableElevation: true },
      styleOverrides: {
        root: { borderRadius: 10 },
        outlined: ({ ownerState, theme }) => {
          const c = ownerState.color && ownerState.color !== "inherit" ? theme.palette[ownerState.color].main : tide.teal;
          return {
            borderColor: alpha(c, 0.38),
            "&:hover": { borderColor: c, backgroundColor: alpha(c, 0.08) },
          };
        },
        contained: ({ ownerState }) =>
          ownerState.color === "primary" || !ownerState.color
            ? { background: tideGradient, color: "#03201c", "&:hover": { filter: "brightness(1.08)" } }
            : {},
      },
    },
    MuiIconButton: {
      styleOverrides: {
        root: { borderRadius: 10 },
      },
    },
    MuiToggleButtonGroup: {
      styleOverrides: {
        root: { backgroundColor: alpha("#ffffff", 0.03), borderRadius: 12 },
      },
    },
    MuiToggleButton: {
      styleOverrides: {
        root: {
          textTransform: "none",
          fontWeight: 600,
          color: tide.muted,
          borderColor: tide.line,
          "&.Mui-selected": {
            color: tide.tealLight,
            backgroundColor: alpha(tide.teal, 0.16),
            "&:hover": { backgroundColor: alpha(tide.teal, 0.22) },
          },
        },
      },
    },
    MuiChip: {
      styleOverrides: {
        root: { borderRadius: 8, fontWeight: 500 },
        outlined: { borderColor: alpha(tide.muted, 0.3) },
      },
    },
    MuiTabs: {
      styleOverrides: {
        indicator: { height: 3, borderRadius: 3, background: tideGradient },
      },
    },
    MuiTab: {
      styleOverrides: {
        root: {
          textTransform: "none",
          fontWeight: 600,
          fontSize: "0.95rem",
          color: tide.muted,
          minHeight: 52,
          "&.Mui-selected": { color: tide.text },
        },
      },
    },
    MuiDialog: {
      styleOverrides: {
        // A dark, blurred backdrop so the page behind doesn't read through.
        root: {
          "& > .MuiBackdrop-root": {
            backgroundColor: alpha("#02060c", 0.8),
            backdropFilter: "blur(4px)",
          },
        },
        paper: {
          backgroundColor: tide.deep,
          border: `1px solid ${tide.line}`,
          borderRadius: 18,
          boxShadow: `0 30px 80px -20px ${alpha("#000", 0.8)}`,
          // Phones: use the width, keep a small margin.
          [PHONE]: {
            margin: 12,
            maxHeight: "calc(100% - 24px)",
            maxWidth: "calc(100% - 24px)",
          },
        },
        paperFullWidth: {
          [PHONE]: { width: "calc(100% - 24px)" },
        },
      },
    },
    MuiDialogTitle: {
      styleOverrides: {
        root: {
          fontWeight: 700,
          lineHeight: 1.3,
          [PHONE]: { fontSize: "1.1rem", padding: "18px 18px 12px", gap: 4 },
        },
      },
    },
    MuiDialogContent: {
      styleOverrides: {
        root: { [PHONE]: { paddingLeft: 18, paddingRight: 18 } },
      },
    },
    MuiDialogActions: {
      styleOverrides: {
        root: { [PHONE]: { padding: "12px 18px" } },
      },
    },
    MuiTableCell: {
      styleOverrides: {
        root: { borderColor: tide.line },
        head: {
          color: tide.muted,
          fontWeight: 600,
          fontSize: "0.75rem",
          letterSpacing: "0.06em",
          textTransform: "uppercase",
        },
      },
    },
    MuiTooltip: {
      styleOverrides: {
        tooltip: {
          backgroundColor: tide.raised,
          border: `1px solid ${tide.line}`,
          color: tide.text,
          fontSize: "0.8rem",
          borderRadius: 8,
        },
      },
    },
    MuiLinearProgress: {
      styleOverrides: {
        root: { height: 6, borderRadius: 6, backgroundColor: alpha(tide.muted, 0.15) },
        bar: { borderRadius: 6, background: tideGradient },
      },
    },
    MuiFilledInput: {
      styleOverrides: {
        root: {
          borderRadius: 12,
          backgroundColor: alpha("#ffffff", 0.05),
          border: `1px solid ${tide.line}`,
          "&:hover": { backgroundColor: alpha("#ffffff", 0.07) },
          "&.Mui-focused": {
            backgroundColor: alpha("#ffffff", 0.06),
            borderColor: tide.teal,
            boxShadow: `0 0 0 3px ${alpha(tide.teal, 0.18)}`,
          },
          "&::before, &::after": { display: "none" },
        },
      },
    },
    MuiOutlinedInput: {
      styleOverrides: {
        root: { borderRadius: 10 },
        notchedOutline: { borderColor: tide.line },
      },
    },
    MuiAlert: {
      styleOverrides: { root: { borderRadius: 12 } },
    },
    MuiFab: {
      styleOverrides: {
        root: { boxShadow: `0 8px 24px -6px ${alpha("#000", 0.7)}` },
      },
    },
  },
});
