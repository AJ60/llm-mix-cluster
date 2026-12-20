import com.google.gms.googleservices.GoogleServicesPlugin.MissingGoogleServicesStrategy

plugins {
  alias(libs.plugins.android.application)
  alias(libs.plugins.kotlin.compose)
  alias(libs.plugins.google.devtools.ksp)
  alias(libs.plugins.secrets)
  alias(libs.plugins.google.services)
}

android {
  namespace = "com.example"
  compileSdk { version = release(36) { minorApiLevel = 1 } }
  ndkVersion = "27.3.13750724"

  defaultConfig {
    applicationId = "com.aistudio.clusterlab.kxmpzq"
    minSdk = 29
    targetSdk = 36
    versionCode = 1
    versionName = "1.0"

    val silicaWithVulkan = (project.findProperty("silicaWithVulkan") as String?)?.toBoolean() ?: false
    val silicaWithOpenCL = (project.findProperty("silicaWithOpenCL") as String?)?.toBoolean() ?: false
    val silicaWithGgml = (project.findProperty("silicaWithGgml") as String?)?.toBoolean() ?: true
    // New connection-driven UI shell. Shipped default since Phase 6; the legacy
    // tab UI is retained behind this flag for one rollback cycle
    // (-PsilicaNewUi=false). Debug builds can also override at runtime.
    val silicaNewUi = (project.findProperty("silicaNewUi") as String?)?.toBoolean() ?: true
    // Phase 3: transactional worker-reconnect engine (WorkerRuntimeSupervisor) for the
    // manual-reconnect CTA and crash-recovery handoff. Default ON since the runbook §6
    // hardware validation passed (manual reconnect, crash handoff, flag-off regression,
    // [supervisor] logging, and the 10-min LMK auto-clear). Rollback with
    // -PsilicaSupervisorReconnect=false restores the legacy watchdog direct-restart path.
    val silicaSupervisorReconnect =
        (project.findProperty("silicaSupervisorReconnect") as String?)?.toBoolean() ?: true
    buildConfigField("boolean", "SILICA_GGML_RPC", silicaWithGgml.toString())
    buildConfigField("boolean", "SILICA_VULKAN_RPC", silicaWithVulkan.toString())
    buildConfigField("boolean", "SILICA_OPENCL_RPC", silicaWithOpenCL.toString())
    buildConfigField("boolean", "SILICA_NEW_UI", silicaNewUi.toString())
    buildConfigField("boolean", "SILICA_SUPERVISOR_RECONNECT", silicaSupervisorReconnect.toString())

    testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    ndk {
      abiFilters += listOf("arm64-v8a")
    }
    externalNativeBuild {
      cmake {
        cppFlags += "-std=c++17"
        arguments += listOf(
          "-DANDROID_PLATFORM=android-29",
          "-DANDROID_STL=c++_static",
          "-DSILICA_WITH_GGML=$silicaWithGgml",
          "-DSILICA_WITH_VULKAN=$silicaWithVulkan",
          "-DSILICA_WITH_OPENCL=$silicaWithOpenCL",
        )
        val cmakeTargets = mutableListOf("rpc_server_probe", "rpc_server_exec")
        if (silicaWithGgml) {
          cmakeTargets += listOf(
            "llama",
            "silica_standalone_jni",
            "ggml",
            "ggml-base",
            "ggml-rpc",
            "ggml-cpu-android_armv8.0_1",
            "ggml-cpu-android_armv8.2_1",
            "ggml-cpu-android_armv8.2_2",
            "ggml-cpu-android_armv8.6_1",
            "ggml-cpu-android_armv9.2_1"
          )
          if (silicaWithVulkan) {
            cmakeTargets += "ggml-vulkan"
          }
          if (silicaWithOpenCL) {
            cmakeTargets += "ggml-opencl"
          }
        }
        targets += cmakeTargets
      }
    }
  }

  externalNativeBuild {
    cmake {
      path = file("src/main/cpp/CMakeLists.txt")
      version = "3.22.1"
      if (System.getProperty("os.name").lowercase().contains("windows")) {
        // Keep KleidiAI .S/.o FetchContent paths under Windows 260-char MAX_PATH.
        buildStagingDirectory = file("${System.getProperty("user.home")}/.scxx")
      }
    }
  }
  packaging {
    jniLibs {
      // Extract native libs into nativeLibraryDir at install time so ProcessBuilder can execve
      // librpc_server_exec*.so directly (Android W^X blocks exec from app data dir, and
      // extractNativeLibs=false skips unpacking .so binaries from base.apk).
      useLegacyPackaging = true
      excludes += setOf(
        "**/libggml-cpu-android_armv9.0*.so",
        "**/libggml-cpu-android_armv9.2_2*.so"
      )
    }
  }

  // Do not remove or modify these signingConfigs. They are necessary for building, installing,
  // and updating Android apps in AI Studio.
  signingConfigs {
    create("release") {
      val keystorePath = System.getenv("KEYSTORE_PATH") ?: "${rootDir}/my-upload-key.jks"
      storeFile = file(keystorePath)
      storePassword = System.getenv("STORE_PASSWORD")
      keyAlias = "upload"
      keyPassword = System.getenv("KEY_PASSWORD")
    }
    create("debugConfig") {
      storeFile = file("${rootDir}/debug.keystore")
      storePassword = "android"
      keyAlias = "androiddebugkey"
      keyPassword = "android"
    }
  }

  buildTypes {
    release {
      isCrunchPngs = true
      isMinifyEnabled = true
      isShrinkResources = true
      proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
      // Do not remove or modify this signingConfig assignment. It is necessary for Android apps in
      // AI Studio.
      signingConfig = signingConfigs.getByName("release")
    }
    debug {
      // Do not remove or modify this signingConfig assignment. It is necessary for Android apps in
      // AI Studio.
      signingConfig = signingConfigs.getByName("debugConfig")
    }
  }
  compileOptions {
    sourceCompatibility = JavaVersion.VERSION_11
    targetCompatibility = JavaVersion.VERSION_11
  }
  buildFeatures {
    compose = true
    buildConfig = true
  }
  testOptions { unitTests { isIncludeAndroidResources = true } }
  dependenciesInfo {
    includeInApk = false
    includeInBundle = true
  }
}

// Configure the Secrets Gradle Plugin to use .env and .env.example files
// to match the convention used in Web projects.
secrets {
  propertiesFileName = ".env"
  defaultPropertiesFileName = ".env.example"
  ignoreList.addAll(
      listOf("FIREBASE_APPCHECK_DEBUG_TOKEN", "UPSTREAM_LLAMA_URL", "PORT", "NODE_ENV", "VITE_APP_NAME", "CLUSTER_SECRET", "SILICA_TENSOR_CACHE_DIR")
  )
}

googleServices { missingGoogleServicesStrategy = MissingGoogleServicesStrategy.WARN }

// Some unused dependencies are commented out below instead of being removed.
// This makes it easy to add them back in the future if needed.
dependencies {
  implementation(platform(libs.androidx.compose.bom))
  // implementation(platform(libs.firebase.bom))
  // implementation(libs.accompanist.permissions)
  implementation(libs.androidx.activity.compose)
  implementation(libs.androidx.camera.camera2)
  implementation(libs.androidx.camera.core)
  implementation(libs.androidx.camera.lifecycle)
  implementation(libs.androidx.camera.view)
  implementation(libs.androidx.compose.material.icons.core)
  implementation(libs.androidx.compose.material.icons.extended)
  implementation(libs.androidx.compose.material3)
  implementation(libs.androidx.compose.ui)
  implementation(libs.androidx.compose.ui.graphics)
  implementation(libs.androidx.compose.ui.tooling.preview)
  implementation(libs.androidx.core.ktx)
  implementation(libs.androidx.datastore.preferences)
  implementation(libs.androidx.lifecycle.runtime.compose)
  implementation(libs.androidx.lifecycle.runtime.ktx)
  implementation(libs.androidx.lifecycle.viewmodel.compose)
  // implementation(libs.androidx.navigation.compose)
  implementation(libs.androidx.room.ktx)
  implementation(libs.androidx.room.runtime)
  // implementation(libs.coil.compose)
  // implementation(libs.converter.moshi)
  // implementation(libs.firebase.ai)
  // Uncomment to use Firestore:
  // implementation(libs.firebase.firestore)

  // Uncomment ALL FOUR of the following dependencies together to use Firebase Auth and Google
  // Sign-In via Credential Manager:
  // implementation(libs.firebase.auth)
  // implementation(libs.androidx.credentials)
  // implementation(libs.androidx.credentials.play.services)
  // implementation(libs.googleid)
  // implementation(libs.firebase.appcheck.recaptcha)
  // implementation(libs.firebase.appcheck.debug)
  implementation(libs.kotlinx.coroutines.android)
  implementation(libs.kotlinx.coroutines.core)
  // implementation(libs.logging.interceptor)
  // implementation(libs.moshi.kotlin)
  // implementation(libs.okhttp)
  // implementation(libs.play.services.location)
  // implementation(libs.retrofit)
  testImplementation(libs.androidx.compose.ui.test.junit4)
  testImplementation(libs.androidx.core)
  testImplementation(libs.androidx.junit)
  testImplementation(libs.junit)
  testImplementation(libs.kotlinx.coroutines.test)
  testImplementation(libs.robolectric)
  androidTestImplementation(platform(libs.androidx.compose.bom))
  androidTestImplementation(libs.androidx.compose.ui.test.junit4)
  androidTestImplementation(libs.androidx.espresso.core)
  androidTestImplementation(libs.androidx.junit)
  androidTestImplementation(libs.androidx.runner)
  debugImplementation(libs.androidx.compose.ui.test.manifest)
  debugImplementation(libs.androidx.compose.ui.tooling)
  "ksp"(libs.androidx.room.compiler)
  // "ksp"(libs.moshi.kotlin.codegen)
}

ksp {
  arg("room.schemaLocation", "$projectDir/schemas")
}
