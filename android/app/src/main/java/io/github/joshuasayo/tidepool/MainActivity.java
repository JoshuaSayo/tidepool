package io.github.joshuasayo.tidepool;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Typeface;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Message;
import android.provider.Settings;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.webkit.JavascriptInterface;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.net.HttpURLConnection;
import java.net.URL;
import java.util.Arrays;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Tidepool's window: the same web UI as on the desktop, served by the engine
 * that {@link TidepoolService} runs on this phone.
 */
public class MainActivity extends Activity {
    private static final List<String> TYPES = Arrays.asList("track", "album", "playlist", "mix", "artist", "video");
    private static final Pattern TIDAL_URL = Pattern.compile("https?://(?:[a-z]+\\.)?tidal\\.com/\\S+", Pattern.CASE_INSENSITIVE);

    private static final String TAG = "Tidepool";
    private static final int REQ_SD = 41;
    private final Handler main = new Handler(Looper.getMainLooper());
    private WebView web;
    private LinearLayout panel;
    private TextView panelTitle;
    private TextView panelBody;
    private TextView panelLog;
    private ProgressBar panelSpinner;
    private Button panelButton;
    private boolean loaded;
    private String pendingPath = "/";
    private int waitGeneration;
    private boolean makerStepsPending;
    private static final String PREF_BACKGROUND_ASKED = "background_asked";

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        buildViews();
        handleIntent(getIntent());
    }

    @Override
    protected void onResume() {
        super.onResume();
        Log.i(TAG, "window: files access " + Storage.canWriteMusic(this) + ", loaded " + loaded + ", engine running " + TidepoolService.isRunning());
        if (!Storage.canWriteMusic(this)) {
            showFilesAccess();
        } else if (!loaded) {
            startAndWait();
        } else if (!TidepoolService.isRunning()) {
            showStopped();
        } else if (makerStepsPending) {
            makerStepsPending = false;
            showMakerSteps();
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        boolean pick = TidepoolService.ACTION_PICK_SD.equals(intent.getAction());
        handleIntent(intent);
        if (pick) return;
        if (loaded && Storage.canWriteMusic(this)) web.loadUrl(TidepoolService.BASE + pendingPath);
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (loaded && web.canGoBack()) web.goBack();
        else moveTaskToBack(true);
    }

    // ---- Shared Tidal links ----------------------------------------------

    private void handleIntent(Intent intent) {
        if (intent != null && TidepoolService.ACTION_PICK_SD.equals(intent.getAction())) {
            intent.setAction(null); // once, not again after a rotation
            pickSdFolder();
            return;
        }
        if (intent == null || !Intent.ACTION_SEND.equals(intent.getAction())) return;
        String text = intent.getStringExtra(Intent.EXTRA_TEXT);
        String path = text == null ? null : tidalPath(text);
        if (path == null) {
            Toast.makeText(this, R.string.share_not_tidal, Toast.LENGTH_SHORT).show();
        } else {
            pendingPath = path;
        }
    }

    // ---- SD card access ------------------------------------------------------

    /** Android's folder picker, opened on the SD card: the user taps "Use this folder". */
    private void pickSdFolder() {
        try {
            startActivityForResult(SdAccess.pickerIntent(this, TidepoolService.currentLibrary()), REQ_SD);
        } catch (ActivityNotFoundException e) {
            Toast.makeText(this, "This phone has no folder picker", Toast.LENGTH_LONG).show();
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != REQ_SD) return;
        Uri tree = data == null ? null : data.getData();
        if (result != RESULT_OK || tree == null) return;
        try {
            SdAccess.keep(this, tree);
        } catch (SecurityException e) {
            Log.w(TAG, "sd access: could not keep " + tree, e);
            Toast.makeText(this, "Android did not give access to that folder", Toast.LENGTH_LONG).show();
            return;
        }
        String lib = TidepoolService.currentLibrary();
        if (!lib.isEmpty() && SdAccess.isRemovable(this, new java.io.File(lib)) && SdAccess.find(this, new java.io.File(lib)) == null) {
            Toast.makeText(this, "That folder doesn't hold the library folder. Choose the SD card itself.", Toast.LENGTH_LONG).show();
            return;
        }
        Toast.makeText(this, "Tidepool can now save to the SD card", Toast.LENGTH_SHORT).show();
        TidepoolService.sdAccessGranted();
    }

    /** "/album/123" for a text holding a Tidal link, like the web UI's paste handler. */
    static String tidalPath(String text) {
        Matcher m = TIDAL_URL.matcher(text);
        if (!m.find()) return null;
        Uri uri = Uri.parse(m.group());
        List<String> segs = uri.getPathSegments();
        for (int i = segs.size() - 2; i >= 0; i--) {
            if (TYPES.contains(segs.get(i))) return "/" + segs.get(i) + "/" + segs.get(i + 1);
        }
        return null;
    }

    // ---- Starting the engine -------------------------------------------------

    private void startAndWait() {
        Log.i(TAG, "window: starting the engine");
        TidepoolService.start(this);
        showPanel(getString(R.string.starting), null, true, null, null);
        final int gen = ++waitGeneration;
        new Thread(() -> {
            long deadline = System.currentTimeMillis() + 45_000;
            while (System.currentTimeMillis() < deadline && !TidepoolService.hasFailed()) {
                if (engineAnswers()) {
                    main.post(() -> {
                        if (gen != waitGeneration) return;
                        loaded = true;
                        askForNotifications();
                        panel.setVisibility(View.GONE);
                        web.setVisibility(View.VISIBLE);
                        web.loadUrl(TidepoolService.BASE + pendingPath);
                        pendingPath = "/";
                    });
                    return;
                }
                try {
                    Thread.sleep(400);
                } catch (InterruptedException e) {
                    return;
                }
            }
            main.post(() -> {
                if (gen == waitGeneration) showUnreachable();
            });
        }, "tidepool-wait").start();
    }

    /**
     * Asked once Tidepool is up, so no dialog holds up the start: notifications
     * first, then keeping Tidepool running in the background.
     */
    private void askForNotifications() {
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
        } else {
            setUpBackgroundRunning(false);
        }
    }

    /**
     * Asks Android to stop optimizing Tidepool's battery use (a one-tap system
     * dialog), then shows this phone maker's own battery and autostart pages.
     * Automatic once on first start; again whenever the settings page asks.
     */
    private void setUpBackgroundRunning(boolean again) {
        android.content.SharedPreferences prefs = getSharedPreferences(TidepoolService.PREFS, MODE_PRIVATE);
        if (!again && prefs.getBoolean(PREF_BACKGROUND_ASKED, false)) return;
        prefs.edit().putBoolean(PREF_BACKGROUND_ASKED, true).apply();
        if (BackgroundRunning.requestUnrestricted(this)) {
            makerStepsPending = true; // shown when the system dialog closes
        } else {
            showMakerSteps();
        }
    }

    private void showMakerSteps() {
        List<BackgroundRunning.Step> steps = BackgroundRunning.makerSteps(this);
        if (steps.isEmpty() || isFinishing()) return;
        StringBuilder msg = new StringBuilder(BackgroundRunning.makerName())
                .append(" phones pause apps in the background on their own. So downloads keep going with the screen off:\n");
        for (BackgroundRunning.Step st : steps) msg.append("\n• ").append(st.label).append(": ").append(st.hint);
        AlertDialog.Builder b = new AlertDialog.Builder(this, android.R.style.Theme_Material_Dialog_Alert)
                .setTitle("Keep Tidepool running")
                .setMessage(msg)
                .setNegativeButton("Done", null);
        b.setPositiveButton(steps.get(0).label, (d, w) -> openMakerStep(steps.get(0)));
        if (steps.size() > 1) b.setNeutralButton(steps.get(1).label, (d, w) -> openMakerStep(steps.get(1)));
        b.show();
    }

    private void openMakerStep(BackgroundRunning.Step step) {
        // Back here after the settings page, offer the remaining steps again.
        makerStepsPending = BackgroundRunning.open(this, step);
    }

    private static boolean engineAnswers() {
        try {
            HttpURLConnection c = (HttpURLConnection) new URL(TidepoolService.BASE + "/api/is-auth-active").openConnection();
            c.setConnectTimeout(800);
            c.setReadTimeout(800);
            boolean ok = c.getResponseCode() == 200;
            c.disconnect();
            return ok;
        } catch (Exception e) {
            return false;
        }
    }

    // ---- Screens -------------------------------------------------------------

    private void showFilesAccess() {
        showPanel(getString(R.string.files_title), getString(R.string.files_body), false, getString(R.string.files_button), v -> {
            if (Build.VERSION.SDK_INT >= 30) {
                try {
                    startActivity(new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:" + getPackageName())));
                } catch (ActivityNotFoundException e) {
                    startActivity(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION));
                }
            } else {
                requestPermissions(new String[] {Manifest.permission.WRITE_EXTERNAL_STORAGE}, 2);
            }
        });
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(requestCode, permissions, results);
        if (requestCode == 2 && Storage.canWriteMusic(this)) startAndWait();
        if (requestCode == 1) setUpBackgroundRunning(false);
    }

    private void showStopped() {
        loaded = false;
        showPanel(getString(R.string.stopped_title), getString(R.string.stopped_body), false, getString(R.string.start_button), v -> startAndWait());
    }

    private void showUnreachable() {
        loaded = false;
        showPanel(getString(R.string.unreachable_title), getString(R.string.unreachable_body), false, getString(R.string.retry_button), v -> startAndWait());
        panelLog.setText(TidepoolService.recentLog());
        panelLog.setVisibility(View.VISIBLE);
    }

    private void showPanel(String title, String body, boolean spinner, String button, View.OnClickListener onClick) {
        web.setVisibility(View.GONE);
        panel.setVisibility(View.VISIBLE);
        panelTitle.setText(title);
        panelBody.setText(body);
        panelBody.setVisibility(body == null ? View.GONE : View.VISIBLE);
        panelSpinner.setVisibility(spinner ? View.VISIBLE : View.GONE);
        panelButton.setVisibility(button == null ? View.GONE : View.VISIBLE);
        panelButton.setText(button);
        panelButton.setOnClickListener(onClick);
        panelLog.setVisibility(View.GONE);
    }

    // ---- Views -----------------------------------------------------------------

    private int dp(int v) {
        return (int) TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v, getResources().getDisplayMetrics());
    }

    @SuppressLint("SetJavaScriptEnabled")
    private void buildViews() {
        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(getColor(R.color.abyss));
        // Android 15 draws apps edge to edge: keep content clear of the bars and keyboard.
        root.setOnApplyWindowInsetsListener((v, insets) -> {
            if (Build.VERSION.SDK_INT >= 30) {
                android.graphics.Insets i = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.ime() | WindowInsets.Type.displayCutout());
                v.setPadding(i.left, i.top, i.right, i.bottom);
            } else {
                @SuppressWarnings("deprecation")
                int l = insets.getSystemWindowInsetLeft(), t = insets.getSystemWindowInsetTop(),
                        r = insets.getSystemWindowInsetRight(), b = insets.getSystemWindowInsetBottom();
                v.setPadding(l, t, r, b);
            }
            return insets;
        });

        web = new WebView(this);
        web.setBackgroundColor(getColor(R.color.abyss));
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setMediaPlaybackRequiresUserGesture(false);
        s.setSupportMultipleWindows(true);
        s.setJavaScriptCanOpenWindowsAutomatically(true);
        s.setUserAgentString(s.getUserAgentString() + " TidepoolAndroid/" + BuildConfig.VERSION_NAME);
        web.addJavascriptInterface(new Bridge(), "TidepoolAndroid");
        web.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                return openOutside(request.getUrl());
            }

            @Override
            public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
                if (request.isForMainFrame() && loaded) {
                    if (TidepoolService.isRunning()) startAndWait();
                    else showStopped();
                }
            }
        });
        web.setWebChromeClient(new WebChromeClient() {
            // Links that open a new tab (Tidal login, "open in Tidal") go to the browser.
            @Override
            public boolean onCreateWindow(WebView view, boolean isDialog, boolean isUserGesture, Message resultMsg) {
                WebView probe = new WebView(MainActivity.this);
                probe.setWebViewClient(new WebViewClient() {
                    @Override
                    public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest request) {
                        if (!openOutside(request.getUrl())) web.loadUrl(request.getUrl().toString());
                        v.destroy();
                        return true;
                    }
                });
                WebView.WebViewTransport transport = (WebView.WebViewTransport) resultMsg.obj;
                transport.setWebView(probe);
                resultMsg.sendToTarget();
                return true;
            }
        });
        root.addView(web, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        panel = new LinearLayout(this);
        panel.setOrientation(LinearLayout.VERTICAL);
        panel.setGravity(Gravity.CENTER);
        panel.setPadding(dp(28), dp(28), dp(28), dp(28));

        ImageView logo = new ImageView(this);
        logo.setImageResource(R.mipmap.ic_launcher);
        panel.addView(logo, new LinearLayout.LayoutParams(dp(88), dp(88)));

        panelSpinner = new ProgressBar(this);
        LinearLayout.LayoutParams sp = new LinearLayout.LayoutParams(dp(36), dp(36));
        sp.topMargin = dp(20);
        panel.addView(panelSpinner, sp);

        panelTitle = text(20, R.color.text, true);
        LinearLayout.LayoutParams tp = wrap();
        tp.topMargin = dp(20);
        panel.addView(panelTitle, tp);

        panelBody = text(15, R.color.muted, false);
        LinearLayout.LayoutParams bp = wrap();
        bp.topMargin = dp(12);
        panel.addView(panelBody, bp);

        panelButton = new Button(this);
        panelButton.setAllCaps(false);
        panelButton.setTextColor(Color.parseColor("#03201C"));
        panelButton.setBackgroundTintList(android.content.res.ColorStateList.valueOf(getColor(R.color.teal)));
        LinearLayout.LayoutParams btn = wrap();
        btn.topMargin = dp(24);
        panel.addView(panelButton, btn);

        panelLog = text(11, R.color.muted, false);
        panelLog.setTypeface(Typeface.MONOSPACE);
        panelLog.setGravity(Gravity.START);
        panelLog.setTextIsSelectable(true);
        ScrollView logScroll = new ScrollView(this);
        logScroll.addView(panelLog);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f);
        lp.topMargin = dp(16);
        panel.addView(logScroll, lp);

        root.addView(panel, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        setContentView(root);
    }

    /** Opens non-Tidepool links in the browser (or the Tidal app). True when handled. */
    private boolean openOutside(Uri uri) {
        String host = uri.getHost();
        if ("127.0.0.1".equals(host) || "localhost".equals(host)) return false;
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, uri));
        } catch (ActivityNotFoundException ignored) {
            // No app for this link.
        }
        return true;
    }

    private TextView text(int sp, int color, boolean bold) {
        TextView t = new TextView(this);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        t.setTextColor(getColor(color));
        t.setGravity(Gravity.CENTER_HORIZONTAL);
        if (bold) t.setTypeface(Typeface.DEFAULT_BOLD);
        return t;
    }

    private static LinearLayout.LayoutParams wrap() {
        return new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
    }

    /** `window.TidepoolAndroid` in the web UI. */
    private final class Bridge {
        /** JSON: SD cards, and whether Tidepool may write to them. */
        @JavascriptInterface
        public String sdAccess() {
            return SdAccess.statusJson(MainActivity.this, TidepoolService.currentLibrary());
        }

        @JavascriptInterface
        public void allowSdAccess() {
            main.post(MainActivity.this::pickSdFolder);
        }

        @JavascriptInterface
        public String musicFolders() {
            return Storage.musicFoldersJson(MainActivity.this);
        }

        /** `{ unrestricted, maker, steps: [{ label, hint }] }` */
        @JavascriptInterface
        public String backgroundStatus() {
            return BackgroundRunning.statusJson(MainActivity.this);
        }

        /** Runs the background-running setup again (system dialog, then maker pages). */
        @JavascriptInterface
        public void fixBackground() {
            main.post(() -> setUpBackgroundRunning(true));
        }

        /** `{ wifiOnly, chargingOnly, skipOnPhone, storageGuard, songsOnPhone, network: offline|mobile|wifi, charging }` */
        @JavascriptInterface
        public String phoneSettings() {
            return PhoneRules.json(MainActivity.this, DeviceSongs.count());
        }

        /** Download the APK of a new release and open Android's installer. */
        @JavascriptInterface
        public void installUpdate(String url, String sha256) {
            main.post(() -> AppUpdate.start(MainActivity.this, url, sha256));
        }

        /** `{ state: ""|downloading|installing|permission|failed, error }` */
        @JavascriptInterface
        public String updateState() {
            return AppUpdate.stateJson();
        }

        @JavascriptInterface
        public String setPhoneSetting(String key, boolean on) {
            if (PhoneRules.known(key)) {
                PhoneRules.set(MainActivity.this, key, on);
                TidepoolService.rulesChanged();
            }
            return phoneSettings();
        }
    }
}
