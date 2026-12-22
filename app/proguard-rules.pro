# ClusterLab Release R8 / ProGuard Configuration
# Author: AJ60

# Preserve line numbers for readable crash diagnostics
-keepattributes SourceFile,LineNumberTable
-renamesourcefileattribute SourceFile

# Keep Room database, entities, and DAOs
-keep class com.example.data.ClusterLabDatabase { *; }

# Keep Android service and FileProvider components
-keep class com.example.service.RpcService { *; }
-keep class androidx.core.content.FileProvider { *; }

# Keep Kotlin Coroutines & DataStore preferences internals
-keepnames class kotlinx.coroutines.internal.MainDispatcherFactory {}
-keepnames class kotlinx.coroutines.CoroutineExceptionHandler {}
-dontwarn kotlinx.coroutines.**

# Keep all Room entities and DAOs (KSP-generated impls are referenced by name)
-keep class com.example.data.** { *; }
-keep interface com.example.data.** { *; }

# Keep JNI native methods and their declaring classes
-keepclasseswithmembernames class * {
    native <methods>;
}

# Keep JNI callback interface looked up by name (GetMethodID "onToken") in standalone_jni.cpp
-keep interface com.example.ui.silica.NativeStreamCallback { *; }
-keep class * implements com.example.ui.silica.NativeStreamCallback {
    public boolean onToken(java.lang.String);
}

# Keep Compose runtime entry points
-keep class androidx.compose.runtime.** { *; }
-dontwarn androidx.compose.**
