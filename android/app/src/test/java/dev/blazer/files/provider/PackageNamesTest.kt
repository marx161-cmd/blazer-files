package dev.blazer.files.provider

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The `/data/data` filter of the `apps` root.
 *
 * `/data/data` holds package directories and a few non-package entries (`app`,
 * `misc`, `user`, sometimes `lost+found`); only package-shaped names become
 * applications.  This is pure Kotlin, so it is the one piece of the provider's
 * new logic that can be tested without Android.
 */
class PackageNamesTest {

    @Test
    fun acceptsPackageShapedNames() {
        val good = listOf(
            "com.termux",
            "com.android.documentsui",
            "dev.blazer.files",
            "a.b",
            "com.example.app_2",
            "com.example._hidden",
            "_com.example",
            "com.example.X1",
        )
        for (name in good) assertTrue("should accept $name", PackageNames.looksLike(name))
    }

    @Test
    fun rejectsEntriesThatAreNotPackages() {
        val bad = listOf(
            "",
            "app",
            "misc",
            "user",
            "lost+found",
            "com.example.",      // trailing dot
            ".com.example",      // leading dot
            "com..example",      // empty segment
            "com.1example",      // segment starts with a digit
            "1com.example",
            "com exa",           // space
            "com/exa",           // separator
            "com.exa-mple",      // '-'
            "com.exämple",       // non-ASCII
            "com.example\n",
            "x".repeat(256) + ".com",
        )
        for (name in bad) {
            assertFalse("should reject ${name.take(40)}", PackageNames.looksLike(name))
        }
    }
}
