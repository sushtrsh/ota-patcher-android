package com.otapatcher.app

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.Settings
import android.view.View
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

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        binding = ActivityMainBinding.inflate(layoutInflater)
        setContentView(binding.root)

        binding.btnGrantStorage.setOnClickListener { requestStoragePermission() }
        binding.btnInspect.setOnClickListener { runInspect() }
        binding.btnPatch.setOnClickListener { runPatch() }

        updatePermissionUi()
    }

    override fun onResume() {
        super.onResume()
        updatePermissionUi()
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
            binding.tvPermissionStatus.text = "Storage permission: granted"
            binding.btnGrantStorage.visibility = View.GONE
        } else {
            binding.tvPermissionStatus.text = "Storage permission: required for /storage/emulated/0 access"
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

    private fun setBusy(busy: Boolean) {
        binding.btnInspect.isEnabled = !busy
        binding.btnPatch.isEnabled = !busy
        binding.progressBar.visibility = if (busy) View.VISIBLE else View.GONE
    }

    private fun runInspect() {
        val input = binding.etInputPath.text?.toString()?.trim().orEmpty()
        if (input.isEmpty()) {
            binding.tvStatus.text = "ERROR: Input path is empty"
            return
        }

        setBusy(true)
        binding.progressBar.isIndeterminate = true
        binding.tvStatus.text = "Inspecting $input..."

        lifecycleScope.launch {
            val output = withContext(Dispatchers.IO) {
                NativeBridge.inspectPayload(input)
            }
            binding.tvStatus.text = output
            setBusy(false)
        }
    }

    private fun runPatch() {
        val input = binding.etInputPath.text?.toString()?.trim().orEmpty()
        val oldDir = binding.etOldDir.text?.toString()?.trim().orEmpty()
        val outDir = binding.etOutDir.text?.toString()?.trim().orEmpty()
        val partitions = binding.etPartitions.text?.toString()?.trim().orEmpty()
        val skipVerify = binding.cbSkipVerify.isChecked

        if (input.isEmpty() || outDir.isEmpty()) {
            binding.tvStatus.text = "ERROR: Input path and output folder are required"
            return
        }

        setBusy(true)
        binding.progressBar.isIndeterminate = false
        binding.progressBar.progress = 0
        binding.tvStatus.text = "Starting patch..."

        val callback = object : ProgressCallback {
            override fun onProgress(message: String, done: Int, total: Int) {
                runOnUiThread {
                    binding.progressBar.max = total.coerceAtLeast(1)
                    binding.progressBar.progress = done
                    binding.tvStatus.text = "[$done/$total] $message"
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
                    jobs = 4,
                    callback = callback
                )
            }
            binding.tvStatus.text = result
            setBusy(false)
        }
    }
}
