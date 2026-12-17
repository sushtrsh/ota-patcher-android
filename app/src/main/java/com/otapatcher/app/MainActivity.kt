package com.otapatcher.app

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.Settings
import android.view.View
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.lifecycleScope
import com.otapatcher.app.databinding.ActivityMainBinding
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class MainActivity : AppCompatActivity() {

    private lateinit var binding: ActivityMainBinding

    private val pickOtaLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            uri?.let {
                resolveStoragePath(it)?.let { path ->
                    binding.etInputPath.setText(path)
                } ?: Toast.makeText(this, "Could not resolve direct path from URI", Toast.LENGTH_SHORT).show()
            }
        }

    private val pickOldDirLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
            uri?.let {
                resolveTreePath(it)?.let { path ->
                    binding.etOldDir.setText(path)
                } ?: Toast.makeText(this, "Could not resolve folder path", Toast.LENGTH_SHORT).show()
            }
        }

    private val pickOutDirLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
            uri?.let {
                resolveTreePath(it)?.let { path ->
                    binding.etOutDir.setText(path)
                } ?: Toast.makeText(this, "Could not resolve folder path", Toast.LENGTH_SHORT).show()
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        binding = ActivityMainBinding.inflate(layoutInflater)
        setContentView(binding.root)

        binding.btnGrantStorage.setOnClickListener { requestStoragePermission() }
        binding.btnPickInput.setOnClickListener { pickOtaLauncher.launch(arrayOf("*/*")) }
        binding.btnPickOld.setOnClickListener { pickOldDirLauncher.launch(null) }
        binding.btnPickOut.setOnClickListener { pickOutDirLauncher.launch(null) }
        binding.btnInspect.setOnClickListener { runInspect() }
        binding.btnPatch.setOnClickListener { runPatch() }
        binding.btnCopyLog.setOnClickListener { copyConsoleLog() }

        updatePermissionUi()
    }

    override fun onResume() {
        super.onResume()
        updatePermissionUi()
    }

    private fun resolveStoragePath(uri: Uri): String? {
        if (uri.scheme == "file") return uri.path
        if (DocumentsContract.isDocumentUri(this, uri)) {
            val docId = DocumentsContract.getDocumentId(uri)
            val parts = docId.split(":")
            if (parts.size == 2 && parts[0].equals("primary", ignoreCase = true)) {
                return "${Environment.getExternalStorageDirectory().absolutePath}/${parts[1]}"
            }
        }
        return null
    }

    private fun resolveTreePath(uri: Uri): String? {
        val docId = DocumentsContract.getTreeDocumentId(uri)
        val parts = docId.split(":")
        return if (parts[0].equals("primary", ignoreCase = true)) {
            val base = Environment.getExternalStorageDirectory().absolutePath
            if (parts.size > 1 && parts[1].isNotEmpty()) "$base/${parts[1]}" else base
        } else {
            null
        }
    }

    private fun hasStoragePermission(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.WRITE_EXTERNAL_STORAGE
            ) == PackageManager.PERMISSION_GRANTED
        }
    }

    private fun updatePermissionUi() {
        if (hasStoragePermission()) {
            binding.tvPermissionStatus.text = "All Files Access granted"
            binding.tvPermissionStatus.setTextColor(ContextCompat.getColor(this, R.color.status_ok))
            binding.btnGrantStorage.visibility = View.GONE
        } else {
            binding.tvPermissionStatus.text = "Required to read/write /storage/emulated/0"
            binding.tvPermissionStatus.setTextColor(ContextCompat.getColor(this, R.color.status_warn))
            binding.btnGrantStorage.visibility = View.VISIBLE
        }
    }

    private fun requestStoragePermission() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val intent = Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION).apply {
                data = Uri.parse("package:$packageName")
            }
            startActivity(intent)
        } else {
            ActivityCompat.requestPermissions(
                this,
                arrayOf(
                    Manifest.permission.READ_EXTERNAL_STORAGE,
                    Manifest.permission.WRITE_EXTERNAL_STORAGE
                ),
                100
            )
        }
    }

    private fun selectedJobs(): Int {
        return when (binding.chipGroupJobs.checkedChipId) {
            R.id.chipJobs2 -> 2
            R.id.chipJobs8 -> 8
            else -> 4
        }
    }

    private fun setBusy(busy: Boolean) {
        binding.btnInspect.isEnabled = !busy
        binding.btnPatch.isEnabled = !busy
        binding.btnPickInput.isEnabled = !busy
        binding.btnPickOld.isEnabled = !busy
        binding.btnPickOut.isEnabled = !busy
        binding.progressBar.visibility = if (busy) View.VISIBLE else View.GONE
    }

    private fun copyConsoleLog() {
        val text = binding.tvStatus.text?.toString().orEmpty()
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        cm.setPrimaryClip(ClipData.newPlainText("OTA Patcher Log", text))
        Toast.makeText(this, "Copied to clipboard", Toast.LENGTH_SHORT).show()
    }

    private fun runInspect() {
        val input = binding.etInputPath.text?.toString()?.trim().orEmpty()
        if (input.isEmpty()) {
            binding.tvStatus.text = "ERROR: Input path is empty"
            return
        }

        setBusy(true)
        binding.progressBar.isIndeterminate = true
        binding.tvProgressLabel.text = "Inspecting..."
        binding.tvStatus.text = "Reading $input..."

        lifecycleScope.launch {
            val output = withContext(Dispatchers.IO) {
                NativeBridge.inspectPayload(input)
            }
            binding.tvProgressLabel.text = "Inspect Result"
            binding.tvStatus.text = output
            setBusy(false)
        }
    }

    private fun runPatch() {
        val input = binding.etInputPath.text?.toString()?.trim().orEmpty()
        val oldDir = binding.etOldDir.text?.toString()?.trim().orEmpty()
        val outDir = binding.etOutDir.text?.toString()?.trim().orEmpty()
        val partitions = binding.etPartitions.text?.toString()?.trim().orEmpty()
        val skipVerify = binding.swSkipVerify.isChecked
        val jobs = selectedJobs()

        if (input.isEmpty() || outDir.isEmpty()) {
            binding.tvStatus.text = "ERROR: Input path and output folder are required"
            return
        }

        setBusy(true)
        binding.progressBar.isIndeterminate = false
        binding.progressBar.progress = 0
        binding.tvProgressLabel.text = "Patching (0%)"
        binding.tvStatus.text = "Starting patch with $jobs threads..."

        val callback = object : ProgressCallback {
            override fun onProgress(message: String, done: Int, total: Int) {
                runOnUiThread {
                    val safeTotal = total.coerceAtLeast(1)
                    val pct = (done * 100) / safeTotal
                    binding.progressBar.max = safeTotal
                    binding.progressBar.progress = done
                    binding.tvProgressLabel.text = "Patching ($pct% - $done/$safeTotal)"
                    binding.tvStatus.text = message
                }
            }
        }

        lifecycleScope.launch {
            val result = withContext(Dispatchers.IO) {
                NativeBridge.patchPartitions(
                    inputPath = input,
                    oldDir = oldDir,
                    outDir = outDir,
                    partitionsCsv = partitions,
                    skipVerify = skipVerify,
                    jobs = jobs,
                    callback = callback
                )
            }
            binding.tvProgressLabel.text = "Patch Complete"
            binding.tvStatus.text = result
            setBusy(false)
        }
    }
}
