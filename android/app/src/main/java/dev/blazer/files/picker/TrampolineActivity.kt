/*
 * Copyright (C) 2024 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */
package dev.blazer.files.picker

import android.content.Intent
import android.os.Bundle
import androidx.appcompat.app.AppCompatActivity
import dev.blazer.files.logic.PhotoPickRules

/**
 * The `GET_CONTENT` entry (priority 120).  Stock sends image/video requests on
 * to the system photo picker; here they go to Blazer's own photo grid
 * ([PhotoPickActivity], owner decision 2026-12-04) and everything else to the
 * file picker.
 *
 * Started from crDroid's `com.android.documentsui.picker.TrampolineActivity`
 * (Apache-2.0); the photo-picker forwarding was replaced.
 */
open class TrampolineActivity : AppCompatActivity() {
    companion object {
        const val TAG = "TrampolineActivity"
    }

    override fun onCreate(savedInstanceBundle: Bundle?) {
        super.onCreate(savedInstanceBundle)

        // This activity should not be present in the back stack nor should handle any of the
        // corresponding results when picking items.
        intent?.apply {
            addFlags(Intent.FLAG_ACTIVITY_FORWARD_RESULT)
            addFlags(Intent.FLAG_ACTIVITY_PREVIOUS_IS_TOP)
        }

        val i = intent
        if (i != null && PhotoPickRules.wantsGrid(
                i.action, i.type, i.getStringArrayExtra(Intent.EXTRA_MIME_TYPES),
                i.getBooleanExtra(PhotoPickRules.EXTRA_NO_GRID, false),
            )
        ) {
            forwardTo(photoGridClass())
            return
        }
        forwardIntentToDocumentsUI()
    }

    private fun forwardTo(target: Class<*>) {
        val forwarded = intent ?: run {
            finish()
            return
        }
        forwarded.setClass(applicationContext, target)
        startActivity(forwarded)
        finish()
    }

    private fun forwardIntentToDocumentsUI() {
        val forwarded = intent ?: run {
            finish()
            return
        }
        // In the `system` build the stock component name exists; prefer it so
        // that the platform sees com.android.documentsui/.picker.PickActivity.
        val target = runCatching {
            Class.forName("com.android.documentsui.picker.PickActivity")
        }.getOrNull() ?: PickActivity::class.java
        forwarded.setClass(applicationContext, target)
        startActivity(forwarded)
        finish()
    }
}

/** The `system` flavor's stable class name when present, else the plain one. */
internal fun photoGridClass(): Class<*> =
    runCatching { Class.forName("com.android.documentsui.picker.PhotoPickActivity") }.getOrNull()
        ?: PhotoPickActivity::class.java
