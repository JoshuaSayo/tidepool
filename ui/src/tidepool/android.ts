// Tidepool for Android shows this web UI in its own window and adds a small
// bridge object, `window.TidepoolAndroid`. Everything here is a no-op in a
// normal browser.

type Bridge = {
  /** JSON list of `{ label, path }`: Music folders on the phone and SD card. */
  musicFolders(): string;
  /** JSON `BackgroundStatus`. */
  backgroundStatus?(): string;
  /** Asks Android again to let Tidepool run in the background, then opens the phone maker's pages. */
  fixBackground?(): void;
  /** JSON `PhoneSettings`. */
  phoneSettings?(): string;
  /** Turns one phone rule on or off; returns JSON `PhoneSettings`. */
  setPhoneSetting?(key: PhoneSettingKey, on: boolean): string;
  /** Downloads a release APK and opens Android's installer. */
  installUpdate?(url: string, sha256: string): void;
  /** JSON `AndroidUpdateState`. */
  updateState?(): string;
  /** JSON `SdAccess`. */
  sdAccess?(): string;
  /** Opens Android's folder picker on the SD card. */
  allowSdAccess?(): void;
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

export type BackgroundStatus = {
  /** Android's battery optimization leaves Tidepool alone. */
  unrestricted: boolean;
  /** Phone maker, e.g. "Xiaomi". */
  maker: string;
  /** Extra settings pages this maker needs. */
  steps: { label: string; hint: string }[];
};

/** Whether Tidepool may keep running with the screen off (undefined outside the app). */
export function androidBackgroundStatus(): BackgroundStatus | undefined {
  try {
    const raw = bridge()?.backgroundStatus?.();
    return raw ? (JSON.parse(raw) as BackgroundStatus) : undefined;
  } catch {
    return undefined;
  }
}

export function fixAndroidBackground() {
  bridge()?.fixBackground?.();
}

export type PhoneSettingKey = "wifiOnly" | "chargingOnly" | "skipOnPhone" | "storageGuard" | "replaceLower";

export type PhoneSettings = Record<PhoneSettingKey, boolean> & {
  /** Songs in Android's media library (phone and SD card). */
  songsOnPhone: number;
  network: "offline" | "mobile" | "wifi";
  charging: boolean;
};

function parse<T>(raw: string | undefined): T | undefined {
  try {
    return raw ? (JSON.parse(raw) as T) : undefined;
  } catch {
    return undefined;
  }
}

/** The phone's own download rules (undefined outside the app or in older app builds). */
export function androidPhoneSettings(): PhoneSettings | undefined {
  return parse<PhoneSettings>(bridge()?.phoneSettings?.());
}

export function setAndroidPhoneSetting(key: PhoneSettingKey, on: boolean): PhoneSettings | undefined {
  return parse<PhoneSettings>(bridge()?.setPhoneSetting?.(key, on));
}

export type AndroidUpdateState = {
  state: "" | "downloading" | "installing" | "permission" | "failed";
  error: string;
};

/** True when this app can install updates itself (newer app builds). */
export function androidCanUpdate(): boolean {
  return !!bridge()?.installUpdate;
}

export function androidInstallUpdate(url: string, sha256?: string | null) {
  bridge()?.installUpdate?.(url, sha256 ?? "");
}

export function androidUpdateState(): AndroidUpdateState | undefined {
  try {
    const raw = bridge()?.updateState?.();
    return raw ? (JSON.parse(raw) as AndroidUpdateState) : undefined;
  } catch {
    return undefined;
  }
}

export type SdAccess = {
  cards: { label: string; path: string; allowed: boolean }[];
  library: string;
  /** The library folder is on an SD card. */
  libraryOnSd: boolean;
  /** Tidepool may write to the library's SD card (Android's folder access). */
  libraryAllowed: boolean;
};

/** SD cards and Tidepool's access to them (undefined outside the app or in older app builds). */
export function androidSdAccess(): SdAccess | undefined {
  return parse<SdAccess>(bridge()?.sdAccess?.());
}

export function allowAndroidSdAccess() {
  bridge()?.allowSdAccess?.();
}
