// "Sign in for Max quality": Tidal only sends 24-bit streams to its Android
// app's login, not to the TV login Tidepool signs in with. Tidepool first tries
// to get that login from the existing one; when Tidal refuses, this one-time
// sign-in (open Tidal's page, sign in, paste back the address it lands on)
// fixes it.
import { useCallback, useEffect, useState } from "react";
import { Alert, Box, Button, Chip, Stack, TextField, Typography } from "@mui/material";
import { TIDARR_API_URL } from "src/contants";
import { handleForbidden, withAuthHeader } from "src/helpers/auth-utils";

type Status = { state: "signed_in" | "shared" | "unavailable" | "unknown"; error?: string };

async function call<T>(method: string, path: string, body?: object): Promise<{ ok: boolean; data?: T; error?: string }> {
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
    if (handleForbidden(res)) return { ok: false };
    const text = await res.text();
    const data = text ? JSON.parse(text) : undefined;
    return res.ok ? { ok: true, data } : { ok: false, error: data?.error ?? data?.message ?? `Error ${res.status}` };
  } catch (e) {
    return { ok: false, error: String(e) };
  }
}

const LABELS: Record<Status["state"], { label: string; color: "success" | "warning" | "default" }> = {
  signed_in: { label: "24-bit on", color: "success" },
  shared: { label: "24-bit on", color: "success" },
  unavailable: { label: "16-bit only", color: "warning" },
  unknown: { label: "Checked on the next download", color: "default" },
};

export function HiresSignIn() {
  const [status, setStatus] = useState<Status>();
  const [open, setOpen] = useState(false);
  const [redirect, setRedirect] = useState("");
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    const r = await call<Status>("GET", "/api/tidepool/hires");
    if (r.ok && r.data) setStatus(r.data);
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const start = async () => {
    setError(undefined);
    const r = await call<{ url: string }>("POST", "/api/tidepool/hires/login");
    if (!r.ok || !r.data) return setError(r.error ?? "Could not start the sign-in");
    window.open(r.data.url, "_blank", "noopener");
    setOpen(true);
  };

  const finish = async () => {
    setBusy(true);
    setError(undefined);
    const r = await call<Status>("POST", "/api/tidepool/hires/login", { redirect });
    setBusy(false);
    if (!r.ok || !r.data) return setError(r.error ?? "Sign-in failed");
    setStatus(r.data);
    setOpen(false);
    setRedirect("");
  };

  const forget = async () => {
    const r = await call<Status>("DELETE", "/api/tidepool/hires");
    if (r.ok && r.data) setStatus(r.data);
  };

  if (!status) return null;
  const chip = LABELS[status.state];

  return (
    <Stack sx={{ width: "100%", gap: 1, mt: 1 }}>
      <Stack direction="row" sx={{ alignItems: "center", gap: 1, flexWrap: "wrap" }}>
        <Chip size="small" label={chip.label} color={chip.color} variant="outlined" />
        {status.state === "signed_in" ? (
          <Button size="small" onClick={forget}>
            Remove Max quality sign-in
          </Button>
        ) : (
          <Button size="small" variant={status.state === "unavailable" ? "contained" : "text"} onClick={start}>
            Sign in for Max quality
          </Button>
        )}
      </Stack>
      {status.state === "unavailable" && !open && (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          Tidal only gave 16-bit with your current login. Sign in once more with the button above to get 24-bit.
        </Typography>
      )}
      {open && (
        <Box>
          <Typography variant="body2" sx={{ color: "text.secondary", mb: 1 }}>
            Sign in on the Tidal page that just opened. Tidal then shows an &quot;Oops&quot; or &quot;Not found&quot; page: that&apos;s
            expected. Copy that page&apos;s whole address from the address bar and paste it here.
          </Typography>
          <Stack direction="row" sx={{ gap: 1 }}>
            <TextField
              fullWidth
              size="small"
              placeholder="https://tidal.com/android/login/auth?code=..."
              value={redirect}
              onChange={(e) => setRedirect(e.target.value)}
            />
            <Button variant="contained" disabled={!redirect.trim() || busy} onClick={finish}>
              Finish
            </Button>
          </Stack>
        </Box>
      )}
      {error && <Alert severity="error">{error}</Alert>}
    </Stack>
  );
}
