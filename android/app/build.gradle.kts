import java.io.File

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
    id("org.jetbrains.kotlin.kapt")
}

android {
    namespace = "garden.vayne.chorus"
    compileSdk = 36
    defaultConfig {
        applicationId = "garden.vayne.chorus"
        minSdk = 29
        targetSdk = 36
        // Gate verification pins a constant dev version so non-Android commits keep manifest and
        // lint tasks UP-TO-DATE; release and deploy builds stamp the commit count (M12.3).
        if (providers.gradleProperty("chorus.devVersion").orNull == "true") {
            versionCode = 1
            versionName = "0.1.0-dev"
        } else {
            val commits = providers.exec { commandLine("git", "rev-list", "--count", "HEAD") }
                .standardOutput.asText.get().trim().toIntOrNull() ?: 1
            versionCode = commits
            versionName = "0.1.$commits"
        }
        // FCM (D-096): the operator's Firebase project, read from their google-services.json (kept
        // out of the public repo) into the resource names Firebase looks for at startup. Without
        // the file the app builds as before and phones use a push app or the 5-minute check.
        val fcmConfig = (providers.gradleProperty("chorus.fcmConfig").orNull ?: providers.environmentVariable("CHORUS_FCM_CONFIG").orNull)
            ?.let(::File) ?: File(System.getProperty("user.home"), "selfhost/fcm/google-services.json")
        if (fcmConfig.isFile) {
            @Suppress("UNCHECKED_CAST")
            val json = groovy.json.JsonSlurper().parse(fcmConfig) as Map<String, Any?>
            val project = json["project_info"] as Map<String, Any?>
            val client = (json["client"] as List<Map<String, Any?>>).first {
                ((it["client_info"] as Map<String, Any?>)["android_client_info"] as Map<String, Any?>)["package_name"] == "garden.vayne.chorus"
            }
            resValue("string", "google_app_id", (client["client_info"] as Map<String, Any?>)["mobilesdk_app_id"].toString())
            resValue("string", "google_api_key", ((client["api_key"] as List<Map<String, Any?>>).first())["current_key"].toString())
            resValue("string", "gcm_defaultSenderId", project["project_number"].toString())
            resValue("string", "project_id", project["project_id"].toString())
        }
    }
    // The published APK (GitHub releases, D-072) is signed with the release key, which CI gets from
    // Infisical (`.github/workflows/release-android.yml`); other builds use this PC's debug key so
    // they stay upgradable in place (D-060).
    val releaseStore = providers.environmentVariable("CHORUS_SIGNING_STORE").orNull?.let(::file)?.takeIf { it.isFile }
    signingConfigs {
        if (releaseStore != null) {
            create("release") {
                storeFile = releaseStore
                storeType = providers.environmentVariable("CHORUS_SIGNING_STORE_TYPE").orNull ?: "pkcs12"
                storePassword = providers.environmentVariable("CHORUS_SIGNING_PASSWORD").orNull
                keyAlias = providers.environmentVariable("CHORUS_SIGNING_ALIAS").orNull ?: "chorus"
                keyPassword = providers.environmentVariable("CHORUS_SIGNING_KEY_PASSWORD").orNull ?: providers.environmentVariable("CHORUS_SIGNING_PASSWORD").orNull
            }
        }
    }
    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName(if (releaseStore != null) "release" else "debug")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { compose = true; resValues = true }
}

dependencies {
    implementation(project(":core-bridge"))
    implementation(project(":designsystem"))
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.foundation)
    implementation(libs.compose.material3)
    implementation(libs.compose.ui.tooling.preview)
    debugImplementation(libs.compose.ui.tooling)
    implementation(libs.activity.compose)
    implementation(libs.core.ktx)
    implementation(libs.okhttp)
    implementation(libs.coroutines.android)
    implementation(libs.room.runtime)
    kapt(libs.room.compiler)
    implementation(libs.sqlcipher)
    implementation(libs.androidx.sqlite)
    implementation(libs.work.runtime)
    implementation(libs.firebase.messaging)
    implementation(libs.code.scanner)
    testImplementation(libs.junit)
    testImplementation(libs.jna) // host JNA for tests that exercise the real shared composer
    // the real org.json for JVM tests (Android's is a stub there)
    testImplementation(libs.orgjson)
    // a real SQLite file for the Room migration tests (Room itself needs a device)
    testImplementation(libs.sqlite.jdbc)
}

tasks.withType<Test>().configureEach {
    // A cached normal suite has no wall-clock measurement.
    val perf = providers.environmentVariable("PERF").orElse("")
    inputs.property("perf", perf)
    outputs.upToDateWhen { perf.get() != "1" }
    val cargoTarget = providers.environmentVariable("CARGO_TARGET_DIR").orNull?.let { File(it) } ?: rootProject.file("../target")
    val profile = providers.environmentVariable("CHORUS_FFI_PROFILE").orNull ?: "debug"
    systemProperty("jna.library.path", cargoTarget.resolve(profile).absolutePath)
    val hostLibrary = when {
        System.getProperty("os.name").startsWith("Windows") -> "chorus_ffi.dll"
        System.getProperty("os.name").startsWith("Mac") -> "libchorus_ffi.dylib"
        else -> "libchorus_ffi.so"
    }
    inputs.file(cargoTarget.resolve("$profile/$hostLibrary"))
        .withPropertyName("chorusCoreHostLibrary").withPathSensitivity(PathSensitivity.NONE)
    val fixtures = rootProject.file("../fixtures")
    systemProperty("chorus.fixtures", fixtures.absolutePath)
    // the app manifest, so a JVM test can pin that nothing is backed up (allowBackup)
    systemProperty("chorus.manifest", project.file("src/main/AndroidManifest.xml").absolutePath)
    inputs.file(fixtures.resolve("front_runtime/channel_pools.json"))
        .withPropertyName("chorusFrontRuntimeFixture").withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.files(fileTree("src/main/kotlin") { include("**/*.kt") })
        .withPropertyName("chorusRemapCallers").withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.dir(fixtures.resolve("remap_batch"))
        .withPropertyName("chorusRemapFixtures").withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.file(fixtures.resolve("welcome_caps/cases.json"))
        .withPropertyName("chorusWelcomeCapsFixture").withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.file(fixtures.resolve("ui_chat_visible.json"))
        .withPropertyName("chorusChatVisibleFixture").withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.file(fixtures.resolve("reaction_counts.json"))
        .withPropertyName("chorusReactionCountsFixture").withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.file(fixtures.resolve("server_auth/bytes/v1.json"))
        .withPropertyName("chorusReceiptFixture").withPathSensitivity(PathSensitivity.RELATIVE)
    // the exported Room schemas, for the migration tests
    val schemas = file("schemas")
    systemProperty("chorus.roomSchemas", schemas.absolutePath)
    inputs.dir(schemas).withPropertyName("chorusRoomSchemas").withPathSensitivity(PathSensitivity.RELATIVE)
}

kapt {
    arguments { arg("room.schemaLocation", "$projectDir/schemas") }
}
