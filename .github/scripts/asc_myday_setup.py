"""My Day by The Reading Room: get Apple's side ready for the planner app.

usage: asc_myday_setup.py

Registers the bundle id com.daviddaniels.myday (one id for iPhone, iPad and Mac, so it's one purchase everywhere),
then says whether the App Store Connect app record exists yet. Safe to run again: anything already there is left as it is.
The app record itself can't be made through Apple's API: David makes it in App Store Connect (My Apps › + › New App)
and picks this bundle id there.
"""
import os, sys
import time
import jwt, requests

API = "https://api.appstoreconnect.apple.com/v1"
BUNDLE = "com.daviddaniels.myday"
NAME = "My Day by The Reading Room"


def token():
    key = open(os.path.expanduser(f"~/private_keys/AuthKey_{os.environ['API_KEY_ID']}.p8")).read()
    now = int(time.time())
    return jwt.encode({"iss": os.environ["API_ISSUER"], "iat": now, "exp": now + 1100, "aud": "appstoreconnect-v1"},
                      key, algorithm="ES256", headers={"kid": os.environ["API_KEY_ID"], "typ": "JWT"})


def call(method, path, **kw):
    r = requests.request(method, API + path, headers={"Authorization": f"Bearer {token()}"}, timeout=120, **kw)
    if r.status_code >= 400:
        errs = r.json().get("errors", []) if r.content else []
        print(f"::error title={method} {path[:70]}::{r.status_code} " + "; ".join(e.get("detail") or e.get("title", "") for e in errs)[:1500])
        sys.exit(1)
    return r.json() if r.content else {}


def note(t, m):
    print(f"::notice title={t}::{m}")


found = call("GET", "/bundleIds", params={"filter[identifier]": BUNDLE}).get("data", [])
found = [b for b in found if b["attributes"]["identifier"] == BUNDLE]
if found:
    note("Bundle id", f"{BUNDLE} is already registered ({found[0]['attributes']['platform']}).")
else:
    made = call("POST", "/bundleIds", json={"data": {"type": "bundleIds", "attributes": {
        "identifier": BUNDLE, "name": "My Day", "platform": "UNIVERSAL"}}})
    note("Bundle id", f"Registered {BUNDLE} ({made['data']['attributes']['platform']}).")

apps = call("GET", "/apps", params={"filter[bundleId]": BUNDLE}).get("data", [])
if apps:
    note("App record", f"{apps[0]['attributes']['name']}: app id {apps[0]['id']}.")
else:
    note("App record", f"Not made yet. In App Store Connect: My Apps › + › New App. Platforms iOS and macOS, "
                       f"name '{NAME}', language English (U.S.), bundle id {BUNDLE}, SKU MYDAY1, full access.")
