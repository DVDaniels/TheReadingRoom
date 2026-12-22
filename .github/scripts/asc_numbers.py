"""Print how The Reading Room is doing on the App Store: downloads, store page views, purchases, ratings.

Uses Apple's Analytics Reports API. The first run asks Apple to start making the reports (an ongoing
request plus a one-time snapshot of past data); Apple then takes a day or two to produce them.
If the ASC_VENDOR_NUMBER secret is set, it also reads the daily Sales and Trends summary.
"""
import csv, gzip, io, os, sys, time, datetime as dt
from collections import defaultdict
import jwt, requests

API = "https://api.appstoreconnect.apple.com/v1"
APP = "6828213191"
DAYS = int(os.environ.get("DAYS", "21"))

def token():
    key = open(os.path.expanduser(f"~/private_keys/AuthKey_{os.environ['API_KEY_ID']}.p8")).read()
    now = int(time.time())
    return jwt.encode({"iss": os.environ["API_ISSUER"], "iat": now, "exp": now + 1100, "aud": "appstoreconnect-v1"},
                      key, algorithm="ES256", headers={"kid": os.environ["API_KEY_ID"], "typ": "JWT"})

def call(method, path, **kw):
    url = path if path.startswith("http") else API + path
    r = requests.request(method, url, headers={"Authorization": f"Bearer {token()}"}, timeout=120, **kw)
    if r.status_code >= 400:
        print(f"!! {method} {path} -> {r.status_code} {r.text[:400]}")
        return None
    return r

def get_all(path, **params):
    out, url = [], path
    while url:
        r = call("GET", url, params=params if url == path else None)
        if not r:
            break
        j = r.json()
        out += j.get("data", [])
        url = (j.get("links") or {}).get("next")
    return out

since = (dt.date.today() - dt.timedelta(days=DAYS)).isoformat()

# ---------- ratings
print("=== RATINGS")
for country in ("us", "gb", "ca", "au"):
    for ent in ("software", "macSoftware"):
        try:
            r = requests.get("https://itunes.apple.com/lookup", params={"id": APP, "country": country, "entity": ent}, timeout=30).json()
            for x in r.get("results", []):
                print(f"lookup {country} {ent}: kind={x.get('kind')} avg={x.get('averageUserRating')} count={x.get('userRatingCount')} version={x.get('version')}")
        except Exception as e:
            print("lookup error", e)
revs = get_all(f"/apps/{APP}/customerReviews", sort="-createdDate", limit=200)
print(f"customer reviews (written): {len(revs)}")
for v in revs[:15]:
    a = v["attributes"]
    print(f"  {a.get('createdDate','')[:10]} {a.get('rating')}* {a.get('territory')} {a.get('title')!r}")

# ---------- analytics reports
print("=== ANALYTICS")
reqs = get_all(f"/apps/{APP}/analyticsReportRequests")
for q in reqs:
    print("request", q["id"], q["attributes"])
have = {q["attributes"].get("accessType") for q in reqs if not q["attributes"].get("stoppedDueToInactivity")}
for kind in ("ONGOING", "ONE_TIME_SNAPSHOT"):
    if kind not in have:
        r = call("POST", "/analyticsReportRequests", json={"data": {"type": "analyticsReportRequests",
                 "attributes": {"accessType": kind}, "relationships": {"app": {"data": {"type": "apps", "id": APP}}}}})
        print(f"created {kind} request:", r.json()["data"]["id"] if r else "failed")
        if r:
            reqs.append(r.json()["data"])

WANT = ("App Downloads Standard", "App Store Discovery and Engagement Standard", "App Store Purchases Standard",
        "App Sessions Standard", "App Store Installation and Deletion Standard",
        "App Downloads Detailed", "App Store Discovery and Engagement Detailed")
rows = defaultdict(list)  # report name -> list of dict rows
seen_inst = set()
seen_rows = set()
for q in reqs:
    reps = get_all(f"/analyticsReportRequests/{q['id']}/reports")
    names = sorted(r["attributes"]["name"] for r in reps)
    print(f"request {q['id']} ({q['attributes'].get('accessType')}): {len(reps)} reports")
    for rep in reps:
        name = rep["attributes"]["name"]
        if name not in WANT:
            continue
        insts = get_all(f"/analyticsReports/{rep['id']}/instances", **{"filter[granularity]": "DAILY", "limit": 200})
        print(f"  {name}: {len(insts)} daily instances")
        for inst in insts:
            day = inst["attributes"].get("processingDate", "")
            if day < since:
                continue
            for seg in get_all(f"/analyticsReportInstances/{inst['id']}/segments"):
                if seg["id"] in seen_inst:
                    continue
                seen_inst.add(seg["id"])
                raw = requests.get(seg["attributes"]["url"], timeout=120).content
                try:
                    raw = gzip.decompress(raw)
                except OSError:
                    pass
                for row in csv.DictReader(io.StringIO(raw.decode("utf-8", "replace")), delimiter="\t"):
                    key = (name,) + tuple(row.values())
                    if key in seen_rows:  # the snapshot and ongoing requests overlap by a day or two
                        continue
                    seen_rows.add(key)
                    rows[name].append(row)

def num(x):
    try:
        return float(x or 0)
    except ValueError:
        return 0.0

def device(r):
    d = r.get("Device", "")
    return "Mac" if d.lower().startswith(("mac", "desktop")) else ("iPhone/iPad" if d else "?")

for name, rs in rows.items():
    print(f"--- {name}: {len(rs)} rows; columns: {list(rs[0].keys()) if rs else []}")
    kind_col = next((c for c in ("Download Type", "Event", "Purchase Type", "Content Name") if rs and c in rs[0]), None)
    agg = defaultdict(float)
    extra = defaultdict(float)
    for r in rs:
        k = (r.get("Date", ""), r.get(kind_col, "") if kind_col else "", device(r))
        agg[k] += num(r.get("Counts") or r.get("Sessions") or r.get("Purchases"))
        for c in ("Unique Counts", "Proceeds in USD", "Sales in USD", "Unique Devices"):
            if c in r:
                extra[k + (c,)] += num(r[c])
    for k in sorted(agg):
        ex = " ".join(f"{c[-1]}={v:g}" for c, v in extra.items() if c[:3] == k)
        print(f"  {k[0]} | {k[1]} | {k[2]} | {agg[k]:g} {ex}")

# ---------- where store visitors come from
# Impressions, page views and downloads split by source (App Store search, browse, web or app
# referrer) and, where Apple gives it, the referring site or app. Weekly totals, newest week last.
def week(d):
    try:
        x = dt.date.fromisoformat(d[:10])
    except ValueError:
        return "?"
    return (x - dt.timedelta(days=(x.weekday() - 3) % 7)).isoformat()  # weeks start Thursday, like Apple's

for name in ("App Store Discovery and Engagement Standard", "App Store Discovery and Engagement Detailed",
             "App Downloads Standard", "App Downloads Detailed"):
    rs = rows.get(name) or []
    if not rs:
        continue
    print(f"=== SOURCES: {name}")
    ev = next((c for c in ("Event", "Download Type") if c in rs[0]), None)
    extra_cols = [c for c in ("Source Info", "Page Type", "Search Term", "Campaign", "Page Title") if c in rs[0]]
    agg = defaultdict(float)
    for r in rs:
        k = (week(r.get("Date", "")), r.get(ev, "") if ev else "", r.get("Source Type", "?")) + tuple(r.get(c, "") for c in extra_cols)
        agg[k] += num(r.get("Counts"))
    print("  week from | " + (ev or "-") + " | Source Type | " + " | ".join(extra_cols) + " | count")
    for k in sorted(agg):
        if agg[k]:
            print("  " + " | ".join(k) + f" | {agg[k]:g}")

# ---------- sales and trends (needs vendor number)
vendor = os.environ.get("VENDOR", "").strip()
print("=== SALES", "vendor set" if vendor else "no vendor number secret")
if vendor:
    for i in range(1, DAYS + 1):
        day = (dt.date.today() - dt.timedelta(days=i)).isoformat()
        r = call("GET", "/salesReports", params={"filter[frequency]": "DAILY", "filter[reportType]": "SALES",
                 "filter[reportSubType]": "SUMMARY", "filter[vendorNumber]": vendor, "filter[reportDate]": day, "filter[version]": "1_1"})
        if not r:
            continue
        for row in csv.DictReader(io.StringIO(gzip.decompress(r.content).decode()), delimiter="\t"):
            if row.get("Apple Identifier") == APP or row.get("Parent Identifier"):
                print(f"  {day} | type={row.get('Product Type Identifier')} | units={row.get('Units')} | proceeds={row.get('Developer Proceeds')} {row.get('Currency of Proceeds')} | {row.get('Device')} | {row.get('Country Code')} | {row.get('Title')}")

# ---------- devices per app version (updates + first installs), and installs vs deletions
print("=== VERSIONS (App Downloads Standard): download type | version | device | count")
v = defaultdict(float)
for r in rows.get("App Downloads Standard", []):
    v[(r.get("Download Type", ""), r.get("App Version", ""), device(r))] += num(r.get("Counts"))
for k in sorted(v, key=lambda k: (k[1], k[0], k[2])):
    print(f"  {k[0]} | {k[1]} | {k[2]} | {v[k]:g}")
print("=== INSTALL/DELETE events: event | device | month | count | unique devices")
e = defaultdict(lambda: [0.0, 0.0])
for r in rows.get("App Store Installation and Deletion Standard", []):
    k = (r.get("Event", ""), device(r), r.get("Date", "")[:7])
    e[k][0] += num(r.get("Counts")); e[k][1] += num(r.get("Unique Devices"))
for k in sorted(e):
    print(f"  {k[0]} | {k[1]} | {k[2]} | {e[k][0]:g} | {e[k][1]:g}")
