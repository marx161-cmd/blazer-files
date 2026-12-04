import org.jetbrains.kotlin.gradle.dsl.JvmTarget
import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
}

// ---------------------------------------------------------------------------
// Rust core (JNI bridge)
//
// The Android side owns no file logic: libblazer_fs_core.so (built by
// cargo-ndk from ../rust-jni) is the whole core.  Cross-compile here so the
// .so lands in src/main/jniLibs/arm64-v8a before packaging.
// ---------------------------------------------------------------------------

val rustJniDir = File(rootProject.layout.projectDirectory.asFile, "rust-jni")
// Build output, never the source tree (review B2).  Only the core library is
// kept; cargo-ndk copies every dylib in the target dir.
val jniLibsDir = layout.buildDirectory.dir("rustJniLibs").get().asFile
val sdkDir = File(System.getenv("ANDROID_SDK_ROOT") ?: "/home/comrade/Android/Sdk")
val localProps = rootProject.file("local.properties")
val ndkFromLocal = Properties().apply {
    if (localProps.exists()) localProps.inputStream().use { load(it) }
}.getProperty("ndk.dir")
val ndkVersionDir: File? = when {
    ndkFromLocal != null && File(ndkFromLocal).isDirectory -> File(ndkFromLocal)
    else -> {
        // Numeric version order, not lexicographic (review B3).
        val numeric = Comparator<File> { a, b ->
            val pa = a.name.split('.').mapNotNull { it.toIntOrNull() }
            val pb = b.name.split('.').mapNotNull { it.toIntOrNull() }
            var i = 0
            while (i < minOf(pa.size, pb.size)) {
                if (pa[i] != pb[i]) return@Comparator pa[i].compareTo(pb[i])
                i++
            }
            pa.size.compareTo(pb.size)
        }
        (File(sdkDir, "ndk").listFiles() ?: emptyArray())
            .filter { it.isDirectory && File(it, "source.properties").exists() }
            .maxWithOrNull(numeric)
    }
}

val cargoNdkArm64 by tasks.registering(Exec::class) {
    group = "rust"
    description = "Cross-compile the Rust core for arm64-v8a into build/rustJniLibs"
    workingDir = rustJniDir
    val ndk = ndkVersionDir ?: throw GradleException("no Android NDK under ${sdkDir}/ndk")
    environment("ANDROID_NDK_HOME", ndk.absolutePath)
    environment("ANDROID_NDK_ROOT", ndk.absolutePath)
    environment("CARGO_TARGET_DIR", File(rustJniDir, "target").absolutePath)
    // Gradle should not treat the Rust build as up-to-date based on its inputs;
    // cargo itself decides what to recompile.
    outputs.upToDateWhen { false }
    commandLine(
        "nice", "-n", "15",
        "cargo", "ndk",
        "-t", "arm64-v8a",
        "--platform", "33",
        "-o", jniLibsDir.absolutePath,
        "build", "--release",
    )
    doLast {
        // The root daemon: cargo-ndk copies libraries only, so place the built
        // binary in jniLibs under a lib*.so name.  It is copied out of the APK
        // and executed by `su -c` (see RootSupport.kt); the name is the loader
        // convention for executables shipped this way.
        val abiDir = File(jniLibsDir, "arm64-v8a")
        val daemon = File(rustJniDir, "target/aarch64-linux-android/release/blazer-rootd")
        if (!daemon.exists()) {
            throw GradleException("blazer-rootd was not built at ${daemon.absolutePath}")
        }
        daemon.copyTo(File(abiDir, "libblazer_rootd.so"), overwrite = true)
        // Drop everything else cargo-ndk copied (dependency dylibs).
        abiDir.listFiles()?.forEach { so ->
            if (so.name != "libblazer_fs_core.so" && so.name != "libblazer_rootd.so") so.delete()
        }
    }
}

tasks.matching { it.name == "preBuild" }.configureEach { dependsOn(cargoNdkArm64) }

// Host build of the same cdylib, so the JVM unit tests can load the real JNI
// layer on this machine (no device needed).
val cargoHostLib by tasks.registering(Exec::class) {
    group = "rust"
    description = "Build the Rust core for the host so unit tests can load it"
    workingDir = rustJniDir
    environment("CARGO_TARGET_DIR", File(rustJniDir, "target").absolutePath)
    outputs.upToDateWhen { false }
    commandLine("nice", "-n", "15", "cargo", "build")
}

// ---------------------------------------------------------------------------
// Signing
// ---------------------------------------------------------------------------

// Platform-signed build for the ROM (`system` flavor) and its documentsui
// replacement.  Keys follow the homelab TERMUX_* convention in
// ~/.gradle/gradle.properties.  Values are never printed.
val releaseKeystorePath = findProperty("TERMUX_KEYSTORE") as String?
val releaseStorePassword = findProperty("TERMUX_STORE_PASSWORD") as String?
val releaseKeyAlias = findProperty("TERMUX_KEY_ALIAS") as String?
val releaseKeyPassword = findProperty("TERMUX_KEY_PASSWORD") as String?
val hasReleaseSigning = listOf(
    releaseKeystorePath, releaseStorePassword, releaseKeyAlias, releaseKeyPassword
).all { !it.isNullOrBlank() }

android {
    namespace = "dev.blazer.files"
    compileSdk = 36
    buildToolsVersion = "36.0.0"

    defaultConfig {
        minSdk = 33
        targetSdk = 36
        versionCode = 101
        versionName = "0.2"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        // The app is arm64-only; nothing else is built in this step.
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    flavorDimensions += "face"
    productFlavors {
        create("dev") {
            dimension = "face"
            applicationId = "dev.blazer.files"
            versionNameSuffix = "-dev"
            manifestPlaceholders["appLabel"] = "Blazer Files (dev)"
        }
        // The system face must keep the stock package name: the photo picker and
        // the SYSTEM_DOCUMENT_MANAGER role resolve us by it (study 04 §1, §5).
        create("system") {
            dimension = "face"
            applicationId = "com.android.documentsui"
            // Must be installable over the ROM's DocumentsUI (versionCode 36)
            // (review B1). 3700 = the ROM promotion (2026-12-04 OTA): above the
            // live /data update (3600), so that update cannot shadow the ROM copy.
            versionCode = 3700
            versionName = "0.2-system"
            manifestPlaceholders["appLabel"] = "Files"
        }
    }

    signingConfigs {
        getByName("debug") {
            storeFile = file("${System.getProperty("user.home")}/.android/debug.keystore")
            storePassword = "android"
            keyAlias = "androiddebugkey"
            keyPassword = "android"
        }
        if (hasReleaseSigning) {
            create("release") {
                storeFile = file(releaseKeystorePath!!)
                storePassword = releaseStorePassword
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPassword
                storeType = "PKCS12"
            }
        }
    }

    buildTypes {
        getByName("debug") {
            isMinifyEnabled = false
            // android:sharedUserId="android.uid.system" requires the platform
            // signature for every build, the dev flavor included.
            signingConfigs.findByName("release")?.let { signingConfig = it }
        }
        getByName("release") {
            isMinifyEnabled = false
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfigs.findByName("release")?.let { signingConfig = it }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        viewBinding = true
        buildConfig = true
    }

    sourceSets["main"].jniLibs.setSrcDirs(listOf(jniLibsDir))

    packaging {
        // ROM-ready: dex and native libraries stored uncompressed, no extraction.
        dex {
            useLegacyPackaging = false
        }
        jniLibs {
            useLegacyPackaging = false
        }
        resources.excludes += "/META-INF/{AL2.0,LGPL2.1}"
    }

    lint {
        abortOnError = true
        checkReleaseBuilds = true
        disable += "GradleDependency"
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}

tasks.withType<Test>().configureEach {
    dependsOn(cargoHostLib)
    // The same object the app uses declares System.loadLibrary("blazer_fs_core").
    systemProperty("java.library.path", File(rustJniDir, "target/debug").absolutePath)
    // Host tests start blazer-rootd directly instead of through su.
    environment("BLAZER_ROOTD_NO_SU", "1")
    maxHeapSize = "1g"
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.appcompat)
    implementation(libs.androidx.recyclerview)
    implementation(libs.androidx.fragment.ktx)
    implementation(libs.androidx.lifecycle.runtime.ktx)
    testImplementation(libs.junit)
}
