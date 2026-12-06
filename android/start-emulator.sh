#!/bin/sh
set -eu
umask 077

if [ "$#" -ne 2 ]; then
    echo 'Usage: start-emulator.sh ANDROID_SDK_DIRECTORY TEST_STATE_DIRECTORY' >&2
    exit 2
fi

sdk=$(CDPATH='' cd -P -- "$1" && pwd)
mkdir -p -- "$2"
state=$(CDPATH='' cd -P -- "$2" && pwd)
image=system-images/android-29/google_apis/x86_64
emulator=$sdk/emulator/emulator
adb=$sdk/platform-tools/adb

if [ ! -x "$emulator" ] || [ ! -x "$adb" ] || [ ! -f "$sdk/$image/system.img" ]; then
    echo 'Install emulator, platform-tools and system-images;android-29;google_apis;x86_64 in the selected SDK.' >&2
    exit 1
fi

export ANDROID_HOME="$sdk"
export ANDROID_SDK_ROOT="$sdk"
export ANDROID_USER_HOME="$state/user"
export ANDROID_EMULATOR_HOME="$state/user"
export ANDROID_AVD_HOME="$state/avd"
export ANDROID_ADB_SERVER_PORT="${ANDROID_ADB_SERVER_PORT:-5038}"
unset ADB_SERVER_SOCKET ANDROID_ADB_SERVER_ADDRESS
export ADB_MDNS_AUTO_CONNECT=0
export QT_QPA_PLATFORM=offscreen

name=Crafting_Table_API_29
device=$ANDROID_AVD_HOME/$name.avd
mkdir -p -- "$device" "$ANDROID_USER_HOME"

if [ ! -f "$ANDROID_AVD_HOME/$name.ini" ]; then
    cat > "$ANDROID_AVD_HOME/$name.ini" <<EOF
avd.ini.encoding=UTF-8
path=$device
target=android-29
EOF
fi
if [ ! -f "$device/config.ini" ]; then
    cat > "$device/config.ini" <<EOF
AvdId=$name
avd.ini.displayname=Crafting Table Android 10 QA
avd.ini.encoding=UTF-8
abi.type=x86_64
image.sysdir.1=$image/
tag.id=google_apis
tag.display=Google APIs
PlayStore.enabled=false
disk.dataPartition.size=3072M
hw.cpu.arch=x86_64
hw.cpu.ncore=2
hw.gpu.enabled=yes
hw.gpu.mode=swiftshader
hw.keyboard=no
hw.lcd.width=720
hw.lcd.height=1280
hw.lcd.density=320
hw.ramSize=2048
showDeviceFrame=no
skin.dynamic=yes
skin.name=720x1280
EOF
fi

"$adb" -P "$ANDROID_ADB_SERVER_PORT" start-server
exec "$emulator" -avd "$name" -port "${ANDROID_EMULATOR_PORT:-5558}" \
    -accel on -gpu swiftshader -no-window -no-audio -no-snapshot -no-boot-anim -no-metrics \
    -camera-back none -camera-front none
