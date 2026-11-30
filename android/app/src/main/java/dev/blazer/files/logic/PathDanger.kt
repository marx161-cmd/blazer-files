package dev.blazer.files.logic

import java.io.File

/**
 * Which confirmation a destructive action needs (reviews R6, N4, N5, N6).
 *
 * At uid 1000 the app is the system uid: the ordinary delete dialog was enough
 * to remove `/data/system/packages.xml`.  Anything outside the user's own
 * storage now gets the root-grade dialog, and a system tree (or the app's own
 * data dir) needs a second confirmation that names the path.
 *
 * **One function decides** ([grade]); delete, rename and the *sources* of a
 * move all ask it, so no path can get the ordinary dialog by going through a
 * different button (N4).
 *
 * The decision is made on the **canonical** path: `~/sys → /data/system` is a
 * real hole, because the local backend follows a symlinked folder component
 * (N6).  Every spelling of the app's own dir counts as well (`/data/data/…`,
 * `/data/user/<n>/…`, `/data/user_de/<n>/…`, N5), and a *parent* of a system
 * tree is itself dangerous: deleting `/`, `/data`, `/data/user`, `/mnt` deletes
 * system trees (N5).
 */
object PathDanger {

    /** How much confirmation a path (or a set of paths) needs. */
    enum class Grade {
        /** Nothing: the user's own storage. */
        NONE,

        /** One strong dialog that names every path (`root:` marked). */
        STRONG,

        /** Strong dialog, then a second "system path" dialog. */
        DOUBLE,
    }

    val USER_STORAGE = listOf(
        "/storage",
        "/sdcard",
        "/mnt/user",
        "/mnt/runtime",
        "/data/data/com.termux/files/home",
        "/data/user/0/com.termux/files/home",
    )

    /**
     * System trees.  Ancestors of these are dangerous too, so `/data` and
     * `/mnt` need no entry of their own (N5).
     */
    val HARD_BLOCKED = listOf(
        // Android's own state: packages, accounts, settings, wifi keys.
        "/data/system",
        "/data/system_ce",
        "/data/system_de",
        "/data/misc",
        "/data/misc_ce",
        "/data/misc_de",
        "/data/property",
        "/data/vendor",
        "/data/adb",
        "/data/app",
        "/data/user_de",
        // Partitions and mounts that carry the system or its calibration data.
        "/system",
        "/system_ext",
        "/vendor",
        "/vendor_dlkm",
        "/odm",
        "/product",
        "/apex",
        "/linkerconfig",
        "/metadata",
        "/mnt/vendor/persist",
        "/dev",
        "/proc",
        "/sys",
    )

    /**
     * The canonical form of `path` (symlinks resolved), as far as this process
     * can see.  A path the app cannot traverse keeps its unresolvable tail and
     * the deepest ancestor that does resolve.
     */
    fun canonical(path: String): String {
        val p = normalise(path)
        if (p == "/") return p
        val direct = runCatching { File(p).canonicalPath }.getOrNull()
        if (!direct.isNullOrEmpty()) return normalise(direct)
        // A component was unreadable: resolve the parent and keep the name.
        val name = p.substringAfterLast('/')
        val parent = p.substringBeforeLast('/', "")
        if (name.isEmpty() || parent.isEmpty()) return p
        val parentCanon = canonical(parent)
        return if (parentCanon == "/") "/$name" else "$parentCanon/$name"
    }

    /**
     * The single decision: what must the user confirm before this path is
     * deleted, moved away, renamed or overwritten?
     *
     * Two questions are asked, because delete/rename/move act on the **name**,
     * not on what it points at (review 14, S5):
     *  - where the name *sits* (the parent resolved, the name itself not), and
     *  - what the name *points at* (the fully resolved path).
     *
     * The stronger of the two wins, so a link into `/data/system` is dangerous
     * (its target) **and** a link that sits in a system folder but points into
     * user storage is dangerous too (its site).
     */
    fun grade(path: String, appDataDir: String?): Grade {
        val byTarget = gradeOfCanonical(canonical(path), appDataDir)
        val bySite = gradeOfCanonical(site(path), appDataDir)
        return if (byTarget.ordinal >= bySite.ordinal) byTarget else bySite
    }

    /**
     * `path` judged by where it sits: the parent is resolved, the final
     * component is not (lstat semantics).  `~/sys/packages.xml` whose `sys` is
     * a link to `/data/system` resolves to the system tree; a link `~/x` that
     * points at `/data/system` stays `~/x`.
     */
    fun site(path: String): String {
        val p = normalise(path)
        if (p == "/") return p
        val name = p.substringAfterLast('/')
        val parent = p.substringBeforeLast('/', "")
        if (name.isEmpty() || parent.isEmpty()) return p
        val parentCanon = canonical(parent)
        return if (parentCanon == "/") "/$name" else "$parentCanon/$name"
    }

    private fun gradeOfCanonical(p: String, appDataDir: String?): Grade {
        if (p == "/") return Grade.DOUBLE
        if (isSystemTree(p, appDataDir)) return Grade.DOUBLE
        // The user's own storage comes before the app-data rule: the Termux
        // home lives under /data/data, and it is the user's folder.
        if (!outsideUserStorage(p)) return Grade.NONE
        // S6: another app's data folder is as dangerous as its CE twin under
        // /data/user_de: it holds that app's databases (SMS, contacts…).
        if (isAppDataDir(p)) return Grade.DOUBLE
        return Grade.STRONG
    }

    /** The strongest grade any of `paths` needs. */
    fun gradeOf(paths: List<String>, appDataDir: String?): Grade {
        var worst = Grade.NONE
        for (p in paths) {
            val g = grade(p, appDataDir)
            if (g.ordinal > worst.ordinal) worst = g
            if (worst == Grade.DOUBLE) return worst
        }
        return worst
    }

    /** True for anything the user does not own: `/`, `/data/...`, USB roots… */
    fun outsideUserStorage(path: String): Boolean {
        val p = normalise(path)
        if (p == "/") return true
        for (prefix in USER_STORAGE) {
            if (p == prefix || p.startsWith("$prefix/")) return false
        }
        return true
    }

    /** A system tree (or the app's own data dir) that needs the second dialog. */
    fun hardBlocked(path: String, appDataDir: String?): Boolean =
        grade(path, appDataDir) == Grade.DOUBLE

    /** The app's own dir under every spelling Android uses for it. */
    fun appDirs(appDataDir: String?): List<String> {
        val dir = appDataDir?.takeIf { it.isNotEmpty() }?.let { normalise(it) } ?: return emptyList()
        val out = LinkedHashSet<String>()
        out.add(dir)
        val parts = dir.trim('/').split('/')
        if (parts.size >= 4 && parts[0] == "data" && (parts[1] == "user" || parts[1] == "user_de")) {
            val n = parts[2]
            val pkg = parts[3]
            out.add("/data/user/$n/$pkg")
            out.add("/data/user_de/$n/$pkg")
            out.add("/data/data/$pkg")
        } else if (parts.size >= 3 && parts[0] == "data" && parts[1] == "data") {
            val pkg = parts[2]
            out.add("/data/user/0/$pkg")
            out.add("/data/user_de/0/$pkg")
        }
        return out.toList()
    }

    private fun isSystemTree(p: String, appDataDir: String?): Boolean {
        if (p == "/") return true
        for (prefix in HARD_BLOCKED) {
            if (p == prefix || p.startsWith("$prefix/")) return true
            // An ancestor of a system tree: deleting it deletes the tree.
            if (prefix.startsWith("$p/")) return true
        }
        for (dir in appDirs(appDataDir)) {
            if (p == dir || p.startsWith("$dir/")) return true
            if (dir.startsWith("$p/")) return true
        }
        return false
    }

    /**
     * An app's own data folder, under every spelling: `/data/data/<pkg>`,
     * `/data/user/<n>/<pkg>`, `/data/user_de/<n>/<pkg>` and anything below them
     * (review 14, S6 — the device-encrypted copy already got the strong
     * dialogs; its credential-encrypted twin did not).
     */
    fun isAppDataDir(path: String): Boolean {
        val parts = normalise(path).trim('/').split('/')
        if (parts.size >= 3 && parts[0] == "data" && parts[1] == "data") {
            return parts[2].isNotEmpty()
        }
        if (parts.size >= 4 && parts[0] == "data" &&
            (parts[1] == "user" || parts[1] == "user_de") &&
            parts[2].isNotEmpty() && parts[2].all { it.isDigit() }
        ) {
            return parts[3].isNotEmpty()
        }
        return false
    }

    /** `/a//b/` -> `/a/b`; `.` dropped; `..` refused by the callers already. */
    private fun normalise(path: String): String {
        if (path.isEmpty()) return "/"
        val parts = path.split('/').filter { it.isNotEmpty() && it != "." }
        if (parts.isEmpty()) return "/"
        return "/" + parts.joinToString("/")
    }
}
