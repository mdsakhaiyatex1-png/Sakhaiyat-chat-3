import org.gradle.internal.os.OperatingSystem
import java.io.File

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val requestedAbis: List<String> = (project.findProperty("degenview.abis") as String? ?: "arm64-v8a")
    .split(",")
    .map { it.trim() }
    .filter { it.isNotEmpty() }

val abiToRustTarget = mapOf(
    "arm64-v8a" to "aarch64-linux-android",
    "x86_64" to "x86_64-linux-android",
)

val abiToClangPrefix = mapOf(
    "arm64-v8a" to "aarch64-linux-android26",
    "x86_64" to "x86_64-linux-android26",
)

android {
    namespace = "es.nico.degenview"
    compileSdk = 35
    ndkVersion = "27.2.12479018"

    defaultConfig {
        applicationId = "es.nico.degenview"
        minSdk = 26
        targetSdk = 35
        versionCode = 60
        versionName = "0.6.0-rc.40"

        ndk {
            abiFilters.addAll(requestedAbis)
        }
    }

    // IMPORTANT: Do NOT enable `buildFeatures.prefab = true`.
    // `android-activity` (0.6.x, feature = "game-activity") compiles and links its own
    // GameActivity 4.4.0 C++ glue directly into `libdegenview.so`.
    buildFeatures {
        buildConfig = true
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }

    buildTypes {
        debug {
            isDebuggable = true
            isJniDebuggable = false
        }
        release {
            isMinifyEnabled = false
            isShrinkResources = false
            // Signed with debug key by default if no release keystore is configured so
            // `./gradlew assembleRelease` produces an installable optimized APK immediately.
            signingConfig = signingConfigs.getByName("debug")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    sourceSets {
        getByName("debug") {
            jniLibs.srcDirs(layout.buildDirectory.dir("rustJniLibs/debug"))
        }
        getByName("release") {
            jniLibs.srcDirs(layout.buildDirectory.dir("rustJniLibs/release"))
        }
    }
}

fun findCargoExecutable(): String {
    val exeName = if (OperatingSystem.current().isWindows) "cargo.exe" else "cargo"
    val cargoHome = System.getenv("CARGO_HOME")?.let { File(it, "bin/$exeName") }
    if (cargoHome != null && cargoHome.canExecute()) return cargoHome.absolutePath
    val userHome = File(System.getProperty("user.home"), ".cargo/bin/$exeName")
    if (userHome.canExecute()) return userHome.absolutePath
    return exeName
}

fun resolveNdkHostPrebuilt(ndkDir: File): File {
    val prebuiltRoot = File(ndkDir, "toolchains/llvm/prebuilt")
    val candidates = when {
        OperatingSystem.current().isWindows -> listOf("windows-x86_64")
        OperatingSystem.current().isMacOsX -> listOf("darwin-x86_64", "darwin-aarch64")
        else -> listOf("linux-x86_64")
    }
    for (tag in candidates) {
        val dir = File(prebuiltRoot, "$tag/bin")
        if (dir.isDirectory) return dir
    }
    throw GradleException(
        "Could not locate NDK LLVM toolchain inside ${prebuiltRoot.absolutePath}. " +
            "Install NDK 27 via Android Studio -> SDK Manager -> SDK Tools -> NDK (Side by side)."
    )
}

fun registerCargoBuildTask(variantName: String, isRelease: Boolean) {
    val capName = variantName.replaceFirstChar { it.uppercaseChar() }
    val outJniDir = layout.buildDirectory.dir("rustJniLibs/$variantName")

    val cargoTask = tasks.register("buildRust$capName") {
        group = "rust"
        description = "Compiles DegenView Rust workspace into libdegenview.so ($variantName)"

        outputs.dir(outJniDir)
        // Always let Cargo's own fingerprint check decide incremental rebuilds.
        outputs.upToDateWhen { false }

        doLast {
            val cargoBin = findCargoExecutable()
            val ndkDir = android.ndkDirectory
            val llvmBin = resolveNdkHostPrebuilt(ndkDir)
            val isWin = OperatingSystem.current().isWindows
            val clangSuffix = if (isWin) ".cmd" else ""
            val arExe = File(llvmBin, if (isWin) "llvm-ar.exe" else "llvm-ar").absolutePath
            val rustRoot = rootProject.projectDir
            val targetBase = System.getenv("CARGO_TARGET_DIR")?.let { File(it) }
                ?: File(rustRoot, "target")

            for (abi in requestedAbis) {
                val rustTarget = abiToRustTarget[abi]
                    ?: throw GradleException("Unsupported ABI '$abi'. Supported: ${abiToRustTarget.keys}")
                val clangPrefix = abiToClangPrefix.getValue(abi)
                val clangC = File(llvmBin, "$clangPrefix-clang$clangSuffix").absolutePath
                val clangCxx = File(llvmBin, "$clangPrefix-clang++$clangSuffix").absolutePath
                val envTargetKey = rustTarget.replace('-', '_')
                val envTargetUpper = envTargetKey.uppercase()

                val args = mutableListOf(
                    cargoBin,
                    "build",
                    "--manifest-path",
                    File(rustRoot, "Cargo.toml").absolutePath,
                    "--target",
                    rustTarget,
                    "--lib",
                )
                if (isRelease) {
                    args.add("--release")
                }

                logger.lifecycle("Building Rust libdegenview.so for $abi ($rustTarget, release=$isRelease)...")
                exec {
                    workingDir = rustRoot
                    val currentPath = System.getenv("PATH") ?: ""
                    val cargoBinDir = File(cargoBin).parentFile?.absolutePath
                    val extraPath = listOfNotNull(cargoBinDir, llvmBin.absolutePath)
                        .joinToString(File.pathSeparator)
                    environment("PATH", "$extraPath${File.pathSeparator}$currentPath")
                    environment("ANDROID_NDK_HOME", ndkDir.absolutePath)
                    environment("ANDROID_NDK_ROOT", ndkDir.absolutePath)
                    environment("CC_$envTargetKey", clangC)
                    environment("CXX_$envTargetKey", clangCxx)
                    environment("AR_$envTargetKey", arExe)
                    environment("CARGO_TARGET_${envTargetUpper}_LINKER", clangC)
                    commandLine(args)
                }

                val profileDir = if (isRelease) "release" else "debug"
                val builtSo = File(targetBase, "$rustTarget/$profileDir/libdegenview.so")
                if (!builtSo.isFile) {
                    throw GradleException("Expected compiled library not found at ${builtSo.absolutePath}")
                }
                val destDir = File(outJniDir.get().asFile, abi)
                destDir.mkdirs()
                builtSo.copyTo(File(destDir, "libdegenview.so"), overwrite = true)
            }
        }
    }

    tasks.matching {
        it.name == "merge${capName}JniLibFolders" || it.name == "pre${capName}Build"
    }.configureEach {
        dependsOn(cargoTask)
    }
}

registerCargoBuildTask("debug", isRelease = false)
registerCargoBuildTask("release", isRelease = true)

dependencies {
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.games:games-activity:4.4.0")
}
