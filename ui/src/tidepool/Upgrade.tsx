// "Upgrade old songs" (Android app and PC): finds MP3s and other lossy songs
// (and, when asked, 16-bit FLAC that Tidal has in 24-bit) on Tidal and lists the matches side by side, old and new, to check
// before downloading the best quality. The old files are moved to the
// "Tidepool replaced" folder, never deleted.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { PlayArrow, Search, Stop, Upgrade as UpgradeIcon } from "@mui/icons-material";
import {
  Alert,
  alpha,
  Box,
  Button,
  Checkbox,
  Chip,
  CircularProgress,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  FormControlLabel,
  IconButton,
  LinearProgress,
  Paper,
  Stack,
  Tab,
  Tabs,
  Typography,
  useMediaQuery,
} from "@mui/material";
import { TIDARR_API_URL } from "src/contants";
import { handleForbidden, withAuthHeader } from "src/helpers/auth-utils";

import { isAndroidApp } from "./android";
import { when } from "./Phone";
import { useInSection } from "./section";
import { tide } from "./theme";

type OldSong = {
  path: string;
  size: number;
  title: string;
  artist: string;
  album: string;
  duration: number;
  isrc?: string | null;
  quality: string;
  score: number;
};

type NewSong = {
  id: number;
  title: string;
  artist: string;
  album: string;
  duration: number;
  quality: string;
  cover?: string | null;
  explicit: boolean;
};

type Candidate = {
  old: OldSong;
  new: NewSong | null;
  confidence: "exact" | "sure" | "check" | "none";
  reason: string;
  status: "found" | "not_found" | "queued" | "replaced" | "kept" | "failed";
  moved?: string | null;
};

type UpgradeStatus = {
  available: boolean;
  /** Android app (the phone's songs), else the PC's music library. */
  phone?: boolean;
  includeCd?: boolean;
  running: boolean;
  progress: { done: number; total: number; current: string; waiting?: string | null; updatedAt?: number } | null;
  scannedAt: number;
  haveBetter: number;
  error: string | null;
  candidates: Candidate[];
};

async function api<T>(path: string, init?: RequestInit): Promise<{ ok: boolean; data?: T; error?: string }> {
  try {
    const res = await fetch(`${TIDARR_API_URL}${path}`, withAuthHeader({ cache: "no-cache", ...init }));
    if (handleForbidden(res)) return { ok: false };
    const text = await res.text();
    const data = text ? JSON.parse(text) : undefined;
    return res.ok ? { ok: true, data } : { ok: false, error: data?.error ?? `Error ${res.status}` };
  } catch (e) {
    return { ok: false, error: String(e) };
  }
}

const post = <T,>(path: string, body: object = {}) =>
  api<T>(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });

const norm = (s: string) => s.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "");
const clock = (s: number) => (s ? `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}` : "?");
const cover = (id?: string | null) => (id ? `https://resources.tidal.com/images/${id.replace(/-/g, "/")}/160x160.jpg` : undefined);

const AMBER = "#fcd34d";
const GREEN = "#86efac";

function useUpgradeStatus(fast: boolean) {
  const [status, setStatus] = useState<UpgradeStatus>();
  const refresh = useCallback(async () => {
    const r = await api<UpgradeStatus>("/tidepool/upgrade");
    if (r.data) setStatus(r.data);
  }, []);
  useEffect(() => {
    refresh();
    const t = window.setInterval(refresh, fast || status?.running ? 2_000 : 10_000);
    return () => window.clearInterval(t);
  }, [refresh, fast, status?.running]);
  return { status, setStatus, refresh };
}

/** One shared player for the previews: old file or Tidal stream. */
function usePreview() {
  const audio = useRef<HTMLAudioElement | null>(null);
  const [playing, setPlaying] = useState<string>();
  const [loading, setLoading] = useState<string>();
  useEffect(() => {
    const a = new Audio();
    a.onended = () => setPlaying(undefined);
    a.onerror = () => {
      setPlaying(undefined);
      setLoading(undefined);
    };
    audio.current = a;
    return () => {
      a.pause();
      a.src = "";
    };
  }, []);
  const toggle = async (key: string, signPath: string) => {
    const a = audio.current;
    if (!a) return;
    if (playing === key) {
      a.pause();
      setPlaying(undefined);
      return;
    }
    a.pause();
    setLoading(key);
    const r = await api<{ url: string }>(signPath);
    setLoading(undefined);
    if (!r.data?.url) return;
    a.src = r.data.url.startsWith("http") ? r.data.url : `${window.location.origin}${r.data.url}`;
    try {
      await a.play();
      setPlaying(key);
    } catch {
      setPlaying(undefined);
    }
  };
  const stop = () => {
    audio.current?.pause();
    setPlaying(undefined);
  };
  return { playing, loading, toggle, stop };
}

/** The card under the phone settings. */
export function UpgradeOldSongs() {
  const inSection = useInSection();
  const [open, setOpen] = useState(false);
  const { status, setStatus, refresh } = useUpgradeStatus(open);
  const [error, setError] = useState<string>();
  const [includeCd, setIncludeCd] = useState<boolean>();

  if (!status) return null;
  const onPhone = status.phone ?? true;
  const cd = includeCd ?? status.includeCd ?? !onPhone;
  const c = status.candidates;
  const count = (f: (x: Candidate) => boolean) => c.filter(f).length;
  const sure = count((x) => x.status === "found" && (x.confidence === "exact" || x.confidence === "sure"));
  const check = count((x) => x.status === "found" && x.confidence === "check");
  const notFound = count((x) => x.status === "not_found");
  const queued = count((x) => x.status === "queued");
  const replaced = count((x) => x.status === "replaced");
  const p = status.progress;

  const scan = async (fresh = false) => {
    setError(undefined);
    const r = await post<UpgradeStatus>("/tidepool/upgrade/scan", { fresh, includeCd: cd });
    if (r.data) setStatus(r.data);
    else setError(r.error);
  };

  return (
    <Paper variant="outlined" sx={{ p: { xs: 2, md: 3 }, mb: 3, borderRadius: "20px", bgcolor: alpha(tide.surface, 0.7) }}>
      {!inSection && (
        <Stack direction="row" sx={{ alignItems: "center", gap: 1 }}>
          <UpgradeIcon sx={{ color: tide.teal }} />
          <Typography variant="h2">Upgrade old songs</Typography>
        </Stack>
      )}
      <Typography variant="body2" sx={{ color: "text.secondary", mt: inSection ? 0 : 0.5, mb: 1.5 }}>
        {onPhone
          ? "Finds the songs on this phone that are MP3s or another lower quality"
          : "Finds the songs in your music library that are MP3s or another lower quality"}
        , looks each one up on Tidal, and shows you the matches side by side to check. The ones you keep download in Max quality, and the
        old files move to a "Tidepool replaced" folder{onPhone ? "" : " next to your library"}, so nothing is lost.
        {onPhone && " Alarms, ringtones, notification sounds, recordings and anything shorter than a minute are left out."}
      </Typography>

      {(error || status.error) && (
        <Alert severity="warning" sx={{ mb: 1.5 }}>
          {error || status.error}
        </Alert>
      )}

      {status.running ? (
        <Box>
          <Typography variant="body2" sx={{ mb: 0.5 }}>
            {p && p.total > 0
              ? `Looking up ${(p.done + 1).toLocaleString()} of ${p.total.toLocaleString()}`
              : onPhone
                ? "Reading the phone's songs…"
                : "Reading your music library…"}
          </Typography>
          <LinearProgress variant={p && p.total > 0 ? "determinate" : "indeterminate"} value={p && p.total ? (100 * p.done) / p.total : 0} />
          <Stack direction="row" sx={{ alignItems: "center", mt: 0.75, gap: 1 }}>
            <Typography variant="caption" sx={{ color: "text.secondary", flex: "1 1 auto", minWidth: 0 }} noWrap>
              {p?.current}
            </Typography>
            <Button size="small" onClick={() => post("/tidepool/upgrade/stop").then(refresh)}>
              Stop
            </Button>
          </Stack>
          {p?.waiting && (
            <Typography variant="body2" sx={{ color: AMBER, mt: 0.5 }}>
              {p.waiting} The search carries on by itself.
            </Typography>
          )}
          {!p?.waiting && !!p?.updatedAt && Date.now() / 1000 - p.updatedAt > 120 && (
            <Typography variant="body2" sx={{ color: AMBER, mt: 0.5 }}>
              No progress for {Math.round((Date.now() / 1000 - p.updatedAt) / 60)} min. Check the connection; Stop and &quot;Look for new
              songs&quot; carries on where it left off.
            </Typography>
          )}
        </Box>
      ) : (
        <>
          {status.scannedAt > 0 && (
            <Stack direction="row" sx={{ gap: 1, flexWrap: "wrap", mb: 1.5 }}>
              <Chip size="small" label={`${sure} sure match${sure === 1 ? "" : "es"}`} sx={{ color: GREEN, bgcolor: alpha(GREEN, 0.1) }} />
              <Chip size="small" label={`${check} to check`} sx={{ color: AMBER, bgcolor: alpha(AMBER, 0.1) }} />
              <Chip size="small" label={`${notFound} not on Tidal`} />
              {status.haveBetter > 0 && <Chip size="small" label={`${status.haveBetter} already have a better copy`} />}
              {queued > 0 && <Chip size="small" label={`${queued} downloading`} color="info" variant="outlined" />}
              {replaced > 0 && <Chip size="small" label={`${replaced} upgraded`} color="success" variant="outlined" />}
            </Stack>
          )}
          <FormControlLabel
            sx={{ mb: 1 }}
            control={<Checkbox size="small" checked={cd} onChange={(e) => setIncludeCd(e.target.checked)} />}
            label={<Typography variant="body2">Also 16-bit FLAC that Tidal has in 24-bit</Typography>}
          />
          <Stack direction="row" sx={{ gap: 1, flexWrap: "wrap", alignItems: "center" }}>
            {status.scannedAt > 0 && c.length > 0 && (
              <Button variant="contained" onClick={() => setOpen(true)} data-testid="btn-upgrade-review">
                Review matches
              </Button>
            )}
            <Button variant="outlined" startIcon={<Search />} onClick={() => scan(false)} disabled={!status.available}>
              {status.scannedAt > 0 ? "Look for new songs" : "Find old songs"}
            </Button>
            {status.scannedAt > 0 && (
              <Typography variant="caption" sx={{ color: "text.secondary" }}>
                Last looked {when(status.scannedAt)}
              </Typography>
            )}
          </Stack>
        </>
      )}
      {open && <Review status={status} onClose={() => setOpen(false)} refresh={refresh} />}
    </Paper>
  );
}

type TabKey = "sure" | "check" | "none" | "done";

function tabOf(c: Candidate): TabKey {
  if (c.status === "not_found") return "none";
  if (c.status !== "found") return "done";
  return c.confidence === "check" ? "check" : "sure";
}

const PAGE = 40;

function Review({ status, onClose, refresh }: { status: UpgradeStatus; onClose: () => void; refresh: () => void }) {
  const phone = useMediaQuery("(max-width: 599.95px)");
  const [tab, setTab] = useState<TabKey>("sure");
  const [shown, setShown] = useState(PAGE);
  // Sure and exact matches start ticked; ones to check start unticked.
  const [picked, setPicked] = useState<Set<string>>(
    () => new Set(status.candidates.filter((c) => tabOf(c) === "sure").map((c) => c.old.path)),
  );
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<string>();
  const preview = usePreview();

  const groups = useMemo(() => {
    const g: Record<TabKey, Candidate[]> = { sure: [], check: [], none: [], done: [] };
    status.candidates.forEach((c) => g[tabOf(c)].push(c));
    return g;
  }, [status.candidates]);
  const list = groups[tab];
  const selectable = tab === "sure" || tab === "check";
  const pickedCount = status.candidates.filter((c) => picked.has(c.old.path) && c.status === "found" && c.new).length;

  const setAll = (on: boolean) =>
    setPicked((p) => {
      const n = new Set(p);
      list.forEach((c) => (on ? n.add(c.old.path) : n.delete(c.old.path)));
      return n;
    });

  const start = async () => {
    setBusy(true);
    const paths = status.candidates.filter((c) => picked.has(c.old.path) && c.status === "found").map((c) => c.old.path);
    const r = await post<{ queued: number }>("/tidepool/upgrade/start", { paths });
    setBusy(false);
    preview.stop();
    if (r.data) {
      setDone(`${r.data.queued} song${r.data.queued === 1 ? "" : "s"} added to the download queue. Each old file moves to "Tidepool replaced" once its new version is in.`);
      setTab("done");
      refresh();
    }
  };

  return (
    <Dialog open onClose={onClose} fullScreen={phone} maxWidth="md" fullWidth>
      <DialogTitle sx={{ pb: 0 }}>Review matches</DialogTitle>
      <Tabs
        value={tab}
        onChange={(_e, v) => {
          setTab(v);
          setShown(PAGE);
        }}
        variant="scrollable"
        allowScrollButtonsMobile
        sx={{ px: { xs: 1, sm: 2 }, borderBottom: `1px solid ${tide.line}` }}
      >
        <Tab value="sure" label={`Sure (${groups.sure.length})`} />
        <Tab value="check" label={`Check (${groups.check.length})`} />
        <Tab value="none" label={`Not found (${groups.none.length})`} />
        <Tab value="done" label={`Done (${groups.done.length})`} />
      </Tabs>
      <DialogContent sx={{ px: { xs: 1.5, sm: 3 }, pt: 1.5 }}>
        {done && (
          <Alert severity="success" sx={{ mb: 1.5 }} onClose={() => setDone(undefined)}>
            {done}
          </Alert>
        )}
        <Typography variant="body2" sx={{ color: "text.secondary", mb: 1 }}>
          {tab === "sure" && "Same recording code (ISRC), or the same title, artist and length. Untick any that look wrong."}
          {tab === "check" && "Close, but something differs (shown in yellow). Play both to compare, then tick the right ones."}
          {tab === "none" && "No song on Tidal had the same title, artist and length. These stay as they are."}
          {tab === "done" && "Queued and finished upgrades. Old files are in the \"Tidepool replaced\" folder on the same storage."}
        </Typography>
        {selectable && list.length > 0 && (
          <Stack direction="row" sx={{ gap: 1, mb: 1 }}>
            <Button size="small" onClick={() => setAll(true)}>
              Tick all
            </Button>
            <Button size="small" onClick={() => setAll(false)}>
              Untick all
            </Button>
          </Stack>
        )}
        <Stack spacing={1.25}>
          {list.slice(0, shown).map((c) => (
            <Row
              key={c.old.path}
              c={c}
              selectable={selectable}
              picked={picked.has(c.old.path)}
              onPick={(on) =>
                setPicked((p) => {
                  const n = new Set(p);
                  if (on) n.add(c.old.path);
                  else n.delete(c.old.path);
                  return n;
                })
              }
              preview={preview}
            />
          ))}
        </Stack>
        {list.length > shown && (
          <Button fullWidth sx={{ mt: 1.5 }} onClick={() => setShown((n) => n + PAGE)}>
            Show more ({list.length - shown} left)
          </Button>
        )}
        {list.length === 0 && (
          <Typography variant="body2" sx={{ color: "text.secondary", py: 3, textAlign: "center" }}>
            Nothing here.
          </Typography>
        )}
      </DialogContent>
      <DialogActions sx={{ borderTop: `1px solid ${tide.line}`, px: { xs: 2, sm: 3 }, py: 1.5, gap: 1 }}>
        <Button onClick={onClose}>Close</Button>
        <Box sx={{ flex: "1 1 auto" }} />
        <Button
          variant="contained"
          startIcon={busy ? <CircularProgress size={14} /> : <UpgradeIcon />}
          disabled={busy || pickedCount === 0}
          onClick={start}
          data-testid="btn-upgrade-start"
        >
          Upgrade {pickedCount} song{pickedCount === 1 ? "" : "s"}
        </Button>
      </DialogActions>
    </Dialog>
  );
}

function Row({
  c,
  selectable,
  picked,
  onPick,
  preview,
}: {
  c: Candidate;
  selectable: boolean;
  picked: boolean;
  onPick: (on: boolean) => void;
  preview: ReturnType<typeof usePreview>;
}) {
  const onPhone = isAndroidApp();
  const n = c.new;
  const titleDiffers = !!n && norm(n.title) !== norm(c.old.title);
  const lengthDiffers = !!n && !!c.old.duration && Math.abs(n.duration - c.old.duration) > 2;
  const artistDiffers = !!n && !norm(n.artist).includes(norm(c.old.artist).slice(0, 6)) && !norm(c.old.artist).includes(norm(n.artist).slice(0, 6));
  const conf =
    c.confidence === "exact"
      ? { label: "Exact match", color: GREEN }
      : c.confidence === "sure"
        ? { label: "Same song", color: GREEN }
        : c.confidence === "check"
          ? { label: "Check this", color: AMBER }
          : { label: "Not found", color: tide.muted };
  const statusChip =
    c.status === "queued"
      ? { label: "Downloading", color: "#93c5fd" }
      : c.status === "replaced"
        ? { label: "Upgraded", color: GREEN }
        : c.status === "kept"
          ? { label: "Kept the old one", color: tide.muted }
          : c.status === "failed"
            ? { label: "Couldn't move the old file", color: "#fca5a5" }
            : undefined;

  return (
    <Box
      sx={{
        border: `1px solid ${picked && selectable ? alpha(tide.teal, 0.5) : tide.line}`,
        borderRadius: "14px",
        bgcolor: picked && selectable ? alpha(tide.teal, 0.06) : alpha(tide.raised, 0.4),
        p: { xs: 1.25, sm: 1.5 },
      }}
    >
      <Stack direction="row" sx={{ alignItems: "center", gap: 1, mb: 0.75 }}>
        {selectable && <Checkbox size="small" checked={picked} onChange={(e) => onPick(e.target.checked)} sx={{ p: 0.25 }} />}
        <Typography sx={{ fontWeight: 600, flex: "1 1 auto", minWidth: 0 }} noWrap>
          {c.old.title}
        </Typography>
        {statusChip ? (
          <Chip size="small" label={statusChip.label} sx={{ color: statusChip.color, bgcolor: alpha(statusChip.color, 0.12) }} />
        ) : (
          <Chip size="small" label={conf.label} sx={{ color: conf.color, bgcolor: alpha(conf.color, 0.12) }} />
        )}
      </Stack>
      <Box sx={{ display: "grid", gridTemplateColumns: { xs: "1fr", sm: "1fr 1fr" }, gap: 1 }}>
        <Side
          label={onPhone ? "On your phone" : "In your library"}
          title={c.old.title}
          artist={c.old.artist || "Unknown artist"}
          album={c.old.album}
          length={clock(c.old.duration)}
          quality={c.old.quality}
          qualityColor={AMBER}
          playing={preview.playing === `old:${c.old.path}`}
          loading={preview.loading === `old:${c.old.path}`}
          onPlay={() => preview.toggle(`old:${c.old.path}`, `/tidepool/upgrade/sign?path=${encodeURIComponent(c.old.path)}`)}
        />
        {n ? (
          <Side
            label="On Tidal"
            image={cover(n.cover)}
            title={n.title}
            artist={n.artist}
            album={n.album}
            length={clock(n.duration)}
            quality={n.quality}
            qualityColor={GREEN}
            warnTitle={titleDiffers}
            warnArtist={artistDiffers}
            warnLength={lengthDiffers}
            playing={preview.playing === `new:${n.id}`}
            loading={preview.loading === `new:${n.id}`}
            onPlay={() => preview.toggle(`new:${n.id}`, `/stream/sign/${n.id}`)}
          />
        ) : (
          <Typography variant="body2" sx={{ color: "text.secondary", alignSelf: "center" }}>
            Not found on Tidal.
          </Typography>
        )}
      </Box>
      {c.reason && (
        <Typography variant="caption" sx={{ display: "block", mt: 0.75, color: c.confidence === "check" ? AMBER : "text.secondary" }}>
          {c.reason}
        </Typography>
      )}
      <Typography variant="caption" sx={{ display: "block", color: "text.secondary", opacity: 0.75, wordBreak: "break-all" }}>
        {c.moved ? `Old file moved to ${c.moved}` : c.old.path}
      </Typography>
    </Box>
  );
}

function Side({
  label,
  image,
  title,
  artist,
  album,
  length,
  quality,
  qualityColor,
  warnTitle,
  warnArtist,
  warnLength,
  playing,
  loading,
  onPlay,
}: {
  label: string;
  image?: string;
  title: string;
  artist: string;
  album: string;
  length: string;
  quality: string;
  qualityColor: string;
  warnTitle?: boolean;
  warnArtist?: boolean;
  warnLength?: boolean;
  playing: boolean;
  loading: boolean;
  onPlay: () => void;
}) {
  return (
    <Stack direction="row" sx={{ gap: 1, alignItems: "center", minWidth: 0, bgcolor: alpha("#000", 0.15), borderRadius: "10px", p: 1 }}>
      <IconButton size="small" onClick={onPlay} aria-label={playing ? "Stop" : `Play (${label})`} sx={{ border: `1px solid ${tide.line}` }}>
        {loading ? <CircularProgress size={16} /> : playing ? <Stop fontSize="small" /> : <PlayArrow fontSize="small" />}
      </IconButton>
      {image && <Box component="img" src={image} alt="" sx={{ width: 40, height: 40, borderRadius: "6px", flex: "0 0 auto" }} />}
      <Box sx={{ minWidth: 0, flex: "1 1 auto" }}>
        <Typography variant="caption" sx={{ color: "text.secondary", display: "block", lineHeight: 1.3 }}>
          {label}
        </Typography>
        <Typography variant="body2" sx={{ fontWeight: 600, color: warnTitle ? AMBER : undefined }} noWrap>
          {title}
        </Typography>
        <Typography variant="caption" sx={{ display: "block", color: warnArtist ? AMBER : "text.secondary" }} noWrap>
          {artist}
          {album ? ` · ${album}` : ""}
        </Typography>
        <Stack direction="row" sx={{ gap: 0.75, alignItems: "center", mt: 0.25 }}>
          <Typography variant="caption" sx={{ color: warnLength ? AMBER : "text.secondary" }}>
            {length}
          </Typography>
          <Typography variant="caption" sx={{ color: qualityColor, fontWeight: 600 }}>
            {quality}
          </Typography>
        </Stack>
      </Box>
    </Stack>
  );
}
