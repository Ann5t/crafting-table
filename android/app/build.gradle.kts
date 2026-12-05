plugins {
    id("com.android.application")
}

android {
    namespace = "dev.nexus.app"
    compileSdk = 34

    defaultConfig {
        applicationId = "dev.nexus.app"
        minSdk = 24
        targetSdk = 34
        versionCode = 13
        versionName = "1.1.6"
    }

    // 固定签名：CI 默认每次用 runner 上随机生成的 debug keystore，
    // 每个 release 签名都不同 —— 用户只能卸载重装，配置全丢。
    // 这个 jks 是仓库里自带的，密码也是公开的（个人自用项目，图的是"能覆盖升级"）。
    signingConfigs {
        create("nexus") {
            storeFile = file("keystore/nexus.jks")
            storePassword = "nexus123"
            keyAlias = "nexus"
            keyPassword = "nexus123"
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // 允许 run-as 调试：出问题时能直接看 WebView 存了什么（个人自用，可接受）
            isDebuggable = true
            signingConfig = signingConfigs.getByName("nexus")
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

