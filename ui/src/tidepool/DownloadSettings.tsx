// The settings people change most, as a form. Writes config.toml in place,
// so comments and every other setting stay as they are.
import { ReactNode, useCallback, useEffect, useMemo, useState } from "react";
import { CheckCircle, NotificationsActive, Save, Undo } from "@mui/icons-material";
import {
  Alert,
  alpha,
  Box,
  Button,
  Chip,
  CircularProgress,
  MenuItem,
  Paper,
  Stack,
  Switch,
  TextField,
  ToggleButton,
  ToggleButtonGroup,
  Typography,
} from "@mui/material";
import { useApiFetcher } from "src/provider/ApiFetcherProvider";
import { useConfigProvider } from "src/provider/ConfigProvider";

import { androidBackgroundStatus, androidMusicFolders, fixAndroidBackground, isAndroidApp } from "./android";
import { AndroidSettings } from "./AndroidSettings";
import { notificationsEnabled, setNotificationsEnabled } from "./Extras";
import { tide } from "./theme";
import { getTomlValue, setTomlValue } from "./tomlEdit";

type Field = {
  section: string;
  key: string;
  fallback: string | number | boolean;
};

const FIELDS = {
  quality: { section: "download", key: "track_quality", fallback: "high" },
  template: { section: "templates", key: "default", fallback: "{album.artist}/{album.date:%Y} - {album.title}/{item.number:02d}. {item.title_version}" },
  playlistTemplate: { section: "templates", key: "playlist", fallback: "" },
  videos: { section: "download", key: "videos_filter", fallback: "none" },
  atmos: { section: "download", key: "atmos_filter", fallback: "none" },
  lyrics: { section: "metadata", key: "lyrics", fallback: true },
  lrc: { section: "download", key: "write_lrc_file", fallback: false },
  cover: { section: "metadata", key: "cover", fallback: true },
  skip: { section: "download", key: "skip_existing", fallback: true },
  threads: { section: "download", key: "threads_count", fallback: 4 },
  path: { section: "download", key: "download_path", fallback: "" },
} satisfies Record<string, Field>;

type Name = keyof typeof FIELDS;
type Values = Record<Name, string | number | boolean>;

const TEMPLATE_PRESETS = [
  { label: "Artist / Title", value: "{artist}/{title}" },
  { label: "Artist / Year - Album / 01. Title", value: "{album.artist}/{album.date:%Y} - {album.title}/{item.number:02d}. {item.title_version}" },
  { label: "Artist - Title", value: "{item.artist} - {item.title_version}" },
];

function Row({ title, hint, children }: { title: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <Stack
      direction={{ xs: "column", md: "row" }}
      sx={{ gap: { xs: 1.5, md: 4 }, py: 2.25, borderBottom: `1px solid ${tide.line}`, "&:last-of-type": { borderBottom: 0 } }}
    >
      <Box sx={{ flex: "0 0 32%" }}>
        <Typography sx={{ fontWeight: 600 }}>{title}</Typography>
        {hint && (
          <Typography variant="body2" sx={{ color: "text.secondary", mt: 0.5 }}>
            {hint}
          </Typography>
        )}
      </Box>
      <Box sx={{ flex: "1 1 auto", display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>{children}</Box>
    </Stack>
  );
}

function Choice<T extends string>({
  value,
  options,
  onChange,
}: {
  value: T;
  options: { value: T; label: string }[];
  onChange: (v: T) => void;
}) {
  return (
    <ToggleButtonGroup exclusive size="small" value={value} onChange={(_e, v) => v && onChange(v)} sx={{ flexWrap: "wrap" }}>
      {options.map((o) => (
        <ToggleButton key={o.value} value={o.value} sx={{ px: 2 }}>
          {o.label}
        </ToggleButton>
      ))}
    </ToggleButtonGroup>
  );
}

export function DownloadSettings() {
  const {
    actions: { get_tiddl_toml, set_tiddl_toml },
  } = useApiFetcher();
  const {
    actions: { checkAPI },
  } = useConfigProvider();

  const [text, setText] = useState<string>();
  const [values, setValues] = useState<Values>();
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string>();
  const [notify, setNotify] = useState(notificationsEnabled());
  const android = isAndroidApp();
  const folders = useMemo(() => androidMusicFolders(), []);
  const [background, setBackground] = useState(androidBackgroundStatus());

  // Re-check after coming back from Android's settings.
  useEffect(() => {
    if (!android) return;
    const refresh = () => document.visibilityState === "visible" && setBackground(androidBackgroundStatus());
    document.addEventListener("visibilitychange", refresh);
    return () => document.removeEventListener("visibilitychange", refresh);
  }, [android]);

  const read = useCallback((toml: string): Values => {
    const out = {} as Values;
    for (const [name, f] of Object.entries(FIELDS) as [Name, Field][]) {
      out[name] = getTomlValue(toml, f.section, f.key) ?? f.fallback;
    }
    return out;
  }, []);

  const load = useCallback(async () => {
    const toml = (await get_tiddl_toml()) ?? "";
    setText(toml);
    setValues(read(toml));
  }, [get_tiddl_toml, read]);

  useEffect(() => {
    load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const original = useMemo(() => (text !== undefined ? read(text) : undefined), [text, read]);
  const changed = useMemo(
    () => (values && original ? (Object.keys(FIELDS) as Name[]).filter((n) => values[n] !== original[n]) : []),
    [values, original],
  );

  if (!values || text === undefined) {
    return (
      <Box sx={{ display: "flex", justifyContent: "center", py: 4 }}>
        <CircularProgress />
      </Box>
    );
  }

  const set = (name: Name, v: string | number | boolean) => {
    setSaved(false);
    setValues({ ...values, [name]: v });
  };

  const save = async () => {
    setSaving(true);
    setError(undefined);
    let toml = text;
    for (const name of changed) {
      const f = FIELDS[name];
      toml = setTomlValue(toml, f.section, f.key, values[name]);
    }
    const res = await set_tiddl_toml(toml);
    setSaving(false);
    if (!res?.success) {
      setError(res?.message || "Could not save the settings.");
      return;
    }
    setText(toml);
    setSaved(true);
    checkAPI();
  };

  return (
    <>
      <Paper variant="outlined" sx={{ p: { xs: 2, md: 3 }, mt: 3, mb: android ? 3 : 4, borderRadius: "20px", bgcolor: alpha(tide.surface, 0.7) }}>
        <Stack direction="row" sx={{ alignItems: "center", gap: 2, flexWrap: "wrap", mb: 1 }}>
          <Box sx={{ flex: "1 1 auto" }}>
            <Typography variant="h2">Download settings</Typography>
            <Typography variant="body2" sx={{ color: "text.secondary", mt: 0.5 }}>
              Saved to config.toml. Everything else stays as you wrote it.
            </Typography>
          </Box>
          {changed.length > 0 && (
            <Button startIcon={<Undo />} onClick={() => setValues(original)} disabled={saving}>
              Undo
            </Button>
          )}
          <Button
            variant="contained"
            startIcon={saving ? <CircularProgress size={16} /> : saved && !changed.length ? <CheckCircle /> : <Save />}
            onClick={save}
            disabled={saving || changed.length === 0}
            data-testid="btn-save-download-settings"
          >
            {saved && !changed.length ? "Saved" : changed.length ? `Save ${changed.length} change${changed.length > 1 ? "s" : ""}` : "Save"}
          </Button>
        </Stack>
        {error && (
          <Alert severity="error" sx={{ my: 1 }}>
            {error}
          </Alert>
        )}

        <Row title="Quality" hint="High is FLAC 16-bit. Max is up to 24-bit and falls back to the best quality each track has.">
          <Choice
            value={String(values.quality)}
            onChange={(v) => set("quality", v)}
            options={[
              { value: "low", label: "Low" },
              { value: "normal", label: "Normal" },
              { value: "high", label: "High" },
              { value: "max", label: "Max" },
            ]}
          />
        </Row>

        <Row
          title="File names"
          hint={
            <>
              Folders with <code>/</code>. Useful fields: <code>{"{artist}"}</code> <code>{"{title}"}</code>{" "}
              <code>{"{album.title}"}</code> <code>{"{album.artist}"}</code> <code>{"{item.number:02d}"}</code>{" "}
              <code>{"{album.date:%Y}"}</code>
            </>
          }
        >
          <TextField
            fullWidth
            size="small"
            value={String(values.template)}
            onChange={(e) => set("template", e.target.value)}
            slotProps={{ htmlInput: { spellCheck: false, style: { fontFamily: "Consolas, Menlo, monospace" } } }}
          />
          {TEMPLATE_PRESETS.map((p) => (
            <Chip
              key={p.value}
              label={p.label}
              variant={values.template === p.value ? "filled" : "outlined"}
              color={values.template === p.value ? "primary" : "default"}
              onClick={() => set("template", p.value)}
              size="small"
            />
          ))}
        </Row>

        <Row title="Playlist file names" hint="Leave empty to use the file names above.">
          <TextField
            fullWidth
            size="small"
            placeholder={String(values.template)}
            value={String(values.playlistTemplate)}
            onChange={(e) => set("playlistTemplate", e.target.value)}
            slotProps={{ htmlInput: { spellCheck: false, style: { fontFamily: "Consolas, Menlo, monospace" } } }}
          />
        </Row>

        <Row title="Music videos in playlists" hint='"Song instead" finds each video&apos;s song on Tidal and downloads it like any other track.'>
          <Choice
            value={String(values.videos)}
            onChange={(v) => set("videos", v)}
            options={[
              { value: "none", label: "Skip" },
              { value: "audio", label: "Song instead" },
              { value: "allow", label: "Download videos" },
            ]}
          />
        </Row>

        <Row title="Dolby Atmos" hint="Stereo asks Tidal for the stereo mix of songs that also have an Atmos mix.">
          <Choice
            value={String(values.atmos)}
            onChange={(v) => set("atmos", v)}
            options={[
              { value: "none", label: "Stereo" },
              { value: "allow", label: "Atmos when there is one" },
              { value: "only", label: "Atmos only" },
            ]}
          />
        </Row>

        <Row title="Lyrics" hint="Synced lyrics when Tidal has them.">
          <Stack direction="row" sx={{ alignItems: "center" }}>
            <Switch checked={!!values.lyrics} onChange={(e) => set("lyrics", e.target.checked)} />
            <Typography variant="body2">In the song file</Typography>
          </Stack>
          <Stack direction="row" sx={{ alignItems: "center" }}>
            <Switch checked={!!values.lrc} onChange={(e) => set("lrc", e.target.checked)} />
            <Typography variant="body2">Also as .lrc files</Typography>
          </Stack>
        </Row>

        <Row title="Album art">
          <Stack direction="row" sx={{ alignItems: "center" }}>
            <Switch checked={!!values.cover} onChange={(e) => set("cover", e.target.checked)} />
            <Typography variant="body2">In the song file</Typography>
          </Stack>
        </Row>

        <Row title="Songs you already have" hint="Checks your library folder before downloading.">
          <Stack direction="row" sx={{ alignItems: "center" }}>
            <Switch checked={!!values.skip} onChange={(e) => set("skip", e.target.checked)} />
            <Typography variant="body2">Skip them</Typography>
          </Stack>
        </Row>

        <Row title="Songs at the same time" hint="Fewer is gentler when Tidal says to slow down.">
          <TextField select size="small" value={Number(values.threads)} onChange={(e) => set("threads", Number(e.target.value))} sx={{ width: 120 }}>
            {[1, 2, 3, 4, 6, 8].map((n) => (
              <MenuItem key={n} value={n}>
                {n}
              </MenuItem>
            ))}
          </TextField>
        </Row>

        <Row
          title="Library folder"
          hint={android ? "Where finished downloads go. Music players find songs in any folder on the phone or SD card." : "Where finished downloads go."}
        >
          <Stack spacing={1} sx={{ width: "100%" }}>
            <TextField
              fullWidth
              size="small"
              value={String(values.path)}
              onChange={(e) => set("path", e.target.value)}
              slotProps={{ htmlInput: { spellCheck: false } }}
            />
            {folders.length > 0 && (
              <Stack direction="row" sx={{ flexWrap: "wrap", gap: 1 }}>
                {folders.map((f) => (
                  <Chip
                    key={f.path}
                    label={f.label}
                    size="small"
                    variant={values.path === f.path ? "filled" : "outlined"}
                    color={values.path === f.path ? "primary" : "default"}
                    onClick={() => set("path", f.path)}
                  />
                ))}
              </Stack>
            )}
          </Stack>
        </Row>

        {background && (
          <Row
            title="Keep running in the background"
            hint={
              background.steps.length > 0
                ? `So downloads go on with the screen off. ${background.maker} phones also need: ${background.steps.map((st) => `${st.label} (${st.hint})`).join(", ")}.`
                : "So downloads go on with the screen off."
            }
          >
            <Stack direction="row" sx={{ alignItems: "center", gap: 1, flexWrap: "wrap" }}>
              <Chip
                size="small"
                color={background.unrestricted ? "success" : "warning"}
                icon={background.unrestricted ? <CheckCircle /> : undefined}
                label={background.unrestricted ? "Battery optimization off" : "Battery optimization on"}
              />
              <Button size="small" variant="outlined" onClick={() => fixAndroidBackground()}>
                {background.unrestricted && background.steps.length > 0 ? `${background.maker} settings` : "Fix"}
              </Button>
            </Stack>
          </Row>
        )}

        {android ? (
          <Row title="Notifications" hint="The Tidepool app tells you when a download finishes or fails, even when it's closed.">
            <Typography variant="body2" sx={{ display: "flex", alignItems: "center", gap: 0.5 }}>
              <NotificationsActive fontSize="small" sx={{ color: "text.secondary" }} /> Handled by Android
            </Typography>
          </Row>
        ) : (
          <Row title="Notifications" hint="A desktop notification when a download finishes or fails. Stored in this browser.">
            <Stack direction="row" sx={{ alignItems: "center" }}>
              <Switch
                checked={notify}
                onChange={async (e) => {
                  const on = e.target.checked;
                  const ok = await setNotificationsEnabled(on);
                  setNotify(on && ok);
                }}
              />
              <Typography variant="body2" sx={{ display: "flex", alignItems: "center", gap: 0.5 }}>
                <NotificationsActive fontSize="small" sx={{ color: "text.secondary" }} /> Tell me when downloads finish
              </Typography>
            </Stack>
          </Row>
        )}

        {changed.length > 0 && (
          <Stack
            direction="row"
            sx={{
              position: "sticky",
              bottom: 56,
              mt: 2,
              p: 1.5,
              gap: 1,
              alignItems: "center",
              borderRadius: "14px",
              border: `1px solid ${alpha(tide.teal, 0.35)}`,
              bgcolor: alpha(tide.raised, 0.95),
              backdropFilter: "blur(8px)",
              boxShadow: `0 12px 30px -12px ${alpha("#000", 0.8)}`,
            }}
          >
            <Typography variant="body2" sx={{ flex: "1 1 auto", pl: 1 }}>
              {changed.length} unsaved change{changed.length > 1 ? "s" : ""}
            </Typography>
            <Button startIcon={<Undo />} onClick={() => setValues(original)} disabled={saving}>
              Undo
            </Button>
            <Button variant="contained" startIcon={saving ? <CircularProgress size={16} /> : <Save />} onClick={save} disabled={saving}>
              Save
            </Button>
          </Stack>
        )}
      </Paper>
      {android && <AndroidSettings />}
    </>
  );
}
