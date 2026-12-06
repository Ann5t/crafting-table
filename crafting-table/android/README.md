# 工作台 · Crafting Table for Android

APK 面向 Android 10（API 29）及以上的 ARM64 手机。简体和繁体中文系统均显示「工作台」，默认名称为「Crafting Table」。安装后从桌面图标打开，填入中心地址并登录。导入与保存经由 Android 系统文件选择器，连接设置使用 Android Keystore 中的密钥加密保存在应用私有目录。

0.1.2 的应用标识为 `dev.antou.desk`，版本码为 3。使用原签名的 APK 可以覆盖安装，沿用应用内已有的连接设置和数据。构建签名用的私钥与手机上加密连接设置的密钥相互独立。

Android 包嵌入 Noto Sans CJK SC Regular 2.004，供界面文字和用户输入使用。随包提供 SIL Open Font License 1.1。[字体发布页](https://github.com/notofonts/noto-cjk/releases/tag/Sans2.004) · [字体许可](assets/licenses/NotoSansCJK-OFL.txt)

## 在 Windows 重建

准备 JDK 21、Android SDK Platform 35、Build Tools 35.0.0、Android NDK r30 及与工作区匹配的 Rust 工具链。SDK 目录沿用安装器的 `platforms/android-35`、`build-tools/35.0.0` 结构。输入自己的签名库和别名，用环境变量 `ANTOU_ANDROID_KEYSTORE_PASSWORD` 提供库密码。密钥密码独立时也设置 `ANTOU_ANDROID_KEY_PASSWORD`。

从工作台源码目录执行以下命令。将示例中的目录和证书替换成自己的路径。

```powershell
rustup target add aarch64-linux-android
.\android\build-apk.ps1 `
  -SdkRoot 'C:\Android\Sdk' `
  -NdkRoot 'C:\Android\Sdk\ndk\30.0.16248370' `
  -JavaHome 'C:\Java\jdk-21' `
  -WorkDirectory 'C:\Android\antou-build' `
  -Keystore 'C:\Signatures\antou.p12' `
  -KeyAlias antou
```

脚本使用工作区的 `Cargo.lock` 构建 Slint 应用，打包 ARM64 原生库、Java 平台接口、各语言的名称资源与图标，验证 ZIP 对齐和 APK 签名，再写入 `dist/` 并输出 SHA-256。为已授权的开发机调试覆盖安装时可以使用 `adb install -r .\dist\Crafting-Table-0.1.2-android-arm64.apk`。手机也可直接打开 APK 安装。
