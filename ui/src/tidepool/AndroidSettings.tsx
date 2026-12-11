// Settings that only exist in the Android app: when downloads may run, running
// in the background, skipping songs the phone already has, watched playlists,
// and copying new songs from Tidepool on the laptop over Tailscale. Each card
// is a section of the app's Settings menu (PhoneShell.tsx).
import { ReactNode, useCallback, useEffect, useState } from "react";
import { CheckCircle, Laptop, Save, Sync } from "@mui/icons-material";
import {
  Alert,
  alpha,
  Box,
  Button,
  Chip,
  CircularProgress,
  LinearProgress,
  MenuItem,
  Paper,
  Stack,
  Switch,
  TextField,
  Typography,
} from "@mui/material";
import { TIDARR_API_URL } from "src/contants";
import { handleForbidden, withAuthHeader } from "src/helpers/auth-utils";

import {
  allowAndroidSdAccess,
  androidBackgroundStatus,
  androidPhoneSettings,
  androidSdAccess,
  fixAndroidBackground,
  PhoneSettingKey,
  PhoneSettings,
  setAndroidPhoneSetting,
} from "./android";
import { formatBytes, when } from "./Phone";
import { useInSection } from "./section";
import { tide } from "./theme";

type LaptopProgress = { current: string; done: number; total: number; bytesDone: number; bytesTotal: number };

type LaptopRun = {
  at: number;
  copied: number;
  bytes: number;
  already: number;
  failed: number;
  waiting: number;
  waitingBytes: number;
  error: string | null;
  needsConfirm: boolean;
};

export type LaptopStatus = {
  enabled: boolean;
  url: string;
  hasPassword: boolean;
  intervalMinutes: number;
  running: boolean;
  progress: LaptopProgress | null;
  last: LaptopRun | null;
};

async function api<T>(path: string, init?: RequestInit): Promise<T | undefined> {
  try {
    const res = await fetch(`${TIDARR_API_URL}${path}`, withAuthHeader({ cache: "no-cache", ...init }));
    if (handleForbidden(res) || !res.ok) return;
    const text = await res.text();
    return text ? (JSON.parse(text) as T) : undefined;
  } catch {
    return;
  }
}

function post<T>(path: string, body: object = {}) {
  return api<T>(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
}

function Card({ title, hint, icon, children }: { title: string; hint: ReactNode; icon?: ReactNode; children: ReactNode }) {
  const inSection = useInSection();
  return (
    <Paper variant="outlined" sx={{ p: { xs: 2, md: 3 }, mb: 3, borderRadius: "20px", bgcolor: alpha(tide.surface, 0.7) }}>
      {!inSection && (
        <Stack direction="row" sx={{ alignItems: "center", gap: 1 }}>
          {icon}
          <Typography variant="h2">{title}</Typography>
        </Stack>
      )}
      <Typography variant="body2" sx={{ color: "text.secondary", mt: inSection ? 0 : 0.5, mb: 1 }}>
        {hint}
      </Typography>
      {children}
    </Paper>
  );
}

function Toggle({
  title,
  hint,
  checked,
  onChange,
  extra,
  testId,
}: {
  title: string;
  hint: ReactNode;
  checked: boolean;
  onChange: (on: boolean) => void;
  extra?: ReactNode;
  testId?: string;
}) {
  return (
    <Stack direction="row" sx={{ gap: 1.5, py: 1.5, borderBottom: `1px solid ${tide.line}`, "&:last-of-type": { borderBottom: 0 } }}>
      <Box sx={{ flex: "1 1 auto" }}>
        <Typography sx={{ fontWeight: 600 }}>{title}</Typography>
        <Typography variant="body2" sx={{ color: "text.secondary", mt: 0.25 }}>
          {hint}
        </Typography>
        {extra && <Box sx={{ mt: 1, display: "flex", gap: 1, flexWrap: "wrap", alignItems: "center" }}>{extra}</Box>}
      </Box>
      <Switch checked={checked} onChange={(e) => onChange(e.target.checked)} slotProps={{ input: { "data-testid": testId } as object }} />
    </Stack>
  );
}

/** Android's battery optimization, and the phone maker's own settings. */
function KeepRunning() {
  const [b, setB] = useState(androidBackgroundStatus());

  // Re-check after coming back from Android's settings.
  useEffect(() => {
    const refresh = () => document.visibilityState === "visible" && setB(androidBackgroundStatus());
    document.addEventListener("visibilitychange", refresh);
    return () => document.removeEventListener("visibilitychange", refresh);
  }, []);

  if (!b) return null;
  return (
    <Stack direction="row" sx={{ gap: 1.5, py: 1.5, borderBottom: `1px solid ${tide.line}`, alignItems: "flex-start" }}>
      <Box sx={{ flex: "1 1 auto" }}>
        <Typography sx={{ fontWeight: 600 }}>Keep running in the background</Typography>
        <Typography variant="body2" sx={{ color: "text.secondary", mt: 0.25 }}>
          {b.steps.length > 0
            ? `So downloads go on with the screen off. ${b.maker} phones also need: ${b.steps.map((st) => `${st.label} (${st.hint})`).join(", ")}.`
            : "So downloads go on with the screen off."}
        </Typography>
        <Box sx={{ mt: 1 }}>
          <Chip
            size="small"
            color={b.unrestricted ? "success" : "warning"}
            icon={b.unrestricted ? <CheckCircle /> : undefined}
            label={b.unrestricted ? "Battery optimization off" : "Battery optimization on"}
          />
        </Box>
      </Box>
      <Button size="small" variant="outlined" onClick={() => fixAndroidBackground()} sx={{ flex: "0 0 auto" }}>
        {b.unrestricted && b.steps.length > 0 ? `${b.maker} settings` : "Fix"}
      </Button>
    </Stack>
  );
}

/** Android lets apps save to an SD card only after the user picks it once in
 * Android's folder picker. */
function SdCardAccess() {
  const [sd, setSd] = useState(androidSdAccess());

  useEffect(() => {
    const refresh = () => setSd(androidSdAccess());
    const t = window.setInterval(refresh, 3_000);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      window.clearInterval(t);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, []);

  if (!sd || sd.cards.length === 0) return null;
  const allowed = sd.libraryOnSd ? sd.libraryAllowed : sd.cards.every((c) => c.allowed);
  return (
    <Stack direction="row" sx={{ gap: 1.5, py: 1.5, borderBottom: `1px solid ${tide.line}`, alignItems: "flex-start" }}>
      <Box sx={{ flex: "1 1 auto" }}>
        <Typography sx={{ fontWeight: 600 }}>SD card access</Typography>
        <Typography variant="body2" sx={{ color: "text.secondary", mt: 0.25 }}>
          {allowed
            ? "Tidepool may save songs to the SD card."
            : sd.libraryOnSd
              ? 'Your library is on the SD card. Android asks once before Tidepool may save there: tap Allow, then "Use this folder" and Allow. Downloads that could not be moved are retried by themselves.'
              : 'Needed only if you put the library on the SD card. Tap Allow, then "Use this folder" and Allow.'}
        </Typography>
        <Box sx={{ mt: 1 }}>
          <Chip
            size="small"
            color={allowed ? "success" : sd.libraryOnSd ? "warning" : "default"}
            icon={allowed ? <CheckCircle /> : undefined}
            label={allowed ? "Allowed" : "Not allowed yet"}
          />
        </Box>
      </Box>
      {!allowed && (
        <Button size="small" variant="outlined" onClick={() => allowAndroidSdAccess()} sx={{ flex: "0 0 auto" }} data-testid="btn-allow-sd">
          Allow
        </Button>
      )}
    </Stack>
  );
}

/** Wi-Fi only, charging only, low storage, running in the background, songs
 * already on the phone, watched playlists. */
export function PhoneRules() {
  const [s, setS] = useState<PhoneSettings | undefined>(androidPhoneSettings());
  const [watched, setWatched] = useState<number>();
  const [checking, setChecking] = useState(false);

  useEffect(() => {
    const refresh = () => setS(androidPhoneSettings());
    const t = window.setInterval(refresh, 5_000);
    api<unknown[]>("/sync/list").then((l) => setWatched(Array.isArray(l) ? l.length : undefined));
    return () => window.clearInterval(t);
  }, []);

  if (!s) return null;
  const set = (key: PhoneSettingKey, on: boolean) => setS(setAndroidPhoneSetting(key, on) ?? { ...s, [key]: on });
  const network = { wifi: "On Wi-Fi now", mobile: "On mobile data now", offline: "Offline now" }[s.network];

  return (
    <Card title="On this phone" hint="When downloads may run. Waiting downloads continue by themselves once they can.">
      <Toggle
        title="Wi-Fi only"
        hint="Downloads wait while the phone is on mobile data."
        checked={s.wifiOnly}
        onChange={(on) => set("wifiOnly", on)}
        extra={<Chip size="small" label={network} color={s.network === "wifi" ? "success" : "default"} />}
        testId="switch-wifi-only"
      />
      <Toggle
        title="Only while charging"
        hint="Downloads wait until the phone is plugged in. Handy with big playlists overnight."
        checked={s.chargingOnly}
        onChange={(on) => set("chargingOnly", on)}
        extra={<Chip size="small" label={s.charging ? "Charging now" : "Not charging now"} color={s.charging ? "success" : "default"} />}
      />
      <KeepRunning />
      <SdCardAccess />
      <Toggle
        title="Pause when storage is low"
        hint="Downloads wait when less than 1 GB is free where the library is, and continue once there is room again."
        checked={s.storageGuard}
        onChange={(on) => set("storageGuard", on)}
      />
      <Toggle
        title="Skip songs already on the phone"
        hint="Before each download, Tidepool looks in Android's music library (phone and SD card, any folder) for the same song: same title, artist and length."
        checked={s.skipOnPhone}
        onChange={(on) => set("skipOnPhone", on)}
        extra={s.skipOnPhone && <Chip size="small" label={`${s.songsOnPhone.toLocaleString()} songs found`} />}
      />
      {s.replaceLower !== undefined && (
        <Toggle
          title="Replace lower-quality copies"
          hint='When the phone has a song only as an MP3 or another lower quality, download the better version anyway and move the old file to the "Tidepool replaced" folder on the same storage. Nothing is deleted.'
          checked={s.replaceLower}
          onChange={(on) => set("replaceLower", on)}
        />
      )}
      <Stack direction="row" sx={{ gap: 1.5, py: 1.5, alignItems: "center" }}>
        <Box sx={{ flex: "1 1 auto" }}>
          <Typography sx={{ fontWeight: 600 }}>Watched playlists</Typography>
          <Typography variant="body2" sx={{ color: "text.secondary", mt: 0.25 }}>
            {watched === undefined
              ? "Checked every day at 3 AM."
              : watched === 0
                ? "None yet. Open a playlist and tap its sync button to add it to the watch list: Tidepool checks it every day at 3 AM and downloads new songs."
                : `${watched} watched. Checked every day at 3 AM; new songs download by themselves.`}
          </Typography>
        </Box>
        <Button
          size="small"
          variant="outlined"
          disabled={!watched || checking}
          startIcon={checking ? <CircularProgress size={14} /> : <Sync />}
          onClick={async () => {
            setChecking(true);
            await post("/sync/trigger");
            window.setTimeout(() => setChecking(false), 3_000);
          }}
        >
          Check now
        </Button>
      </Stack>
    </Card>
  );
}

const INTERVALS = [
  { value: 30, label: "Every 30 minutes" },
  { value: 60, label: "Every hour" },
  { value: 180, label: "Every 3 hours" },
  { value: 360, label: "Every 6 hours" },
  { value: 1440, label: "Once a day" },
];

/** Copies new songs from Tidepool on the laptop (its Phone sync share) over Tailscale. */
export function LaptopSync() {
  const [status, setStatus] = useState<LaptopStatus>();
  const [url, setUrl] = useState<string>();
  const [password, setPassword] = useState("");
  const [saving, setSaving] = useState(false);

  const refresh = useCallback(async () => {
    const s = await api<LaptopStatus>("/tidepool/laptop");
    if (s) {
      setStatus(s);
      setUrl((u) => (u === undefined ? s.url : u));
    }
  }, []);

  useEffect(() => {
    refresh();
    const t = window.setInterval(refresh, 3_000);
    return () => window.clearInterval(t);
  }, [refresh]);

  if (!status || url === undefined) return null;

  const dirty = url.trim() !== status.url || password.trim() !== "";
  const save = async (extra: Partial<{ enabled: boolean; intervalMinutes: number }> = {}) => {
    setSaving(true);
    const s = await post<LaptopStatus>("/tidepool/laptop", { url: url.trim(), password: password.trim(), ...extra });
    setSaving(false);
    if (s) {
      setStatus(s);
      setPassword("");
    }
  };
  const sync = async (confirm = false) => {
    const s = await post<LaptopStatus>("/tidepool/laptop/sync", { confirm });
    if (s) setStatus(s);
  };
  const ready = !!status.url && status.hasPassword;
  const last = status.last;
  const p = status.progress;

  return (
    <Card
      icon={<Laptop sx={{ color: tide.teal }} />}
      title="New songs from the laptop"
      hint={
        <>
          Copies songs that Tidepool on your laptop downloaded, instead of downloading them again. Both need Tailscale on. On the laptop, open
          Phone sync (the phone icon at the top), turn it on, and copy its address and password here.
        </>
      }
    >
      <Stack spacing={1.5} sx={{ mt: 1 }}>
        <TextField
          size="small"
          label="Laptop address"
          placeholder="100.x.y.z or the laptop's Tailscale name"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
          slotProps={{ htmlInput: { spellCheck: false, autoCapitalize: "none", inputMode: "url" } }}
        />
        <TextField
          size="small"
          label="Phone sync password"
          type="password"
          placeholder={status.hasPassword ? "Saved. Type to change it" : ""}
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          slotProps={{ htmlInput: { autoCapitalize: "none" } }}
        />
        <Stack direction="row" sx={{ gap: 1, flexWrap: "wrap", alignItems: "center" }}>
          {dirty && (
            <Button variant="contained" startIcon={saving ? <CircularProgress size={14} /> : <Save />} disabled={saving} onClick={() => save()}>
              Save
            </Button>
          )}
          <Button variant="outlined" startIcon={<Sync />} disabled={!ready || dirty || status.running} onClick={() => sync()}>
            Copy new songs now
          </Button>
        </Stack>
        <Stack direction="row" sx={{ gap: 1, flexWrap: "wrap", alignItems: "center" }}>
          <Switch checked={status.enabled} disabled={!ready && !status.enabled} onChange={(e) => save({ enabled: e.target.checked })} />
          <Typography variant="body2">Check by itself</Typography>
          <TextField
            select
            size="small"
            value={status.intervalMinutes}
            disabled={!status.enabled}
            onChange={(e) => save({ intervalMinutes: Number(e.target.value) })}
            sx={{ minWidth: 170 }}
          >
            {INTERVALS.map((i) => (
              <MenuItem key={i.value} value={i.value}>
                {i.label}
              </MenuItem>
            ))}
          </TextField>
        </Stack>

        {status.running && (
          <Box>
            <Typography variant="body2" sx={{ mb: 0.5 }}>
              {p && p.total > 0
                ? `Copying ${p.done} of ${p.total} songs · ${formatBytes(p.bytesDone)} of ${formatBytes(p.bytesTotal)}`
                : "Looking for new songs on the laptop…"}
            </Typography>
            <LinearProgress
              variant={p && p.bytesTotal > 0 ? "determinate" : "indeterminate"}
              value={p && p.bytesTotal > 0 ? (100 * p.bytesDone) / p.bytesTotal : 0}
            />
            {p?.current && (
              <Typography variant="caption" sx={{ color: "text.secondary" }}>
                {p.current}
              </Typography>
            )}
          </Box>
        )}

        {!status.running && last?.needsConfirm && (
          <Alert
            severity="info"
            action={
              <Button color="inherit" size="small" onClick={() => sync(true)}>
                Copy all
              </Button>
            }
          >
            {last.waiting} songs ({formatBytes(last.waitingBytes)}) are on the laptop and not on this phone. Copy them all?
          </Alert>
        )}

        {!status.running && last?.error && !last.needsConfirm && (
          <Alert severity="warning">
            {last.error}
          </Alert>
        )}

        {!status.running && last && !last.error && !last.needsConfirm && (
          <Typography variant="body2" sx={{ color: "text.secondary", display: "flex", alignItems: "center", gap: 0.5 }}>
            <CheckCircle fontSize="small" sx={{ color: tide.teal }} />
            {`Last check ${when(last.at)}: `}
            {last.copied > 0 ? `copied ${last.copied} song${last.copied === 1 ? "" : "s"} (${formatBytes(last.bytes)})` : "nothing new"}
            {last.failed > 0 ? `, ${last.failed} failed` : ""}
          </Typography>
        )}
      </Stack>
    </Card>
  );
}
