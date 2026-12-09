// The Android app's simpler layout: a bottom bar (Home, Queue, Settings) in
// place of the header buttons, footer and floating queue button, and Settings
// as a short menu where each section opens on its own screen.
import { ReactNode, useEffect } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import {
  ArrowBack,
  AutoAwesome,
  ChevronRight,
  DriveFileRenameOutline,
  Headphones,
  Home,
  Laptop,
  ManageAccounts,
  PhoneAndroid,
  QueueMusic,
  Settings,
  SystemUpdateAlt,
} from "@mui/icons-material";
import {
  alpha,
  Badge,
  BottomNavigation,
  BottomNavigationAction,
  Box,
  ButtonBase,
  Container,
  IconButton,
  Paper,
  Stack,
  Typography,
} from "@mui/material";
import TidalPanel from "src/components/Parameters/TidalPanel";
import { useConfigProvider } from "src/provider/ConfigProvider";
import { useProcessingProvider } from "src/provider/ProcessingProvider";

import { androidMusicFolders, androidPhoneSettings, isAndroidApp } from "./android";
import { LaptopSync, PhoneRules } from "./AndroidSettings";
import { DownloadSettings } from "./DownloadSettings";
import { InSection } from "./section";
import { Updates, useAndroidAutoUpdate } from "./Updates";
import { tide } from "./theme";
import { UpgradeOldSongs } from "./Upgrade";

// Set before the first render, so the desktop parts never flash.
if (isAndroidApp()) document.documentElement.classList.add("tp-phone");

const ACTIVE = ["queue_download", "queue_processing", "processing", "download"];

/** Bottom bar: Home, Queue (with how many are waiting), Settings. */
export function PhoneNav() {
  return isAndroidApp() ? <PhoneNavBar /> : null;
}

function PhoneNavBar() {
  useAndroidAutoUpdate();
  const location = useLocation();
  const navigate = useNavigate();
  const { processingList } = useProcessingProvider();
  const active = processingList?.filter((i) => ACTIVE.includes(i.status)).length ?? 0;
  const failed = processingList?.filter((i) => i.status === "error").length ?? 0;
  const tab = location.pathname.startsWith("/processing") ? "queue" : location.pathname.startsWith("/parameters") ? "settings" : "home";

  const go = (to: string, value: string) => {
    if (value === tab && value !== "home") {
      // Settings again: back to its menu.
      if (value === "settings" && location.hash) navigate("/parameters");
      return;
    }
    navigate(to);
  };

  return (
    <Paper
      elevation={0}
      sx={{
        position: "fixed",
        left: 0,
        right: 0,
        bottom: 0,
        zIndex: 1250,
        pb: "env(safe-area-inset-bottom)",
        bgcolor: alpha(tide.deep, 0.94),
        backdropFilter: "blur(12px)",
        borderTop: `1px solid ${tide.line}`,
        borderRadius: 0,
      }}
      data-testid="phone-nav"
    >
      <BottomNavigation
        value={tab}
        showLabels
        sx={{
          bgcolor: "transparent",
          height: 64,
          "& .MuiBottomNavigationAction-root": { color: tide.muted, minWidth: 0 },
          "& .Mui-selected": { color: `${tide.teal} !important` },
          "& .MuiBottomNavigationAction-label, & .MuiBottomNavigationAction-label.Mui-selected": { fontSize: "0.75rem", mt: 0.25 },
        }}
      >
        <BottomNavigationAction value="home" label="Home" icon={<Home />} onClick={() => go("/", "home")} />
        <BottomNavigationAction
          value="queue"
          label="Queue"
          onClick={() => go("/processing", "queue")}
          icon={
            <Badge
              badgeContent={active || (failed ? "!" : 0)}
              color={active ? "primary" : "error"}
              max={999}
              sx={{ "& .MuiBadge-badge": { fontWeight: 700 } }}
            >
              <QueueMusic />
            </Badge>
          }
        />
        <BottomNavigationAction value="settings" label="Settings" icon={<Settings />} onClick={() => go("/parameters", "settings")} />
      </BottomNavigation>
    </Paper>
  );
}

type Section = {
  key: string;
  title: string;
  icon: ReactNode;
  hint: string;
  body: () => ReactNode;
};

const SECTIONS: Section[] = [
  {
    key: "downloads",
    title: "Downloads",
    icon: <Headphones />,
    hint: "Quality, library folder, videos, Atmos, lyrics",
    body: () => <DownloadSettings part="main" />,
  },
  {
    key: "phone",
    title: "On this phone",
    icon: <PhoneAndroid />,
    hint: "Wi-Fi only, charger, storage, background, watched playlists",
    body: () => <PhoneRules />,
  },
  {
    key: "upgrade",
    title: "Upgrade old songs",
    icon: <AutoAwesome />,
    hint: "Swap the phone's MP3s for lossless copies from Tidal",
    body: () => <UpgradeOldSongs />,
  },
  {
    key: "laptop",
    title: "Songs from the laptop",
    icon: <Laptop />,
    hint: "Copy new songs from Tidepool on the laptop",
    body: () => <LaptopSync />,
  },
  {
    key: "files",
    title: "File names and more",
    icon: <DriveFileRenameOutline />,
    hint: "How files are named, skipping, songs at the same time",
    body: () => <DownloadSettings part="files" />,
  },
  {
    key: "updates",
    title: "Updates",
    icon: <SystemUpdateAlt />,
    hint: "Tidepool version, install new versions",
    body: () => <Updates />,
  },
  {
    key: "account",
    title: "Tidal account and config",
    icon: <ManageAccounts />,
    hint: "Log out of Tidal, view or edit config.toml",
    body: () => <TidalPanel />,
  },
];

/** Settings in the Android app: a menu, and one section per screen. */
export function PhoneSettings() {
  const location = useLocation();
  const navigate = useNavigate();
  const key = location.hash.replace("#", "");
  const section = SECTIONS.find((s) => s.key === (key === "tidal" ? "downloads" : key));

  useEffect(() => {
    window.scrollTo(0, 0);
  }, [section?.key]);

  if (!section) return <Menu open={(k) => navigate(`/parameters#${k}`)} />;

  const back = () => (location.key !== "default" ? navigate(-1) : navigate("/parameters", { replace: true }));
  return (
    <Container maxWidth="md" sx={{ px: 1.5 }}>
      <Stack direction="row" sx={{ alignItems: "center", gap: 0.5, py: 1.5 }}>
        <IconButton onClick={back} aria-label="Back to settings" edge="start">
          <ArrowBack />
        </IconButton>
        <Typography variant="h2" sx={{ fontSize: "1.25rem" }}>
          {section.title}
        </Typography>
      </Stack>
      <InSection.Provider value={true}>{section.body()}</InSection.Provider>
    </Container>
  );
}

function Menu({ open }: { open: (key: string) => void }) {
  const { quality, tiddlConfig } = useConfigProvider();
  const hints: Record<string, string | undefined> = {
    downloads: downloadsHint(quality, tiddlConfig?.download?.download_path),
    phone: phoneHint(),
  };
  return (
    <Container maxWidth="md" sx={{ px: 1.5, pt: 2 }}>
      <Typography variant="h2" sx={{ fontSize: "1.4rem", px: 0.5, mb: 1.5 }}>
        Settings
      </Typography>
      <Paper variant="outlined" sx={{ borderRadius: "20px", overflow: "hidden", bgcolor: alpha(tide.surface, 0.7) }}>
        {SECTIONS.map((s, i) => (
          <ButtonBase
            key={s.key}
            onClick={() => open(s.key)}
            data-testid={`settings-${s.key}`}
            sx={{
              width: "100%",
              textAlign: "left",
              display: "flex",
              alignItems: "center",
              gap: 1.75,
              px: 2,
              py: 1.75,
              borderTop: i ? `1px solid ${tide.line}` : 0,
            }}
          >
            <Box
              sx={{
                flex: "0 0 auto",
                width: 40,
                height: 40,
                borderRadius: "12px",
                display: "grid",
                placeItems: "center",
                color: tide.teal,
                bgcolor: alpha(tide.teal, 0.1),
              }}
            >
              {s.icon}
            </Box>
            <Box sx={{ flex: "1 1 auto", minWidth: 0 }}>
              <Typography sx={{ fontWeight: 600 }}>{s.title}</Typography>
              <Typography variant="body2" sx={{ color: "text.secondary", mt: 0.25 }}>
                {hints[s.key] ?? s.hint}
              </Typography>
            </Box>
            <ChevronRight sx={{ color: tide.muted, flex: "0 0 auto" }} />
          </ButtonBase>
        ))}
      </Paper>
    </Container>
  );
}

const QUALITY: Record<string, string> = { low: "Low", normal: "Normal", high: "High (FLAC)", max: "Max (Hi-Res FLAC)" };

function downloadsHint(quality?: string, path?: string) {
  if (!quality) return undefined;
  const folder = androidMusicFolders().find((f) => f.path === path);
  return `${QUALITY[quality] ?? quality} quality${folder ? ` · ${folder.label}` : ""} · videos, Atmos, lyrics`;
}

function phoneHint() {
  const s = androidPhoneSettings();
  if (!s) return undefined;
  const on = [s.wifiOnly && "Wi-Fi only", s.chargingOnly && "only while charging", s.skipOnPhone && "skips songs it has"].filter(Boolean);
  return on.length ? `${on.join(", ")} · background, watched playlists` : undefined;
}
