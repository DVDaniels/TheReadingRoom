"""My Day by The Reading Room: the App Store side of the first release.

usage: asc_myday_store.py check     — what's there: purchases, price, category, age rating, versions
       asc_myday_store.py products  — makes the two in-app purchases (safe to run again):
                                      "14-day Trial" (com.daviddaniels.myday.trial, free) and
                                      "Unlock My Day" (com.daviddaniels.myday.unlock, $9.99),
                                      each with its English name, description, price, every territory,
                                      review note and review screenshot (appstore/myday/iap-review.png)
       asc_myday_store.py listing   — app price free, Productivity, age rating (nothing objectionable),
                                      content rights, available everywhere
The App Privacy answers (Data Not Collected) can't be set through Apple's API.
"""
import hashlib, os, sys
sys.path.insert(0, os.path.dirname(__file__))
os.environ["MYDAY"] = "1"
from asc_release import call, note, AID  # noqa: E402  (AID is My Day's app id with MYDAY=1)
import requests  # noqa: E402

V2 = "https://api.appstoreconnect.apple.com/v2"
PRICE = os.environ.get("UNLOCK_PRICE", "9.99")
PRODUCTS = [
    dict(pid="com.daviddaniels.myday.trial", name="14-day Trial", price="0.0",
         desc="Try everything in My Day free for 14 days.",
         review="Free non-consumable that starts a 14-day trial of the whole app (guideline 3.1.1). Shown on the first-launch sheet as 'Start your free 14 days'."),
    dict(pid="com.daviddaniels.myday.unlock", name="Unlock My Day", price=PRICE,
         desc="Unlock My Day for good. One purchase, no subscription.",
         review="Non-consumable that unlocks the app for good. Shown on the first-launch sheet ('Or unlock now') and when the trial ends; also Settings > My Day trial and unlock."),
]


def v2(method, path, **kw):
    import asc_release
    old, asc_release.API = asc_release.API, V2
    try:
        return call(method, path, **kw)
    finally:
        asc_release.API = old


def soft(fn, title, *a, **kw):
    try:
        return fn(*a, **kw)
    except SystemExit:
        print(f"::warning title={title}::Didn't go through; see the error above")
        return None


def iaps():
    return {x["attributes"]["productId"]: x for x in call("GET", f"/apps/{AID}/inAppPurchasesV2", params={"limit": 50})["data"]}


def territories():
    return [t["id"] for t in call("GET", "/territories", params={"limit": 200})["data"]]


def upload(kind, rel, iid, f):
    data = open(f, "rb").read()
    r = call("POST", f"/{kind}", json={"data": {"type": kind, "attributes": {"fileName": os.path.basename(f), "fileSize": len(data)},
             "relationships": {rel: {"data": {"type": "inAppPurchases", "id": iid}}}}})["data"]
    for op in r["attributes"]["uploadOperations"]:
        requests.request(op["method"], op["url"], data=data[op["offset"]:op["offset"] + op["length"]], timeout=120,
                         headers={h["name"]: h["value"] for h in op.get("requestHeaders", [])}).raise_for_status()
    call("PATCH", f"/{kind}/{r['id']}", json={"data": {"type": kind, "id": r["id"],
         "attributes": {"uploaded": True, "sourceFileChecksum": hashlib.md5(data).hexdigest()}}})


def products():
    have, terr = iaps(), None
    for p in PRODUCTS:
        x = have.get(p["pid"])
        if not x:
            x = v2("POST", "/inAppPurchases", json={"data": {"type": "inAppPurchases", "attributes": {
                "name": p["name"], "productId": p["pid"], "inAppPurchaseType": "NON_CONSUMABLE", "reviewNote": p["review"], "familySharable": False},
                "relationships": {"app": {"data": {"type": "apps", "id": AID}}}}})["data"]
            note(p["name"], f"made ({x['id']})")
        else:
            v2("PATCH", f"/inAppPurchases/{x['id']}", json={"data": {"type": "inAppPurchases", "id": x["id"], "attributes": {"reviewNote": p["review"]}}})
        iid = x["id"]
        locs = v2("GET", f"/inAppPurchases/{iid}/inAppPurchaseLocalizations")["data"]
        if not any(l["attributes"].get("locale") == "en-US" for l in locs):
            soft(call, "Localization", "POST", "/inAppPurchaseLocalizations", json={"data": {"type": "inAppPurchaseLocalizations",
                 "attributes": {"locale": "en-US", "name": p["name"], "description": p["desc"]},
                 "relationships": {"inAppPurchaseV2": {"data": {"type": "inAppPurchases", "id": iid}}}}})
            note(p["name"], "English name and description")
        # price, set in US dollars; Apple works out the other countries
        sched = soft(v2, "Price lookup", "GET", f"/inAppPurchases/{iid}/iapPriceSchedule")
        if not (sched or {}).get("data"):
            pts = v2("GET", f"/inAppPurchases/{iid}/pricePoints", params={"filter[territory]": "USA", "limit": 8000})["data"]
            pt = next((q for q in pts if float(q["attributes"]["customerPrice"]) == float(p["price"])), None)
            if not pt:
                print(f"::error title={p['name']}::No ${p['price']} price point. Have: " + ", ".join(q["attributes"]["customerPrice"] for q in pts[:12]))
            else:
                soft(call, "Price", "POST", "/inAppPurchasePriceSchedules", json={"data": {"type": "inAppPurchasePriceSchedules",
                     "relationships": {"inAppPurchase": {"data": {"type": "inAppPurchases", "id": iid}},
                                       "baseTerritory": {"data": {"type": "territories", "id": "USA"}},
                                       "manualPrices": {"data": [{"type": "inAppPurchasePrices", "id": "${p0}"}]}}},
                     "included": [{"type": "inAppPurchasePrices", "id": "${p0}", "attributes": {"startDate": None},
                                   "relationships": {"inAppPurchasePricePoint": {"data": {"type": "inAppPurchasePricePoints", "id": pt["id"]}}}}]})
                note(p["name"], f"price ${p['price']}")
        av = soft(v2, "Availability lookup", "GET", f"/inAppPurchases/{iid}/inAppPurchaseAvailability")
        if not (av or {}).get("data"):
            terr = terr or territories()
            soft(call, "Availability", "POST", "/inAppPurchaseAvailabilities", json={"data": {"type": "inAppPurchaseAvailabilities",
                 "attributes": {"availableInNewTerritories": True},
                 "relationships": {"inAppPurchase": {"data": {"type": "inAppPurchases", "id": iid}},
                                   "availableTerritories": {"data": [{"type": "territories", "id": t} for t in terr]}}}})
            note(p["name"], f"available in {len(terr)} territories")
        shot = soft(v2, "Screenshot lookup", "GET", f"/inAppPurchases/{iid}/appStoreReviewScreenshot")
        sd = (shot or {}).get("data")
        if sd and ((sd.get("attributes") or {}).get("assetDeliveryState") or {}).get("state") == "FAILED":
            # Apple turned it down (wrong size, for one): take it off so the fixed one goes up
            soft(call, "Old review screenshot", "DELETE", f"/inAppPurchaseAppStoreReviewScreenshots/{sd['id']}")
            note(p["name"], "old review screenshot removed (Apple turned it down)")
            shot = None
        if not (shot or {}).get("data") and os.path.exists("appstore/myday/iap-review.png"):
            soft(upload, "Review screenshot", "inAppPurchaseAppStoreReviewScreenshots", "inAppPurchaseV2", iid, "appstore/myday/iap-review.png")
            note(p["name"], "review screenshot uploaded")
    check()


# the yes/no questions; every other answer is a frequency (NONE, INFREQUENT…)
BOOLS = {"advertising", "ageAssurance", "gambling", "healthOrWellnessTopics", "lootBox", "messagingAndChat", "parentalControls",
         "unrestrictedWebAccess", "userGeneratedContent", "datingAndRelationships", "sharedLocation", "socialMedia",
         "socialMediaAgeRestricted"}


def listing():
    # free to download
    pts = call("GET", f"/apps/{AID}/appPricePoints", params={"filter[territory]": "USA", "limit": 200})["data"]
    free = next((q for q in pts if float(q["attributes"]["customerPrice"]) == 0), None)
    if free:
        soft(call, "App price", "POST", "/appPriceSchedules", json={"data": {"type": "appPriceSchedules",
             "relationships": {"app": {"data": {"type": "apps", "id": AID}}, "baseTerritory": {"data": {"type": "territories", "id": "USA"}},
                               "manualPrices": {"data": [{"type": "appPrices", "id": "${p0}"}]}}},
             "included": [{"type": "appPrices", "id": "${p0}", "attributes": {"startDate": None},
                           "relationships": {"appPricePoint": {"data": {"type": "appPricePoints", "id": free["id"]}}}}]})
        note("Price", "Free download")
    # every territory
    terr = territories()
    soft(v2, "Availability", "POST", "/appAvailabilities", json={"data": {"type": "appAvailabilities",
         "attributes": {"availableInNewTerritories": True},
         "relationships": {"app": {"data": {"type": "apps", "id": AID}},
                           "territoryAvailabilities": {"data": [{"type": "territoryAvailabilities", "id": f"${{t{i}}}"} for i in range(len(terr))]}}},
         "included": [{"type": "territoryAvailabilities", "id": f"${{t{i}}}", "attributes": {"available": True},
                       "relationships": {"territory": {"data": {"type": "territories", "id": t}}}} for i, t in enumerate(terr)]})
    note("Availability", f"{len(terr)} territories")
    soft(call, "Content rights", "PATCH", f"/apps/{AID}", json={"data": {"type": "apps", "id": AID,
         "attributes": {"contentRightsDeclaration": "DOES_NOT_USE_THIRD_PARTY_CONTENT"}}})
    for info in call("GET", f"/apps/{AID}/appInfos")["data"]:
        if info["attributes"].get("appStoreState") in ("READY_FOR_SALE", "READY_FOR_DISTRIBUTION"):
            continue
        soft(call, "Category", "PATCH", f"/appInfos/{info['id']}", json={"data": {"type": "appInfos", "id": info["id"],
             "relationships": {"primaryCategory": {"data": {"type": "appCategories", "id": "PRODUCTIVITY"}}}}})
        note("Category", "Productivity")
        ar = call("GET", f"/appInfos/{info['id']}/ageRatingDeclaration").get("data")
        if ar:
            a = {}
            for k, v in ar["attributes"].items():  # nothing objectionable: every frequency NONE, every yes/no false
                if k in ("ageRatingOverride", "ageRatingOverrideV2", "koreaAgeRatingOverride", "kidsAgeBand", "developerAgeRatingInfoUrl") or "grac" in k.lower() or "korea" in k.lower():
                    continue
                if isinstance(v, bool) or k in BOOLS or k.startswith("is"):
                    a[k] = False
                else:
                    a[k] = "NONE"
            soft(call, "Age rating", "PATCH", f"/ageRatingDeclarations/{ar['id']}", json={"data": {"type": "ageRatingDeclarations", "id": ar["id"], "attributes": a}})
            note("Age rating", f"{len(a)} answers: none of the objectionable content")
    check()


def check():
    for pid, x in iaps().items():
        a = x["attributes"]
        note(f"Purchase {a.get('name')}", f"{pid}: {a.get('state')}")
    for info in call("GET", f"/apps/{AID}/appInfos", params={"include": "primaryCategory"})["data"]:
        note("App info", f"{info['attributes'].get('appStoreState')} / {info['attributes'].get('state')}; category "
             + str(((info.get("relationships") or {}).get("primaryCategory") or {}).get("data")))
    for plat in ("IOS", "MAC_OS"):
        for v in call("GET", f"/apps/{AID}/appStoreVersions", params={"filter[platform]": plat})["data"]:
            note(f"Version {plat}", f"{v['attributes']['versionString']} {v['attributes'].get('appStoreState')}")
    for plat in ("IOS", "MAC_OS"):
        bs = call("GET", "/builds", params={"filter[app]": AID, "filter[preReleaseVersion.platform]": plat, "sort": "-uploadedDate", "limit": 3})["data"]
        note(f"Builds {plat}", ", ".join(f"{b['attributes']['version']} {b['attributes'].get('processingState')}" for b in bs) or "none")


{"check": check, "products": products, "listing": listing}[sys.argv[1]]()
