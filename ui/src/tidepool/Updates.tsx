// Updates: shows this version and the newest release. On a PC Tidepool
// updates itself (when "Update automatically" is on, once nothing is
// downloading) and restarts. In the Android app, the app downloads the new APK
// and opens Android's installer, which always asks for one tap.
import { useCallback, useEffect, useRef, useState } from "react";
import { SystemUpdateAlt } from "@mui/icons-material";
import { Alert, alpha, Box, Button, CircularProgress, Link, Paper, Stack, Switch, Typography } from "@mui/material";
import { TIDARR_API_URL } from "src/contants";
import { handleForbidden, withAuthHeader } from "src/helpers/auth-utils";

import { androidCanUpdate, androidInstallUpdate, AndroidUpdateState, androidUpdateState, isAndroidApp } from "./android";
import { tide } from "./theme";

type Latest = { version: string; notes: string; page: string; url?: string | null; size: number; sha256?: string | null };
type Status = {
  current: string;
  auto: boolean;
  selfInstall: boolean;
  android: boolean;
  available: boolean;
  latest?: Latest | null;
  checkedAt: number;
  error?: string | null;
  activity: "" | "downloading" | "waiting" | "installing";
};

async function call(method: string, path: string, body?: object): Promise<Status | undefined> {
  try {
    const res = await fetch(
      `${TIDARR_API_URL}${path}`,
      withAuthHeader({
        method,
        cache: "no-cache",
        headers: body ? { "Content-Type": "application/json" } : undefined,
        body: body ? JSON.stringify(body) : undefined,
      }),
    );
    if (handleForbidden(res) || !res.ok) return undefined;
    return (await res.json()) as Status;
  } catch {
    return undefined;
  }
}

const ASKED_KEY = "tidepool-update-asked";

/** In the Android app: once per new version, offer the update by itself. */
export function useAndroidAutoUpdate() {
  useEffect(() => {
    if (!isAndroidApp() || !androidCanUpdate()) return;
    const t = setTimeout(async () => {
      const s = await call("GET", "/api/tidepool/update");
      if (!s?.available || !s.auto || !s.latest?.url) return;
      if (localStorage.getItem(ASKED_KEY) === s.latest.version) return;
      localStorage.setItem(ASKED_KEY, s.latest.version);
      androidInstallUpdate(s.latest.url, s.latest.sha256);
    }, 5000);
    return () => clearTimeout(t);
  }, []);
}

const ACTIVITY: Record<string, string> = {
  downloading: "Downloading the update...",
  waiting: "Update downloaded. It installs when the current downloads finish.",
  installing: "Installing and restarting...",
};

const PHONE_STATE: Record<string, string> = {
  downloading: "Downloading the update...",
  installing: "Opening Android's installer...",
  permission: 'Allow "Install unknown apps" for Tidepool, then come back and tap Install again.',
};

export function Updates() {
  const [status, setStatus] = useState<Status>();
  const [checking, setChecking] = useState(false);
  const [phone, setPhone] = useState<AndroidUpdateState>();
  const restarting = useRef(false);

  const load = useCallback(async () => {
    const s = await call("GET", "/api/tidepool/update");
    if (s) setStatus(s);
    else if (restarting.current) setStatus((p) => (p ? { ...p, activity: "installing" } : p));
    setPhone(androidUpdateState());
  }, []);

  useEffect(() => {
    load();
    const t = setInterval(load, 3000);
    return () => clearInterval(t);
  }, [load]);

  // After a restart into a new version, reload the page for the new UI.
  useEffect(() => {
    if (!status) return;
    if (status.activity === "installing") restarting.current = true;
    const seen = sessionStorage.getItem("tidepool-version");
    if (seen && seen !== status.current) {
      sessionStorage.setItem("tidepool-version", status.current);
      window.location.reload();
    } else if (!seen) {
      sessionStorage.setItem("tidepool-version", status.current);
    }
  }, [status]);

  if (!status) return null;
  const { latest } = status;
  const android = isAndroidApp();

  const check = async () => {
    setChecking(true);
    const s = await call("POST", "/api/tidepool/update/check");
    setChecking(false);
    if (s) setStatus(s);
  };
  const install = async () => {
    if (android) {
      if (latest?.url) androidInstallUpdate(latest.url, latest.sha256);
      return;
    }
    const s = await call("POST", "/api/tidepool/update/install");
    if (s) setStatus(s);
  };
  const setAuto = async (auto: boolean) => {
    const s = await call("POST", "/api/tidepool/update", { auto });
    if (s) setStatus(s);
  };

  const busy = android ? PHONE_STATE[phone?.state ?? ""] : ACTIVITY[status.activity];
  const canInstall = status.available && (android ? androidCanUpdate() : status.selfInstall);

  return (
    <Paper variant="outlined" sx={{ p: 2, mb: 2, borderRadius: "16px", bgcolor: alpha(tide.surface, 0.6) }}>
      <Stack direction="row" sx={{ alignItems: "center", gap: 1.5, flexWrap: "wrap" }}>
        <SystemUpdateAlt sx={{ color: status.available ? tide.teal : "text.secondary" }} />
        <Box sx={{ flex: "1 1 220px" }}>
          <Typography sx={{ fontWeight: 600 }}>
            {status.available ? `Tidepool ${latest?.version} is available` : "Tidepool is up to date"}
          </Typography>
          <Typography variant="body2" sx={{ color: "text.secondary" }}>
            This is version {status.current}
            {latest && (
              <>
                {" · "}
                <Link href={latest.page} target="_blank" rel="noopener">
                  What&apos;s new
                </Link>
              </>
            )}
          </Typography>
        </Box>
        {canInstall && !busy && (
          <Button variant="contained" onClick={install}>
            {android ? "Install" : "Update now"}
          </Button>
        )}
        {busy && <CircularProgress size={22} />}
        {!status.available && (
          <Button size="small" onClick={check} disabled={checking}>
            Check now
          </Button>
        )}
      </Stack>
      {busy && (
        <Typography variant="body2" sx={{ mt: 1 }}>
          {busy}
        </Typography>
      )}
      {status.available && android && !androidCanUpdate() && latest && (
        <Typography variant="body2" sx={{ mt: 1 }}>
          This version of the app can&apos;t update itself. Download the APK from{" "}
          <Link href={latest.page} target="_blank" rel="noopener">
            the release page
          </Link>{" "}
          once; later updates install from here.
        </Typography>
      )}
      <Stack direction="row" sx={{ alignItems: "center", mt: 1 }}>
        <Switch checked={status.auto} onChange={(e) => setAuto(e.target.checked)} />
        <Typography variant="body2">
          {android
            ? "Offer new versions automatically (Android asks you to tap Install)"
            : "Update automatically when nothing is downloading"}
        </Typography>
      </Stack>
      {(status.error || (android && phone?.state === "failed")) && (
        <Alert severity="warning" sx={{ mt: 1 }}>
          {android && phone?.state === "failed" ? phone.error : status.error}
        </Alert>
      )}
    </Paper>
  );
}
