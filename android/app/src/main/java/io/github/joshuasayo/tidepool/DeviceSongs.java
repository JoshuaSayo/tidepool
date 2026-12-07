package io.github.joshuasayo.tidepool;

import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.provider.MediaStore;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * Every song in Android's media library (phone and SD card), written for the
 * engine (`TIDEPOOL_DEVICE_SONGS`) so it skips Tidal downloads and laptop
 * copies of songs that are already on the phone.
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

    /** Rewrites the list, or removes it when the setting is off. Call off the main thread. */
    @SuppressWarnings("deprecation") // DATA is still the only way to get a path.
    static void refresh(Context ctx) {
        File out = file(ctx);
        if (!PhoneRules.get(ctx, PhoneRules.SKIP_ON_PHONE)) {
            out.delete();
            count = 0;
            return;
        }
        List<Uri> uris = new ArrayList<>();
        if (Build.VERSION.SDK_INT >= 29) {
            for (String volume : MediaStore.getExternalVolumeNames(ctx)) uris.add(MediaStore.Audio.Media.getContentUri(volume));
        } else {
            uris.add(MediaStore.Audio.Media.EXTERNAL_CONTENT_URI);
        }
        String[] cols = {
            MediaStore.Audio.Media.DATA, MediaStore.Audio.Media.TITLE, MediaStore.Audio.Media.ARTIST,
            MediaStore.Audio.Media.DURATION, MediaStore.Audio.Media.SIZE,
        };
        JSONArray songs = new JSONArray();
        try {
            for (Uri uri : uris) {
                try (Cursor c = ctx.getContentResolver().query(uri, cols, null, null, null)) {
                    if (c == null) continue;
                    while (c.moveToNext()) {
                        songs.put(new JSONObject()
                                .put("path", nz(c.getString(0)))
                                .put("title", nz(c.getString(1)))
                                .put("artist", nz(c.getString(2)))
                                .put("duration", c.getLong(3) / 1000)
                                .put("size", c.getLong(4)));
                    }
                }
            }
            File tmp = new File(out.getPath() + ".tmp");
            try (OutputStream o = new FileOutputStream(tmp)) {
                o.write(songs.toString().getBytes(StandardCharsets.UTF_8));
            }
            if (!tmp.renameTo(out)) Log.w(TAG, "could not replace " + out);
            count = songs.length();
        } catch (Exception e) {
            Log.w(TAG, "reading the media library failed", e);
        }
    }

    private static String nz(String s) {
        return s == null ? "" : s;
    }
}
