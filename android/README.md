# 工作台 · Crafting Table for Android

APK 面向 Android 10（API 29）及以上的 ARM64 手机。简体和繁体中文系统均显示「工作台」，默认名称为「Crafting Table」。安装后从桌面图标打开，粘贴连接码即可连接中枢。导入与保存经由 Android 系统文件选择器，连接设置使用 Android Keystore 中的密钥加密保存在应用私有目录。

当前 0.3.6 使用应用标识 `dev.craftingtable.desk`，版本码为 16。同一签名可覆盖 0.2.2 至 0.3.5，保留手机上的登录及文字草稿。Android 会将 0.2.1 的 `dev.antou.desk` 单独安装，首次从这个旧包迁移时需要提供连接码或手动填写，旧包仍可打开原本的本机草稿。[Android 应用标识说明](https://developer.android.com/build/configure-app-module#set-application-id)

Android 包嵌入 Noto Sans CJK SC Regular 2.004，供界面文字和用户输入使用。随包提供 SIL Open Font License 1.1。[字体发布页](https://github.com/notofonts/noto-cjk/releases/tag/Sans2.004) · [字体许可](assets/licenses/NotoSansCJK-OFL.txt)

HarmonyOS 5 及以上可从卓易通打开 APK，安装范围取决于卓易通的兼容支持。原生 HarmonyOS 客户端使用单独构建、签名的 HAP。 [华为安装说明](https://consumer.huawei.com/cn/support/content/zh-cn16061787/) · [DevEco Studio 自动签名](https://developer.huawei.com/consumer/cn/doc/harmonyos-guides/ide-signing-auto/)

## 在 Windows 重建

准备 JDK 21、Android SDK Platform 35、Build Tools 35.0.0、Android NDK r30 及工作区锁定的 [Rust 1.100.1](../rust-toolchain.toml)。SDK 目录沿用安装器的 `platforms/android-35`、`build-tools/35.0.0` 结构。输入自己的签名库和别名，用环境变量 `CRAFTING_TABLE_ANDROID_KEYSTORE_PASSWORD` 提供库密码。密钥密码独立时也设置 `CRAFTING_TABLE_ANDROID_KEY_PASSWORD`。

从工作台源码目录执行以下命令。将示例中的目录和证书替换成自己的路径。

```powershell
rustup target add aarch64-linux-android
.\android\build-apk.ps1 `
  -SdkRoot 'C:\Android\Sdk' `
  -NdkRoot 'C:\Android\Sdk\ndk\30.0.16248370' `
  -JavaHome 'C:\Java\jdk-21' `
  -WorkDirectory 'C:\Android\crafting-table-build' `
  -Keystore 'C:\Signatures\crafting-table.p12' `
  -KeyAlias crafting-table
```

脚本使用工作区的 `Cargo.lock` 构建 Slint 应用，压缩 ARM64 原生库，再打包 Java 平台接口、名称资源与图标。验证 APK 签名、应用标识、启动 Activity 和 ABI 后写入 `dist/` 并输出 SHA-256。调试时可执行 `adb install -r .\dist\Crafting-Table-0.3.6-android-arm64.apk`。手机也可直接打开 APK 安装。

## 在 Android 10 模拟器验收

先执行 `rustup target add x86_64-linux-android`，再将上面的构建命令加上 `-Abi x86_64`，使用验收签名库。x86_64 构建自动启用验收模式。ARM64 手机上验收时保留默认 ABI，并传入 `-Qa`。验收 APK 默认写入构建工作目录的 `apk-qa/`，文件名形如 `Crafting-Table-0.3.6-android-x86_64-qa.apk`。显示名称为「工作台验收」，应用 ID 是 `dev.craftingtable.desk.qa`，可以和正式「工作台」同时安装。 [验收环境](../docs/architecture.md#正式使用与验收环境)

Linux（含提供 `/dev/kvm` 的 WSL）需要 Android SDK 的 `emulator`、`platform-tools` 和 `system-images;android-29;google_apis;x86_64`。提供 SDK 目录以及专用的模拟器状态目录，就能创建并启动 360 × 640 逻辑像素的 Android 10 测试机。

```sh
sh ./android/start-emulator.sh "$SDK" "$TEST_STATE"
```

该命令保持运行。另开一个终端，用模拟器专用的 ADB 端口安装测试包并验证启动。这里的 `QA_APK` 是上一步生成的 x86_64 测试 APK 在 Linux 环境可访问的路径。

```sh
"$SDK/platform-tools/adb" -P 5038 -s emulator-5558 wait-for-device
"$SDK/platform-tools/adb" -P 5038 -s emulator-5558 install -r "$QA_APK"
"$SDK/platform-tools/adb" -P 5038 -s emulator-5558 shell am start -W \
  -a android.intent.action.MAIN -c android.intent.category.LAUNCHER \
  -n dev.craftingtable.desk.qa/dev.craftingtable.desk.CraftingTableActivity
```
