allprojects {
    repositories {
        google()
        mavenCentral()
    }
}

val newBuildDir: Directory =
    rootProject.layout.buildDirectory
        .dir("../../build")
        .get()
rootProject.layout.buildDirectory.value(newBuildDir)

subprojects {
    val newSubprojectBuildDir: Directory = newBuildDir.dir(project.name)
    project.layout.buildDirectory.value(newSubprojectBuildDir)
}
subprojects {
    project.evaluationDependsOn(":app")
}

// CI 环境统一让所有 Flutter Android 插件子模块复用预装 NDK，避免插件触发 1.5GB 旧版 NDK 现场下载。
val ciNdkVersion = System.getenv("ANDROID_NDK_VERSION")?.takeIf { it.isNotBlank() }
if (ciNdkVersion != null) {
    subprojects {
        val applyNdk: () -> Unit = {
            val androidExt = extensions.findByName("android")
            if (androidExt != null) {
                androidExt.javaClass.methods
                    .firstOrNull {
                        it.name == "setNdkVersion" &&
                            it.parameterCount == 1 &&
                            it.parameterTypes[0] == String::class.java
                    }
                    ?.invoke(androidExt, ciNdkVersion)
            }
        }
        if (state.executed) {
            applyNdk()
        } else {
            afterEvaluate { applyNdk() }
        }
    }
}

tasks.register<Delete>("clean") {
    delete(rootProject.layout.buildDirectory)
}
