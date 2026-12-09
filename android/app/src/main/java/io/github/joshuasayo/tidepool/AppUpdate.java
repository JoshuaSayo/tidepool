package io.github.joshuasayo.tidepool;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.net.Uri;
import android.provider.Settings;
import android.util.Log;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.security.MessageDigest;

/**
 * Installs a new Tidepool APK from the GitHub release the engine found. Android
 * always asks the person to confirm an update of a sideloaded app, so this
 * downloads the APK, checks its SHA-256, hands it to Android's installer, and
 * opens the confirmation. The first time, Android asks to allow installs from
 * Tidepool.
 */
public final class AppUpdate extends BroadcastReceiver {
    private static final String TAG = "TidepoolUpdate";
    private static final String ACTION = "io.github.joshuasayo.tidepool.UPDATE_RESULT";

    /** "", "downloading", "installing", "permission", "failed" */
    private static volatile String state = "";
    private static volatile String error = "";

    static String stateJson() {
        return "{\"state\":\"" + state + "\",\"error\":\"" + error.replace("\\", "\\\\").replace("\"", "'") + "\"}";
    }

    static void start(Activity activity, String url, String sha256) {
        if (state.equals("downloading") || state.equals("installing")) return;
        if (!activity.getPackageManager().canRequestPackageInstalls()) {
            state = "permission";
            error = "";
            activity.startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + activity.getPackageName())));
            return;
        }
        if (!url.startsWith("https://github.com/") && !url.startsWith("https://objects.githubusercontent.com/")) {
            fail("Not a GitHub release file");
            return;
        }
        state = "downloading";
        error = "";
        Context app = activity.getApplicationContext();
        new Thread(() -> {
            File apk = new File(app.getCacheDir(), "update.apk");
            try {
                download(url, apk, sha256);
                state = "installing";
                install(app, apk);
            } catch (Exception e) {
                Log.w(TAG, "update failed", e);
                fail(e.getMessage() == null ? e.toString() : e.getMessage());
            }
        }, "tidepool-update").start();
    }

    private static void fail(String message) {
        state = "failed";
        error = message;
    }

    private static void download(String url, File to, String sha256) throws Exception {
        MessageDigest md = MessageDigest.getInstance("SHA-256");
        HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
        c.setInstanceFollowRedirects(true);
        c.setConnectTimeout(20000);
        c.setReadTimeout(60000);
        try (InputStream in = c.getInputStream(); OutputStream out = new FileOutputStream(to)) {
            byte[] buf = new byte[64 * 1024];
            int n;
            while ((n = in.read(buf)) > 0) {
                md.update(buf, 0, n);
                out.write(buf, 0, n);
            }
        } finally {
            c.disconnect();
        }
        if (sha256 != null && !sha256.isEmpty()) {
            StringBuilder hex = new StringBuilder();
            for (byte b : md.digest()) hex.append(String.format("%02x", b));
            if (!hex.toString().equalsIgnoreCase(sha256)) {
                to.delete();
                throw new Exception("The download is damaged, try again");
            }
        }
    }

    private static void install(Context app, File apk) throws Exception {
        PackageInstaller installer = app.getPackageManager().getPackageInstaller();
        PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setAppPackageName(app.getPackageName());
        int id = installer.createSession(params);
        try (PackageInstaller.Session session = installer.openSession(id)) {
            try (InputStream in = new FileInputStream(apk); OutputStream out = session.openWrite("tidepool.apk", 0, apk.length())) {
                byte[] buf = new byte[64 * 1024];
                int n;
                while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
                session.fsync(out);
            }
            Intent result = new Intent(ACTION).setPackage(app.getPackageName()).setClass(app, AppUpdate.class);
            PendingIntent pi = PendingIntent.getBroadcast(app, id, result, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_MUTABLE);
            session.commit(pi.getIntentSender());
        }
    }

    @Override
    public void onReceive(Context context, Intent intent) {
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent confirm = intent.getParcelableExtra(Intent.EXTRA_INTENT);
            if (confirm != null) {
                confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                try {
                    context.startActivity(confirm);
                } catch (Exception e) {
                    fail("Open Tidepool to finish the update");
                }
            }
        } else if (status == PackageInstaller.STATUS_SUCCESS) {
            state = "";
        } else {
            String msg = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
            fail(status == PackageInstaller.STATUS_FAILURE_ABORTED ? "Update cancelled" : (msg == null ? "Android couldn't install the update" : msg));
        }
    }
}
