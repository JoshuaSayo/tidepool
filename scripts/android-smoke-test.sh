#!/usr/bin/env bash
# Installs dist/tidepool-android.apk on a running emulator (or phone) and checks
# that the engine starts, serves the web UI, can reach Tidal over TLS, and
# picked a library folder. Leaves a screenshot in dist/android-screenshot.png.
set -uo pipefail
cd "$(dirname "$0")/.."
exec > >(tee smoke.log) 2>&1
pkg=io.github.joshuasayo.tidepool
apk=dist/tidepool-android.apk
fail() {
  echo "--- logcat"
  adb logcat -d -s Tidepool:V AndroidRuntime:E | tail -n 30
  adb logcat -d | grep -i "tidepool" | grep -v " Tidepool:" | tail -n 8
  echo "--- state"
  adb shell appops get --uid "$pkg" MANAGE_EXTERNAL_STORAGE
  adb shell ps -A | grep -i tidepool
  adb shell dumpsys activity services "$pkg" | grep -E "ServiceRecord|isForeground|startRequested" | head -n 6
  adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1 &&
    adb shell cat /sdcard/ui.xml | grep -o 'text="[^"]\+"' | head -n 12
  echo "FAIL: $*"
  exit 1
}

adb wait-for-device
# A freshly booted emulator can still be bringing its network up: wait for a
# default network, so the Tidal check below tests Tidepool, not the emulator.
for _ in $(seq 1 90); do
  adb shell dumpsys connectivity 2>/dev/null | grep -q "Active default network: [0-9]" && break
  sleep 1
done
adb shell dumpsys connectivity 2>/dev/null | grep -m1 "Active default network" || true
adb install -r -g "$apk" || fail "install"
adb shell appops set --uid "$pkg" MANAGE_EXTERNAL_STORAGE allow || fail "grant all files access"
adb shell pm grant "$pkg" android.permission.POST_NOTIFICATIONS || true
# Already exempt from battery optimization, so its one-time dialog stays out of the screenshot.
adb shell dumpsys deviceidle whitelist +"$pkg" >/dev/null || true
adb shell am start -W -n "$pkg/.MainActivity" || fail "start activity"
adb forward tcp:8484 tcp:8484

ok=
for _ in $(seq 1 60); do
  if curl -sf -m 2 http://127.0.0.1:8484/api/is-auth-active >/dev/null; then ok=1; break; fi
  sleep 1
done
[ -n "$ok" ] || fail "engine did not answer on port 8484"
echo "engine answers"

curl -sf -m 5 http://127.0.0.1:8484/ | grep -qi "<html" || fail "web UI not served"
echo "web UI served"

settings=$(curl -sf -m 5 http://127.0.0.1:8484/api/settings) || fail "/api/settings"
library=$(echo "$settings" | python3 -c 'import json,sys; print(json.load(sys.stdin)["tiddl_config"]["download"]["download_path"])')
echo "library folder: $library"
case "$library" in
  /storage/*/Music/Tidepool) ;;
  *) fail "unexpected library folder $library" ;;
esac

# The Tidal login starts with a request to auth.tidal.com: a link in the first
# message means DNS and TLS work on the device.
# Tried three times, in case the emulator's network is still settling.
for attempt in 1 2 3; do
  login=$(curl -sN -m 25 http://127.0.0.1:8484/api/run-token | head -n 3)
  echo "login stream ($attempt): $login"
  echo "$login" | grep -q "link.tidal.com\|https://" && break
  [ "$attempt" = 3 ] && fail "could not reach Tidal from the device"
  adb shell dumpsys connectivity 2>/dev/null | grep -m1 "Active default network" || true
  sleep 15
done

# The phone rules reach the engine as a hold (null, or why downloads wait,
# e.g. "Waiting for Wi-Fi" when the emulator's network counts as metered).
sleep 6
status=$(curl -sf -m 5 http://127.0.0.1:8484/api/queue/status) || fail "/api/queue/status"
echo "queue status: $status"
echo "$status" | grep -q '"hold"' || fail "queue status has no hold"
curl -sf -m 5 http://127.0.0.1:8484/api/tidepool/laptop >/dev/null || fail "/api/tidepool/laptop"
adb shell dumpsys notification --noredact 2>/dev/null | grep -A40 "pkg=io.github.joshuasayo.tidepool" | grep -E "android\.(title|text)=" | head -n 4 || true

# The app's own screen, once the page has rendered.
sleep 6
adb exec-out screencap -p > dist/android-screenshot.png || true
adb logcat -d -s Tidepool:V | tail -n 30
echo "PASS"
