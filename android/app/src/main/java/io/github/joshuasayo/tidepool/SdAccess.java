package io.github.joshuasayo.tidepool;

import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.content.UriPermission;
import android.database.Cursor;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.storage.StorageManager;
import android.os.storage.StorageVolume;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.util.Log;
import android.webkit.MimeTypeMap;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Writing to SD cards. Android lets apps write there only through its folder
 * access (the Storage Access Framework): the user picks the SD card once in
 * Android's folder picker, and Tidepool keeps that permission. Plain file
 * writes from the engine get "Operation not permitted", so the engine hands
 * finished downloads to the app ({@code /api/tidepool/handoff}) and the app
 * copies them here.
 */
final class SdAccess {
    private SdAccess() {}

    private static final String TAG = "Tidepool";
    private static final String AUTHORITY = "com.android.externalstorage.documents";

    /** A folder the user gave Tidepool access to. */
    static final class Grant {
        final Uri tree;
        final String docId;
        final File root;

        Grant(Uri tree, String docId, File root) {
            this.tree = tree;
            this.docId = docId;
            this.root = root;
        }
    }

    /** "1234-ABCD:Music" is /storage/1234-ABCD/Music; "primary:..." is the phone. */
    static File pathOf(String docId) {
        int colon = docId.indexOf(':');
        if (colon <= 0) return null;
        String volume = docId.substring(0, colon);
        String rel = docId.substring(colon + 1);
        File base = "primary".equalsIgnoreCase(volume) ? Environment.getExternalStorageDirectory() : new File("/storage/" + volume);
        return rel.isEmpty() ? base : new File(base, rel);
    }

    static boolean covers(File root, File target) {
        String r = root.getAbsolutePath();
        String t = target.getAbsolutePath();
        return t.equals(r) || t.startsWith(r.endsWith("/") ? r : r + "/");
    }

    /** The granted folder that holds {@code target}, or null. */
    static Grant find(Context ctx, File target) {
        for (UriPermission p : ctx.getContentResolver().getPersistedUriPermissions()) {
            if (!p.isWritePermission()) continue;
            Uri u = p.getUri();
            if (!AUTHORITY.equals(u.getAuthority())) continue;
            String docId;
            try {
                docId = DocumentsContract.getTreeDocumentId(u);
            } catch (IllegalArgumentException e) {
                continue;
            }
            File root = pathOf(docId);
            if (root != null && covers(root, target)) return new Grant(u, docId, root);
        }
        return null;
    }

    /** True for folders on an SD card or USB drive (not the phone's own storage). */
    static boolean isRemovable(Context ctx, File path) {
        for (File root : Storage.removableRoots(ctx)) {
            if (covers(root, path)) return true;
        }
        return false;
    }

    /** The intent that opens Android's folder picker on the SD card holding {@code library}. */
    static Intent pickerIntent(Context ctx, String library) {
        File target = library == null || library.isEmpty() ? null : new File(library);
        if (target == null || !isRemovable(ctx, target)) {
            List<File> sd = Storage.removableRoots(ctx);
            target = sd.isEmpty() ? null : sd.get(0);
        }
        if (Build.VERSION.SDK_INT >= 29 && target != null) {
            StorageVolume v = ctx.getSystemService(StorageManager.class).getStorageVolume(target);
            if (v != null && v.isRemovable()) return v.createOpenDocumentTreeIntent();
        }
        return new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
    }

    /** Keep the folder the user picked. */
    static void keep(Context ctx, Uri tree) {
        ctx.getContentResolver().takePersistableUriPermission(
                tree, Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
        Log.i(TAG, "sd access: kept " + tree);
    }

    /** For the web UI: `{ cards: [{ label, path, allowed }], library, libraryOnSd, libraryAllowed }`. */
    static String statusJson(Context ctx, String library) {
        JSONObject out = new JSONObject();
        try {
            JSONArray cards = new JSONArray();
            List<File> sd = Storage.removableRoots(ctx);
            for (int i = 0; i < sd.size(); i++) {
                cards.put(new JSONObject()
                        .put("label", sd.size() > 1 ? "SD card " + (i + 1) : "SD card")
                        .put("path", sd.get(i).getAbsolutePath())
                        .put("allowed", find(ctx, sd.get(i)) != null));
            }
            File lib = library == null || library.isEmpty() ? null : new File(library);
            boolean onSd = lib != null && isRemovable(ctx, lib);
            out.put("cards", cards)
                    .put("library", library == null ? "" : library)
                    .put("libraryOnSd", onSd)
                    .put("libraryAllowed", onSd && find(ctx, lib) != null);
        } catch (JSONException ignored) {
            // Only plain values: cannot happen.
        }
        return out.toString();
    }

    // ---- Copying -------------------------------------------------------------

    /**
     * Copy every file under {@code dir} to the same place under {@code library}
     * and delete the copied ones. Returns the engine's hand-off answer:
     * `{ moved, failed: [{ file, error }], error }`.
     */
    static JSONObject copyAll(Context ctx, File dir, File library) throws JSONException {
        JSONObject out = new JSONObject().put("moved", 0).put("failed", new JSONArray());
        Grant g = find(ctx, library);
        if (g == null) {
            Log.w(TAG, "sd access: no access to " + library);
            return out.put("error", "no_access");
        }
        List<String> files = new ArrayList<>();
        collect(dir, "", files);
        ContentResolver cr = ctx.getContentResolver();
        Map<String, String> dirs = new HashMap<>();
        List<String> written = new ArrayList<>();
        int moved = 0;
        JSONArray failed = new JSONArray();
        for (String rel : files) {
            File src = new File(dir, rel);
            File target = new File(library, rel);
            try {
                copyOne(cr, g, dirs, src, target);
                if (!src.delete()) Log.w(TAG, "sd access: could not delete " + src);
                moved++;
                written.add(target.getAbsolutePath());
            } catch (Exception e) {
                Log.w(TAG, "sd access: copying " + rel + " failed", e);
                String msg = e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage();
                failed.put(new JSONObject().put("file", rel).put("error", msg));
            }
        }
        removeEmptyDirs(dir);
        if (!written.isEmpty()) MediaScannerConnection.scanFile(ctx, written.toArray(new String[0]), null, null);
        Log.i(TAG, "sd access: copied " + moved + " file(s), " + failed.length() + " failed");
        return out.put("moved", moved).put("failed", failed);
    }

    private static void collect(File dir, String rel, List<String> out) {
        File[] entries = dir.listFiles();
        if (entries == null) return;
        for (File f : entries) {
            String r = rel.isEmpty() ? f.getName() : rel + "/" + f.getName();
            if (f.isDirectory()) collect(f, r, out);
            else out.add(r);
        }
    }

    private static void removeEmptyDirs(File dir) {
        File[] entries = dir.listFiles();
        if (entries == null) return;
        for (File f : entries) {
            if (f.isDirectory()) {
                removeEmptyDirs(f);
                f.delete(); // only succeeds when empty
            }
        }
    }

    private static void copyOne(ContentResolver cr, Grant g, Map<String, String> dirs, File src, File target) throws IOException {
        String rel = target.getAbsolutePath().substring(g.root.getAbsolutePath().length());
        while (rel.startsWith("/")) rel = rel.substring(1);
        String[] segs = rel.split("/");
        String parent = g.docId;
        StringBuilder path = new StringBuilder();
        for (int i = 0; i < segs.length - 1; i++) {
            path.append('/').append(segs[i]);
            String key = path.toString().toLowerCase(Locale.ROOT);
            String id = dirs.get(key);
            if (id == null) {
                id = childDir(cr, g.tree, parent, segs[i]);
                dirs.put(key, id);
            }
            parent = id;
        }
        String name = segs[segs.length - 1];
        Uri dest;
        String existing = child(cr, g.tree, parent, name, false);
        if (existing != null) {
            dest = DocumentsContract.buildDocumentUriUsingTree(g.tree, existing);
        } else {
            dest = DocumentsContract.createDocument(cr, DocumentsContract.buildDocumentUriUsingTree(g.tree, parent), mime(name), name);
            if (dest == null) throw new IOException("Android could not create " + name);
        }
        long total = 0;
        try (InputStream in = new FileInputStream(src); OutputStream out = cr.openOutputStream(dest, "wt")) {
            if (out == null) throw new IOException("Android could not open " + name);
            byte[] buf = new byte[1 << 20];
            int n;
            while ((n = in.read(buf)) > 0) {
                out.write(buf, 0, n);
                total += n;
            }
        }
        if (total != src.length()) throw new IOException("copied " + total + " of " + src.length() + " bytes");
    }

    /** The folder {@code name} inside {@code parent}, created when missing. */
    private static String childDir(ContentResolver cr, Uri tree, String parent, String name) throws IOException {
        String id = child(cr, tree, parent, name, true);
        if (id != null) return id;
        Uri made = DocumentsContract.createDocument(cr, DocumentsContract.buildDocumentUriUsingTree(tree, parent), Document.MIME_TYPE_DIR, name);
        if (made == null) throw new IOException("Android could not create the folder " + name);
        return DocumentsContract.getDocumentId(made);
    }

    /** Document id of the child called {@code name} (exact case first, as SD cards ignore case), or null. */
    private static String child(ContentResolver cr, Uri tree, String parent, String name, boolean wantDir) {
        Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parent);
        String[] cols = {Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE};
        String loose = null;
        try (Cursor c = cr.query(children, cols, null, null, null)) {
            while (c != null && c.moveToNext()) {
                String n = c.getString(1);
                boolean isDir = Document.MIME_TYPE_DIR.equals(c.getString(2));
                if (n == null || isDir != wantDir) continue;
                if (n.equals(name)) return c.getString(0);
                if (loose == null && n.equalsIgnoreCase(name)) loose = c.getString(0);
            }
        }
        return loose;
    }

    private static String mime(String name) {
        int dot = name.lastIndexOf('.');
        if (dot > 0) {
            String m = MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substring(dot + 1).toLowerCase(Locale.ROOT));
            if (m != null) return m;
        }
        return "application/octet-stream";
    }
}
