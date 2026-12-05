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
        versionCode = 6
        versionName = "1.1.0"
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}





