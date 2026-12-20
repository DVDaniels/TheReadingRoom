"""My Day by The Reading Room: free unlock codes (offer codes for the $9.99 unlock purchase).

usage: asc_myday_codes.py [count]   — makes (once) a free offer "Staff and family" on com.daviddaniels.myday.unlock,
                                      for everyone, in every territory, then a batch of one-time codes
                                      (Apple's smallest batch is 500) that run out in about 6 months.
                                      It says how many codes are ready but never prints them (public repo).
Each code works once. Redeem: App Store app › your picture › Redeem Gift Card or Code, or
https://apps.apple.com/redeem?ctx=offercodes&id=6843383796&code=CODE. Apple says codes can take an hour (sometimes
a day or more) to start working.
"""
import datetime, os, sys
sys.path.insert(0, os.path.dirname(__file__))
os.environ["MYDAY"] = "1"
from asc_release import call, note, token, API, AID  # noqa: E402
import requests  # noqa: E402

V2 = "https://api.appstoreconnect.apple.com/v2"
UNLOCK = "com.daviddaniels.myday.unlock"
NAME = "Staff and family"
COUNT = max(500, int(sys.argv[1]) if len(sys.argv) > 1 and sys.argv[1].isdigit() else 500)


def get(url, **kw):
    r = requests.get(url, headers={"Authorization": f"Bearer {token()}"}, timeout=120, **kw)
    if r.status_code >= 400:
        sys.exit(f"::error::{url} {r.status_code} {r.text[:800]}")
    return r


iap = next(x for x in call("GET", f"/apps/{AID}/inAppPurchasesV2", params={"limit": 50})["data"]
           if x["attributes"]["productId"] == UNLOCK)
iid = iap["id"]
print("unlock purchase", iid, iap["attributes"].get("state"))

offers = get(f"{V2}/inAppPurchases/{iid}/offerCodes", params={"limit": 50}).json()["data"]
for o in offers:
    print("offer", o["id"], o["attributes"])
offer = next((o for o in offers if o["attributes"].get("name") == NAME), None)
if not offer:
    terr = [t["id"] for t in call("GET", "/territories", params={"limit": 200})["data"]]
    inc = [{"type": "inAppPurchaseOfferPrices", "id": "${" + t + "}", "relationships": {"territory": {"data": {"type": "territories", "id": t}}}}
           for t in terr]
    offer = call("POST", "/inAppPurchaseOfferCodes", json={
        "data": {"type": "inAppPurchaseOfferCodes",
                 "attributes": {"name": NAME, "customerEligibilities": ["NON_SPENDER", "ACTIVE_SPENDER", "CHURNED_SPENDER"]},
                 "relationships": {"inAppPurchase": {"data": {"type": "inAppPurchases", "id": iid}},
                                   "prices": {"data": [{"type": "inAppPurchaseOfferPrices", "id": i["id"]} for i in inc]}}},
        "included": inc})["data"]
    note("Offer", f"made '{NAME}' ({offer['id']}), free in {len(terr)} territories")
oid = offer["id"]

batches = get(f"{API}/inAppPurchaseOfferCodes/{oid}/oneTimeUseCodes", params={"limit": 50}).json()["data"]
batches = [b for b in batches if (b["attributes"].get("environment") or "PRODUCTION") == "PRODUCTION"]
if not batches:
    exp = (datetime.date.today() + datetime.timedelta(days=180)).isoformat()
    b = call("POST", "/inAppPurchaseOfferCodeOneTimeUseCodes", json={"data": {
        "type": "inAppPurchaseOfferCodeOneTimeUseCodes",
        "attributes": {"numberOfCodes": COUNT, "expirationDate": exp},
        "relationships": {"offerCode": {"data": {"type": "inAppPurchaseOfferCodes", "id": oid}}}}})["data"]
    note("Codes", f"asked for {COUNT} codes, good until {exp}")
    batches = [b]
for b in batches:
    print("batch", b["id"], b["attributes"])
    r = get(f"{API}/inAppPurchaseOfferCodeOneTimeUseCodes/{b['id']}/values")
    # The repo is public, so its Actions logs are too: never print the codes. Download the .csv in
    # App Store Connect › My Day › In-App Purchases › Unlock My Day › Offer Codes instead.
    n = len([l for l in r.text.splitlines() if l.strip()])
    print(f"batch {b['id']}: {n} codes ready" if n else f"batch {b['id']}: Apple is still making the codes")
