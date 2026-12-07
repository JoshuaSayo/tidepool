// Under each queue item's title: what it is doing, in words, with a bar.
import { useEffect, useState } from "react";
import { Box, LinearProgress, Typography } from "@mui/material";
import { TIDARR_API_URL } from "src/contants";
import { withAuthHeader } from "src/helpers/auth-utils";
import { ProcessingItemType } from "src/types";

import { tide } from "./theme";

function clock(ms: number) {
  return new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

// Why downloads wait (the Android app's Wi-Fi only, charging and storage
// rules), from /api/queue/status. One poll shared by every item on screen.
let hold: string | null = null;
const listeners = new Set<(h: string | null) => void>();
let timer: number | undefined;

async function pollHold() {
  try {
    const res = await fetch(`${TIDARR_API_URL}/queue/status`, withAuthHeader({ cache: "no-cache" }));
    if (!res.ok) return;
    const next = ((await res.json()) as { hold?: string | null }).hold ?? null;
    if (next !== hold) {
      hold = next;
      listeners.forEach((l) => l(hold));
    }
  } catch {
    // Keep the last answer.
  }
}

/** The queue's hold reason, or null; polled only while something shows it. */
export function useQueueHold() {
  const [h, setH] = useState(hold);
  useEffect(() => {
    listeners.add(setH);
    if (listeners.size === 1) {
      pollHold();
      timer = window.setInterval(pollHold, 5_000);
    }
    return () => {
      listeners.delete(setH);
      if (listeners.size === 0) window.clearInterval(timer);
    };
  }, []);
  return h;
}

export function queueState(item: ProcessingItemType, isPaused?: boolean, held?: string | null) {
  const p = item.progress;
  switch (item.status) {
    case "download":
      if (item.rateLimitRetryAt) {
        return { text: `Tidal asked to slow down · trying again at ${clock(item.rateLimitRetryAt)}`, color: "#fcd34d", bar: "wait" as const };
      }
      if (p && p.total > 0) {
        return { text: `Downloading · ${p.current} of ${p.total}`, color: tide.tealLight, bar: "value" as const };
      }
      return { text: "Downloading…", color: tide.tealLight, bar: "busy" as const };
    case "queue_download":
      if (held && !isPaused) return { text: held, color: "#fcd34d", bar: null };
      return { text: isPaused ? "Queue paused" : "Waiting in queue", color: tide.muted, bar: null };
    case "queue_processing":
      return { text: "Downloaded · waiting to move to your library", color: tide.muted, bar: "busy" as const };
    case "processing":
      return { text: "Moving to your library…", color: tide.tealLight, bar: "busy" as const };
    case "finished":
      return { text: "In your library", color: "#86efac", bar: null };
    case "error":
      return {
        text: item.errorStage === "post_processing" ? "Couldn't move to your library · open the console" : "Failed · open the console for details",
        color: "#fca5a5",
        bar: null,
      };
    default:
      return { text: item.status, color: tide.muted, bar: null };
  }
}

export function QueueProgress({ item, isPaused }: { item: ProcessingItemType; isPaused?: boolean }) {
  const held = useQueueHold();
  const s = queueState(item, isPaused, held);
  const p = item.progress;
  return (
    <Box sx={{ mt: 0.5, minWidth: 160, maxWidth: 360 }}>
      <Typography variant="caption" sx={{ color: s.color, display: "block", lineHeight: 1.4 }}>
        {s.text}
      </Typography>
      {s.bar === "value" && p && (
        <LinearProgress variant="determinate" value={Math.min(100, (100 * p.current) / Math.max(1, p.total))} sx={{ mt: 0.5 }} />
      )}
      {s.bar === "busy" && <LinearProgress sx={{ mt: 0.5, opacity: 0.7 }} />}
      {s.bar === "wait" && <LinearProgress color="warning" sx={{ mt: 0.5, opacity: 0.5 }} />}
    </Box>
  );
}
