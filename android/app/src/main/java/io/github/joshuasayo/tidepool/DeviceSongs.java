package io.github.joshuasayo.tidepool;

import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.provider.MediaStore;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * Every song in Android's media library (phone and SD card), written for the
 * engine (`TIDEPOOL_DEVICE_SONGS`) so it skips Tidal downloads and laptop
 * copies of songs that are already on the phone, replaces lower-quality
 * copies, and finds old songs to upgrade.
 *
 * <p>The engine notes each old file it moved aside in `replaced.jsonl`;
 * {@link #takeReplaced} hands those paths to the service, which tells
 * Android's media library they are gone.
 */
final class DeviceSongs {
    private static final String TAG = "Tidepool";
    private static volatile int count;

    private DeviceSongs() {}

    static File file(Context ctx) {
        return new File(Storage.dataDir(ctx), "device-songs.json");
    }

    /** Songs found by the last refresh. */
    static int count() {
        return count;
    }

    /**
     * Rewrites the list with the two settings that use it ("skip" songs already
     * on the phone, "replaceLower" copies). Upgrade old songs reads it too, so
     * it is written even with both off. Call off the main thread.
     */
    @SuppressWarnings("deprecation") // DATA is still the only way to get a path.
    static void refresh(Context ctx) {
        File out = file(ctx);
        List<Uri> uris = new ArrayList<>();
        if (Build.VERSION.SDK_INT >= 29) {
            for (String volume : MediaStore.getExternalVolumeNames(ctx)) uris.add(MediaStore.Audio.Media.getContentUri(volume));
        } else {
            uris.add(MediaStore.Audio.Media.EXTERNAL_CONTENT_URI);
        }
        List<String> cols = new ArrayList<>(Arrays.asList(
            MediaStore.Audio.Media.DATA, MediaStore.Audio.Media.TITLE, MediaStore.Audio.Media.ARTIST,
            MediaStore.Audio.Media.DURATION, MediaStore.Audio.Media.SIZE, MediaStore.Audio.Media.IS_MUSIC,
            MediaStore.Audio.Media.IS_ALARM, MediaStore.Audio.Media.IS_RINGTONE,
            MediaStore.Audio.Media.IS_NOTIFICATION, MediaStore.Audio.Media.IS_PODCAST));
        if (Build.VERSION.SDK_INT >= 29) cols.add(MediaStore.Audio.Media.IS_AUDIOBOOK);
        if (Build.VERSION.SDK_INT >= 31) cols.add(MediaStore.Audio.Media.IS_RECORDING);
        String[] projection = cols.toArray(new String[0]);
        JSONArray songs = new JSONArray();
        try {
            for (Uri uri : uris) {
                try (Cursor c = ctx.getContentResolver().query(uri, projection, null, null, null)) {
                    if (c == null) continue;
                    while (c.moveToNext()) {
                        // Music, not an alarm, ringtone, notification sound,
                        // podcast, audiobook or recording.
                        boolean music = c.getInt(5) != 0;
                        for (int i = 6; i < projection.length; i++) music &= c.getInt(i) == 0;
                        songs.put(new JSONObject()
                                .put("path", nz(c.getString(0)))
                                .put("title", nz(c.getString(1)))
                                .put("artist", nz(c.getString(2)))
                                .put("duration", c.getLong(3) / 1000)
                                .put("size", c.getLong(4))
                                .put("music", music));
                    }
                }
            }
            JSONObject doc = new JSONObject()
                    .put("skip", PhoneRules.get(ctx, PhoneRules.SKIP_ON_PHONE))
                    .put("replaceLower", PhoneRules.get(ctx, PhoneRules.REPLACE_LOWER))
                    .put("songs", songs);
            File tmp = new File(out.getPath() + ".tmp");
            try (OutputStream o = new FileOutputStream(tmp)) {
                o.write(doc.toString().getBytes(StandardCharsets.UTF_8));
            }
            if (!tmp.renameTo(out)) Log.w(TAG, "could not replace " + out);
            count = songs.length();
        } catch (Exception e) {
            Log.w(TAG, "reading the media library failed", e);
        }
    }

    /** Old paths the engine moved to "Tidepool replaced" since the last call. */
    static List<String> takeReplaced(Context ctx) {
        List<String> out = new ArrayList<>();
        File log = new File(Storage.dataDir(ctx), "replaced.jsonl");
        if (!log.isFile()) return out;
        File taken = new File(Storage.dataDir(ctx), "replaced.taking");
        if (!log.renameTo(taken)) return out;
        try (BufferedReader r = new BufferedReader(new InputStreamReader(new FileInputStream(taken), StandardCharsets.UTF_8))) {
            String line;
            while ((line = r.readLine()) != null) {
                try {
                    JSONObject o = new JSONObject(line);
                    out.add(o.optString("old"));
                    out.add(o.optString("moved"));
                } catch (Exception ignored) {
                    // A torn line: skip it.
                }
            }
        } catch (Exception e) {
            Log.w(TAG, "reading replaced.jsonl failed", e);
        }
        // Keep a history next to it for anyone who wants to see what moved.
        try (OutputStream o = new FileOutputStream(new File(Storage.dataDir(ctx), "replaced-history.jsonl"), true);
             FileInputStream in = new FileInputStream(taken)) {
            byte[] buf = new byte[16384];
            int n;
            while ((n = in.read(buf)) > 0) o.write(buf, 0, n);
        } catch (Exception ignored) {
            // History is a nice-to-have.
        }
        taken.delete();
        out.removeIf(String::isEmpty);
        return out;
    }

    private static String nz(String s) {
        return s == null ? "" : s;
    }
}
