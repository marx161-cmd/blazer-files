package com.android.documentsui.picker

/**
 * The photo grid under a stable `com.android.documentsui` class name: the
 * ROM copy's `PICK_IMAGES` filter priority (110, above MediaProvider's 100)
 * only counts for an activity that exists in the /system copy with the same
 * class and filter (`ComponentResolver` caps updated system apps).
 */
class PhotoPickActivity : dev.blazer.files.picker.PhotoPickActivity()
