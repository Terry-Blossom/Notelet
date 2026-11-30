package app.notelet.desktop

import android.content.ClipData
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import androidx.core.content.FileProvider
import java.io.File

object FileExporter {
  @JvmStatic
  fun export(context: Context, filePath: String, mimeType: String): String {
    val file = File(filePath)
    if (!file.exists() || !file.isFile) {
      throw IllegalArgumentException("エクスポートファイルが見つかりません: $filePath")
    }

    val safeMime = mimeType.ifBlank { "application/octet-stream" }
    val displayLocation = saveCopyToDownloads(context, file, safeMime) ?: file.absolutePath

    val contentUri = FileProvider.getUriForFile(
      context,
      "${context.packageName}.fileprovider",
      file
    )

    val shareIntent = Intent(Intent.ACTION_SEND).apply {
      type = safeMime
      putExtra(Intent.EXTRA_STREAM, contentUri)
      putExtra(Intent.EXTRA_SUBJECT, file.name)
      putExtra(Intent.EXTRA_TITLE, file.name)
      clipData = ClipData.newRawUri(file.name, contentUri)
      addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }

    val chooser = Intent.createChooser(shareIntent, file.name).apply {
      addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
      addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
    context.startActivity(chooser)

    return displayLocation
  }

  private fun saveCopyToDownloads(context: Context, file: File, mimeType: String): String? {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
      return null
    }
    return try {
      val relativePath = "${Environment.DIRECTORY_DOWNLOADS}/Notelet"
      val values = ContentValues().apply {
        put(MediaStore.Downloads.DISPLAY_NAME, file.name)
        put(MediaStore.Downloads.MIME_TYPE, mimeType)
        put(MediaStore.Downloads.RELATIVE_PATH, relativePath)
        put(MediaStore.Downloads.IS_PENDING, 1)
      }
      val resolver = context.contentResolver
      val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: return null
      try {
        resolver.openOutputStream(uri)?.use { out ->
          file.inputStream().use { input ->
            input.copyTo(out)
          }
        } ?: return null
        val done = ContentValues().apply {
          put(MediaStore.Downloads.IS_PENDING, 0)
        }
        resolver.update(uri, done, null, null)
        "$relativePath/${file.name}"
      } catch (e: Throwable) {
        resolver.delete(uri, null, null)
        null
      }
    } catch (_: Throwable) {
      null
    }
  }
}
