import java.io.FileInputStream
import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val distribution = providers.environmentVariable("RC_DISTRIBUTION").orElse("upstream").get()
require(distribution in setOf("upstream", "local")) { "Invalid RC_DISTRIBUTION" }
val localBuild = distribution == "local"

val signingProps = Properties().apply {
    val homeCfg = file("${System.getProperty("user.home")}/.config/remote-control/android-signing.properties")
    if (!localBuild && homeCfg.isFile) {
        FileInputStream(homeCfg).use { load(it) }
    }
}

fun signingValue(envKey: String, propKey: String): String? =
    if (localBuild) null else System.getenv(envKey)?.takeIf { it.isNotBlank() }
        ?: signingProps.getProperty(propKey)?.takeIf { it.isNotBlank() }

val releaseStorePath = signingValue("RC_ANDROID_KEYSTORE_PATH", "storeFile")
val releaseStorePass = signingValue("RC_ANDROID_KEYSTORE_PASSWORD", "storePassword")
val releaseKeyAlias = signingValue("RC_ANDROID_KEY_ALIAS", "keyAlias")
val releaseKeyPass = signingValue("RC_ANDROID_KEY_PASSWORD", "keyPassword")
val hasReleaseSigning = !releaseStorePath.isNullOrBlank() &&
    !releaseStorePass.isNullOrBlank() &&
    !releaseKeyAlias.isNullOrBlank() &&
    !releaseKeyPass.isNullOrBlank() &&
    file(releaseStorePath).isFile

val profile = Properties().apply {
    rootProject.file("../../local-build.properties").inputStream().use { load(it) }
}
val requestedVersion = providers.environmentVariable("RC_BUILD_VERSION").orNull
    ?.trim()
    ?.removePrefix("v")
    ?.takeIf { it.isNotEmpty() }
val appVersionName = if (localBuild) {
    profile.getProperty("version").also {
        require(it.split('.').size == 3 && it.split('.').all { part ->
            part.toIntOrNull()?.let { n -> n in 0..65_535 && part == n.toString() } == true
        }) { "Expected canonical local version X.Y.Z" }
        require(requestedVersion == null || requestedVersion == it) { "RC_BUILD_VERSION disagrees with local-build.properties" }
    }
} else (requestedVersion ?: "0.1.0").also {
    require(!it.contains("-local.")) { "Local version requires RC_DISTRIBUTION=local" }
}

// 1.3.7-rc.1 -> 100300701, 1.3.7-rc.2 -> 100300702, 1.3.7 -> 100300799 (matches publish-release.mjs).
fun upstreamVersionCode(version: String): Int = version.substringBefore('+').let { v ->
    val core = v.substringBefore('-').split('.').map { it.toIntOrNull() ?: 0 }
    val base = core.getOrElse(0) { 0 } * 1_000_000 + core.getOrElse(1) { 0 } * 1_000 + core.getOrElse(2) { 0 }
    val stage = if ('-' !in v) {
        99
    } else {
        (Regex("""(\d+)$""").find(v.substringAfter('-'))?.groupValues?.get(1)?.toIntOrNull() ?: 1)
            .coerceIn(1, 98)
    }
    (base * 100 + stage).coerceAtLeast(1)
}

val upstreamBaseCode = upstreamVersionCode(profile.getProperty("upstream"))
val appVersionCode = if (localBuild) {
    val serial = profile.getProperty("serial", "")
    serial.toIntOrNull()?.takeIf { it in 1..2_100_000_000 && it.toString() == serial }
        ?: error("Invalid independent local build serial")
} else upstreamVersionCode(appVersionName)

// Where the app looks for the shared release manifest `latest.json` (comma-separated, tried in
// order; the PC updater reads the same files). RC_UPDATE_URL overrides it for local tests.
val updateManifestUrls = (if (localBuild) null else System.getenv("RC_UPDATE_URL"))?.trim()?.takeIf { it.isNotEmpty() }
    ?: listOf(
        "https://cnb.cool/peteroooooooo/remote-control/-/releases/download/latest/latest.json",
        "https://github.com/Peteroooooooo/remote-control/releases/latest/download/latest.json",
    ).joinToString(",")

android {
    namespace = "com.rc.android"
    compileSdk = 35

    base {
        archivesName.set("remote-control")
    }

    defaultConfig {
        applicationId = if (localBuild) "com.rc.android.local" else "com.rc.android"
        buildConfigField("boolean", "UPSTREAM_READ_ONLY", localBuild.toString())
        buildConfigField("int", "UPSTREAM_BASE_CODE", upstreamBaseCode.toString())
        minSdk = 29
        targetSdk = 35
        versionCode = appVersionCode
        versionName = appVersionName
        buildConfigField("String", "UPDATE_MANIFEST_URLS", "\"$updateManifestUrls\"")

        ndk {
            abiFilters += listOf("arm64-v8a")
        }
        resourceConfigurations += listOf("zh", "en")
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = file(releaseStorePath!!)
                storePassword = releaseStorePass
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPass
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
        debug {
            applicationIdSuffix = ".debug"
            if (!localBuild) versionNameSuffix = "-debug"
            isMinifyEnabled = false
        }
        if (localBuild) {
            create("localDist") {
                initWith(getByName("release"))
                applicationIdSuffix = ".debug" // keep the existing independent installation and its data
                isDebuggable = false
                signingConfig = signingConfigs.getByName("debug") // CI staging key only
                matchingFallbacks += "release"
            }
        }
    }

    if (localBuild) {
        // Both private variants intentionally use the same launcher assets/label.
        // The upstream debug source set and its Dev label remain unchanged.
        sourceSets.getByName("debug").res.setSrcDirs(listOf("src/localDist/res"))
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
            excludes += listOf("**/libiroh.so", "**/libiroh_relay.so")
        }
        dex {
            // Keep Debug uncompressed for fastest local build/install; Release overrides to true below for smallest APK.
            useLegacyPackaging = false
        }
        resources {
            excludes += listOf("/META-INF/{AL2.0,LGPL2.1}", "DebugProbesKt.bin", "META-INF/*.version")
        }
    }
}

androidComponents {
    if (localBuild) {
        beforeVariants(selector().withBuildType("release")) { it.enable = false }
    }
    onVariants { variant ->
        if (variant.buildType == "release" || variant.buildType == "localDist") {
            variant.packaging.dex.useLegacyPackaging.set(true)
        }
    }
}

// cargo-ndk supplies JNI separately; Gradle otherwise accepts an empty native directory.
// This is a packaging sanity check, not a replacement for APK signature verification.
if (localBuild) {
    tasks.matching { it.name in setOf("mergeDebugNativeLibs", "mergeLocalDistNativeLibs") }.configureEach {
        val jni = project.layout.projectDirectory.file("src/main/jniLibs/arm64-v8a/librc_android.so").asFile
        inputs.property("localNativeVersion", appVersionName)
        inputs.property("localNativeSerial", appVersionCode)
        inputs.files(jni)
        doFirst {
            require(jni.isFile) { "Missing arm64 librc_android.so: build local JNI with cargo ndk first" }
            val image = jni.readBytes()
            require(image.size > 20 && image[0] == 0x7f.toByte() && image[1] == 69.toByte() &&
                image[2] == 76.toByte() && image[3] == 70.toByte() && image[4] == 2.toByte() &&
                image[5] == 1.toByte() && image[18] == 0xb7.toByte() && image[19] == 0.toByte()) {
                "Local JNI must be an AArch64 ELF64 library"
            }
            require(image.toString(Charsets.ISO_8859_1).contains("rc-local-jni:${appVersionName}:${appVersionCode}\u0000")) {
                "Native/app versions differ: rebuild JNI in the same local build environment"
            }
        }
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2025.02.00")
    implementation(composeBom)

    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.8.7")
    implementation("androidx.activity:activity-compose:1.10.0")

    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material:material-icons-extended")

    // Offline QR code scanner (CameraX + lightweight C++ zxing-cpp, zero GMS required)
    val cameraXVersion = "1.4.1"
    implementation("androidx.camera:camera-core:$cameraXVersion")
    implementation("androidx.camera:camera-camera2:$cameraXVersion")
    implementation("androidx.camera:camera-lifecycle:$cameraXVersion")
    implementation("androidx.camera:camera-view:$cameraXVersion")
    implementation("io.github.zxing-cpp:android:2.3.0")

    testImplementation("junit:junit:4.13.2")
}
