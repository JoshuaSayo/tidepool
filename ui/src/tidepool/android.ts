// Tidepool for Android shows this web UI in its own window and adds a small
// bridge object, `window.TidepoolAndroid`. Everything here is a no-op in a
// normal browser.

type Bridge = {
  /** JSON list of `{ label, path }`: Music folders on the phone and SD card. */
  musicFolders(): string;
};

function bridge(): Bridge | undefined {
  return (window as unknown as { TidepoolAndroid?: Bridge }).TidepoolAndroid;
}

/** True inside the Android app. */
export function isAndroidApp(): boolean {
  return !!bridge() || navigator.userAgent.includes("TidepoolAndroid");
}

export type MusicFolder = { label: string; path: string };

/** Suggested library folders on the phone (empty outside the app). */
export function androidMusicFolders(): MusicFolder[] {
  try {
    const raw = bridge()?.musicFolders();
    return raw ? (JSON.parse(raw) as MusicFolder[]) : [];
  } catch {
    return [];
  }
}
