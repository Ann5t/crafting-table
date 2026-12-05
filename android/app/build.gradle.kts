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
        versionCode = 1
        versionName = "0.4.0"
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

dependencies {
    implementation("androidx.appcompat:appcompat:1.7.0")
}
