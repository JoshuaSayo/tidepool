package io.github.joshuasayo.tidepool;

import android.content.Context;
import android.os.Build;
import android.os.Environment;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.util.ArrayList;
import java.util.List;

/** Where Tidepool keeps its own files and where it can put music. */
final class Storage {
    private Storage() {}

    /** Settings, Tidal login and queue: private to the app. */
    static File dataDir(Context ctx) {
        return new File(ctx.getFilesDir(), "tidepool-data");
    }

    static File logFile(Context ctx) {
        return new File(dataDir(ctx), "tidepool.log");
    }

    /** True once Tidepool may write into shared folders such as Music. */
    static boolean canWriteMusic(Context ctx) {
        if (Build.VERSION.SDK_INT >= 30) {
            return Environment.isExternalStorageManager();
        }
        return ctx.checkSelfPermission(android.Manifest.permission.WRITE_EXTERNAL_STORAGE)
                == android.content.pm.PackageManager.PERMISSION_GRANTED;
    }

    /** The phone's own shared storage, e.g. /storage/emulated/0. */
    static File phoneRoot() {
        return Environment.getExternalStorageDirectory();
    }

    /** SD cards (and USB drives) that are mounted now, e.g. /storage/1234-ABCD. */
    static List<File> removableRoots(Context ctx) {
        List<File> roots = new ArrayList<>();
        File[] dirs = ctx.getExternalFilesDirs(null);
        // The first entry is the phone's own storage; the rest are removable.
        for (int i = 1; i < dirs.length; i++) {
            File d = dirs[i];
            if (d == null) continue;
            String p = d.getAbsolutePath();
            int cut = p.indexOf("/Android/data/");
            if (cut <= 0) continue;
            File root = new File(p.substring(0, cut));
            if (Environment.MEDIA_MOUNTED.equals(Environment.getExternalStorageState(d))) {
                roots.add(root);
            }
        }
        return roots;
    }

    private static boolean writable(File dir) {
        if (!dir.isDirectory() && !dir.mkdirs()) return false;
        File probe = new File(dir, ".tidepool-write-test");
        try {
            if (probe.exists()) probe.delete();
            boolean ok = probe.createNewFile();
            probe.delete();
            return ok;
        } catch (Exception e) {
            return false;
        }
    }

    /**
     * Library folder for a new install: Music/Tidepool on the SD card when one
     * can be written to, else on the phone.
     */
    static String defaultLibrary(Context ctx) {
        if (canWriteMusic(ctx)) {
            for (File root : removableRoots(ctx)) {
                File music = new File(root, "Music");
                if (writable(music)) return new File(music, "Tidepool").getAbsolutePath();
            }
        }
        return new File(new File(phoneRoot(), "Music"), "Tidepool").getAbsolutePath();
    }

    /** Folder suggestions for the library setting, as JSON for the web UI. */
    static String musicFoldersJson(Context ctx) {
        JSONArray out = new JSONArray();
        try {
            List<File> sd = removableRoots(ctx);
            for (int i = 0; i < sd.size(); i++) {
                String name = sd.size() > 1 ? "SD card " + (i + 1) : "SD card";
                File music = new File(sd.get(i), "Music");
                out.put(folder(name + " · Music/Tidepool", new File(music, "Tidepool")));
                out.put(folder(name + " · Music", music));
            }
            File music = new File(phoneRoot(), "Music");
            out.put(folder("Phone · Music/Tidepool", new File(music, "Tidepool")));
            out.put(folder("Phone · Music", music));
        } catch (JSONException ignored) {
            // Only string values: cannot happen.
        }
        return out.toString();
    }

    private static JSONObject folder(String label, File path) throws JSONException {
        return new JSONObject().put("label", label).put("path", path.getAbsolutePath());
    }
}
