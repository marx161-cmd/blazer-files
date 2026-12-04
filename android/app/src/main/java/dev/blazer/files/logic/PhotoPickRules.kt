package dev.blazer.files.logic

/**
 * When an image pick goes to the photo grid (`picker/PhotoPickActivity`)
 * instead of the file picker, and what the grid then accepts — pure rules,
 * unit-tested.
 *
 * Owner decision 2026-12-04: every image/video pick from another app goes
 * through Blazer's photo grid (not the system photo picker): `GET_CONTENT` and
 * `OPEN_DOCUMENT` with only image/video types, `ACTION_PICK` of images or
 * videos, and `MediaStore.ACTION_PICK_IMAGES` once the ROM copy carries that
 * filter (see the project STATE "Step 6b").
 */
object PhotoPickRules {

    const val ACTION_GET_CONTENT = "android.intent.action.GET_CONTENT"
    const val ACTION_OPEN_DOCUMENT = "android.intent.action.OPEN_DOCUMENT"
    const val ACTION_PICK = "android.intent.action.PICK"
    const val ACTION_PICK_IMAGES = "android.provider.action.PICK_IMAGES"

    /** Set by the grid's "Files…" button: open the file picker, no grid. */
    const val EXTRA_NO_GRID = "dev.blazer.files.extra.NO_PHOTO_GRID"

    /** `MediaStore.EXTRA_PICK_IMAGES_MAX`. */
    const val EXTRA_PICK_IMAGES_MAX = "android.provider.extra.PICK_IMAGES_MAX"

    /** Largest selection the grid hands back in one go. */
    const val MAX_SELECTION = 100

    /** An image or video type (`image/any`, `video/mp4`…). */
    fun isMedia(mime: String?): Boolean {
        val m = mime?.lowercase() ?: return false
        return m.startsWith("image/") || m.startsWith("video/")
    }

    /**
     * The MIME types a pick asks for: `EXTRA_MIME_TYPES` when given, else the
     * intent type; a `vnd.android.cursor.dir/image|video` type (an
     * `ACTION_PICK` of a MediaStore collection) becomes `image/any`/`video/any`;
     * `PICK_IMAGES` without a type means both.
     */
    fun requestedTypes(action: String?, type: String?, extraTypes: Array<String>?): List<String> {
        val given = extraTypes?.filter { it.isNotBlank() }?.takeIf { it.isNotEmpty() }
            ?: listOfNotNull(type?.takeIf { it.isNotBlank() })
        val mapped = given.map { cursorDirType(it) ?: it }
        if (mapped.isEmpty() && action == ACTION_PICK_IMAGES) return listOf("image/*", "video/*")
        return mapped
    }

    private fun cursorDirType(t: String): String? = when (t.lowercase()) {
        "vnd.android.cursor.dir/image" -> "image/*"
        "vnd.android.cursor.dir/video" -> "video/*"
        else -> null
    }

    /**
     * True when this pick belongs in the photo grid: one of the four actions,
     * not sent back from the grid itself, and every requested type is an image
     * or video type (`any type` alone, or any non-media type, keeps the file
     * picker).
     */
    fun wantsGrid(action: String?, type: String?, extraTypes: Array<String>?, noGrid: Boolean): Boolean {
        if (noGrid) return false
        if (action !in setOf(ACTION_GET_CONTENT, ACTION_OPEN_DOCUMENT, ACTION_PICK, ACTION_PICK_IMAGES)) return false
        val types = requestedTypes(action, type, extraTypes)
        if (types.isEmpty()) return false
        return types.all { isMedia(it) }
    }

    /**
     * How many items the caller may get back: 1 = a single pick (a tap
     * returns at once).  `PICK_IMAGES` uses its own max extra (absent = one);
     * the others use `EXTRA_ALLOW_MULTIPLE` (`ACTION_PICK` is always single).
     */
    fun maxSelection(action: String?, allowMultiple: Boolean, pickImagesMax: Int?): Int = when (action) {
        ACTION_PICK_IMAGES -> (pickImagesMax ?: 1).coerceIn(1, MAX_SELECTION)
        ACTION_PICK -> 1
        else -> if (allowMultiple) MAX_SELECTION else 1
    }

    /** True when the caller asked for this item's type. */
    fun accepts(types: List<String>, mime: String?): Boolean {
        val m = mime?.lowercase() ?: return false
        if (!isMedia(m)) return false
        return types.any { t ->
            val w = t.lowercase()
            w == "*/*" || w == m || (w.endsWith("/*") && m.startsWith(w.dropLast(1)))
        }
    }

    /** Which local media kinds to query for these types. */
    fun wantsImages(types: List<String>): Boolean = types.any { it == "*/*" || it.lowercase().startsWith("image/") }
    fun wantsVideos(types: List<String>): Boolean = types.any { it == "*/*" || it.lowercase().startsWith("video/") }

    private val MONTHS = arrayOf(
        "January", "February", "March", "April", "May", "June",
        "July", "August", "September", "October", "November", "December",
    )

    /** "December 2026" for a `yyyy`/`mm` pair; null when out of range. */
    fun monthLabel(year: Int, month: Int): String? =
        if (month in 1..12) "${MONTHS[month - 1]} $year" else null

    /**
     * The newest-first order of Immich timeline folder names (`2026`, `12`):
     * numbers descending, anything else after them.
     */
    fun newestFirst(names: List<String>): List<String> =
        names.sortedWith(compareByDescending<String> { it.toIntOrNull() ?: Int.MIN_VALUE }.thenBy { it })
}
