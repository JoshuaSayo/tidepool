package io.github.joshuasayo.tidepool;

import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.SharedPreferences;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.BatteryManager;
import android.os.StatFs;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.util.Locale;

/**
 * The phone's own download rules: Wi-Fi only, only while charging, and a pause
 * when storage runs low. The service turns them into a "hold" on Tidepool's
 * queue, so downloads (and laptop copies) wait and resume by themselves.
 */
final class PhoneRules {
    static final String WIFI_ONLY = "wifiOnly";
    static final String CHARGING_ONLY = "chargingOnly";
    static final String SKIP_ON_PHONE = "skipOnPhone";
    static final String STORAGE_GUARD = "storageGuard";
    static final String REPLACE_LOWER = "replaceLower";

    /** Hold below this much free space, release above the higher mark. */
    private static final long LOW = 1024L * 1024 * 1024;
    private static final long OK = 1536L * 1024 * 1024;

    private PhoneRules() {}

    static SharedPreferences prefs(Context ctx) {
        return ctx.getSharedPreferences(TidepoolService.PREFS, Context.MODE_PRIVATE);
    }

    static boolean get(Context ctx, String key) {
        // Only while charging and replacing old copies start off, the rest on.
        boolean dflt = !CHARGING_ONLY.equals(key) && !REPLACE_LOWER.equals(key);
        return prefs(ctx).getBoolean(key, dflt);
    }

    static void set(Context ctx, String key, boolean on) {
        prefs(ctx).edit().putBoolean(key, on).apply();
    }

    /** Settings for the web UI. */
    static String json(Context ctx, int songsOnPhone) {
        try {
            return new JSONObject()
                    .put(WIFI_ONLY, get(ctx, WIFI_ONLY))
                    .put(CHARGING_ONLY, get(ctx, CHARGING_ONLY))
                    .put(SKIP_ON_PHONE, get(ctx, SKIP_ON_PHONE))
                    .put(STORAGE_GUARD, get(ctx, STORAGE_GUARD))
                    .put(REPLACE_LOWER, get(ctx, REPLACE_LOWER))
                    .put("songsOnPhone", songsOnPhone)
                    .put("network", new String[] {"offline", "mobile", "wifi"}[network(ctx)])
                    .put("charging", charging(ctx))
                    .toString();
        } catch (JSONException e) {
            return "{}";
        }
    }

    static boolean known(String key) {
        return WIFI_ONLY.equals(key) || CHARGING_ONLY.equals(key) || SKIP_ON_PHONE.equals(key) || STORAGE_GUARD.equals(key)
                || REPLACE_LOWER.equals(key);
    }

    /**
     * Why downloads should wait now, or null. `library` is the library folder
     * (may not exist yet); `heldForStorage` adds hysteresis to the space check.
     */
    static String holdReason(Context ctx, String library, boolean heldForStorage) {
        if (get(ctx, STORAGE_GUARD) && library != null && !library.isEmpty()) {
            long free = freeBytes(new File(library));
            if (free >= 0 && free < (heldForStorage ? OK : LOW)) {
                return String.format(Locale.US, "Storage almost full (%.1f GB free)", free / 1e9);
            }
        }
        int net = network(ctx);
        if (net == NO_INTERNET) return "Waiting for an internet connection";
        if (get(ctx, WIFI_ONLY) && net != UNMETERED) return "Waiting for Wi-Fi (Wi-Fi only is on)";
        if (get(ctx, CHARGING_ONLY) && !charging(ctx)) {
            return "Waiting for the charger (only while charging is on)";
        }
        return null;
    }

    static final int NO_INTERNET = 0;
    static final int METERED = 1;
    static final int UNMETERED = 2;

    /**
     * Looks at every network, not just the active one: with a VPN such as
     * Tailscale on, the active network is the VPN, which may not say whether
     * it runs over Wi-Fi or mobile data.
     */
    @SuppressWarnings("deprecation") // getAllNetworks still works and needs no callback.
    static int network(Context ctx) {
        ConnectivityManager cm = ctx.getSystemService(ConnectivityManager.class);
        if (cm == null) return METERED;
        boolean internet = false;
        boolean wifiValidated = false;
        boolean wifi = false;
        boolean cellular = false;
        Network active = cm.getActiveNetwork();
        NetworkCapabilities ac = active == null ? null : cm.getNetworkCapabilities(active);
        if (ac != null && ac.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) {
            internet = true;
            if (!ac.hasTransport(NetworkCapabilities.TRANSPORT_VPN) && ac.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)) {
                return UNMETERED;
            }
        }
        for (Network n : cm.getAllNetworks()) {
            NetworkCapabilities c = cm.getNetworkCapabilities(n);
            if (c == null || c.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue;
            if (!c.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) continue;
            internet = true;
            if (c.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) || c.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) {
                wifi = true;
                if (c.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)) wifiValidated = true;
            } else if (c.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) {
                cellular = true;
            }
        }
        if (!internet) return NO_INTERNET;
        // Android routes through validated Wi-Fi first; an unvalidated one only when there's no mobile data.
        return wifiValidated || (wifi && !cellular) ? UNMETERED : METERED;
    }

    static boolean charging(Context ctx) {
        Intent b = ctx.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        return b != null && b.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0;
    }

    /** Free bytes on the volume holding `path` (or its nearest existing folder); -1 if unknown. */
    static long freeBytes(File path) {
        File f = path;
        while (f != null && !f.exists()) f = f.getParentFile();
        if (f == null) return -1;
        try {
            return new StatFs(f.getAbsolutePath()).getAvailableBytes();
        } catch (IllegalArgumentException e) {
            return -1;
        }
    }
}
