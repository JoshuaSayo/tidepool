// Small conveniences: paste a Tidal link anywhere to open it, and desktop
// notifications when downloads finish or fail.
import { useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import { Alert, Snackbar } from "@mui/material";
import { useProcessingProvider } from "src/provider/ProcessingProvider";
import { ProcessingItemType } from "src/types";

const NOTIFY_KEY = "tidepool-notifications";
const TYPES = ["track", "album", "playlist", "mix", "artist", "video"];

export function notificationsEnabled() {
  return localStorage.getItem(NOTIFY_KEY) === "on" && "Notification" in window && Notification.permission === "granted";
}

/** Turn notifications on or off; asks the browser for permission. */
export async function setNotificationsEnabled(on: boolean) {
  if (!on) {
    localStorage.removeItem(NOTIFY_KEY);
    return false;
  }
  if (!("Notification" in window)) return false;
  const permission = Notification.permission === "default" ? await Notification.requestPermission() : Notification.permission;
  if (permission !== "granted") return false;
  localStorage.setItem(NOTIFY_KEY, "on");
  return true;
}

/** `/album/123` for a Tidal link, or null. */
export function tidalPath(text: string): string | null {
  const m = text.trim().match(/^https?:\/\/(?:[a-z]+\.)?tidal\.com\/\S+$/i);
  if (!m) return null;
  try {
    const segs = new URL(text.trim()).pathname.split("/").filter(Boolean);
    for (let i = segs.length - 2; i >= 0; i--) {
      if (TYPES.includes(segs[i])) return `/${segs[i]}/${segs[i + 1]}`;
    }
  } catch {
    return null;
  }
  return null;
}

function notify(item: ProcessingItemType) {
  const ok = item.status === "finished";
  const n = new Notification(ok ? `Downloaded: ${item.title}` : `Download failed: ${item.title}`, {
    body: ok ? `${item.artist} · in your library` : `${item.artist} · open Tidepool's console for details`,
    icon: "favicon/android-chrome-192x192.png",
    tag: `tidepool-${item.id}`,
  });
  n.onclick = () => window.focus();
}

export function TidepoolExtras() {
  const navigate = useNavigate();
  const { processingList } = useProcessingProvider();
  const [opened, setOpened] = useState<string>();
  const last = useRef<Map<string, string> | undefined>(undefined);

  // Paste a Tidal link anywhere (outside a text field) to open it.
  useEffect(() => {
    function onPaste(e: ClipboardEvent) {
      const t = e.target as HTMLElement | null;
      if (t && (t.closest("input, textarea, [contenteditable=true]") || t.isContentEditable)) return;
      const text = e.clipboardData?.getData("text") ?? "";
      const path = tidalPath(text);
      if (!path) return;
      e.preventDefault();
      navigate(path);
      setOpened(text.trim());
    }
    document.addEventListener("paste", onPaste);
    return () => document.removeEventListener("paste", onPaste);
  }, [navigate]);

  // Notify when an item reaches "finished" or "error".
  useEffect(() => {
    if (!processingList) return;
    const now = new Map(processingList.map((i) => [String(i.id), i.status]));
    const before = last.current;
    last.current = now;
    if (!before || !notificationsEnabled()) return;
    for (const item of processingList) {
      const was = before.get(String(item.id));
      if (was && was !== item.status && (item.status === "finished" || item.status === "error")) notify(item);
    }
  }, [processingList]);

  return (
    <Snackbar
      open={!!opened}
      autoHideDuration={2500}
      onClose={() => setOpened(undefined)}
      anchorOrigin={{ vertical: "bottom", horizontal: "center" }}
      sx={{ bottom: { xs: 72, sm: 56 } }}
    >
      <Alert severity="info" variant="filled" onClose={() => setOpened(undefined)} sx={{ width: "100%" }}>
        Opened the pasted Tidal link
      </Alert>
    </Snackbar>
  );
}
