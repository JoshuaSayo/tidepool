package io.github.joshuasayo.tidepool;

import android.app.AlarmManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.os.PowerManager;
import android.util.Log;

import java.util.Calendar;

/**
 * Wakes the phone shortly after 03:00, when Tidepool checks watched playlists
 * for new songs (its default schedule). A sleeping phone would otherwise run
 * the check only once someone picks it up. The wake lock gives the engine time
 * to queue the new songs; the service then keeps the phone awake while they
 * download.
 */
public class DailyCheck extends BroadcastReceiver {
    private static final String TAG = "Tidepool";
    private static final int HOUR = 3;

    static void schedule(Context ctx) {
        Calendar next = Calendar.getInstance();
        next.set(Calendar.HOUR_OF_DAY, HOUR);
        next.set(Calendar.MINUTE, 0);
        next.set(Calendar.SECOND, 30);
        next.set(Calendar.MILLISECOND, 0);
        if (next.getTimeInMillis() <= System.currentTimeMillis()) next.add(Calendar.DAY_OF_YEAR, 1);
        AlarmManager am = ctx.getSystemService(AlarmManager.class);
        if (am == null) return;
        PendingIntent pi = PendingIntent.getBroadcast(ctx, 10, new Intent(ctx, DailyCheck.class), PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        am.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, next.getTimeInMillis(), pi);
    }

    @Override
    public void onReceive(Context ctx, Intent intent) {
        if (Intent.ACTION_BOOT_COMPLETED.equals(intent.getAction())) {
            // Alarms don't survive a restart; Tidepool itself starts at the alarm.
            schedule(ctx);
            return;
        }
        Log.i(TAG, "daily check: waking up for watched playlists");
        PowerManager pm = ctx.getSystemService(PowerManager.class);
        if (pm != null) pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "tidepool:daily").acquire(5 * 60 * 1000L);
        try {
            if (!TidepoolService.isRunning()) TidepoolService.start(ctx);
        } catch (Exception e) {
            // Starting from the background needs the battery exemption.
            Log.w(TAG, "daily check: could not start Tidepool", e);
        }
        schedule(ctx);
    }
}
