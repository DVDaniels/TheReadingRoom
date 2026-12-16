"""My Day by The Reading Room: sign the Xcode project Tauri made, by hand, with the profile ios_signing.py
installed (MYDAY=1), and write the export options. The planner app has no Share extension or widgets yet."""
import os, subprocess, sys
import yaml

APPLE = os.path.join(os.getcwd(), "src-tauri/gen/apple")
TEAM = os.environ["APPLE_DEVELOPMENT_TEAM"].strip()
BUNDLE = "com.daviddaniels.myday"
PROFILE = os.environ["RR_PROFILE_MAIN"]

spec_path = os.path.join(APPLE, "project.yml")
spec = yaml.safe_load(open(spec_path))
name = next(k for k in spec["targets"] if k.endswith("_iOS"))
spec["targets"][name].setdefault("settings", {}).setdefault("base", {}).update({
    "CODE_SIGN_STYLE": "Manual", "CODE_SIGN_IDENTITY": "Apple Distribution", "CODE_SIGN_IDENTITY[sdk=iphoneos*]": "Apple Distribution",
    "PROVISIONING_PROFILE_SPECIFIER": PROFILE, "PROVISIONING_PROFILE_SPECIFIER[sdk=iphoneos*]": PROFILE, "DEVELOPMENT_TEAM": TEAM})
yaml.safe_dump(spec, open(spec_path, "w"), sort_keys=False, width=100000)
out = subprocess.run(["xcodegen", "generate", "--spec", spec_path, "--project", APPLE], capture_output=True, text=True)
if out.returncode != 0:
    print(f"::error title=xcodegen::{(out.stdout + out.stderr)[-3000:]}".replace("\n", " "))
    sys.exit(1)
print(f"::notice title=Signing::{name} signed by hand for {BUNDLE} (team {TEAM})")
open(os.path.join(os.environ.get("RUNNER_TEMP", "/tmp"), "RRExportOptions.plist"), "w").write(f"""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>method</key><string>app-store-connect</string>
<key>signingStyle</key><string>manual</string>
<key>teamID</key><string>{TEAM}</string>
<key>signingCertificate</key><string>Apple Distribution</string>
<key>provisioningProfiles</key><dict><key>{BUNDLE}</key><string>{PROFILE}</string></dict>
</dict></plist>
""")
