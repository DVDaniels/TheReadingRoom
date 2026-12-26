"""Print the crash reports testers sent through TestFlight (read-only).

The run log can be seen by others, so nothing that identifies a tester is printed: only an allow-list
of fields, and home-folder names, emails and device ids are blanked in the crash log itself.
Crashes from App Store copies aren't in this API; Apple only shows those in Xcode's Organizer.
"""
import os, re, time
import jwt, requests

API = "https://api.appstoreconnect.apple.com/v1"
APPS = {"The Reading Room": "6828213191"}
SAFE = ("createdDate", "deviceModel", "osVersion", "appPlatform", "devicePlatform", "deviceFamily", "architecture",
        "appUptimeInMilliseconds", "connectionType", "batteryPercentage", "diskBytesAvailable", "buildBundleId")

def get(path, **params):
    key = open(os.path.expanduser(f"~/private_keys/AuthKey_{os.environ['API_KEY_ID']}.p8")).read()
    now = int(time.time())
    tok = jwt.encode({"iss": os.environ["API_ISSUER"], "iat": now, "exp": now + 1100, "aud": "appstoreconnect-v1"},
                     key, algorithm="ES256", headers={"kid": os.environ["API_KEY_ID"], "typ": "JWT"})
    r = requests.get(API + path, headers={"Authorization": f"Bearer {tok}"}, params=params, timeout=60)
    if r.status_code >= 400:
        print(f"!! GET {path} -> {r.status_code} {r.text[:400]}")
        return {}
    return r.json()

def clean(text):
    text = re.sub(r"/Users/[^/\s]+", "/Users/…", text)
    text = re.sub(r"[\w.+-]+@[\w-]+\.[\w.-]+", "[email]", text)
    return "\n".join(l for l in text.splitlines()
                     if not re.match(r'\s*"?(CrashReporter Key|crashReporterKey|Beta Identifier|Anonymous UUID|deviceIdentifierForVendor|User ID|userID|sleepWakeUUID|Sleep/Wake UUID)', l))

for name, app in APPS.items():
    j = get(f"/apps/{app}/betaFeedbackCrashSubmissions", sort="-createdDate", limit=20, include="build")
    builds = {i["id"]: i["attributes"].get("version") for i in j.get("included", []) if i["type"] == "builds"}
    print(f"=== {name}: {len(j.get('data', []))} crash report(s)")
    for c in j.get("data", []):
        a = c["attributes"]
        b = ((c.get("relationships", {}).get("build") or {}).get("data") or {}).get("id")
        print(f"\n--- crash {c['id']} build {builds.get(b, '?')}")
        for k in SAFE:
            if a.get(k) is not None:
                print(f"  {k}: {a[k]}")
        print(f"  comment left: {'yes' if a.get('comment') else 'no'}")
        log = get(f"/betaFeedbackCrashSubmissions/{c['id']}/crashLog").get("data", {}).get("attributes", {}).get("logText")
        print(clean(log) if log else "  (no crash log)")
