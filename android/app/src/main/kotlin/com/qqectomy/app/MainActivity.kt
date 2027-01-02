package com.qqectomy.app

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.OpenableColumns
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File

class MainActivity : FlutterActivity() {
    companion object {
        private const val FILE_CHANNEL = "com.qqectomy.app/file_picker"
        private const val REQ_PICK_FILE = 4102
        private const val REQ_BLUETOOTH = 4103
        private const val REQ_NOTIFICATIONS = 4104
    }

    private var pendingResult: MethodChannel.Result? = null
    private var bluetoothResult: MethodChannel.Result? = null
    private val notifications by lazy { NotificationsController(this, REQ_NOTIFICATIONS) }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        val messenger = flutterEngine.dartExecutor.binaryMessenger
        notifications.attach(messenger, intent)

        MethodChannel(messenger, "com.qqectomy.app/voice")
            .setMethodCallHandler { call, result ->
                if (call.method != "bluetooth") {
                    result.notImplemented()
                } else if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S ||
                    checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED
                ) {
                    result.success(true)
                } else if (bluetoothResult != null) {
                    result.success(false)
                } else {
                    bluetoothResult = result
                    requestPermissions(arrayOf(Manifest.permission.BLUETOOTH_CONNECT), REQ_BLUETOOTH)
                }
            }

        MethodChannel(messenger, FILE_CHANNEL)
            .setMethodCallHandler { call, result ->
                if (call.method == "pickFile") {
                    if (pendingResult != null) {
                        result.error("BUSY", "File picker already open", null)
                        return@setMethodCallHandler
                    }
                    pendingResult = result
                    val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                        addCategory(Intent.CATEGORY_OPENABLE)
                        type = "*/*"
                    }
                    startActivityForResult(intent, REQ_PICK_FILE)
                } else {
                    result.notImplemented()
                }
            }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        notifications.onNewIntent(intent)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray
    ) {
        if (notifications.handlePermissionResult(requestCode, grantResults)) {
            return
        }
        if (requestCode == REQ_BLUETOOTH) {
            bluetoothResult?.success(grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED)
            bluetoothResult = null
            return
        }
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQ_PICK_FILE) return
        val res = pendingResult
        pendingResult = null
        if (res == null) return

        val uri: Uri? = if (resultCode == Activity.RESULT_OK) data?.data else null
        if (uri == null) {
            res.success(null)
            return
        }
        try {
            val name = queryDisplayName(uri) ?: "attachment.bin"
            val safeName = name.replace(Regex("[\\\\/:*?\"<>|]"), "_")
            val stagingDir = File(cacheDir, "qqectomy_staging").apply { mkdirs() }
            val dst = File(stagingDir, "${System.currentTimeMillis()}_$safeName")
            contentResolver.openInputStream(uri)?.use { input ->
                dst.outputStream().use { output -> input.copyTo(output) }
            } ?: throw IllegalStateException("Cannot open input stream")
            res.success(
                mapOf(
                    "path" to dst.absolutePath,
                    "name" to name,
                    "size" to dst.length()
                )
            )
        } catch (e: Exception) {
            res.error("PICK_FAILED", e.message, null)
        }
    }

    private fun queryDisplayName(uri: Uri): String? {
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0) return c.getString(idx)
            }
        }
        return null
    }
}
