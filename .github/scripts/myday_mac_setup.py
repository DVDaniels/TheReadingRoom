"""My Day by The Reading Room on the Mac: the signing profile, entitlements and Info.plist.

Run after tools/myday-config.py, in the build job only (the files it changes are never committed):
- gets a Mac App Store profile for com.daviddaniels.myday (made with the certificate APP_IDENTITY names) and
  puts it at src-tauri/embedded.provisionprofile;
- points Entitlements.appstore.plist at My Day's bundle id and keychain;
- writes My Day's Info.plist (Productivity, Calendar and Reminders wording for the planner, no feed links).
"""
import base64, os, sys
sys.path.insert(0, os.path.dirname(__file__))
os.environ.setdefault("BUILD_NO", "0")
import mac_extensions as mx

ROOT = os.getcwd()
BUNDLE = "com.daviddaniels.myday"
TEAM = os.environ["TEAM_ID"].strip()

cert_id = mx.signing_cert_id()
bundle = [b for b in mx.api("GET", "/bundleIds", params={"filter[identifier]": BUNDLE, "limit": 20})["data"]
          if b["attributes"]["identifier"] == BUNDLE]
if not bundle:
    mx.fail("Bundle ID", f"{BUNDLE} isn't registered.")
p = mx.profile_for(bundle[0], cert_id, "My Day Mac App Store")
open(os.path.join(ROOT, "src-tauri/embedded.provisionprofile"), "wb").write(base64.b64decode(p["attributes"]["profileContent"]))

ent_p = os.path.join(ROOT, "src-tauri/Entitlements.appstore.plist")
ent = open(ent_p).read().replace("com.daviddaniels.readingroom.shared", BUNDLE).replace("com.daviddaniels.readingroom", BUNDLE)
# the two keychain lines are now the same; keep one
ent = ent.replace(f"    <string>TEAM_ID.{BUNDLE}</string>\n    <string>TEAM_ID.{BUNDLE}</string>", f"    <string>TEAM_ID.{BUNDLE}</string>")
open(ent_p, "w").write(ent.replace("TEAM_ID", TEAM))

open(os.path.join(ROOT, "src-tauri/Info.plist"), "w").write("""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>ITSAppUsesNonExemptEncryption</key>
  <false/>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.productivity</string>
  <key>NSCalendarsUsageDescription</key>
  <string>My Day shows your events on your daily page and schedule, read from Calendar on this Mac. Nothing is sent anywhere.</string>
  <key>NSCalendarsFullAccessUsageDescription</key>
  <string>My Day shows your events on your daily page and schedule, read from Calendar on this Mac. Nothing is sent anywhere.</string>
  <key>NSRemindersUsageDescription</key>
  <string>My Day shows your reminders as tasks and lets you tick them off, add and move them. Nothing is sent anywhere.</string>
  <key>NSRemindersFullAccessUsageDescription</key>
  <string>My Day shows your reminders as tasks and lets you tick them off, add and move them. Nothing is sent anywhere.</string>
  <key>NSMicrophoneUsageDescription</key>
  <string>Record a voice note. It stays on your devices.</string>
  <key>NSSpeechRecognitionUsageDescription</key>
  <string>Turn a voice note into text, on this Mac. Nothing is sent anywhere.</string>
  <key>NSHumanReadableCopyright</key>
  <string>© 2026 David Daniels</string>
</dict>
</plist>
""")
mx.note("My Day Mac", f"Profile {p['attributes']['name']}, entitlements and Info.plist for {BUNDLE}")
