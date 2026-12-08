// Phone sync: Tidepool shares the library with your phone over Tailscale
// (read-only WebDAV), and this page shows what each phone has and what is
// still waiting.
import { ReactNode, useCallback, useEffect, useState } from "react";
import {
  CheckCircle,
  ContentCopy,
  DeleteOutlined,
  DoneAll,
  ExpandMore,
  PhoneAndroid,
  Refresh,
  Sync,
  Visibility,
  VisibilityOff,
} from "@mui/icons-material";
import {
  Accordion,
  AccordionDetails,
  AccordionSummary,
  Alert,
  alpha,
  Badge,
  Box,
  Button,
  Chip,
  Dialog,
  DialogContent,
  DialogTitle,
  IconButton,
  LinearProgress,
  Stack,
  Switch,
  Tab,
  Tabs,
  Tooltip,
  Typography,
} from "@mui/material";
import { TIDARR_API_URL } from "src/contants";
import { handleForbidden, withAuthHeader } from "src/helpers/auth-utils";

import { isAndroidApp } from "./android";
import { tide } from "./theme";

type TsPeer = {
  name: string;
  dnsName: string;
  os: string;
  ips: string[];
  online: boolean;
  lastSeen?: string | null;
};

type Fetched = { at: number; path: string };

export type PhoneDevice = {
  key: string;
  name: string;
  ip: string;
  os: string;
  app: string;
  online: boolean | null;
  active: boolean;
  firstSeen: number;
  lastSeen: number;
  lastFetch: number | null;
  upToDateAt: number | null;
  onPhone: number;
  waiting: number;
  waitingBytes: number;
  waitingList: string[];
  recent: Fetched[];
  bytesSent: number;
};

export type PhoneStatus = {
  enabled: boolean;
  running: boolean;
  error: string | null;
  port: number;
  allowLan: boolean;
  username: string;
  password: string;
  addresses: string[];
  library: { path: string; tracks: number; bytes: number };
  tailscale: {
    running: boolean;
    error: string | null;
    self: TsPeer | null;
    phones: TsPeer[];
  };
  devices: PhoneDevice[];
};

const URL = `${TIDARR_API_URL}/tidepool/phone`;

async function call(path = "", init?: RequestInit): Promise<PhoneStatus | undefined> {
  try {
    const res = await fetch(`${URL}${path}`, withAuthHeader({ cache: "no-cache", ...init }));
    if (handleForbidden(res) || !res.ok) return;
    return (await res.json()) as PhoneStatus;
  } catch {
    return;
  }
}

function post(path: string, body?: object) {
  return call(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body ?? {}),
  });
}

/** Phone sync status, refreshed every `everyMs`. */
export function usePhoneStatus(everyMs: number) {
  const [status, setStatus] = useState<PhoneStatus>();
  const refresh = useCallback(async () => {
    const s = await call();
    if (s) setStatus(s);
  }, []);
  useEffect(() => {
    refresh();
    const t = window.setInterval(refresh, everyMs);
    return () => window.clearInterval(t);
  }, [refresh, everyMs]);
  return { status, setStatus, refresh };
}

export function formatBytes(n: number) {
  if (n >= 1e9) return `${(n / 1e9).toFixed(1)} GB`;
  if (n >= 1e6) return `${Math.round(n / 1e6)} MB`;
  if (n >= 1e3) return `${Math.round(n / 1e3)} KB`;
  return `${n} B`;
}

/** "just now", "5 min ago", "today 9:45 AM", "Mon 30 Nov, 9:45 PM". */
export function when(ts: number | null | undefined, now = Date.now()) {
  if (!ts) return "never";
  const d = new Date(ts * 1000);
  const diff = Math.max(0, now - d.getTime());
  if (diff < 60_000) return "just now";
  if (diff < 3_600_000) return `${Math.round(diff / 60_000)} min ago`;
  const time = d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  const today = new Date(now);
  if (d.toDateString() === today.toDateString()) return `today ${time}`;
  const yesterday = new Date(now - 86_400_000);
  if (d.toDateString() === yesterday.toDateString()) return `yesterday ${time}`;
  return `${d.toLocaleDateString([], { weekday: "short", day: "numeric", month: "short" })}, ${time}`;
}

const songName = (rel: string) => rel.split("/").pop()?.replace(/\.[^.]+$/, "") ?? rel;
const songFolder = (rel: string) => rel.split("/").slice(0, -1).join(" / ");

/** Header button: a phone with a dot (green: up to date, amber: songs waiting). */
export function PhoneButton() {
  // The Android app already runs on the phone: nothing to sync to.
  return isAndroidApp() ? null : <PhoneButtonInner />;
}

function PhoneButtonInner() {
  const [open, setOpen] = useState(false);
  const { status } = usePhoneStatus(30_000);
  const waiting = status?.devices.reduce((n, d) => n + d.waiting, 0) ?? 0;
  const syncing = status?.devices.some((d) => d.active);
  const dot = !status?.enabled ? undefined : syncing ? "info" : waiting > 0 ? "warning" : status.devices.length ? "success" : undefined;
  const title = !status?.enabled
    ? "Phone sync (off)"
    : syncing
      ? "Phone sync: syncing now"
      : waiting > 0
        ? `Phone sync: ${waiting} song${waiting === 1 ? "" : "s"} waiting`
        : status.devices.length
          ? "Phone sync: up to date"
          : "Phone sync: waiting for your phone";

  return (
    <>
      <Tooltip title={title}>
        <IconButton
          onClick={() => setOpen(true)}
          aria-label="Phone sync"
          data-testid="btn-phone-sync"
          size={window.innerWidth > 1024 ? "large" : "small"}
        >
          <Badge color={dot ?? "default"} variant="dot" invisible={!dot}>
            <PhoneAndroid />
          </Badge>
        </IconButton>
      </Tooltip>
      {open && <PhoneDialog onClose={() => setOpen(false)} />}
    </>
  );
}

function PhoneDialog({ onClose }: { onClose: () => void }) {
  const { status, setStatus, refresh } = usePhoneStatus(4_000);
  const [busy, setBusy] = useState(false);

  async function toggle(on: boolean) {
    setBusy(true);
    const s = await post("", { enabled: on });
    if (s) setStatus(s);
    setBusy(false);
  }

  return (
    <Dialog open onClose={onClose} fullWidth maxWidth="md" slotProps={{ paper: { sx: { maxHeight: "min(90vh, 900px)" } } }}>
      <DialogTitle sx={{ display: "flex", alignItems: "center", gap: 1.5, pr: 2 }}>
        <PhoneAndroid sx={{ color: tide.teal }} />
        <Box sx={{ flex: 1 }}>
          Phone sync
          <Typography variant="body2" sx={{ color: "text.secondary", fontWeight: 400 }}>
            Your phone copies new songs from Tidepool over Tailscale. Tidepool only shares, it never changes your phone or your library.
          </Typography>
        </Box>
        <Tooltip title={status?.enabled ? "Stop sharing" : "Share my library with my phone"}>
          <Switch
            checked={!!status?.enabled}
            disabled={!status || busy}
            onChange={(e) => toggle(e.target.checked)}
            slotProps={{ input: { "aria-label": "Share my library with my phone" } }}
            data-testid="phone-sync-switch"
          />
        </Tooltip>
      </DialogTitle>
      <DialogContent dividers>
        {!status ? (
          <LinearProgress />
        ) : !status.enabled ? (
          <Off status={status} onEnable={() => toggle(true)} busy={busy} />
        ) : (
          <Stack spacing={2}>
            {status.error && <Alert severity="error">{status.error}</Alert>}
            {!status.tailscale.running && (
              <Alert severity="warning">
                {status.tailscale.error ?? "Tailscale is not connected"}. Phone sync works over Tailscale: install it on this
                computer and on your phone, and sign in with the same account.
              </Alert>
            )}
            <Devices status={status} setStatus={setStatus} refresh={refresh} />
            <Setup status={status} setStatus={setStatus} defaultOpen={status.devices.length === 0} />
          </Stack>
        )}
      </DialogContent>
    </Dialog>
  );
}

function Off({ status, onEnable, busy }: { status: PhoneStatus; onEnable: () => void; busy: boolean }) {
  return (
    <Stack spacing={2} sx={{ py: 2, alignItems: "flex-start" }}>
      <Typography>
        Turn this on and your phone can keep a copy of your library ({status.library.tracks.toLocaleString()} songs,{" "}
        {formatBytes(status.library.bytes)}) with FolderSync (for Poweramp) or Symfonium. New downloads reach the phone on its
        next sync, and this window shows what's on the phone and what's still waiting.
      </Typography>
      <Typography variant="body2" sx={{ color: "text.secondary" }}>
        Only your devices on Tailscale can connect, and they need a password. The share is read-only.
      </Typography>
      <Button variant="contained" startIcon={<Sync />} onClick={onEnable} disabled={busy}>
        Share my library with my phone
      </Button>
    </Stack>
  );
}

function Devices({
  status,
  setStatus,
  refresh,
}: {
  status: PhoneStatus;
  setStatus: (s: PhoneStatus) => void;
  refresh: () => void;
}) {
  const known = new Set(status.devices.map((d) => d.name.toLowerCase()));
  const others = status.tailscale.phones.filter((p) => !known.has(p.name.toLowerCase()));

  return (
    <Stack spacing={1.5}>
      <Stack direction="row" sx={{ alignItems: "center" }}>
        <Typography variant="overline" sx={{ color: "text.secondary", flex: 1 }}>
          Your phones
        </Typography>
        <Tooltip title="Refresh">
          <IconButton size="small" onClick={refresh}>
            <Refresh fontSize="small" />
          </IconButton>
        </Tooltip>
      </Stack>
      {status.devices.length === 0 && (
        <Alert severity="info" variant="outlined">
          No phone has synced yet. Set up FolderSync or Symfonium with the steps below: your phone shows up here as soon as it
          connects.
        </Alert>
      )}
      {status.devices.map((d) => (
        <DeviceCard key={d.key} device={d} total={status.library.tracks} setStatus={setStatus} />
      ))}
      {others.length > 0 && (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          On your Tailscale but not synced yet:{" "}
          {others.map((p, i) => (
            <span key={p.name}>
              {i > 0 && ", "}
              <b>{p.name}</b> ({p.online ? "online" : "offline"})
            </span>
          ))}
        </Typography>
      )}
    </Stack>
  );
}

function DeviceCard({ device: d, total, setStatus }: { device: PhoneDevice; total: number; setStatus: (s: PhoneStatus) => void }) {
  const [confirmForget, setConfirmForget] = useState(false);
  const upToDate = d.waiting === 0;
  const pct = total ? Math.round((d.onPhone / total) * 100) : 100;

  async function markUpToDate() {
    const s = await post(`/devices/${encodeURIComponent(d.key)}/up-to-date`);
    if (s) setStatus(s);
  }
  async function forget() {
    if (!confirmForget) {
      setConfirmForget(true);
      window.setTimeout(() => setConfirmForget(false), 4000);
      return;
    }
    const s = await call(`/devices/${encodeURIComponent(d.key)}`, { method: "DELETE" });
    if (s) setStatus(s);
  }

  return (
    <Box
      data-testid="phone-device"
      sx={{
        p: 2,
        borderRadius: 3,
        bgcolor: tide.surface,
        border: `1px solid ${d.active ? alpha(tide.teal, 0.5) : tide.line}`,
      }}
    >
      <Stack direction="row" spacing={1.5} sx={{ alignItems: "center", flexWrap: "wrap", rowGap: 1 }}>
        <PhoneAndroid sx={{ color: d.online === false ? "text.disabled" : tide.tealLight }} />
        <Typography sx={{ fontWeight: 700, fontSize: "1.05rem" }}>{d.name}</Typography>
        {d.online !== null && (
          <Chip
            size="small"
            label={d.online ? "Online" : "Offline"}
            color={d.online ? "success" : "default"}
            variant="outlined"
          />
        )}
        {d.app && <Chip size="small" label={d.app} variant="outlined" />}
        {d.active && <Chip size="small" icon={<Sync />} label="Syncing now" color="info" className="tp-pulse" />}
        <Box sx={{ flex: 1 }} />
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          Last song received {when(d.lastFetch)}
        </Typography>
      </Stack>

      <Stack direction="row" spacing={1} sx={{ alignItems: "center", mt: 1.5 }}>
        {upToDate ? (
          <>
            <CheckCircle sx={{ color: "success.main" }} />
            <Typography sx={{ fontWeight: 600 }}>Up to date</Typography>
          </>
        ) : (
          <Typography sx={{ fontWeight: 600, color: "warning.main" }}>
            {d.waiting.toLocaleString()} song{d.waiting === 1 ? "" : "s"} waiting · {formatBytes(d.waitingBytes)}
          </Typography>
        )}
        <Box sx={{ flex: 1 }} />
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          {d.onPhone.toLocaleString()} of {total.toLocaleString()} on the phone
        </Typography>
      </Stack>
      <LinearProgress variant="determinate" value={pct} sx={{ mt: 1 }} />

      {!upToDate && d.waiting > 50 && !d.upToDateAt && (
        <Alert severity="info" variant="outlined" sx={{ mt: 1.5 }}>
          Already copied your songs to this phone by cable? Press <b>Mark as up to date</b> so only new downloads count as
          waiting.
        </Alert>
      )}

      <Stack direction={{ xs: "column", sm: "row" }} spacing={2} sx={{ mt: 1.5 }}>
        <SongList title="Waiting" empty="Nothing waiting" items={d.waitingList.map((p) => ({ path: p }))} more={d.waiting} />
        <SongList title="Recently received" empty="Nothing yet" items={d.recent} more={d.recent.length} />
      </Stack>

      <Stack direction="row" spacing={1} sx={{ mt: 1.5, justifyContent: "flex-end" }}>
        <Tooltip title="Count everything downloaded until now as already on this phone">
          <span>
            <Button size="small" startIcon={<DoneAll />} onClick={markUpToDate} disabled={upToDate}>
              Mark as up to date
            </Button>
          </span>
        </Tooltip>
        <Button size="small" color="error" startIcon={<DeleteOutlined />} onClick={forget}>
          {confirmForget ? "Click again to forget" : "Forget"}
        </Button>
      </Stack>
    </Box>
  );
}

function SongList({ title, empty, items, more }: { title: string; empty: string; items: { path: string; at?: number }[]; more: number }) {
  return (
    <Box sx={{ flex: 1, minWidth: 0 }}>
      <Typography variant="caption" sx={{ color: "text.secondary", textTransform: "uppercase", letterSpacing: "0.06em" }}>
        {title}
      </Typography>
      {items.length === 0 ? (
        <Typography variant="body2" sx={{ color: "text.disabled", mt: 0.5 }}>
          {empty}
        </Typography>
      ) : (
        <Box component="ul" sx={{ listStyle: "none", p: 0, m: 0, mt: 0.5, maxHeight: 180, overflowY: "auto" }}>
          {items.map((it) => (
            <Box component="li" key={it.path} sx={{ py: 0.4, display: "flex", gap: 1, alignItems: "baseline" }}>
              <Typography variant="body2" noWrap sx={{ minWidth: 0, flex: 1 }} title={it.path}>
                {songName(it.path)}{" "}
                <Typography component="span" variant="caption" sx={{ color: "text.secondary" }}>
                  {songFolder(it.path)}
                </Typography>
              </Typography>
              {it.at && (
                <Typography variant="caption" sx={{ color: "text.secondary", flex: "0 0 auto" }}>
                  {when(it.at)}
                </Typography>
              )}
            </Box>
          ))}
          {more > items.length && (
            <Typography variant="caption" sx={{ color: "text.secondary" }}>
              and {(more - items.length).toLocaleString()} more
            </Typography>
          )}
        </Box>
      )}
    </Box>
  );
}

function Copyable({ label, value, secret, testId }: { label: string; value: string; secret?: boolean; testId?: string }) {
  const [show, setShow] = useState(!secret);
  const [copied, setCopied] = useState(false);
  return (
    <Stack direction="row" spacing={1} sx={{ alignItems: "center" }}>
      <Typography variant="body2" sx={{ color: "text.secondary", width: 90, flex: "0 0 auto" }}>
        {label}
      </Typography>
      <Box
        data-testid={testId}
        sx={{
          fontFamily: "ui-monospace, Consolas, monospace",
          bgcolor: alpha("#fff", 0.05),
          border: `1px solid ${tide.line}`,
          borderRadius: 2,
          px: 1.25,
          py: 0.5,
          minWidth: 0,
          overflow: "hidden",
          textOverflow: "ellipsis",
          whiteSpace: "nowrap",
        }}
      >
        {show ? value : "•".repeat(Math.min(value.length, 14))}
      </Box>
      {secret && (
        <Tooltip title={show ? "Hide" : "Show"}>
          <IconButton size="small" onClick={() => setShow(!show)}>
            {show ? <VisibilityOff fontSize="small" /> : <Visibility fontSize="small" />}
          </IconButton>
        </Tooltip>
      )}
      <Tooltip title={copied ? "Copied" : "Copy"}>
        <IconButton
          size="small"
          onClick={async () => {
            await navigator.clipboard?.writeText(value);
            setCopied(true);
            window.setTimeout(() => setCopied(false), 1500);
          }}
        >
          <ContentCopy fontSize="small" />
        </IconButton>
      </Tooltip>
    </Stack>
  );
}

function Steps({ children }: { children: ReactNode }) {
  return (
    <Box component="ol" sx={{ pl: 2.5, m: 0, "& li": { mb: 1, lineHeight: 1.55 }, "& b": { color: tide.text } }}>
      {children}
    </Box>
  );
}

function Setup({ status, setStatus, defaultOpen }: { status: PhoneStatus; setStatus: (s: PhoneStatus) => void; defaultOpen: boolean }) {
  const [tab, setTab] = useState(0);
  const [confirmNew, setConfirmNew] = useState(false);
  const address = status.addresses[0] ?? `http://<this computer's Tailscale address>:${status.port}/`;

  async function newPassword() {
    if (!confirmNew) {
      setConfirmNew(true);
      window.setTimeout(() => setConfirmNew(false), 4000);
      return;
    }
    const s = await post("", { newPassword: true });
    if (s) setStatus(s);
    setConfirmNew(false);
  }

  return (
    <Accordion defaultExpanded={defaultOpen} disableGutters sx={{ bgcolor: "transparent", border: `1px solid ${tide.line}`, borderRadius: 3, "&::before": { display: "none" } }}>
      <AccordionSummary expandIcon={<ExpandMore />}>
        <Typography sx={{ fontWeight: 600 }}>Set up your phone</Typography>
      </AccordionSummary>
      <AccordionDetails>
        <Stack spacing={1} sx={{ mb: 2 }}>
          {(status.addresses.length ? status.addresses : [address]).map((a, i) => (
            <Copyable key={a} label={i === 0 ? "Address" : "or"} value={a} testId={i === 0 ? "phone-address" : undefined} />
          ))}
          <Copyable label="Login" value={status.username} />
          <Stack direction="row" spacing={1} sx={{ alignItems: "center" }}>
            <Box sx={{ flex: 1, minWidth: 0 }}>
              <Copyable label="Password" value={status.password} secret testId="phone-password" />
            </Box>
            <Tooltip title="Your phone will need the new password">
              <Button size="small" onClick={newPassword}>
                {confirmNew ? "Click again" : "New password"}
              </Button>
            </Tooltip>
          </Stack>
        </Stack>

        <Tabs value={tab} onChange={(_e, v) => setTab(v)} sx={{ mb: 1.5, minHeight: 40, "& .MuiTab-root": { minHeight: 40 } }}>
          <Tab label="FolderSync (for Poweramp)" />
          <Tab label="Symfonium" />
        </Tabs>

        {tab === 0 ? (
          <Steps>
            <li>
              Install <b>FolderSync</b> from the Play Store and keep <b>Tailscale</b> connected on the phone.
            </li>
            <li>
              <b>Accounts → Add account → WebDAV</b>. Server address <b>{address}</b>, login <b>{status.username}</b> and the password
              above. Plain http is fine: Tailscale already encrypts the connection.
            </li>
            <li>
              <b>Folder pairs → Add</b>. Local (or left) folder: the folder your songs are in on the SD card, for example{" "}
              <b>Music → Tidepool</b>. Remote (or right) folder: the WebDAV account, folder <b>/</b>.
            </li>
            <li>
              Sync direction: one way to the phone (<b>To local folder</b>, or <b>To left folder</b> in newer FolderSync). Leave{" "}
              <b>Sync deletions</b> off and set <b>Overwrite old files</b> to <b>Never</b>, so songs on the phone are never removed or
              replaced.
            </li>
            <li>
              Pick a schedule, for example every few hours on Wi-Fi. Poweramp finds new songs on its own (or use Rescan in its
              settings).
            </li>
          </Steps>
        ) : (
          <Steps>
            <li>
              In Symfonium: <b>Settings → Manage media providers → Add media provider → WebDAV</b>.
            </li>
            <li>
              Server URL <b>{address}</b>, login <b>{status.username}</b> and the password above. Keep <b>Tailscale</b> connected on the
              phone.
            </li>
            <li>
              The first scan reads every song, so do it on Wi-Fi. To keep songs on the phone, turn on Symfonium's offline cache or
              download the albums and playlists you want: those count as synced here.
            </li>
          </Steps>
        )}
        <Typography variant="body2" sx={{ color: "text.secondary", mt: 1 }}>
          Tidepool must be running on this computer when the phone syncs. Your phone shows up above after its first sync.
        </Typography>
      </AccordionDetails>
    </Accordion>
  );
}
