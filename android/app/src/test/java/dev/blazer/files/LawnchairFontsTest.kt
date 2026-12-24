package dev.blazer.files

import dev.blazer.files.logic.LawnchairFonts
import dev.blazer.files.logic.LawnchairFonts.Role
import dev.blazer.files.logic.LawnchairFonts.Spec
import dev.blazer.files.logic.TextRoles
import dev.blazer.files.logic.TextRoles.Element
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Fonts from Lawnchair (owner 2026-12-24): Blazer reads Lawnchair's font
 * roles and draws places in heading-medium, everything else in body.
 */
class LawnchairFontsTest {

    /** The shape of the phone's `com.android.launcher3.prefs.xml` on 2026-12-24 (font lines + neighbours). */
    private val prefs = """
        <?xml version='1.0' encoding='utf-8' standalone='yes' ?>
        <map>
            <int name="launcher.home_bounce_count" value="1" />
            <string name="pref_fontHeading">{&quot;className&quot;:&quot;app.lawnchair.font.FontCache${'$'}TTFFont&quot;,&quot;font&quot;:&quot;HOMOARAK.TTF&quot;}</string>
            <string name="pref_fontBody">{&quot;className&quot;:&quot;app.lawnchair.font.FontCache${'$'}TTFFont&quot;,&quot;font&quot;:&quot;SpaceMono-Regular.ttf&quot;}</string>
            <boolean name="pref_x" value="true" />
            <string name="pref_fontBodyMedium">{&quot;className&quot;:&quot;app.lawnchair.font.FontCache${'$'}TTFFont&quot;,&quot;font&quot;:&quot;AtomicAge-Regular.ttf&quot;}</string>
            <string name="pref_workspaceFont">{&quot;className&quot;:&quot;app.lawnchair.font.FontCache${'$'}TTFFont&quot;,&quot;font&quot;:&quot;SpaceMono-Regular.ttf&quot;}</string>
            <string name="pref_fontHeadingMedium">{&quot;className&quot;:&quot;app.lawnchair.font.FontCache${'$'}TTFFont&quot;,&quot;font&quot;:&quot;SovietProgram.ttf&quot;}</string>
        </map>
    """.trimIndent()

    @Test
    fun readsEveryRoleOfThePhonesFile() {
        val s = LawnchairFonts.specs(prefs)
        assertEquals(Spec.Custom("HOMOARAK.TTF", "HOMOARAK.TTF"), s[Role.HEADING])
        assertEquals(Spec.Custom("SovietProgram.ttf", "SovietProgram.ttf"), s[Role.HEADING_MEDIUM])
        assertEquals(Spec.Custom("SpaceMono-Regular.ttf", "SpaceMono-Regular.ttf"), s[Role.BODY])
        assertEquals(Spec.Custom("AtomicAge-Regular.ttf", "AtomicAge-Regular.ttf"), s[Role.BODY_MEDIUM])
        assertEquals(Spec.Custom("SpaceMono-Regular.ttf", "SpaceMono-Regular.ttf"), s[Role.WORKSPACE])
    }

    @Test
    fun unsetUnreadableOrUnknownIsTheSystemFont() {
        val none = LawnchairFonts.specs("<map><string name=\"pref_fontBody\">not json</string></map>")
        for (r in Role.values()) assertTrue(r.name, none.getValue(r) is Spec.None)
        for (r in Role.values()) assertTrue(LawnchairFonts.specs(null).getValue(r) is Spec.None)
        assertNull(LawnchairFonts.specOf("{\"className\":\"app.lawnchair.font.FontCache\$Martian\"}"))
        assertNull(LawnchairFonts.specOf("{\"font\":\"x.ttf\"}"))
        assertTrue(LawnchairFonts.specOf("{\"className\":\"app.lawnchair.font.FontCache\$DummyFont\"}") is Spec.None)
    }

    @Test
    fun everyLawnchairFontKindParses() {
        assertEquals(
            Spec.Bundled("comrade_fonts/hack.ttf", "Hack", "regular"),
            LawnchairFonts.specOf("{\"className\":\"app.lawnchair.font.FontCache\$BundledFont\",\"font\":\"comrade_fonts/hack.ttf\",\"family\":\"Hack\",\"variant\":\"regular\",\"style\":\"Regular\"}"),
        )
        assertEquals(
            Spec.System("sans-serif-condensed", 1),
            LawnchairFonts.specOf("{\"className\":\"app.lawnchair.font.FontCache\$SystemFont\",\"family\":\"sans-serif-condensed\",\"style\":1}"),
        )
        assertEquals(
            Spec.Asset("x"),
            LawnchairFonts.specOf("{\"className\":\"app.lawnchair.font.FontCache\$AssetFont\",\"family\":\"x\"}"),
        )
        val res = LawnchairFonts.specOf(
            "{\"className\":\"app.lawnchair.font.FontCache\$ResourceFont\",\"resourceId\":2131296256,\"family\":\"Google Sans Flex Medium\",\"axes\":{\"wght\":500,\"ROND\":100.0,\"GRAD\":0}}",
        ) as Spec.Resource
        assertEquals(2131296256, res.resId)
        assertEquals("'wght' 500.0, 'ROND' 100.0, 'GRAD' 0.0", res.variationSettings())
        assertEquals(
            Spec.Google("Inter", "700"),
            LawnchairFonts.specOf("{\"className\":\"app.lawnchair.font.FontCache\$GoogleFont\",\"family\":\"Inter\",\"variant\":\"700\",\"variants\":[\"regular\",\"700\"]}"),
        )
    }

    @Test
    fun customFileNamesAreUriEncodedLikeLawnchairStoresThem() {
        // Names as they lie in the phone's customFonts folder.
        assertEquals("Hit%20me%2C%20punk!%2001.ttf", LawnchairFonts.uriEncode("Hit me, punk! 01.ttf"))
        assertEquals("1%20Punk.ttf", LawnchairFonts.uriEncode("1 Punk.ttf"))
        assertEquals("HOMOARAK.TTF", LawnchairFonts.uriEncode("HOMOARAK.TTF"))
        assertEquals("a~b'(c)*_-.ttf", LawnchairFonts.uriEncode("a~b'(c)*_-.ttf"))
        assertEquals("%C3%A9%2F..", LawnchairFonts.uriEncode("é/.."))
        // A stored name can never climb out of customFonts.
        assertFalse(LawnchairFonts.uriEncode("../../x").contains('/'))
    }

    @Test
    fun entitiesAreDecoded() {
        assertEquals("a\"b&c<d>e'féé", LawnchairFonts.unescape("a&quot;b&amp;c&lt;d&gt;e&apos;f&#233;&#xE9;"))
        assertEquals("&nope; &", LawnchairFonts.unescape("&nope; &"))
    }

    @Test
    fun thePackageToFollow() {
        val all = listOf("app.lawnchair.lawnicons", "app.lawnchair.nightly")
        assertEquals("app.lawnchair.nightly", LawnchairFonts.pickPackage(null, all))
        assertEquals("app.lawnchair.nightly", LawnchairFonts.pickPackage("com.android.launcher3", all))
        assertEquals("app.lawnchair", LawnchairFonts.pickPackage(null, listOf("app.lawnchair", "app.lawnchair.nightly")))
        assertEquals("app.lawnchair.nightly", LawnchairFonts.pickPackage("app.lawnchair.nightly", listOf("app.lawnchair", "app.lawnchair.nightly")))
        assertEquals("app.lawnchair.custom", LawnchairFonts.pickPackage(null, listOf("app.lawnchair.custom")))
        assertNull(LawnchairFonts.pickPackage(null, listOf("app.lawnchair.lawnicons", "com.termux")))
    }

    @Test
    fun cacheNamesAreHashesAndChangeWithTheSource() {
        val a = Spec.Custom("SovietProgram.ttf", "SovietProgram.ttf")
        val n = LawnchairFonts.cacheName(a, "21360")
        assertTrue(LawnchairFonts.isCacheName(n))
        assertEquals(n, LawnchairFonts.cacheName(a, "21360"))
        assertNotEquals(n, LawnchairFonts.cacheName(a, "21361"))
        assertNotEquals(n, LawnchairFonts.cacheName(Spec.Custom("x", "x"), "21360"))
        assertFalse(LawnchairFonts.isCacheName("../f_000000000000000000000000.font"))
        assertFalse(LawnchairFonts.isCacheName("roles.txt"))
    }

    @Test
    fun warmManifestRoundTrips() {
        val w = listOf(
            LawnchairFonts.Warm(Role.BODY, "custom:SpaceMono-Regular.ttf", LawnchairFonts.cacheName(Spec.None(""), "1"), null),
            LawnchairFonts.Warm(Role.HEADING_MEDIUM, "res:x:wght=500.0", LawnchairFonts.cacheName(Spec.None(""), "2"), "'wght' 500.0"),
        )
        assertEquals(w, LawnchairFonts.decodeWarm(LawnchairFonts.encodeWarm(w)))
        // A line naming anything but a cache file is dropped.
        assertEquals(emptyList<LawnchairFonts.Warm>(), LawnchairFonts.decodeWarm("BODY\tk\t../../etc/x\t"))
        assertEquals(emptyList<LawnchairFonts.Warm>(), LawnchairFonts.decodeWarm("garbage"))
    }

    @Test
    fun roleTableIsTheOwnersDecision() {
        // Only the places get the heading-medium font; all else is body.
        assertEquals(Role.HEADING_MEDIUM, TextRoles.roleOf(Element.TREE_LAYER_0))
        for (e in Element.values()) {
            if (e != Element.TREE_LAYER_0) assertEquals(e.name, Role.BODY, TextRoles.roleOf(e))
        }
        assertEquals(setOf(Role.HEADING_MEDIUM, Role.BODY), TextRoles.USED)
        assertEquals(Element.TREE_LAYER_0, TextRoles.treeName(0))
        assertEquals(Element.TREE_LAYER_1, TextRoles.treeName(1))
        assertEquals(Element.TREE_DEEP, TextRoles.treeName(2))
        assertEquals(Element.TREE_DEEP, TextRoles.treeName(9))
        assertEquals(Element.TREE_LAYER_0, TextRoles.treeName(-1))
    }
}
