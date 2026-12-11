package io.github.joshuasayo.tidepool;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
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
import java.util.Objects;
import java.util.TimeZone;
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
 *
 * <p>It also applies the phone's own rules ({@link PhoneRules}: Wi-Fi only,
 * only while charging, low storage) by putting Tidepool's queue on hold, keeps
 * the list of songs already on the phone fresh ({@link DeviceSongs}), shows
 * download and laptop-copy progress with Pause and Cancel buttons, and sets
 * the alarm that wakes the phone for the daily watched-playlist check.
 */
public class TidepoolService extends Service {
    static final int PORT = 8484;
    static final String BASE = "http://127.0.0.1:" + PORT;
    static final String ACTION_STOP = "io.github.joshuasayo.tidepool.STOP";
    static final String ACTION_PAUSE = "io.github.joshuasayo.tidepool.PAUSE";
    static final String ACTION_RESUME = "io.github.joshuasayo.tidepool.RESUME";
    static final String ACTION_CANCEL = "io.github.joshuasayo.tidepool.CANCEL";
    static final String EXTRA_ID = "id";
    static final String ACTION_PICK_SD = "io.github.joshuasayo.tidepool.PICK_SD";
    static final String PREFS = "tidepool";
    static final String PREF_LIBRARY = "library";

    private static final String TAG = "Tidepool";
    private static final String CHANNEL_SERVICE = "service";
    private static final String CHANNEL_DOWNLOADS = "downloads";
    private static final int NOTIF_SERVICE = 1;
    private static final int MAX_LOG_LINES = 300;
    private static final long SONGS_EVERY = 30 * 60_000L;
    private static final String[] MEDIA_EXT = {".flac", ".m4a", ".mp3", ".mp4", ".ts", ".ogg", ".opus", ".wav"};

    /** Last lines the engine printed, for the error screen. */
    private static final ArrayDeque<String> recent = new ArrayDeque<>();
    private static volatile boolean running;
    private static volatile boolean failed;
    private static volatile TidepoolService instance;
    private static volatile boolean rulesChanged = true;

    private volatile boolean stopping;
    private volatile Process process;
    private Thread supervisor;
    private Thread poller;
    private PowerManager.WakeLock wakeLock;
    private WifiManager.WifiLock wifiLock;
    private String shownKey = "";
    private final Map<String, String> lastStatus = new HashMap<>();
    private boolean firstPoll = true;
    private long lastScan;
    private final Object pollLock = new Object();
    private boolean kicked;
    private BroadcastReceiver powerReceiver;
    private ConnectivityManager.NetworkCallback networkCallback;
    /** Library folder from Tidepool's settings, refreshed every minute. */
    private String library = "";
    private long libraryFetched;
    private boolean heldForStorage;
    private long songsRefreshed;
    private long songsDue;
    private boolean laptopWasRunning;
    /** Hand-offs being copied to the SD card now. */
    private final java.util.Set<String> handoffsRunning = java.util.Collections.synchronizedSet(new java.util.HashSet<>());
    /** Items already retried after SD card access was given. */
    private final java.util.Set<String> retriedAfterGrant = new java.util.HashSet<>();
    private static volatile boolean sdGranted;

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

    /** The library folder from Tidepool's settings, or "" before the engine answered. */
    static String currentLibrary() {
        TidepoolService s = instance;
        return s == null ? "" : s.library;
    }

    /** SD card access was just given: retry moves that failed for lack of it. */
    static void sdAccessGranted() {
        sdGranted = true;
        TidepoolService s = instance;
        if (s != null) s.kick();
    }

    /** A phone rule changed in the app: apply it now. */
    static void rulesChanged() {
        rulesChanged = true;
        TidepoolService s = instance;
        if (s != null) s.kick();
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

        // Re-check the Wi-Fi and charger rules as soon as either changes.
        powerReceiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context c, Intent i) {
                kick();
            }
        };
        IntentFilter power = new IntentFilter();
        power.addAction(Intent.ACTION_POWER_CONNECTED);
        power.addAction(Intent.ACTION_POWER_DISCONNECTED);
        if (Build.VERSION.SDK_INT >= 33) registerReceiver(powerReceiver, power, Context.RECEIVER_NOT_EXPORTED);
        else registerReceiver(powerReceiver, power);
        networkCallback = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(Network n) {
                kick();
            }

            @Override
            public void onLost(Network n) {
                kick();
            }
        };
        try {
            getSystemService(ConnectivityManager.class).registerDefaultNetworkCallback(networkCallback);
        } catch (RuntimeException e) {
            networkCallback = null;
        }
        instance = this;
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
        String action = intent == null ? null : intent.getAction();
        boolean control = ACTION_PAUSE.equals(action) || ACTION_RESUME.equals(action) || ACTION_CANCEL.equals(action);
        if (control && supervisor != null && supervisor.isAlive()) {
            String id = intent.getStringExtra(EXTRA_ID);
            new Thread(() -> {
                control(action, id);
                kick();
            }, "tidepool-action").start();
            return START_STICKY;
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
        try {
            DailyCheck.schedule(this);
        } catch (RuntimeException e) {
            Log.w(TAG, "could not set the daily alarm", e);
        }
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        stopping = true;
        running = false;
        instance = null;
        try {
            if (powerReceiver != null) unregisterReceiver(powerReceiver);
            if (networkCallback != null) getSystemService(ConnectivityManager.class).unregisterNetworkCallback(networkCallback);
        } catch (RuntimeException ignored) {
            // Already gone.
        }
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
        env.put("TIDEPOOL_DEVICE_SONGS", DeviceSongs.file(this).getAbsolutePath());
        env.put("TZ", TimeZone.getDefault().getID());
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

    private void kick() {
        synchronized (pollLock) {
            kicked = true;
            pollLock.notifyAll();
        }
    }

    private void poll() {
        lastScan = System.currentTimeMillis();
        while (!stopping) {
            try {
                pollOnce();
            } catch (Exception e) {
                Log.w(TAG, "poll failed", e);
            }
            try {
                synchronized (pollLock) {
                    if (!kicked) pollLock.wait(4000);
                    kicked = false;
                }
                Thread.sleep(250); // let a burst of changes settle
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
        JSONObject status = statusBody == null ? new JSONObject() : new JSONObject(statusBody);
        boolean paused = status.optBoolean("isPaused");
        String engineHold = status.isNull("hold") ? null : status.optString("hold", null);
        long now = System.currentTimeMillis();

        if (library.isEmpty() || now - libraryFetched > 60_000) refreshLibraryPath();

        // The songs already on the phone, so the engine can skip them.
        boolean rules = rulesChanged;
        rulesChanged = false;
        if (rules || firstPoll || now - songsRefreshed > SONGS_EVERY || (songsDue > 0 && now >= songsDue)) {
            songsRefreshed = now;
            songsDue = 0;
            DeviceSongs.refresh(this);
        }

        // Wi-Fi only, only while charging, low storage.
        String reason = PhoneRules.holdReason(this, library, heldForStorage);
        heldForStorage = reason != null && reason.startsWith("Storage");
        if (!Objects.equals(reason, engineHold)) {
            send("POST", "/api/tidepool/hold", new JSONObject().put("reason", reason == null ? JSONObject.NULL : reason).toString());
            if (reason != null) remember("Downloads wait: " + reason);
            else if (engineHold != null) remember("Downloads continue");
        }

        int waiting = 0;
        JSONObject active = null;
        boolean anyFinished = false;
        Map<String, String> seen = new HashMap<>();
        List<JSONObject> done = new ArrayList<>();
        for (int i = 0; queue != null && i < queue.length(); i++) {
            JSONObject it = queue.getJSONObject(i);
            String id = it.optString("id");
            String st = it.optString("status");
            seen.put(id, st);
            switch (st) {
                case "download":
                case "processing":
                    if (active == null) active = it;
                    break;
                case "queue_download":
                case "queue_processing":
                    waiting++;
                    break;
                case "finished":
                case "error":
                    String before = lastStatus.get(id);
                    if (!firstPoll && !st.equals(before)) {
                        done.add(it);
                        if (st.equals("finished")) anyFinished = true;
                    }
                    break;
                default:
                    break;
            }
        }
        lastStatus.clear();
        lastStatus.putAll(seen);
        firstPoll = false;

        // Copies from Tidepool on the laptop.
        String lapBody = get("/api/tidepool/laptop", 3000);
        JSONObject lap = lapBody == null ? null : new JSONObject(lapBody);
        boolean lapRunning = lap != null && lap.optBoolean("running");
        if (laptopWasRunning && !lapRunning && lap != null) {
            JSONObject last = lap.optJSONObject("last");
            int copied = last == null ? 0 : last.optInt("copied");
            if (copied > 0) {
                anyFinished = true;
                notifyLaptopCopied(copied, last.optLong("bytes"));
            }
        }
        laptopWasRunning = lapRunning;

        boolean busy = lapRunning || (!paused && reason == null && (active != null || waiting > 0));
        if (busy) acquireLocks();
        else releaseLocks();

        Shown shown = new Shown();
        if (active != null && reason == null) {
            shown.title = "Downloading " + label(active);
            JSONObject p = active.optJSONObject("progress");
            int cur = p == null ? 0 : p.optInt("current");
            int total = p == null ? 0 : p.optInt("total");
            List<String> parts = new ArrayList<>();
            if (total > 1) parts.add("Track " + Math.min(cur + 1, total) + " of " + total);
            if (waiting > 0) parts.add(waiting + " more waiting");
            if ("processing".equals(active.optString("status"))) parts.add(0, "Finishing");
            shown.text = parts.isEmpty() ? "Downloading…" : String.join(" · ", parts);
            shown.max = total > 1 ? total : 0;
            shown.progress = cur;
            shown.indeterminate = total <= 1;
            shown.pause = !paused;
            shown.resume = paused;
            shown.cancelId = active.optString("id");
        } else if (lapRunning) {
            JSONObject p = lap.optJSONObject("progress");
            shown.title = "Copying songs from the laptop";
            int doneN = p == null ? 0 : p.optInt("done");
            int total = p == null ? 0 : p.optInt("total");
            long bytesDone = p == null ? 0 : p.optLong("bytesDone");
            long bytesTotal = p == null ? 0 : p.optLong("bytesTotal");
            shown.text = total > 0 ? doneN + " of " + total + " songs · " + size(bytesDone) + " of " + size(bytesTotal) : "Looking for new songs…";
            shown.max = bytesTotal > 0 ? 1000 : 0;
            shown.progress = bytesTotal > 0 ? (int) (bytesDone * 1000 / bytesTotal) : 0;
            shown.indeterminate = bytesTotal <= 0;
        } else if (reason != null && (active != null || waiting > 0)) {
            int n = waiting + (active != null ? 1 : 0);
            shown.title = n == 1 ? "1 download waiting" : n + " downloads waiting";
            shown.text = reason;
        } else if (paused && waiting > 0) {
            shown.title = "Paused";
            shown.text = waiting + " waiting";
            shown.resume = true;
        } else if (waiting > 0) {
            shown.text = waiting + " waiting";
        } else {
            shown.text = getString(R.string.notif_ready);
        }
        show(shown);

        for (JSONObject it : done) notifyDone(it);

        // Downloads the engine may not write to the SD card itself.
        String handoffs = get("/api/tidepool/handoff", 3000);
        if (handoffs != null) {
            JSONArray list = new JSONArray(handoffs);
            for (int i = 0; i < list.length(); i++) startHandoff(list.getJSONObject(i));
        }
        if (sdGranted) retryAfterGrant(queue);

        // Old copies the engine moved to "Tidepool replaced": Android's media
        // library forgets the old path (and ignores the new one, .nomedia).
        List<String> replaced = DeviceSongs.takeReplaced(this);
        if (!replaced.isEmpty()) {
            MediaScannerConnection.scanFile(this, replaced.toArray(new String[0]), null, null);
            songsDue = System.currentTimeMillis() + 20_000;
        }
        if (anyFinished) {
            scanLibrary();
            songsDue = System.currentTimeMillis() + 20_000; // after Android has indexed them
        }
    }

    private void startHandoff(JSONObject h) {
        final String id = h.optString("id");
        final File dir = new File(h.optString("dir"));
        final File lib = new File(h.optString("library"));
        if (id.isEmpty() || !handoffsRunning.add(id)) return;
        remember("Copying " + id + " to " + lib + " with SD card access");
        new Thread(() -> {
            JSONObject result;
            try {
                result = SdAccess.copyAll(this, dir, lib);
            } catch (Exception e) {
                Log.w(TAG, "hand-off failed", e);
                result = new JSONObject();
                try {
                    result.put("error", String.valueOf(e.getMessage()));
                } catch (Exception ignored) {
                    // cannot happen
                }
            }
            if ("no_access".equals(result.optString("error"))) notifySdAccess();
            send("POST", "/api/tidepool/handoff/" + Uri.encode(id), result.toString());
            handoffsRunning.remove(id);
            kick();
        }, "tidepool-sd-copy").start();
    }

    /** One failed move at a time (the engine post-processes one item at once). */
    private void retryAfterGrant(JSONArray queue) throws Exception {
        boolean busy = false;
        String next = null;
        for (int i = 0; queue != null && i < queue.length(); i++) {
            JSONObject it = queue.getJSONObject(i);
            String st = it.optString("status");
            if ("processing".equals(st)) busy = true;
            if (next == null && "error".equals(st) && "post_processing".equals(it.optString("errorStage"))
                    && !retriedAfterGrant.contains(it.optString("id"))) {
                next = it.optString("id");
            }
        }
        if (busy) return;
        if (next == null) {
            sdGranted = false;
            retriedAfterGrant.clear();
            return;
        }
        retriedAfterGrant.add(next);
        remember("Retrying post processing of " + next + " now that SD card access was given");
        send("POST", "/api/retry-post-processing", new JSONObject().put("id", next).toString());
    }

    private void notifySdAccess() {
        Intent i = new Intent(this, MainActivity.class)
                .setAction(ACTION_PICK_SD)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        Notification n = new Notification.Builder(this, CHANNEL_DOWNLOADS)
                .setSmallIcon(R.drawable.ic_stat_tidepool)
                .setContentTitle("Allow Tidepool to save to the SD card")
                .setStyle(new Notification.BigTextStyle().bigText(
                        "Android asks you once. Tap, then choose \"Use this folder\" and Allow. Finished downloads then move to the SD card by themselves."))
                .setContentText("Tap to allow, once")
                .setContentIntent(PendingIntent.getActivity(this, 5, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT))
                .setAutoCancel(true)
                .build();
        getSystemService(NotificationManager.class).notify(5, n);
    }

    /** POST/DELETE for the notification buttons. */
    private void control(String action, String id) {
        try {
            if (ACTION_PAUSE.equals(action)) send("POST", "/api/queue/pause", "{}");
            else if (ACTION_RESUME.equals(action)) send("POST", "/api/queue/resume", "{}");
            else if (ACTION_CANCEL.equals(action) && id != null) {
                send("DELETE", "/api/remove", new JSONObject().put("id", id).toString());
            }
        } catch (Exception e) {
            Log.w(TAG, "notification action failed", e);
        }
    }

    private void refreshLibraryPath() {
        String body = get("/api/settings", 3000);
        if (body == null) return;
        try {
            JSONObject download = new JSONObject(body).optJSONObject("tiddl_config");
            download = download == null ? null : download.optJSONObject("download");
            String path = download == null ? "" : download.optString("download_path");
            if (!path.isEmpty()) library = path;
            libraryFetched = System.currentTimeMillis();
        } catch (Exception e) {
            Log.w(TAG, "reading settings failed", e);
        }
    }

    private static String size(long bytes) {
        if (bytes >= 1_000_000_000L) return String.format(Locale.US, "%.1f GB", bytes / 1e9);
        return String.format(Locale.US, "%d MB", bytes / 1_000_000L);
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

    private void notifyLaptopCopied(int songs, long bytes) {
        Notification n = new Notification.Builder(this, CHANNEL_DOWNLOADS)
                .setSmallIcon(R.drawable.ic_stat_tidepool)
                .setContentTitle(songs == 1 ? "Copied 1 song from the laptop" : "Copied " + songs + " songs from the laptop")
                .setContentText(size(bytes) + " · in your library")
                .setContentIntent(openApp())
                .setAutoCancel(true)
                .build();
        getSystemService(NotificationManager.class).notify(4, n);
    }

    /**
     * Ask Android to index songs written since the last scan, so music players
     * that read Android's media library list them without a manual rescan.
     */
    private void scanLibrary() {
        long since = lastScan - 120_000;
        lastScan = System.currentTimeMillis();
        try {
            if (library.isEmpty()) refreshLibraryPath();
            File root = new File(library);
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

    /** What the ongoing notification shows. */
    private static final class Shown {
        String title;
        String text = "";
        int max;
        int progress;
        boolean indeterminate;
        boolean pause;
        boolean resume;
        String cancelId;

        String key() {
            return title + "|" + text + "|" + max + "|" + progress + "|" + indeterminate + "|" + pause + "|" + resume + "|" + cancelId;
        }
    }

    private PendingIntent openApp() {
        Intent i = new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        return PendingIntent.getActivity(this, 0, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    private Notification.Action action(String label, String action, int request, String id) {
        Intent i = new Intent(this, TidepoolService.class).setAction(action);
        if (id != null) i.putExtra(EXTRA_ID, id);
        PendingIntent pi = PendingIntent.getService(this, request, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        return new Notification.Action.Builder(null, label, pi).build();
    }

    private Notification buildServiceNotification(Shown s) {
        Notification.Builder b = new Notification.Builder(this, CHANNEL_SERVICE)
                .setSmallIcon(R.drawable.ic_stat_tidepool)
                .setContentTitle(s.title == null ? getString(R.string.app_name) : s.title)
                .setContentText(s.text)
                .setContentIntent(openApp())
                .setOngoing(true)
                .setOnlyAlertOnce(true);
        if (s.max > 0 || s.indeterminate) b.setProgress(s.max, s.progress, s.indeterminate);
        if (s.pause) b.addAction(action(getString(R.string.notif_pause), ACTION_PAUSE, 3, null));
        if (s.resume) b.addAction(action(getString(R.string.notif_resume), ACTION_RESUME, 4, null));
        if (s.cancelId != null) b.addAction(action(getString(R.string.notif_cancel), ACTION_CANCEL, 5, s.cancelId));
        b.addAction(action(getString(R.string.notif_stop), ACTION_STOP, 1, null));
        if (Build.VERSION.SDK_INT >= 31) b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE);
        return b.build();
    }

    private Notification buildServiceNotification(String text) {
        Shown s = new Shown();
        s.text = text;
        return buildServiceNotification(s);
    }

    private void updateServiceNotification(String text) {
        Shown s = new Shown();
        s.text = text;
        show(s);
    }

    private synchronized void show(Shown s) {
        String key = s.key();
        if (stopping || key.equals(shownKey)) return;
        shownKey = key;
        getSystemService(NotificationManager.class).notify(NOTIF_SERVICE, buildServiceNotification(s));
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

    /** POST or DELETE a JSON body (or none); true when the engine answered 2xx. */
    boolean send(String method, String path, String json) {
        HttpURLConnection c = null;
        try {
            c = (HttpURLConnection) new URL(BASE + path).openConnection();
            c.setConnectTimeout(3000);
            c.setReadTimeout(10000);
            c.setRequestMethod(method);
            String key = apiKey();
            if (!key.isEmpty()) c.setRequestProperty("X-Api-Key", key);
            if (json != null) {
                byte[] bytes = json.getBytes(StandardCharsets.UTF_8);
                c.setDoOutput(true);
                c.setRequestProperty("Content-Type", "application/json");
                c.setFixedLengthStreamingMode(bytes.length);
                try (OutputStream out = c.getOutputStream()) {
                    out.write(bytes);
                }
            }
            int code = c.getResponseCode();
            return code >= 200 && code < 300;
        } catch (IOException e) {
            Log.w(TAG, method + " " + path + " failed", e);
            return false;
        } finally {
            if (c != null) c.disconnect();
        }
    }
}
