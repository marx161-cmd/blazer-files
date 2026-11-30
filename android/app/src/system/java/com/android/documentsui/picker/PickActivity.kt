package com.android.documentsui.picker

/**
 * The stock component name for the picker face.
 *
 * The implementation lives in `dev.blazer.files.picker.PickActivity` (the
 * module's own package); this subclass exists so that the `system` build keeps
 * the class names the rest of the platform and crDroid's pinned shortcuts
 * refer to (`com.android.documentsui/.picker.PickActivity`).
 */
open class PickActivity : dev.blazer.files.picker.PickActivity()
