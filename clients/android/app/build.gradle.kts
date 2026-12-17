plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "com.yamiyu.gamewars"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.yamiyu.gamewars"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "com.yamiyu.gamewars.core.GameWarsSocialInstrumentation"
        buildConfigField("boolean", "CATALOG_FIXTURE", "false")

        ndk {
            abiFilters += listOf("arm64-v8a", "x86_64")
        }
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    buildTypes {
        getByName("debug") {
            if (providers.gradleProperty("gamewarsCatalogFixture").orNull == "true") {
                applicationIdSuffix = ".catalogfixture"
                buildConfigField("boolean", "CATALOG_FIXTURE", "true")
            }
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
        getByName("main") {
            assets.srcDir(layout.buildDirectory.dir("generated/bundledAssets"))
        }
        if (providers.gradleProperty("gamewarsCatalogFixture").orNull == "true") {
            getByName("debug") {
                manifest.srcFile("src/catalogFixture/AndroidManifest.xml")
                res.srcDir("src/catalogFixture/res")
            }
        }
    }
}

val syncBundledSamples by tasks.registering(Sync::class) {
    group = "build"
    description = "将工作区两款标准爽点分片样板游戏同步打包进 APK assets/samples，支持无网/预上线即开即玩"
    from(rootProject.file("../../samples")) {
        include("sky-blade-bastion/**")
        include("neon-drift-circuit/**")
    }
    into(layout.buildDirectory.dir("generated/bundledAssets/samples"))
}

val verifyRustJniLibs by tasks.registering {
    group = "verification"
    description = "确保 arm64-v8a 与 x86_64 的 libgamewars_ffi.so 已由 scripts/build-jni.ps1 编译就绪，杜绝运行期缺库崩溃"
    doLast {
        val requiredAbis = listOf("arm64-v8a", "x86_64")
        val missing = requiredAbis.map { abi ->
            project.file("src/main/jniLibs/$abi/libgamewars_ffi.so")
        }.filter { !it.isFile || it.length() == 0L }
        if (missing.isNotEmpty()) {
            throw GradleException(
                "缺少 Rust JNI 原生库：${missing.joinToString { it.path }}。请先配置 ANDROID_NDK_HOME 并执行 ./scripts/build-jni.ps1。"
            )
        }
    }
}

tasks.named("preBuild") {
    dependsOn(verifyRustJniLibs)
    dependsOn(syncBundledSamples)
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2024.10.01")
    implementation(composeBom)
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.8.7")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.browser:browser:1.8.0")
    implementation("androidx.webkit:webkit:1.12.1")
    implementation("androidx.media3:media3-exoplayer:1.4.1")
    implementation("androidx.media3:media3-ui:1.4.1")
    constraints {
        // 仪器测试与被测 APK 共用已解析的 Compose 传递依赖版本。
        add("androidTestImplementation", "androidx.collection:collection:1.4.4")
    }
}
