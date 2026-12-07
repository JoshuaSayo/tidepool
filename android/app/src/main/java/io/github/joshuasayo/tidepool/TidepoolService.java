package io.github.joshuasayo.tidepool;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.ServiceInfo;
import android.media.MediaScannerConnection;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.Uri;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;
import android.os.SystemClock;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.InetAddress;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.TimeUnit;

/**
 * Runs Tidepool's engine: the same Rust program as on the desktop, packaged in
 * the APK as {@code libtidepool.so} so Android extracts it to an executable
 * folder. It serves the web UI on 127.0.0.1:8484, which {@link MainActivity}
 * shows.
 *
 * <p>The service stays in the foreground until the user taps Stop, so downloads
 * keep going with the app closed. While something is downloading it holds a
 * wake lock and a Wi-Fi lock; when an item finishes it posts a notification and
 * asks Android to index the new songs so music players see them right away.
 */
public class TidepoolService extends Service {
    static final int PORT = 8484;
    static final String BASE = "http://127.0.0.1:" + PORT;
    static final String ACTION_STOP = "io.github.joshuasayo.tidepool.STOP";
    static final String PREFS = "tidepool";
    static final String PREF_LIBRARY = "library";

    private static final String TAG = "Tidepool";
    private static final String CHANNEL_SERVICE = "service";
    private static final String CHANNEL_DOWNLOADS = "downloads";
    private static final int NOTIF_SERVICE = 1;
    private static final int MAX_LOG_LINES = 300;
    private static final String[] MEDIA_EXT = {".flac", ".m4a", ".mp3", ".mp4", ".ts", ".ogg", ".opus", ".wav"};

    /** Last lines the engine printed, for the error screen. */
    private static final ArrayDeque<String> recent = new ArrayDeque<>();
    private static volatile boolean running;
    private static volatile boolean failed;

    private volatile boolean stopping;
    private volatile Process process;
    private Thread supervisor;
    private Thread poller;
    private PowerManager.WakeLock wakeLock;
    private WifiManager.WifiLock wifiLock;
    private String shownText = "";
    private final Map<String, String> lastStatus = new HashMap<>();
    private boolean firstPoll = true;
    private long lastScan;

    static boolean isRunning() {
        return running;
    }

    /** True when the engine kept crashing at start and the service gave up. */
    static boolean hasFailed() {
        return failed;
    }

    static synchronized String recentLog() {
        return String.join("\n", recent);
    }

    private static synchronized void remember(String line) {
        recent.addLast(line);
        while (recent.size() > MAX_LOG_LINES) recent.removeFirst();
    }

    static void start(Context ctx) {
        Intent i = new Intent(ctx, TidepoolService.class);
        if (Build.VERSION.SDK_INT >= 26) ctx.startForegroundService(i);
        else ctx.startService(i);
    }

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationManager nm = getSystemService(NotificationManager.class);
        NotificationChannel service = new NotificationChannel(CHANNEL_SERVICE, getString(R.string.channel_service), NotificationManager.IMPORTANCE_LOW);
        service.setDescription(getString(R.string.channel_service_desc));
        service.setShowBadge(false);
        NotificationChannel downloads = new NotificationChannel(CHANNEL_DOWNLOADS, getString(R.string.channel_downloads), NotificationManager.IMPORTANCE_DEFAULT);
        downloads.setDescription(getString(R.string.channel_downloads_desc));
        nm.createNotificationChannel(service);
        nm.createNotificationChannel(downloads);

        PowerManager pm = getSystemService(PowerManager.class);
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "tidepool:downloads");
        wakeLock.setReferenceCounted(false);
        WifiManager wm = (WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE);
        if (wm != null) {
            @SuppressWarnings("deprecation")
            int mode = WifiManager.WIFI_MODE_FULL_HIGH_PERF;
            wifiLock = wm.createWifiLock(mode, "tidepool:downloads");
            wifiLock.setReferenceCounted(false);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            stopping = true;
            running = false;
            stopForeground(STOP_FOREGROUND_REMOVE);
            stopSelf();
            return START_NOT_STICKY;
        }
        Log.i(TAG, "service: start");
        Notification n = buildServiceNotification(getString(R.string.notif_starting));
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTIF_SERVICE, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(NOTIF_SERVICE, n);
        }
        if (supervisor == null || !supervisor.isAlive()) {
            stopping = false;
            failed = false;
            running = true;
            supervisor = new Thread(this::supervise, "tidepool-engine");
            supervisor.start();
            poller = new Thread(this::poll, "tidepool-poller");
            poller.start();
        }
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        stopping = true;
        running = false;
        Process p = process;
        if (p != null) {
            // SIGTERM first so Tidepool saves its queue, then make sure it's gone.
            p.destroy();
            try {
                if (!p.waitFor(3, TimeUnit.SECONDS)) p.destroyForcibly();
            } catch (InterruptedException ignored) {
                p.destroyForcibly();
            }
        }
        if (supervisor != null) supervisor.interrupt();
        if (poller != null) poller.interrupt();
        releaseLocks();
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    // ---- The engine process ----------------------------------------------

    private void supervise() {
        int quickExits = 0;
        while (!stopping) {
            long started = SystemClock.elapsedRealtime();
            int code;
            try {
                code = runEngineOnce();
            } catch (Exception e) {
                remember("Could not start Tidepool's engine: " + e);
                Log.e(TAG, "engine start failed", e);
                code = -1;
            }
            if (stopping) break;
            long ran = SystemClock.elapsedRealtime() - started;
            quickExits = ran < 15_000 ? quickExits + 1 : 0;
            remember("Tidepool's engine stopped (exit code " + code + ").");
            if (quickExits >= 5) {
                failed = true;
                running = false;
                updateServiceNotification("Tidepool stopped. Open the app for details.");
                stopSelf();
                return;
            }
            long wait = Math.min(60_000, 2_000L << Math.min(quickExits, 5));
            updateServiceNotification("Restarting…");
            try {
                Thread.sleep(wait);
            } catch (InterruptedException e) {
                return;
            }
        }
    }

    private int runEngineOnce() throws IOException, InterruptedException {
        killLeftover();
        File data = Storage.dataDir(this);
        if (!data.isDirectory() && !data.mkdirs()) throw new IOException("cannot create " + data);
        File log = Storage.logFile(this);
        if (log.exists()) {
            File old = new File(data, "tidepool.log.1");
            old.delete();
            log.renameTo(old);
        }

        File exe = new File(getApplicationInfo().nativeLibraryDir, "libtidepool.so");
        ProcessBuilder pb = new ProcessBuilder(
                exe.getAbsolutePath(),
                "--data-dir", data.getAbsolutePath(),
                "--host", "127.0.0.1",
                "--port", String.valueOf(PORT),
                "--no-browser");
        Map<String, String> env = pb.environment();
        env.put("HOME", getFilesDir().getAbsolutePath());
        env.put("TMPDIR", getCacheDir().getAbsolutePath());
        env.put("NO_COLOR", "1");
        env.put("TIDEPOOL_LIBRARY", library());
        env.put("TIDEPOOL_DNS", dnsServers());
        checkNetwork();
        pb.directory(data);
        pb.redirectErrorStream(true);

        Log.i(TAG, "service: running " + exe + " (library " + env.get("TIDEPOOL_LIBRARY") + ")");
        Process p = pb.start();
        process = p;
        try (OutputStream out = new FileOutputStream(log, true);
             BufferedReader r = new BufferedReader(new InputStreamReader(p.getInputStream(), StandardCharsets.UTF_8))) {
            String line;
            while ((line = r.readLine()) != null) {
                Log.i(TAG, line);
                remember(line);
                out.write((line + "\n").getBytes(StandardCharsets.UTF_8));
                out.flush();
            }
        }
        int code = p.waitFor();
        process = null;
        return code;
    }

    /** The current network's DNS servers, comma separated, for the engine's fallback lookups. */
    private String dnsServers() {
        try {
            ConnectivityManager cm = getSystemService(ConnectivityManager.class);
            Network n = cm.getActiveNetwork();
            LinkProperties lp = n == null ? null : cm.getLinkProperties(n);
            if (lp == null) return "";
            List<String> out = new ArrayList<>();
            for (InetAddress a : lp.getDnsServers()) out.add(a.getHostAddress());
            return String.join(",", out);
        } catch (Exception e) {
            return "";
        }
    }

    /**
     * Says so (log and notification) when Android blocks this app's internet
     * access, e.g. "Restrict data usage" or a battery saver on Xiaomi phones.
     */
    @SuppressWarnings("deprecation")
    private void checkNetwork() {
        try {
            ConnectivityManager cm = getSystemService(ConnectivityManager.class);
            android.net.NetworkInfo info = cm.getActiveNetworkInfo();
            String state = info == null ? "no network" : info.getTypeName() + " " + info.getDetailedState();
            boolean blocked = info != null && info.getDetailedState() == android.net.NetworkInfo.DetailedState.BLOCKED;
            boolean dataSaver = cm.getRestrictBackgroundStatus() == ConnectivityManager.RESTRICT_BACKGROUND_STATUS_ENABLED;
            String line = "Android network: " + state + (dataSaver ? ", data saver on for Tidepool" : "") + ", DNS " + dnsServers();
            Log.i(TAG, line);
            remember(line);
            if (blocked) {
                Intent settings = new Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + getPackageName()))
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                Notification n = new Notification.Builder(this, CHANNEL_DOWNLOADS)
                        .setSmallIcon(R.drawable.ic_stat_tidepool)
                        .setContentTitle("Android is blocking Tidepool's internet")
                        .setStyle(new Notification.BigTextStyle().bigText(
                                "Tap to open Tidepool's settings. Allow mobile data and Wi-Fi (\"Restrict data usage\"), and set Battery saver to No restrictions."))
                        .setContentText("Tap to open Tidepool's settings")
                        .setContentIntent(PendingIntent.getActivity(this, 2, settings, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT))
                        .setAutoCancel(true)
                        .build();
                getSystemService(NotificationManager.class).notify(3, n);
            }
        } catch (Exception e) {
            Log.w(TAG, "network check failed", e);
        }
    }

    /** The library folder for a new config: chosen once, on first start. */
    private String library() {
        SharedPreferences prefs = getSharedPreferences(PREFS, MODE_PRIVATE);
        String lib = prefs.getString(PREF_LIBRARY, null);
        if (lib == null) {
            lib = Storage.defaultLibrary(this);
            prefs.edit().putString(PREF_LIBRARY, lib).apply();
        }
        return lib;
    }

    /** An engine left over from an earlier run would hold the port. */
    private void killLeftover() {
        if (get("/api/is-auth-active", 1000) == null) return;
        remember("Stopping a Tidepool engine left over from an earlier run…");
        try {
            Runtime.getRuntime().exec(new String[] {"pkill", "-f", "libtidepool.so"}).waitFor(3, TimeUnit.SECONDS);
            Thread.sleep(1000);
        } catch (Exception e) {
            Log.w(TAG, "pkill failed", e);
        }
    }

    // ---- Watching the queue ------------------------------------------------

    private void poll() {
        lastScan = System.currentTimeMillis();
        while (!stopping) {
            try {
                pollOnce();
            } catch (Exception e) {
                Log.w(TAG, "poll failed", e);
            }
            try {
                Thread.sleep(4000);
            } catch (InterruptedException e) {
                return;
            }
        }
    }

    private void pollOnce() throws Exception {
        String body = get("/api/queue/list", 3000);
        if (body == null) {
            releaseLocks();
            return;
        }
        JSONArray queue = new JSONObject(body).optJSONArray("queue");
        String statusBody = get("/api/queue/status", 3000);
        boolean paused = statusBody != null && new JSONObject(statusBody).optBoolean("isPaused");

        int waiting = 0;
        String active = null;
        boolean anyFinished = false;
        Map<String, String> now = new HashMap<>();
        List<JSONObject> done = new ArrayList<>();
        for (int i = 0; queue != null && i < queue.length(); i++) {
            JSONObject it = queue.getJSONObject(i);
            String id = it.optString("id");
            String status = it.optString("status");
            now.put(id, status);
            switch (status) {
                case "download":
                case "processing":
                    if (active == null) active = label(it);
                    break;
                case "queue_download":
                case "queue_processing":
                    waiting++;
                    break;
                case "finished":
                case "error":
                    String before = lastStatus.get(id);
                    if (!firstPoll && !status.equals(before)) {
                        done.add(it);
                        if (status.equals("finished")) anyFinished = true;
                    }
                    break;
                default:
                    break;
            }
        }
        lastStatus.clear();
        lastStatus.putAll(now);
        firstPoll = false;

        boolean busy = !paused && (active != null || waiting > 0);
        if (busy) acquireLocks();
        else releaseLocks();

        String text;
        if (active != null) {
            text = "Downloading " + active + (waiting > 0 ? " · " + waiting + " more waiting" : "");
        } else if (paused && waiting > 0) {
            text = "Paused · " + waiting + " waiting";
        } else if (waiting > 0) {
            text = waiting + " waiting";
        } else {
            text = getString(R.string.notif_ready);
        }
        updateServiceNotification(text);

        for (JSONObject it : done) notifyDone(it);
        if (anyFinished) scanLibrary();
    }

    private static String label(JSONObject it) {
        String title = it.optString("title");
        String artist = it.optString("artist");
        if (title.isEmpty()) return it.optString("type", "music");
        return artist.isEmpty() ? title : title + " (" + artist + ")";
    }

    private void notifyDone(JSONObject it) {
        boolean ok = "finished".equals(it.optString("status"));
        String title = it.optString("title", "Download");
        String artist = it.optString("artist");
        Notification n = new Notification.Builder(this, CHANNEL_DOWNLOADS)
                .setSmallIcon(R.drawable.ic_stat_tidepool)
                .setContentTitle((ok ? "Downloaded: " : "Download failed: ") + title)
                .setContentText(ok ? (artist.isEmpty() ? "In your library" : artist + " · in your library")
                        : "Open Tidepool's console for details")
                .setContentIntent(openApp())
                .setAutoCancel(true)
                .build();
        getSystemService(NotificationManager.class).notify(("item-" + it.optString("id")).hashCode(), n);
    }

    /**
     * Ask Android to index songs written since the last scan, so music players
     * that read Android's media library list them without a manual rescan.
     */
    private void scanLibrary() {
        long since = lastScan - 120_000;
        lastScan = System.currentTimeMillis();
        try {
            String body = get("/api/settings", 3000);
            if (body == null) return;
            JSONObject download = new JSONObject(body).optJSONObject("tiddl_config");
            download = download == null ? null : download.optJSONObject("download");
            String path = download == null ? "" : download.optString("download_path");
            File root = new File(path);
            if (!root.isAbsolute() || !root.isDirectory()) return;
            List<String> files = new ArrayList<>();
            collect(root, since, files, 0);
            if (!files.isEmpty()) {
                MediaScannerConnection.scanFile(this, files.toArray(new String[0]), null, null);
            }
        } catch (Exception e) {
            Log.w(TAG, "media scan failed", e);
        }
    }

    private static void collect(File dir, long since, List<String> out, int depth) {
        File[] entries = dir.listFiles();
        if (entries == null || depth > 8) return;
        for (File f : entries) {
            if (f.isDirectory()) {
                collect(f, since, out, depth + 1);
            } else if (f.lastModified() >= since) {
                String name = f.getName().toLowerCase(Locale.ROOT);
                for (String ext : MEDIA_EXT) {
                    if (name.endsWith(ext)) {
                        out.add(f.getAbsolutePath());
                        break;
                    }
                }
            }
        }
    }

    // ---- Notifications and locks -------------------------------------------

    private PendingIntent openApp() {
        Intent i = new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        return PendingIntent.getActivity(this, 0, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    private Notification buildServiceNotification(String text) {
        Intent stop = new Intent(this, TidepoolService.class).setAction(ACTION_STOP);
        PendingIntent stopPi = PendingIntent.getService(this, 1, stop, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        Notification.Builder b = new Notification.Builder(this, CHANNEL_SERVICE)
                .setSmallIcon(R.drawable.ic_stat_tidepool)
                .setContentTitle(getString(R.string.app_name))
                .setContentText(text)
                .setContentIntent(openApp())
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .addAction(new Notification.Action.Builder(null, getString(R.string.notif_stop), stopPi).build());
        if (Build.VERSION.SDK_INT >= 31) b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE);
        return b.build();
    }

    private synchronized void updateServiceNotification(String text) {
        if (stopping || text.equals(shownText)) return;
        shownText = text;
        getSystemService(NotificationManager.class).notify(NOTIF_SERVICE, buildServiceNotification(text));
    }

    private void acquireLocks() {
        if (!wakeLock.isHeld()) wakeLock.acquire();
        if (wifiLock != null && !wifiLock.isHeld()) wifiLock.acquire();
    }

    private void releaseLocks() {
        if (wakeLock != null && wakeLock.isHeld()) wakeLock.release();
        if (wifiLock != null && wifiLock.isHeld()) wifiLock.release();
    }

    // ---- HTTP to the engine ------------------------------------------------

    /** API key, needed only when a password is set in Tidepool's .env. */
    private String apiKey() {
        try {
            return new String(Files.readAllBytes(new File(Storage.dataDir(this), ".api-key").toPath()), StandardCharsets.UTF_8).trim();
        } catch (IOException e) {
            return "";
        }
    }

    /** GET a path from the engine; null when it doesn't answer with 200. */
    String get(String path, int timeoutMs) {
        HttpURLConnection c = null;
        try {
            c = (HttpURLConnection) new URL(BASE + path).openConnection();
            c.setConnectTimeout(timeoutMs);
            c.setReadTimeout(timeoutMs);
            String key = apiKey();
            if (!key.isEmpty()) c.setRequestProperty("X-Api-Key", key);
            if (c.getResponseCode() != 200) return null;
            try (InputStream in = c.getInputStream()) {
                ByteArrayOutputStream buf = new ByteArrayOutputStream();
                byte[] chunk = new byte[16384];
                int n;
                while ((n = in.read(chunk)) > 0) buf.write(chunk, 0, n);
                return buf.toString("UTF-8");
            }
        } catch (IOException e) {
            return null;
        } finally {
            if (c != null) c.disconnect();
        }
    }
}
