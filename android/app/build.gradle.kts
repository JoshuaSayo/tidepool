// Tidepool for Android: a small Java shell around the Rust engine.
// Build the engine first (scripts/build-android.sh does both steps).
import java.util.Properties

plugins {
    id("com.android.application")
}

// Same version as the desktop app.
val cargoVersion: String = Regex("""(?m)^version\s*=\s*"([^"]+)"""")
    .find(rootDir.resolve("../Cargo.toml").readText())!!.groupValues[1]

// Release signing: a keystore given through environment variables (CI) or
// android/keystore.properties (local). Without one, release builds are signed
// with android/preview.keystore, whose password is public (see README): fine
// for previews, and it lets new builds install over old ones.
val keystoreProps = Properties().apply {
    val f = rootDir.resolve("keystore.properties")
    if (f.exists()) f.inputStream().use { load(it) }
}
fun signingValue(env: String, prop: String): String? = System.getenv(env) ?: keystoreProps.getProperty(prop)
val keystorePath = signingValue("TIDEPOOL_KEYSTORE", "storeFile")

android {
    namespace = "io.github.joshuasayo.tidepool"
    compileSdk = 35

    defaultConfig {
        applicationId = "io.github.joshuasayo.tidepool"
        minSdk = 26
        targetSdk = 35
        versionCode = (System.getenv("TIDEPOOL_VERSION_CODE") ?: "1").toInt()
        versionName = cargoVersion
    }

    signingConfigs {
        create("release") {
            if (keystorePath != null) {
                storeFile = file(keystorePath)
                storePassword = signingValue("TIDEPOOL_KEYSTORE_PASSWORD", "storePassword")
                keyAlias = signingValue("TIDEPOOL_KEY_ALIAS", "keyAlias") ?: "tidepool"
                keyPassword = signingValue("TIDEPOOL_KEY_PASSWORD", "keyPassword") ?: storePassword
            } else {
                storeFile = rootDir.resolve("preview.keystore")
                storePassword = "tidepool-preview"
                keyAlias = "tidepool"
                keyPassword = "tidepool-preview"
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("release")
        }
    }

    buildFeatures {
        buildConfig = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        // The engine is a program, not a library: Android must extract it to
        // nativeLibraryDir so it can be started.
        jniLibs {
            useLegacyPackaging = true
        }
    }

    lint {
        abortOnError = false
        checkReleaseBuilds = false
    }
}
