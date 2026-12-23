import org.gradle.api.tasks.Exec
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("com.chaquo.python")
}

val androidNdkVersion = "28.2.13676358"
val rustAbi = "arm64-v8a"
val extraAbi = (project.findProperty("extraAbi") as String?)?.trim()?.takeIf { it.isNotEmpty() }
val rustAbis = listOf(rustAbi) + listOfNotNull(extraAbi)
val rustLibFileName = "libreadyourvid.so"
val appVersionName = (project.findProperty("appVersionName") as String?)?.trim()?.takeIf { it.isNotEmpty() } ?: "0.1.0"
val appVersionCode = (project.findProperty("appVersionCode") as String?)?.trim()?.toIntOrNull() ?: 1
val repoRootDir = rootProject.projectDir.parentFile
val jniLibsRelativeDir = "android/app/src/main/jniLibs"
val skipRustAndroid = (project.findProperty("skipRustAndroid") as String?)?.toBoolean() ?: false

android {
    namespace = "com.readyourvid.app"
    compileSdk = 36
    buildToolsVersion = "36.0.0"
    ndkVersion = androidNdkVersion

    defaultConfig {
        applicationId = "com.readyourvid.app"
        minSdk = 24
        targetSdk = 36
        versionCode = appVersionCode
        versionName = appVersionName

        ndk {
            abiFilters += rustAbis
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}

chaquopy {
    defaultConfig {
        version = "3.13"
        buildPython(System.getenv("READYOURVID_BUILD_PYTHON") ?: "python3.13")
        pip {
            install("yt-dlp==2026.12.12")
            install("certifi==2026.11.20")
            install("requests==2.34.2")
            install("urllib3==2.8.0")
            install("charset-normalizer==3.5.3")
            install("idna==3.21")
            install("pycryptodomex==3.21.0")
            install("brotli==1.1.0")
        }
    }
}

val buildRustAndroid by tasks.registering(Exec::class) {
    group = "build"
    description = "Build the Rust cdylib for $rustAbi with cargo-ndk into src/main/jniLibs"
    workingDir = repoRootDir
    onlyIf { !skipRustAndroid }

    val ndkHome = System.getenv("ANDROID_NDK_HOME")
        ?: System.getenv("ANDROID_NDK_ROOT")
        ?: System.getenv("ANDROID_HOME")?.let { "$it/ndk/$androidNdkVersion" }
        ?: System.getenv("ANDROID_SDK_ROOT")?.let { "$it/ndk/$androidNdkVersion" }
    if (ndkHome != null) {
        environment("ANDROID_NDK_HOME", ndkHome)
    }

    val cargoArgs = mutableListOf("cargo", "ndk")
    for (abi in rustAbis) {
        cargoArgs += listOf("-t", abi)
    }
    cargoArgs += listOf("-P", "24", "-o", jniLibsRelativeDir, "build", "--locked", "--release", "--lib")
    commandLine(cargoArgs)

    inputs.dir(repoRootDir.resolve("src"))
    inputs.dir(repoRootDir.resolve("templates"))
    inputs.file(repoRootDir.resolve("Cargo.toml"))
    inputs.file(repoRootDir.resolve("Cargo.lock"))
    outputs.files(rustAbis.map { layout.projectDirectory.file("src/main/jniLibs/$it/$rustLibFileName") })
}

tasks.named("preBuild") {
    dependsOn(buildRustAndroid)
}
