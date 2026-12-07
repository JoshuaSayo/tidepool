package io.github.joshuasayo.tidepool;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.PowerManager;
import android.provider.Settings;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;

/**
 * Keeping Tidepool running with the screen off. Android lets an app ask to be
 * left out of battery optimization (one tap in a system dialog), but never to
 * change it silently. Many phone makers add their own battery savers and
 * autostart lists on top; for those we open the right settings page.
 */
final class BackgroundRunning {
    private BackgroundRunning() {}

    /** One maker-specific settings page, with fallbacks for other OS versions. */
    static final class Step {
        final String label;
        final String hint;
        final List<Intent> intents;

        Step(String label, String hint, Intent... intents) {
            this.label = label;
            this.hint = hint;
            this.intents = new ArrayList<>(Arrays.asList(intents));
        }
    }

    /** True when Android's battery optimization leaves Tidepool alone. */
    static boolean unrestricted(Context ctx) {
        PowerManager pm = ctx.getSystemService(PowerManager.class);
        return pm != null && pm.isIgnoringBatteryOptimizations(ctx.getPackageName());
    }

    /** Opens Android's "Let app always run in background?" dialog. False if not needed or not possible. */
    @android.annotation.SuppressLint("BatteryLife")
    static boolean requestUnrestricted(Activity a) {
        if (unrestricted(a)) return false;
        Intent ask = new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:" + a.getPackageName()));
        return start(a, ask) || start(a, new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS));
    }

    static String maker() {
        String m = Build.MANUFACTURER == null ? "" : Build.MANUFACTURER.toLowerCase(Locale.ROOT);
        String b = Build.BRAND == null ? "" : Build.BRAND.toLowerCase(Locale.ROOT);
        return m + " " + b;
    }

    /** Display name of the phone maker, e.g. "Xiaomi". */
    static String makerName() {
        String m = maker();
        if (m.contains("xiaomi") || m.contains("redmi") || m.contains("poco")) return "Xiaomi";
        if (m.contains("samsung")) return "Samsung";
        if (m.contains("huawei")) return "Huawei";
        if (m.contains("honor")) return "Honor";
        if (m.contains("oneplus")) return "OnePlus";
        if (m.contains("oppo")) return "Oppo";
        if (m.contains("realme")) return "Realme";
        if (m.contains("vivo") || m.contains("iqoo")) return "Vivo";
        if (m.contains("asus")) return "Asus";
        if (m.contains("nokia") || m.contains("hmd")) return "Nokia";
        if (m.contains("tecno") || m.contains("infinix") || m.contains("itel")) return "Transsion";
        String raw = Build.MANUFACTURER == null ? "Android" : Build.MANUFACTURER;
        return raw.isEmpty() ? "Android" : Character.toUpperCase(raw.charAt(0)) + raw.substring(1);
    }

    /** Extra pages this phone maker needs, in the order to visit them. Empty for stock Android. */
    static List<Step> makerSteps(Context ctx) {
        String pkg = ctx.getPackageName();
        Intent details = new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + pkg));
        List<Step> steps = new ArrayList<>();
        switch (makerName()) {
            case "Xiaomi":
                steps.add(new Step("Battery saver", "Choose \"No restrictions\"",
                        new Intent("miui.intent.action.HIDDEN_APPS_CONFIG_ACTIVITY")
                                .putExtra("package_name", pkg).putExtra("package_label", ctx.getString(R.string.app_name)),
                        component("com.miui.powerkeeper", "com.miui.powerkeeper.ui.HiddenAppsConfigActivity")
                                .putExtra("package_name", pkg).putExtra("package_label", ctx.getString(R.string.app_name)),
                        details));
                steps.add(new Step("Autostart", "Turn it on for Tidepool",
                        component("com.miui.securitycenter", "com.miui.permcenter.autostart.AutoStartManagementActivity"),
                        new Intent("miui.intent.action.OP_AUTO_START").addCategory(Intent.CATEGORY_DEFAULT),
                        details));
                break;
            case "Samsung":
                steps.add(new Step("Battery", "Open Battery and choose \"Unrestricted\"", details));
                break;
            case "Huawei":
            case "Honor":
                steps.add(new Step("App launch", "Switch Tidepool to \"Manage manually\" and turn everything on",
                        component("com.huawei.systemmanager", "com.huawei.systemmanager.startupmgr.ui.StartupNormalAppListActivity"),
                        component("com.huawei.systemmanager", "com.huawei.systemmanager.optimize.process.ProtectActivity"),
                        component("com.huawei.systemmanager", "com.huawei.systemmanager.appcontrol.activity.StartupAppControlActivity"),
                        component("com.hihonor.systemmanager", "com.hihonor.systemmanager.startupmgr.ui.StartupNormalAppListActivity"),
                        details));
                break;
            case "Oppo":
            case "Realme":
            case "OnePlus":
                steps.add(new Step("Auto launch", "Turn it on for Tidepool",
                        component("com.coloros.safecenter", "com.coloros.safecenter.permission.startup.StartupAppListActivity"),
                        component("com.coloros.safecenter", "com.coloros.safecenter.startupapp.StartupAppListActivity"),
                        component("com.oppo.safe", "com.oppo.safe.permission.startup.StartupAppListActivity"),
                        component("com.oneplus.security", "com.oneplus.security.chainlaunch.view.ChainLaunchAppListActivity"),
                        details));
                steps.add(new Step("Battery", "Open Battery and allow background activity", details));
                break;
            case "Vivo":
                steps.add(new Step("Background power", "Allow high background power use for Tidepool",
                        component("com.vivo.permissionmanager", "com.vivo.permissionmanager.activity.BgStartUpManagerActivity"),
                        component("com.iqoo.secure", "com.iqoo.secure.ui.phoneoptimize.BgStartUpManager"),
                        component("com.iqoo.secure", "com.iqoo.secure.ui.phoneoptimize.AddWhiteListActivity"),
                        details));
                break;
            case "Asus":
                steps.add(new Step("Auto-start", "Allow Tidepool to start automatically",
                        component("com.asus.mobilemanager", "com.asus.mobilemanager.autostart.AutoStartActivity"),
                        component("com.asus.mobilemanager", "com.asus.mobilemanager.entry.FunctionActivity"),
                        details));
                break;
            case "Nokia":
                steps.add(new Step("Power saver", "Add Tidepool to the exceptions",
                        component("com.evenwell.powersaving.g3", "com.evenwell.powersaving.g3.exception.PowerSaverExceptionActivity"),
                        details));
                break;
            case "Transsion":
                steps.add(new Step("Battery", "Open Battery and allow background activity", details));
                break;
            default:
                break;
        }
        return steps;
    }

    /** Opens the first page of a step that exists on this phone. */
    static boolean open(Activity a, Step step) {
        for (Intent i : step.intents) {
            if (start(a, i)) return true;
        }
        return false;
    }

    /** State for the web UI's "Keep running in the background" setting. */
    static String statusJson(Context ctx) {
        try {
            JSONArray steps = new JSONArray();
            for (Step s : makerSteps(ctx)) steps.put(new JSONObject().put("label", s.label).put("hint", s.hint));
            return new JSONObject()
                    .put("unrestricted", unrestricted(ctx))
                    .put("maker", makerName())
                    .put("steps", steps)
                    .toString();
        } catch (JSONException e) {
            return "{}";
        }
    }

    private static Intent component(String pkg, String cls) {
        return new Intent().setComponent(new ComponentName(pkg, cls));
    }

    private static boolean start(Activity a, Intent i) {
        try {
            a.startActivity(i);
            return true;
        } catch (ActivityNotFoundException | SecurityException e) {
            return false;
        }
    }
}
