package com.otapatcher.app

interface ProgressCallback {
    fun onProgress(message: String, done: Int, total: Int)
}

object NativeBridge {
    init {
        System.loadLibrary("ota_patcher_jni")
    }

    external fun inspectPayload(inputPath: String): String

    external fun patchPartitions(
        inputPath: String,
        oldDir: String,
        outDir: String,
        partitionsCsv: String,
        skipVerify: Boolean,
        jobs: Int,
        callback: ProgressCallback
    ): String
}
