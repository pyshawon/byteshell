#!/bin/sh
# Builds "dist/Byteshell.app". Drag it to Applications to install it.
set -e
cd "$(dirname "$0")"
cargo build --release
app="dist/Byteshell.app"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/byteshell "$app/Contents/MacOS/"
cp assets/icon.icns "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Byteshell</string>
<key>CFBundleIdentifier</key><string>io.github.pyshawon.byteshell</string>
<key>CFBundleExecutable</key><string>byteshell</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>12.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSAppleEventsUsageDescription</key><string>A program in the terminal wants to control another app.</string>
<key>NSMicrophoneUsageDescription</key><string>A program in the terminal wants to use the microphone.</string>
<key>NSCameraUsageDescription</key><string>A program in the terminal wants to use the camera.</string>
<key>NSBluetoothAlwaysUsageDescription</key><string>A program in the terminal wants to use Bluetooth.</string>
<key>NSCalendarsUsageDescription</key><string>A program in the terminal wants to use your calendars.</string>
<key>NSCalendarsFullAccessUsageDescription</key><string>A program in the terminal wants to use your calendars.</string>
<key>NSContactsUsageDescription</key><string>A program in the terminal wants to use your contacts.</string>
<key>NSLocationUsageDescription</key><string>A program in the terminal wants to know where you are.</string>
<key>NSLocationWhenInUseUsageDescription</key><string>A program in the terminal wants to know where you are.</string>
<key>NSPhotoLibraryUsageDescription</key><string>A program in the terminal wants to use your photos.</string>
<key>NSRemindersUsageDescription</key><string>A program in the terminal wants to use your reminders.</string>
<key>NSRemindersFullAccessUsageDescription</key><string>A program in the terminal wants to use your reminders.</string>
</dict></plist>
PLIST
codesign --force --sign - "$app"
echo "Built $app"
