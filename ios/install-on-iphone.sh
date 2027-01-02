#!/usr/bin/env bash
# Builds Anvil and installs it on the iPhone or iPad plugged into this Mac,
# signed with the Apple ID you added to Xcode. Run it from Terminal:
#
#   ios/install-on-iphone.sh
#
# ANVIL_TEAM=<team ID> picks the team when you have several, ANVIL_DEVICE=<UDID
# or name> the device when several are paired with this Mac; otherwise it takes
# the one on a cable. The first run builds llama.cpp, which takes a few
# minutes; later runs only what changed.
set -euo pipefail

cd "$(dirname "$0")/.."
say() { printf '\n==> %s\n' "$*"; }
stop() { printf '\nStopped: %s\n' "$*" >&2; exit 1; }

say "Checking this Mac"
[ "$(uname)" = Darwin ] || stop "This needs a Mac."
if ! xcodebuild -version >/dev/null 2>&1; then
    # Xcode may be there under another name, with the tools pointed elsewhere.
    xcode=$(ls -d /Applications/Xcode*.app "$HOME"/Applications/Xcode*.app 2>/dev/null | head -1 || true)
    [ -n "$xcode" ] && stop "Xcode is in $xcode, but the tools don't use it yet. Run:
  sudo xcode-select --switch \"$xcode\"
  (your Mac password; nothing shows as you type it), then run this again."
    stop "Xcode isn't installed: Apple's command line tools alone can't build for iPhone.
  Install it from the App Store (free, and large):
    open \"macappstore://apps.apple.com/app/xcode/id497799835\"
  Open it once, accept the license, and choose iOS if it asks which platforms. Then:
    sudo xcode-select --switch /Applications/Xcode.app
  and run this again."
fi
# All of it, then its first line: xcodebuild crashes when a pipe like
# `| head -1` closes before it's done writing.
version=$(xcodebuild -version 2>/dev/null || true)
echo "${version%%$'\n'*}"
xcodebuild -license check >/dev/null 2>&1 || stop "Accept Xcode's license first:
  sudo xcodebuild -license accept
  (your Mac password; nothing shows as you type it), then run this again."
xcodebuild -checkFirstLaunchStatus >/dev/null 2>&1 || stop "Xcode hasn't finished setting up. Open it once, or run:
  sudo xcodebuild -runFirstLaunch
  then run this again."
command -v rustup >/dev/null || stop "Install Rust from https://rustup.rs, then open a new Terminal window.
  (Homebrew's Rust can't build for iPhone: it has no rustup.)"
# CMake builds llama.cpp; XcodeGen makes the Xcode project. GitHub's Macs have
# CMake already, yours may not.
for tool in cmake xcodegen; do
    if ! command -v "$tool" >/dev/null; then
        command -v brew >/dev/null || stop "Install Homebrew (https://brew.sh), or $tool yourself."
        HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ENV_HINTS=1 brew install "$tool"
    fi
done

say "Finding your Apple team"
# The teams of the Apple IDs in Xcode > Settings > Apple Accounts.
teams() {
    {
        # What Xcode keeps about them, under whichever name this Xcode uses.
        { defaults read com.apple.dt.Xcode 2>/dev/null || true; } |
            sed -n 's/.*[Tt]eam[Ii][Dd]"* = "*\([A-Z0-9]\{10\}\)"*;.*/\1/p'
        # The team of each signing certificate Xcode made: its OU.
        { security find-certificate -a -c "Apple Development" -p 2>/dev/null || true; } |
            /usr/bin/python3 -c '
import re, subprocess, sys
for pem in re.findall(r"-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----", sys.stdin.read(), re.S):
    subject = subprocess.run(["openssl", "x509", "-noout", "-subject"], input=pem,
                             capture_output=True, text=True).stdout
    found = re.search(r"OU\s*=\s*([A-Z0-9]{10})\b", subject)
    if found:
        print(found.group(1))
'
    } | awk '!seen[$0]++'
}
team=${ANVIL_TEAM:-$(teams | sed -n 1p)}
[ -n "$team" ] || stop "No Apple team found. In Xcode > Settings > Apple Accounts (Accounts in older
  Xcode), add your Apple ID if it isn't there (a free one will do). Then select it, click
  Manage Certificates, click + and choose Apple Development, and run this again.
  Or set ANVIL_TEAM to your team ID."
others=$(teams | grep -vx "$team" | tr '\n' ' ' || true)
echo "Team $team${others:+ (also: $others- set ANVIL_TEAM to use another)}"
# Unique to your team: another team may have registered dev.anvil.Anvil.
bundle="dev.anvil.Anvil.$team"
echo "The app's bundle ID: $bundle"

say "Finding your iPhone or iPad"
devices=$(mktemp)
trap 'rm -f "$devices"' EXIT
xcrun devicectl list devices --json-output "$devices" >/dev/null 2>&1 ||
    stop "Xcode couldn't list devices. Open Xcode once so it can finish installing its parts."
# The one on a cable, when there is one: a Mac also lists the iPhones and iPads
# paired with it before, over Wi-Fi, which may be someone else's.
device=$(/usr/bin/python3 - "$devices" "${ANVIL_DEVICE:-}" <<'PY'
import json, sys
found = json.load(open(sys.argv[1])).get("result", {}).get("devices", [])
wanted = sys.argv[2]
mine = []
for d in found:
    hardware = d.get("hardwareProperties", {})
    props = d.get("deviceProperties", {})
    connection = d.get("connectionProperties", {})
    if hardware.get("platform") != "iOS" or hardware.get("reality") == "virtual":
        continue
    names = {hardware.get("udid"), props.get("name"), d.get("identifier")}
    if wanted and wanted not in names:
        continue
    mine.append({
        "fields": [
            hardware.get("udid") or "",
            props.get("name") or "",
            hardware.get("marketingName") or hardware.get("deviceType") or "",
            connection.get("pairingState") or "",
            props.get("developerModeStatus") or "",
        ],
        "cable": connection.get("transportType") == "wired",
        "how": {"wired": "cable", "localNetwork": "Wi-Fi"}.get(
            connection.get("transportType"), "not connected"),
    })
cabled = [d for d in mine if d["cable"]]
if wanted or len(mine) == 1:
    pick = mine[:1]
else:
    pick = cabled if len(cabled) == 1 else []
if pick:
    print("one|" + "|".join(pick[0]["fields"]))
elif mine:
    # Several, and no single one on a cable: the person says which.
    print("several")
    for d in cabled or mine:
        udid, name, model = d["fields"][:3]
        quoted = "".join("\\" + c if c in '\\"$`' else c for c in name)
        print(f'  {name} ({model}), {d["how"]}: ANVIL_DEVICE="{quoted}" ios/install-on-iphone.sh')
PY
)
[ -n "$device" ] || stop "No iPhone or iPad found. Plug it in with a cable, unlock it, and tap
  Trust if it asks. Then run this again."
if [ "${device%%$'\n'*}" = several ]; then
    stop "More than one iPhone or iPad is paired with this Mac. Plug in the one you want
  with a cable, or name it:
${device#*$'\n'}"
fi
device=${device#one|}
IFS='|' read -r udid name model pairing developer <<< "$device"
echo "$name ($model), $udid"
if [ -n "$pairing" ] && [ "$pairing" != paired ]; then
    stop "The $model isn't paired with this Mac yet: unlock it, tap Trust, and run this again."
fi
[ "$developer" != disabled ] || stop "Turn on Developer Mode on the $model: Settings > Privacy & Security
  > Developer Mode (at the bottom). It restarts; then run this again."

say "Building the Rust library for iPhone (a few minutes the first time)"
IOS_TARGETS=aarch64-apple-ios ios/build-rust.sh

say "Making the Xcode project"
(cd ios && xcodegen generate --quiet)

build() {
    xcodebuild build -project ios/Anvil.xcodeproj -scheme Anvil -configuration Release \
        -destination "platform=iOS,id=$udid" -derivedDataPath ios/build \
        -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
        DEVELOPMENT_TEAM="$team" PRODUCT_BUNDLE_IDENTIFIER="$bundle" "$@" \
        > ios/build/xcodebuild.log 2>&1
}
say "Building and signing the app"
mkdir -p ios/build
if ! build; then
    # A free Apple ID may not have the Increased Memory Limit capability.
    if grep -qi "memory limit\|increased-memory\|entitlement" ios/build/xcodebuild.log; then
        echo "Your team can't use the larger memory limit: building without it."
        echo "Anvil will then pick smaller models."
        build CODE_SIGN_ENTITLEMENTS= ||
            { tail -30 ios/build/xcodebuild.log; stop "The build failed: all of it is in ios/build/xcodebuild.log"; }
    elif grep -qi "is not installed\|downloadPlatform" ios/build/xcodebuild.log; then
        grep -i "is not installed" ios/build/xcodebuild.log | head -3 || true
        stop "Xcode needs its iOS platform (several GB). Run:
  xcodebuild -downloadPlatform iOS
  or choose it in Xcode > Settings > Components, then run this again."
    else
        grep -E "error:|warning: .*(sign|provision)" ios/build/xcodebuild.log | head -20 || true
        tail -15 ios/build/xcodebuild.log
        stop "The build failed: all of it is in ios/build/xcodebuild.log"
    fi
fi
app=ios/build/Build/Products/Release-iphoneos/Anvil.app
[ -d "$app" ] || stop "The build made no app: see ios/build/xcodebuild.log"

say "Installing it on $name"
if ! xcrun devicectl device install app --device "$udid" "$app" 2>&1 | tee ios/build/install.log; then
    if grep -q "maximum number of installed apps" ios/build/install.log; then
        stop "A free Apple ID can have only 3 apps of yours on a phone at once, and $name
  has 3 already: they're listed above. Delete one you no longer need from the phone,
  then run this again (the build is kept, so it's quick). A paid Apple Developer
  account has no such limit."
    fi
    stop "Installing failed: what Xcode said is above, and in ios/build/install.log."
fi

say "Opening it"
if ! xcrun devicectl device process launch --device "$udid" "$bundle"; then
    cat <<EOF

Anvil is on your $model, but iOS won't open it until you trust its developer
(you): Settings > General > VPN & Device Management > your Apple ID > Trust.
Then tap Anvil on the home screen.
EOF
fi
say "Done. With a free Apple ID it opens for 7 days: run this again to renew it."
