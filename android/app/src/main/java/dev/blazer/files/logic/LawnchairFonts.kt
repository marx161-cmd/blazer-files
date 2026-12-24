package dev.blazer.files.logic

import java.security.MessageDigest

/**
 * What the installed Lawnchair launcher draws its named text roles in, read
 * from its own preference file (owner 2026-12-24: Lawnchair is the ONE place
 * where fonts are chosen; Blazer follows it).  Pure, so every decision is a
 * unit test; `ui/LawnchairTypefaces` does the reading and the typefaces.
 *
 * Lawnchair (`preferences/PreferenceManager.kt`) keeps one `FontPref` per role
 * in `shared_prefs/com.android.launcher3.prefs.xml`, each a JSON string written
 * by `FontCache.Font.toJsonString()`: `{"className": "app.lawnchair.font.
 * FontCache$<Kind>", ...}`.  An unset or unreadable value is the SYSTEM font
 * here (owner 2026-12-24: system font as the fallback; Lawnchair itself would
 * draw its Google Sans Flex default there).
 */
object LawnchairFonts {

    /** Lawnchair's font roles (its `FontPref` keys); which ones Blazer draws: [TextRoles]. */
    enum class Role(val key: String) {
        HEADING("pref_fontHeading"),
        HEADING_MEDIUM("pref_fontHeadingMedium"),
        BODY("pref_fontBody"),
        BODY_MEDIUM("pref_fontBodyMedium"),
        /** The home screen's label font. */
        WORKSPACE("pref_workspaceFont"),
    }

    /** The preference file, relative to Lawnchair's data dir. */
    const val PREFS_FILE = "shared_prefs/com.android.launcher3.prefs.xml"

    /** `TTFFont.getFontsDir`: custom fonts, relative to Lawnchair's data dir. */
    const val CUSTOM_DIR = "files/customFonts"

    /** The font resource Lawnchair's own ResourceFonts use (`R.font.googlesansflex_variable`). */
    const val DEFAULT_FONT_RES = "googlesansflex_variable"

    /** Package ids of Lawnchair builds, in order of preference when several are installed. */
    val PACKAGES = listOf("app.lawnchair", "app.lawnchair.nightly", "app.lawnchair.debug", "app.lawnchair.play")

    /** A preference file larger than this is not read (a corrupt file never slows the start). */
    const val MAX_PREFS_BYTES = 1 shl 20

    /** A font file larger than this is not copied (Lawnchair's CJK font is 31 MB). */
    const val MAX_FONT_BYTES = 40L shl 20

    /** One role's font as Lawnchair stores it. */
    sealed class Spec {
        /** A file in Lawnchair's `files/customFonts` ([fileName] already Uri-encoded as on disk). */
        data class Custom(val displayName: String, val fileName: String) : Spec()

        /** A font in Lawnchair's APK assets (the comrade bundled set). */
        data class Bundled(val assetPath: String, val family: String, val variant: String) : Spec()

        /** `AssetFont`: `assets/<name>.ttf` of Lawnchair's APK. */
        data class Asset(val name: String) : Spec()

        /** A font resource of Lawnchair's APK with variation axes (the defaults). */
        data class Resource(val resId: Int, val resName: String?, val name: String, val axes: Map<String, Float>) : Spec()

        /** A platform family (`Typeface.create(family, style)`). */
        data class System(val family: String, val style: Int) : Spec()

        /** A Google Fonts download: Blazer does not fetch it (falls back to the system font). */
        data class Google(val family: String, val variant: String) : Spec()

        /** Nothing to draw with (Lawnchair's `DummyFont`, an unknown class): the system font. */
        data class None(val why: String) : Spec()

        /** A stable identity: two refreshes with the same keys need no new typeface. */
        fun key(): String = when (this) {
            is Custom -> "custom:$fileName"
            is Bundled -> "bundled:$assetPath"
            is Asset -> "asset:$name"
            is Resource -> "res:${resName ?: resId}:" + axes.entries.joinToString(",") { "${it.key}=${it.value}" }
            is System -> "system:$family:$style"
            is Google -> "google:$family:$variant"
            is None -> "none"
        }

        /** The `'wght' 400.0, ...` string of a variable font, or null. */
        fun variationSettings(): String? = (this as? Resource)?.axes?.takeIf { it.isNotEmpty() }
            ?.entries?.joinToString(", ") { "'${it.key}' ${it.value}" }
    }

    /** Each role's spec from the preference file's text (null = not readable: system font everywhere). */
    fun specs(prefsXml: String?): Map<Role, Spec> {
        if (prefsXml == null) return Role.values().associateWith { Spec.None("Lawnchair's settings not readable") }
        val values = prefStrings(prefsXml)
        return Role.values().associateWith { role ->
            val v = values[role.key] ?: return@associateWith Spec.None("not set in Lawnchair")
            specOf(v) ?: Spec.None("not understood: ${v.take(80)}")
        }
    }

    /** One stored value, or null when it does not parse. */
    fun specOf(json: String): Spec? {
        val obj = runCatching { MiniJson.obj(MiniJson.parse(json)) }.getOrNull() ?: return null
        val cls = (obj["className"] as? String) ?: return null
        val kind = cls.substringAfterLast('$')
        fun s(k: String) = obj[k] as? String
        return when (kind) {
            "TTFFont" -> s("font")?.takeIf { it.isNotEmpty() }?.let { Spec.Custom(it, uriEncode(it)) }
            "BundledFont" -> s("font")?.let { Spec.Bundled(it, s("family") ?: it, s("variant") ?: "regular") }
            "AssetFont" -> s("family")?.let { Spec.Asset(it) }
            "SystemFont" -> s("family")?.let { Spec.System(it, MiniJson.long(obj["style"]).toInt()) }
            "ResourceFont" -> {
                val id = MiniJson.long(obj["resourceId"]).toInt()
                val axes = LinkedHashMap<String, Float>()
                for ((k, v) in MiniJson.obj(obj["axes"])) {
                    when (v) {
                        is Long -> axes[k] = v.toFloat()
                        is Double -> axes[k] = v.toFloat()
                    }
                }
                Spec.Resource(id, null, s("family") ?: "", axes)
            }
            "GoogleFont" -> Spec.Google(s("family") ?: "", s("variant") ?: "regular")
            "DummyFont" -> Spec.None("Lawnchair has no font set (DummyFont)")
            else -> null
        }
    }

    /**
     * The `<string name="…">value</string>` entries of a SharedPreferences
     * XML file, entities decoded.  Other types are skipped.
     */
    fun prefStrings(xml: String): Map<String, String> {
        val out = HashMap<String, String>()
        val re = Regex("<string\\s+name=\"([^\"]*)\"\\s*>(.*?)</string>", RegexOption.DOT_MATCHES_ALL)
        for (m in re.findAll(xml)) out[unescape(m.groupValues[1])] = unescape(m.groupValues[2])
        return out
    }

    fun unescape(s: String): String {
        if ('&' !in s) return s
        val sb = StringBuilder(s.length)
        var i = 0
        while (i < s.length) {
            val c = s[i]
            if (c == '&') {
                val end = s.indexOf(';', i)
                if (end > i) {
                    val ent = s.substring(i + 1, end)
                    val rep: String? = when {
                        ent == "quot" -> "\""
                        ent == "amp" -> "&"
                        ent == "lt" -> "<"
                        ent == "gt" -> ">"
                        ent == "apos" -> "'"
                        ent.startsWith("#x") || ent.startsWith("#X") ->
                            ent.substring(2).toIntOrNull(16)?.let { String(Character.toChars(it)) }
                        ent.startsWith("#") -> ent.substring(1).toIntOrNull()?.let { String(Character.toChars(it)) }
                        else -> null
                    }
                    if (rep != null) {
                        sb.append(rep)
                        i = end + 1
                        continue
                    }
                }
            }
            sb.append(c)
            i++
        }
        return sb.toString()
    }

    /**
     * `android.net.Uri.encode(name)`: Lawnchair stores a custom font as
     * `customFonts/<Uri.encode(display name)>`.  Unreserved = letters, digits
     * and `_-!.~'()*`; everything else UTF-8 percent-encoded, upper-case hex.
     */
    fun uriEncode(s: String): String {
        val sb = StringBuilder()
        for (b in s.toByteArray(Charsets.UTF_8)) {
            val c = b.toInt() and 0xFF
            val ch = c.toChar()
            if (c < 0x80 && (ch.isLetterOrDigit() || ch in "_-!.~'()*")) sb.append(ch)
            else sb.append('%').append("0123456789ABCDEF"[c shr 4]).append("0123456789ABCDEF"[c and 15])
        }
        return sb.toString()
    }

    /**
     * Which installed package is the launcher to follow: the HOME app when it
     * is a Lawnchair, else the first installed of [PACKAGES], else any
     * installed `app.lawnchair*` other than the icon pack.
     */
    fun pickPackage(home: String?, installed: Collection<String>): String? {
        if (home != null && isLawnchair(home) && home in installed) return home
        PACKAGES.firstOrNull { it in installed }?.let { return it }
        return installed.filter { isLawnchair(it) }.minOrNull()
    }

    fun isLawnchair(pkg: String): Boolean =
        (pkg == "app.lawnchair" || pkg.startsWith("app.lawnchair.")) && pkg != "app.lawnchair.lawnicons"

    /**
     * The file name of Blazer's own copy of a font (`files/lawnchair_fonts/`).
     * [source] = whatever changes when the font changes (custom: its size and
     * mtime; APK fonts: the launcher's version code).  Hash only, so no name
     * from another app ever becomes a path here.
     */
    fun cacheName(spec: Spec, source: String): String {
        val md = MessageDigest.getInstance("SHA-256")
        md.update(spec.key().toByteArray(Charsets.UTF_8))
        md.update(0)
        md.update(source.toByteArray(Charsets.UTF_8))
        val hex = md.digest().take(12).joinToString("") { "%02x".format(it) }
        return "f_$hex.font"
    }

    /** Whether a cache file name is one [cacheName] makes (old copies are pruned by this). */
    fun isCacheName(name: String): Boolean = Regex("f_[0-9a-f]{24}\\.font").matches(name)

    /** A readable one-liner for the log / debug info. */
    fun describe(spec: Spec): String = when (spec) {
        is Spec.Custom -> spec.displayName
        is Spec.Bundled -> "${spec.family} ${spec.variant} (bundled)"
        is Spec.Asset -> "${spec.name} (asset)"
        is Spec.Resource -> "${spec.name.ifEmpty { spec.resName ?: "resource" }} ${spec.variationSettings() ?: ""}".trim()
        is Spec.System -> "${spec.family} (system)"
        is Spec.Google -> "${spec.family} ${spec.variant} (Google Fonts: not fetched)"
        is Spec.None -> spec.why
    }

    /** The warm-start manifest: one `ROLE<TAB>key<TAB>file<TAB>variation` line per role that has a copy. */
    data class Warm(val role: Role, val key: String, val file: String, val variation: String?)

    fun encodeWarm(lines: List<Warm>): String =
        lines.joinToString("\n") { "${it.role.name}\t${it.key.replace('\t', ' ').replace('\n', ' ')}\t${it.file}\t${it.variation ?: ""}" }

    fun decodeWarm(text: String): List<Warm> = text.lineSequence().mapNotNull { line ->
        val p = line.split('\t')
        if (p.size != 4) return@mapNotNull null
        val role = Role.values().firstOrNull { it.name == p[0] } ?: return@mapNotNull null
        if (!isCacheName(p[2])) return@mapNotNull null
        Warm(role, p[1], p[2], p[3].ifEmpty { null })
    }.toList()
}
