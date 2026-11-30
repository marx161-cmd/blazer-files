package dev.blazer.files.files

import android.app.Activity
import android.os.Bundle

/** Dead framework API kept as a clean cancel for old callers (study 04 §1.1 G). */
open class ScopedAccessActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setResult(RESULT_CANCELED)
        finish()
    }
}
